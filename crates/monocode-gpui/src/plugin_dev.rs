//! The app half of the plugin development commands (`plugin logs`,
//! `plugin restart`, `plugin status`, `plugin dev watch`, `plugin dev emit`,
//! and the `monocode_plugins` MCP tools that use them; see
//! docs/native/plugins/authoring.md §4). Requests come through
//! `monocode_core::plugin_dev`'s loopback door; answers are JSON lines.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::Duration;

use gpui::{App, Global};
use monocode_core::plugin_dev::{Call, Server, failure};
use monocode_core::plugins::socode_plugins::consent::State;
use monocode_core::plugins::socode_plugins::contributions::Point;
use serde_json::{Value, json};

use crate::plugin_workers;

/// How often a watch or a followed log looks for news.
const POLL: Duration = Duration::from_millis(250);
/// Lines `plugin logs` prints when not told how many.
const DEFAULT_LINES: usize = 200;

/// Keeps the door open while the app runs.
struct Door(#[allow(dead_code)] Server);
impl Global for Door {}

/// Opens the door in `data_dir`; requests are served on the main thread.
pub(crate) fn init(data_dir: &Path, cx: &mut App) {
    // Its listening thread would wake GPUI's deterministic test scheduler.
    if cx.has_global::<Door>() || cfg!(test) {
        return;
    }
    let (server, calls) = match Server::start(data_dir) {
        Ok(started) => started,
        Err(error) => {
            log::warn!("plugins: development commands are unavailable: {error}");
            return;
        }
    };
    cx.set_global(Door(server));
    cx.spawn(async move |cx| {
        while let Ok(call) = calls.recv().await {
            cx.update(|cx| handle(call, cx));
        }
    })
    .detach();
}

fn handle(call: Call, cx: &mut App) {
    let Call {
        action,
        input,
        reply,
    } = call;
    let target = input["target"].as_str().unwrap_or_default();
    match action.as_str() {
        "logs" => {
            let Some(key) = resolve(target, cx) else {
                return not_found(&reply, target);
            };
            let lines = input["lines"]
                .as_u64()
                .map_or(DEFAULT_LINES, |n| n as usize);
            if input["follow"].as_bool() == Some(true) {
                follow(key, lines, reply, cx);
            } else {
                let log = plugin_workers::log(&key, cx);
                let skip = log.len().saturating_sub(lines);
                let _ = reply.send(json!({
                    "ok": true,
                    "key": key,
                    "state": plugin_workers::state(&key, cx).0,
                    "lines": log[skip..],
                }));
            }
        }
        "restart" => {
            let Some(key) = resolve(target, cx) else {
                return not_found(&reply, target);
            };
            plugin_workers::restart(key.clone(), cx, move |result, _| {
                let _ = reply.send(match result {
                    Ok(_) => json!({ "ok": true, "key": key, "state": "running" }),
                    Err(error) => failure("start_failed", error),
                });
            });
        }
        "emit" => {
            let Some(key) = resolve(target, cx) else {
                return not_found(&reply, target);
            };
            let Some(event) = monocode_core::plugins::socode_plugins::contributions::EVENTS
                .iter()
                .find(|e| **e == input["event"].as_str().unwrap_or_default())
            else {
                let _ = reply.send(failure("usage", "not an event of API 1"));
                return;
            };
            if let Some(why) = plugin_workers::refuses_event(&key, event, cx) {
                let _ = reply.send(failure("not_permitted", why));
                return;
            }
            plugin_workers::send_event(&key, event, input["data"].clone(), cx);
            let _ = reply.send(json!({ "ok": true, "key": key, "event": event }));
        }
        "open" => {
            let Some(key) = resolve(target, cx) else {
                return not_found(&reply, target);
            };
            let contribution = input["view"].as_str().unwrap_or_default().to_owned();
            let opened = crate::code_shell::in_window(cx, |window, cx| {
                crate::plugin_views::surfaces::open_contribution(&key, &contribution, window, cx)
            });
            let _ = reply.send(match opened {
                Some(Ok(area)) => {
                    json!({ "ok": true, "key": key, "view": contribution, "area": area })
                }
                Some(Err(why)) => failure("not_found", why),
                None => failure("unavailable", "SOCode has no window open"),
            });
        }
        "reload" => {
            crate::plugins::reload(cx);
            let _ = reply.send(json!({ "ok": true }));
        }
        "status" => {
            let Some(key) = resolve(target, cx) else {
                return not_found(&reply, target);
            };
            let _ = reply.send(status(&key, cx));
        }
        "watch" => {
            let Some(folder) = input["folder"].as_str().map(PathBuf::from) else {
                let _ = reply.send(failure("usage", "watch needs a folder"));
                return;
            };
            watch(folder, reply, cx);
        }
        _ => {
            let _ = reply.send(failure("usage", format!("unknown action \"{action}\"")));
        }
    }
}

/// `plugin status`: the plugin's consent state, its load error, its
/// worker's state (with the last failure) and the revision loaded.
fn status(key: &str, cx: &App) -> Value {
    let plugin = cx
        .try_global::<crate::plugins::Plugins>()
        .and_then(|plugins| plugins.list.iter().find(|p| p.key() == key));
    let (worker, last_failure) = plugin_workers::state(key, cx);
    let Some(plugin) = plugin else {
        return failure("not_found", format!("no plugin \"{key}\""));
    };
    let loaded = plugin.discovered.loaded.as_ref().ok();
    json!({
        "ok": true,
        "key": key,
        "state": plugin.state,
        "active": plugin.active(),
        "tier": plugin.manifest().map(|m| m.execution.as_str()),
        "version": plugin.manifest().map(|m| m.version.clone()),
        "devFolder": plugin.dev_folder(),
        "error": plugin.error(),
        "worker": worker,
        "running": plugin_workers::running(key, cx),
        "lastFailure": last_failure,
        "revision": loaded.map(|l| l.content_hash.clone()),
        "fingerprint": plugin.fingerprint(),
    })
}

fn not_found(reply: &Sender<Value>, target: &str) {
    let _ = reply.send(failure(
        "not_found",
        format!("no plugin \"{target}\" (a key, or a development folder)"),
    ));
}

/// A plugin key, or the key of the development folder at `target`.
fn resolve(target: &str, cx: &App) -> Option<String> {
    let plugins = cx.try_global::<crate::plugins::Plugins>()?;
    if let Some(plugin) = plugins.list.iter().find(|p| p.key() == target) {
        return Some(plugin.key().to_owned());
    }
    let folder = Path::new(target).canonicalize().ok()?;
    by_folder(&folder, cx).map(|p| p.key().to_owned())
}

fn by_folder<'a>(folder: &Path, cx: &'a App) -> Option<&'a monocode_core::plugins::Plugin> {
    cx.try_global::<crate::plugins::Plugins>()?
        .list
        .iter()
        .find(|p| {
            p.dev_folder()
                .is_some_and(|f| f.canonicalize().ok().as_deref() == Some(folder))
        })
}

/// `logs --follow`: the last `lines`, then each new line, across restarts,
/// until the client leaves.
fn follow(key: String, lines: usize, reply: Sender<Value>, cx: &mut App) {
    cx.spawn(async move |cx| {
        let mut seen: Option<(u64, u64)> = None;
        loop {
            let news = cx.update(|cx| {
                let (start, worker) = plugin_workers::latest(&key, cx)?;
                let from = match seen {
                    Some((s, count)) if s == start => count,
                    // First look: the last `lines`; a new start: all of it.
                    None => worker.log_since(0).1.saturating_sub(lines as u64),
                    Some(_) => 0,
                };
                let (new, total) = worker.log_since(from);
                seen = Some((start, total));
                Some(new)
            });
            for line in news.unwrap_or_default() {
                if reply.send(json!({ "key": key, "log": line })).is_err() {
                    return;
                }
            }
            cx.background_executor().timer(POLL).await;
            // A heartbeat-free stream still learns that its client left on
            // the next line; an idle one checks with an empty send.
            if reply.send(Value::Null).is_err() {
                return;
            }
        }
    })
    .detach();
}

/// What a watch last reported about its folder.
#[derive(Default)]
struct Seen {
    key: Option<String>,
    revision: Option<String>,
    error: Option<String>,
    approval: Option<String>,
    state: Option<(&'static str, Option<String>)>,
    log: Option<(u64, u64)>,
}

/// `dev watch`: loads the folder (once), then reports what happens to it
/// as NDJSON events until the client leaves.
fn watch(folder: PathBuf, reply: Sender<Value>, cx: &mut App) {
    if by_folder(&folder, cx).is_none() {
        crate::plugins::add_dev_folder(folder.clone(), cx);
    }
    cx.spawn(async move |cx| {
        let mut seen = Seen::default();
        loop {
            let events = cx.update(|cx| look(&folder, &mut seen, cx));
            for event in events {
                if reply.send(event).is_err() {
                    return;
                }
            }
            cx.background_executor().timer(POLL).await;
            if reply.send(Value::Null).is_err() {
                return;
            }
        }
    })
    .detach();
}

fn look(folder: &Path, seen: &mut Seen, cx: &App) -> Vec<Value> {
    let mut events = Vec::new();
    let Some(plugin) = by_folder(folder, cx) else {
        if let Some(key) = seen.key.take() {
            events.push(json!({ "event": "unloaded", "key": key }));
            *seen = Seen::default();
        }
        return events;
    };
    let key = plugin.key().to_owned();
    match &plugin.discovered.loaded {
        Err(error) => {
            if seen.error.as_deref() != Some(&error.message) {
                seen.error = Some(error.message.clone());
                events.push(json!({
                    "event": "invalid",
                    "key": key,
                    "errors": [{ "path": folder, "message": error.message }],
                }));
            }
        }
        Ok(loaded) => {
            seen.error = None;
            if seen.key.is_none() {
                let manifest = &loaded.manifest;
                let contributions: Vec<&str> = Point::ALL
                    .iter()
                    .filter(|p| manifest.contributes.count(**p) > 0)
                    .map(|p| p.policy().key)
                    .collect();
                events.push(json!({
                    "event": "loaded",
                    "key": key,
                    "tier": manifest.execution.as_str(),
                    "contributions": contributions,
                }));
                seen.revision = Some(loaded.content_hash.clone());
            } else if seen.revision.as_deref() != Some(&loaded.content_hash) {
                seen.revision = Some(loaded.content_hash.clone());
                events.push(json!({
                    "event": "reloaded",
                    "key": key,
                    "revision": loaded.content_hash,
                }));
            }
            if plugin.state == State::Pending
                && seen.approval.as_deref() != Some(&loaded.fingerprint)
            {
                seen.approval = Some(loaded.fingerprint.clone());
                events.push(json!({
                    "event": "approval",
                    "key": key,
                    "fingerprint": loaded.fingerprint,
                    "command": format!(
                        "monocode-gpui plugin enable {key} --approve {}",
                        loaded.fingerprint
                    ),
                }));
            }
        }
    }
    seen.key = Some(key.clone());
    let state = plugin_workers::state(&key, cx);
    if seen.state.as_ref() != Some(&state) {
        let (name, reason) = state.clone();
        events.push(json!({ "event": "status", "key": key, "state": name, "reason": reason }));
        seen.state = Some(state);
    }
    if let Some((start, worker)) = plugin_workers::latest(&key, cx) {
        let from = match seen.log {
            Some((s, count)) if s == start => count,
            _ => 0,
        };
        let (lines, total) = worker.log_since(from);
        seen.log = Some((start, total));
        for line in lines {
            let (level, message) = match line.split_once(": ") {
                Some((level, message)) if matches!(level, "debug" | "info" | "warn" | "error") => {
                    (level.to_owned(), message.to_owned())
                }
                _ => ("info".to_owned(), line.clone()),
            };
            events.push(json!({
                "event": "log",
                "key": key,
                "level": level,
                "source": "worker",
                "message": message,
            }));
        }
    }
    events
}
