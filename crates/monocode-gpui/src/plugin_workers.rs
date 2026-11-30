//! Running plugin workers in the app (docs/native/plugins/architecture.md):
//! starts active `script` and `native` plugins' workers when something
//! needs them (a command, or at once for plugins with status items),
//! restarts a crashed resident one a few times, stops removed ones, and does
//! what workers ask on screen (notices, the clipboard, status items in the
//! footer).
//!
//! The workers themselves are `monocode_core::plugin_worker`; their calls
//! are gated in `monocode_core::plugin_host`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::Duration;

use gpui::{App, ClipboardItem, Global, SharedString};
use monocode_core::plugin_host::{self, Granted, HostApi};
use monocode_core::plugin_worker::{self, Spec, Worker};
use serde_json::{Value, json};

use crate::code_shell::chips::{self, ChipState, FooterChip, Tone};

/// Restarts of a resident worker after crashes, and the waits before them.
const BACKOFF: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(5),
];

/// What workers ask of the screen, carried to the main thread.
enum Ask {
    Notify {
        key: String,
        title: String,
        body: String,
    },
    Clipboard(String),
    Status {
        key: String,
        id: String,
        update: Value,
    },
    Exited(String),
}

/// The app side of worker calls: hands everything to the main thread.
struct AppSide {
    asks: async_channel::Sender<Ask>,
}

/// The active project, as `workspace.readContext` answers it; set by the
/// shell when it changes.
static CONTEXT: LazyLock<RwLock<Value>> = LazyLock::new(|| RwLock::new(json!({})));

pub(crate) fn set_context(project: &str) {
    if let Ok(mut context) = CONTEXT.write()
        && context["project"].as_str() != Some(project)
    {
        *context = json!({ "project": project });
    }
}

impl plugin_host::App for AppSide {
    fn notify(&self, key: &str, title: &str, body: &str) {
        let _ = self.asks.try_send(Ask::Notify {
            key: key.into(),
            title: title.into(),
            body: body.into(),
        });
    }
    fn clipboard(&self, _key: &str, text: &str) {
        let _ = self.asks.try_send(Ask::Clipboard(text.into()));
    }
    fn context(&self) -> Value {
        CONTEXT.read().map(|c| c.clone()).unwrap_or_default()
    }
    fn status_item(&self, key: &str, id: &str, update: Value) {
        let _ = self.asks.try_send(Ask::Status {
            key: key.into(),
            id: id.into(),
            update,
        });
    }
    fn event(&self, _key: &str, _event: &str, _payload: Value) {}
    fn exited(&self, key: &str) {
        let _ = self.asks.try_send(Ask::Exited(key.into()));
    }
}

/// A status item as its plugin last set it.
#[derive(Clone, Debug, PartialEq)]
struct Status {
    text: String,
    tooltip: String,
    tone: Tone,
    hidden: bool,
    command: Option<String>,
}

pub(crate) struct Workers {
    host: Arc<HostApi>,
    running: HashMap<String, Worker>,
    starting: HashSet<String>,
    /// Being stopped on purpose: their exit is not a crash.
    stopping: HashSet<String>,
    crashes: HashMap<String, usize>,
    /// Why a plugin's worker is not running, for its card.
    pub failures: HashMap<String, String>,
    statuses: HashMap<(String, String), Status>,
    specs: HashMap<String, Spec>,
}
impl Global for Workers {}

/// Starts the service: workers' asks reach the main thread from here on.
pub(crate) fn init(data_dir: std::path::PathBuf, cx: &mut App) {
    let (asks, receive) = async_channel::unbounded();
    let host = Arc::new(HostApi::new(data_dir, Arc::new(AppSide { asks })));
    cx.set_global(Workers {
        host,
        running: HashMap::new(),
        starting: HashSet::new(),
        stopping: HashSet::new(),
        crashes: HashMap::new(),
        failures: HashMap::new(),
        statuses: HashMap::new(),
        specs: HashMap::new(),
    });
    cx.spawn(async move |cx| {
        while let Ok(ask) = receive.recv().await {
            cx.update(|cx| handle(ask, cx));
        }
    })
    .detach();
    cx.on_app_quit(|cx| {
        stop_all(cx);
        async {}
    })
    .detach();
}

fn handle(ask: Ask, cx: &mut App) {
    match ask {
        Ask::Notify { key, title, body } => {
            let name = plugin_name(&key, cx);
            let text = if body.is_empty() {
                title
            } else {
                format!("{title} — {body}")
            };
            show_info(name, text, cx);
        }
        Ask::Clipboard(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
        Ask::Status { key, id, update } => {
            let Some(workers) = cx.try_global::<Workers>() else {
                return;
            };
            let mut status = workers
                .statuses
                .get(&(key.clone(), id.clone()))
                .cloned()
                .unwrap_or_else(|| declared_status(&key, &id, cx));
            if let Some(text) = update["text"].as_str() {
                status.text = text.chars().take(64).collect();
            }
            if let Some(tooltip) = update["tooltip"].as_str() {
                status.tooltip = tooltip.chars().take(200).collect();
            }
            if let Some(hidden) = update["hidden"].as_bool() {
                status.hidden = hidden;
            }
            if let Some(tone) = update["tone"].as_str() {
                status.tone = tone_of(tone);
            }
            cx.global_mut::<Workers>()
                .statuses
                .insert((key.clone(), id.clone()), status);
            register_chip(&key, &id, cx);
        }
        Ask::Exited(key) => exited(key, cx),
    }
}

fn tone_of(name: &str) -> Tone {
    match name {
        "busy" | "accent" => Tone::Busy,
        "success" | "good" => Tone::Good,
        "warning" => Tone::Warning,
        "danger" | "error" => Tone::Error,
        _ => Tone::Quiet,
    }
}

fn plugin_name(key: &str, cx: &App) -> String {
    cx.try_global::<crate::plugins::Plugins>()
        .and_then(|p| p.list.iter().find(|x| x.key() == key))
        .and_then(|p| p.manifest().map(|m| m.name.clone()))
        .unwrap_or_else(|| key.to_owned())
}

/// The status item as its manifest declares it.
fn declared_status(key: &str, id: &str, cx: &App) -> Status {
    let entry = cx
        .try_global::<crate::plugins::Plugins>()
        .and_then(|p| p.list.iter().find(|x| x.key() == key))
        .and_then(|p| p.manifest())
        .and_then(|m| {
            m.contributes
                .status_items
                .iter()
                .find(|s| s.id == id)
                .cloned()
        });
    Status {
        text: entry.as_ref().map(|e| e.text.clone()).unwrap_or_default(),
        tooltip: entry
            .as_ref()
            .and_then(|e| e.tooltip.clone())
            .unwrap_or_default(),
        tone: Tone::Quiet,
        hidden: false,
        command: entry.and_then(|e| e.command),
    }
}

/// A quiet notice from a plugin, headed by its name.
fn show_info(heading: String, message: String, cx: &mut App) {
    if let Some(window) = cx.windows().first().copied() {
        let _ = window.update(cx, |_, window, cx| {
            crate::code_shell::context::plugin_notice(heading, message, window, cx)
        });
    }
}

/// Why something a plugin was asked for did not happen, as an error.
fn show_notice(text: String, cx: &mut App) {
    if let Some(window) = cx.windows().first().copied() {
        let _ = window.update(cx, |_, window, cx| {
            crate::code_shell::context::notice(text, window, cx)
        });
    }
}

/// Chip ids are `&'static str`: each plugin status item's id is made
/// static once and reused.
fn chip_id(key: &str, id: &str) -> &'static str {
    static IDS: LazyLock<Mutex<HashMap<String, &'static str>>> = LazyLock::new(Default::default);
    let name = format!("plugin:{key}/{id}");
    let mut ids = IDS.lock().unwrap_or_else(|e| e.into_inner());
    ids.entry(name.clone())
        .or_insert_with(|| Box::leak(name.into_boxed_str()))
}

fn register_chip(key: &str, id: &str, cx: &mut App) {
    let chip_id = chip_id(key, id);
    // An item with a command is a button: a click runs it.
    let direct = cx
        .try_global::<Workers>()
        .and_then(|w| w.statuses.get(&(key.to_owned(), id.to_owned())))
        .is_some_and(|s| s.command.is_some());
    let (key_s, id_s) = (key.to_owned(), id.to_owned());
    let state = Rc::new(move |cx: &App| {
        let status = cx
            .try_global::<Workers>()?
            .statuses
            .get(&(key_s.clone(), id_s.clone()))?;
        (!status.hidden && !status.text.is_empty()).then(|| ChipState {
            icon: "package",
            text: SharedString::from(status.text.clone()),
            tone: status.tone,
            tooltip: SharedString::from(status.tooltip.clone()),
        })
    });
    let (key_p, id_p) = (key.to_owned(), id.to_owned());
    chips::register(
        FooterChip {
            id: chip_id,
            label: "Plugin status",
            state,
            items: Rc::new(|_| Vec::new()),
            // A click runs the item's command, if it has one.
            pick: Rc::new(move |_, _, cx| {
                let command = cx
                    .try_global::<Workers>()
                    .and_then(|w| w.statuses.get(&(key_p.clone(), id_p.clone())))
                    .and_then(|s| s.command.clone());
                if let Some(command) = command {
                    invoke(key_p.clone(), command, cx);
                }
            }),
            direct,
        },
        cx,
    );
}

use std::rc::Rc;

/// Brings workers in line with the active plugins: stops removed ones,
/// grants what is approved, and starts resident ones (status items).
pub(crate) fn reconcile(specs: Vec<Spec>, cx: &mut App) {
    if !cx.has_global::<Workers>() {
        return;
    }
    let workers = cx.global_mut::<Workers>();
    let wanted: HashSet<String> = specs.iter().map(|s| s.key.clone()).collect();
    let gone: Vec<String> = workers
        .running
        .keys()
        .filter(|key| !wanted.contains(*key))
        .cloned()
        .collect();
    for key in &gone {
        workers.host.revoke(key);
        workers.stopping.insert(key.clone());
        if let Some(worker) = workers.running.remove(key) {
            std::thread::spawn(move || worker.stop());
        }
    }
    let removed_chips: Vec<(String, String)> = workers
        .statuses
        .keys()
        .filter(|(key, _)| !wanted.contains(key))
        .cloned()
        .collect();
    for status in &removed_chips {
        workers.statuses.remove(status);
    }
    let mut resident = Vec::new();
    for spec in specs {
        let manifest = &spec.manifest;
        workers.host.grant(
            &spec.key,
            Granted {
                tier: manifest.execution,
                capabilities: manifest.capabilities.clone(),
                status_items: manifest
                    .contributes
                    .status_items
                    .iter()
                    .map(|s| s.id.clone())
                    .collect(),
                settings: spec.settings.clone(),
            },
        );
        // A changed plugin (new version, edited dev folder) restarts.
        let changed = workers
            .specs
            .get(&spec.key)
            .is_some_and(|old| old.root != spec.root || old.manifest != spec.manifest);
        if changed && let Some(worker) = workers.running.remove(&spec.key) {
            workers.stopping.insert(spec.key.clone());
            std::thread::spawn(move || worker.stop());
        }
        if !manifest.contributes.status_items.is_empty() {
            resident.push(spec.key.clone());
        }
        workers.specs.insert(spec.key.clone(), spec);
    }
    workers.specs.retain(|key, _| wanted.contains(key));
    for (key, id) in removed_chips {
        chips::unregister(chip_id(&key, &id), cx);
    }
    for key in resident {
        // Declared items show at once, with their manifest text.
        let ids: Vec<String> = cx
            .try_global::<Workers>()
            .and_then(|w| w.specs.get(&key))
            .map(|s| {
                s.manifest
                    .contributes
                    .status_items
                    .iter()
                    .map(|i| i.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        for id in ids {
            let status = declared_status(&key, &id, cx);
            cx.global_mut::<Workers>()
                .statuses
                .entry((key.clone(), id.clone()))
                .or_insert(status);
            register_chip(&key, &id, cx);
        }
        ensure(key, cx, |_, _| {});
    }
}

/// Starts `key`'s worker if it is not running, then calls `then` with it
/// (or with why it could not start).
pub(crate) fn ensure(
    key: String,
    cx: &mut App,
    then: impl FnOnce(Result<Worker, String>, &mut App) + 'static,
) {
    if !cx.has_global::<Workers>() {
        return then(Err("Plugins are not running.".into()), cx);
    }
    let workers = cx.global_mut::<Workers>();
    if let Some(worker) = workers.running.get(&key).filter(|w| w.alive()) {
        let worker = worker.clone();
        return then(Ok(worker), cx);
    }
    let Some(spec) = workers.specs.get(&key).cloned() else {
        return then(Err("The plugin is not turned on.".into()), cx);
    };
    workers.starting.insert(key.clone());
    let host = workers.host.clone();
    let env: HashMap<String, String> = std::env::vars().collect();
    let start = cx
        .background_executor()
        .spawn(async move { Worker::start(&spec, &env, host) });
    cx.spawn(async move |cx| {
        let result = start.await;
        cx.update(|cx| {
            let workers = cx.global_mut::<Workers>();
            workers.starting.remove(&key);
            match &result {
                Ok(worker) => {
                    workers.failures.remove(&key);
                    workers.running.insert(key.clone(), worker.clone());
                }
                Err(error) => {
                    log::warn!("plugins: {key} did not start: {error}");
                    workers.failures.insert(key.clone(), error.clone());
                }
            }
            then(result, cx);
            cx.refresh_windows();
        });
    })
    .detach();
}

/// A worker ended. A resident one that crashed restarts after a wait, at
/// most [`BACKOFF`]`.len()` times; others start again when next needed.
fn exited(key: String, cx: &mut App) {
    if !cx.has_global::<Workers>() {
        return;
    }
    let workers = cx.global_mut::<Workers>();
    workers.running.remove(&key);
    if workers.stopping.remove(&key) {
        return;
    }
    let resident = workers
        .specs
        .get(&key)
        .is_some_and(|s| !s.manifest.contributes.status_items.is_empty());
    let crashes = workers.crashes.entry(key.clone()).or_default();
    *crashes += 1;
    let attempt = *crashes;
    if !resident {
        return;
    }
    let Some(wait) = BACKOFF.get(attempt - 1).copied() else {
        workers.failures.insert(
            key.clone(),
            "It kept stopping; turn it off and on to try again.".into(),
        );
        cx.refresh_windows();
        return;
    };
    cx.spawn(async move |cx| {
        cx.background_executor().timer(wait).await;
        cx.update(|cx| ensure(key, cx, |_, _| {}));
    })
    .detach();
}

/// Runs a plugin command, starting its worker if needed; its answer's
/// `message` shows as a notice.
pub(crate) fn invoke(key: String, command: String, cx: &mut App) {
    let key_for_message = key.clone();
    let context = CONTEXT.read().map(|c| c.clone()).unwrap_or_default();
    ensure(key.clone(), cx, move |worker, cx| {
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => return show_notice(error, cx),
        };
        let run = cx.background_executor().spawn(async move {
            worker.request(
                "command.invoke",
                json!({ "command": command, "context": context }),
                plugin_worker::REQUEST_TIMEOUT,
            )
        });
        cx.spawn(async move |cx| {
            let result = run.await;
            cx.update(|cx| match result {
                Ok(answer) => {
                    if let Some(message) = answer["message"].as_str().filter(|m| !m.is_empty()) {
                        let name = plugin_name(&key_for_message, cx);
                        show_info(name, message.to_owned(), cx);
                    }
                }
                Err(error) => show_notice(error.message, cx),
            });
        })
        .detach();
    });
}

/// A plugin's worker log, for its card.
pub(crate) fn log(key: &str, cx: &App) -> Vec<String> {
    cx.try_global::<Workers>()
        .and_then(|w| w.running.get(key))
        .map(Worker::log)
        .unwrap_or_default()
}

/// Whether `key`'s worker runs now.
pub(crate) fn running(key: &str, cx: &App) -> bool {
    cx.try_global::<Workers>()
        .is_some_and(|w| w.running.get(key).is_some_and(Worker::alive))
}

/// Stops every worker and waits for them (each answers `shutdown` or is
/// killed within about 2 s): their own process groups would outlive the
/// app otherwise.
fn stop_all(cx: &mut App) {
    if !cx.has_global::<Workers>() {
        return;
    }
    let workers = cx.global_mut::<Workers>();
    let stops: Vec<_> = workers
        .running
        .drain()
        .map(|(key, worker)| {
            workers.stopping.insert(key);
            std::thread::spawn(move || worker.stop())
        })
        .collect();
    for stop in stops {
        let _ = stop.join();
    }
}
