//! Plugin views (docs/native/plugins/ui.md): a `script` or `native`
//! plugin's modes and panels, drawn by GPUI from the trees its worker sends.
//!
//! - [`view::PluginView`] is one open view: its model
//!   (`socode_plugins::ui::view::ViewModel`), drawn by [`render`].
//! - This module keeps every open view, routes what workers send about views
//!   (`ui.render`, `ui.patch`, `ui.error`, `view.saveState`,
//!   `view.setFlags`, `table.patch`, `tree.patch`, `stream.*`) and opens,
//!   shows, hides and closes views for the surfaces ([`surfaces`]).
//! - [`streams`] holds the host-owned data behind `Table`, `Tree`,
//!   `LogView` and `Terminal` (per plugin `source` / stream id).

pub(crate) mod dialogs;
pub(crate) mod render;
pub(crate) mod streams;
pub(crate) mod surfaces;
pub(crate) mod view;

use std::collections::HashMap;

use gpui::{App, AppContext, Entity, Global, WeakEntity};
use serde_json::{Value, json};
use socode_plugins::ui::limits::MAX_SAVED_STATE_BYTES;
use socode_plugins::ui::view::Ack;

pub(crate) use view::PluginView;

/// Where a view is shown (`view.open`'s `area`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Area {
    Mode,
    /// The rail beside a mode (`modes[].sidebar`).
    Sidebar,
    Right,
    Dock,
    Tab,
}

impl Area {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Area::Mode => "mode",
            Area::Sidebar => "sidebar",
            Area::Right => "right",
            Area::Dock => "dock",
            Area::Tab => "tab",
        }
    }
}

/// Every open view, by view id.
#[derive(Default)]
pub(crate) struct Views {
    next: u64,
    pub(crate) open: HashMap<String, WeakEntity<PluginView>>,
    /// What each plugin's views last saved with `view.saveState`, by
    /// (plugin key, contribution id).
    pub(crate) saved: HashMap<(String, String), Value>,
}
impl Global for Views {}

/// Opens a view of `key`'s `contribution` in `area`: the entity draws a
/// skeleton until the worker's first render. The worker is started if
/// needed and sent `view.open`.
pub(crate) fn open(key: &str, contribution: &str, area: Area, cx: &mut App) -> Entity<PluginView> {
    let views = cx.default_global::<Views>();
    views.next += 1;
    let id = format!("v{}", views.next);
    let state = views
        .saved
        .get(&(key.to_owned(), contribution.to_owned()))
        .cloned();
    let entity = cx.new(|_| PluginView::new(key, &id, contribution, area));
    cx.default_global::<Views>()
        .open
        .insert(id.clone(), entity.downgrade());
    send_open(&entity, state, cx);
    entity
}

/// Sends `view.open` for `view` (on open, and again after its worker
/// restarted).
fn send_open(view: &Entity<PluginView>, state: Option<Value>, cx: &mut App) {
    let (key, id, contribution, area, visible) = {
        let v = view.read(cx);
        (
            v.key.clone(),
            v.id.clone(),
            v.contribution.clone(),
            v.area,
            v.visible,
        )
    };
    let weak = view.downgrade();
    let key_for_start = key.clone();
    let params = json!({
        "contribution": contribution,
        "view": id,
        "area": area.as_str(),
        "state": state,
        "visible": visible,
    });
    crate::plugin_workers::ensure(key, cx, move |worker, cx| {
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |v, cx| v.fail(error, cx));
                }
                return;
            }
        };
        // Once per start of the worker: opening a view starts it, and its
        // start opens its views again.
        let start = crate::plugin_workers::latest(&key_for_start, cx).map(|(s, _)| s);
        let Some(view) = weak.upgrade() else {
            return;
        };
        let first = view.update(cx, |v, _| {
            let first = v.started != start;
            v.started = start;
            first
        });
        if !first {
            return;
        }
        let answer = cx.background_executor().spawn(async move {
            worker.request("view.open", params, std::time::Duration::from_secs(10))
        });
        cx.spawn(async move |cx| {
            if let Err(error) = answer.await {
                cx.update(|cx| {
                    if let Some(view) = weak.upgrade() {
                        view.update(cx, |v, cx| v.fail(error.message, cx));
                    }
                });
            }
        })
        .detach();
    });
}

/// Shows or hides a view (`view.visibility`).
pub(crate) fn set_visible(view: &Entity<PluginView>, visible: bool, cx: &mut App) {
    let changed = view.update(cx, |v, cx| {
        let changed = v.visible != visible;
        v.visible = visible;
        cx.notify();
        changed
    });
    if changed {
        let (key, id) = {
            let v = view.read(cx);
            (v.key.clone(), v.id.clone())
        };
        notify_worker(
            &key,
            "view.visibility",
            json!({ "view": id, "visible": visible }),
            cx,
        );
    }
}

/// Closes a view (`view.close`); its callbacks are dropped.
pub(crate) fn close(view: &Entity<PluginView>, cx: &mut App) {
    let (key, id) = {
        let v = view.read(cx);
        (v.key.clone(), v.id.clone())
    };
    cx.default_global::<Views>().open.remove(&id);
    notify_worker(&key, "view.close", json!({ "view": id }), cx);
}

/// An event to `key`'s worker, if it runs.
pub(crate) fn notify_worker(key: &str, event: &str, payload: Value, cx: &App) {
    if let Some(worker) = crate::plugin_workers::running_worker(key, cx) {
        worker.notify(event, payload);
    }
}

/// The open view `id`, if it belongs to `key`.
fn view_of(key: &str, id: &str, cx: &App) -> Option<Entity<PluginView>> {
    let view = cx.try_global::<Views>()?.open.get(id)?.upgrade()?;
    (view.read(cx).key == key).then_some(view)
}

/// Every open view of `key`.
pub(crate) fn views_of(key: &str, cx: &App) -> Vec<Entity<PluginView>> {
    cx.try_global::<Views>()
        .map(|views| {
            views
                .open
                .values()
                .filter_map(WeakEntity::upgrade)
                .filter(|v| v.read(cx).key == key)
                .collect()
        })
        .unwrap_or_default()
}

/// `key`'s worker started (again): its open views are opened in it again.
pub(crate) fn worker_started(key: &str, cx: &mut App) {
    for view in views_of(key, cx) {
        let state = {
            let v = view.read(cx);
            cx.try_global::<Views>()
                .and_then(|views| views.saved.get(&(v.key.clone(), v.contribution.clone())))
                .cloned()
        };
        send_open(&view, state, cx);
    }
}

/// `key`'s worker stopped: its views say so until it runs again.
pub(crate) fn worker_stopped(key: &str, cx: &mut App) {
    for view in views_of(key, cx) {
        view.update(cx, |v, cx| v.stopped(cx));
    }
    streams::worker_stopped(key, cx);
}

/// What a worker sent about views. Returns whether the event was one.
pub(crate) fn on_event(key: &str, event: &str, payload: Value, cx: &mut App) -> bool {
    let view_id = payload["view"].as_str().unwrap_or_default().to_owned();
    match event {
        "ui.render" | "ui.patch" => {
            let Some(view) = view_of(key, &view_id, cx) else {
                return true;
            };
            let rev = payload["rev"].as_u64().unwrap_or_default();
            let ack = view.update(cx, |v, cx| {
                let ack = if event == "ui.render" {
                    v.model.render(rev, &payload["tree"])
                } else {
                    let base = payload["base"].as_u64().unwrap_or_default();
                    v.model.patch(rev, base, &payload["ops"])
                };
                match &ack {
                    Ack::Accepted { .. } => v.applied(cx),
                    // Nothing on screen yet: say why rather than keep the
                    // skeleton forever.
                    Ack::Refused { reason, .. } if v.root.is_none() => v.fail(
                        format!("The plugin's view could not be drawn: {reason}"),
                        cx,
                    ),
                    _ => {}
                }
                ack
            });
            answer(key, &view_id, ack, cx);
        }
        "ui.error" => {
            if let Some(view) = view_of(key, &view_id, cx) {
                let message = payload["message"]
                    .as_str()
                    .unwrap_or("The view failed to draw.");
                view.update(cx, |v, cx| v.fail(message.to_owned(), cx));
            }
        }
        "view.saveState" => {
            let Some(view) = view_of(key, &view_id, cx) else {
                return true;
            };
            let size = serde_json::to_vec(&payload["state"]).map_or(usize::MAX, |b| b.len());
            if size <= MAX_SAVED_STATE_BYTES {
                let contribution = view.read(cx).contribution.clone();
                cx.default_global::<Views>()
                    .saved
                    .insert((key.to_owned(), contribution), payload["state"].clone());
            } else {
                note(key, "socode: view.saveState over 64 KiB dropped", cx);
            }
        }
        "view.setFlags" => {
            if let Some(view) = view_of(key, &view_id, cx) {
                let disabled: Vec<String> = payload["disabled"]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|i| i.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                view.update(cx, |v, cx| {
                    v.disabled = disabled;
                    cx.notify();
                });
            }
        }
        "table.patch" | "tree.patch" | "stream.data" | "stream.end" | "stream.cancel" => {
            streams::on_event(key, event, &payload, cx);
        }
        _ => return false,
    }
    true
}

/// `ui.ack` (or `ui.resync`) for a revision, and its warnings to the log.
fn answer(key: &str, view: &str, ack: Ack, cx: &App) {
    match ack {
        Ack::Accepted { rev, warnings } => {
            for warning in warnings {
                note(key, &format!("socode: {view}: {warning}"), cx);
            }
            notify_worker(
                key,
                "ui.ack",
                json!({ "view": view, "rev": rev, "accepted": true }),
                cx,
            );
        }
        Ack::Refused { rev, reason } => {
            note(
                key,
                &format!("socode: {view} rev {rev} refused: {reason}"),
                cx,
            );
            notify_worker(
                key,
                "ui.ack",
                json!({ "view": view, "rev": rev, "accepted": false, "reason": reason }),
                cx,
            );
        }
        Ack::Resync => notify_worker(key, "ui.resync", json!({ "view": view }), cx),
    }
}

/// A line of the app's own in `key`'s worker log.
pub(crate) fn note(key: &str, line: &str, cx: &App) {
    if let Some((_, worker)) = crate::plugin_workers::latest(key, cx) {
        worker.note(line.to_owned());
    }
}
