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
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::time::{Duration, Instant};

use gpui::{App, ClipboardItem, Global, SharedString};
use monocode_core::plugin_host::{self, Granted, HostApi};
use monocode_core::plugin_worker::{self, Spec, Worker};
use monocode_core::plugins::socode_plugins::host_api::may_receive;
use monocode_core::plugins::socode_plugins::protocol::{ErrorCode, WireError};
use serde_json::{Value, json};

use crate::code_editor::{DocumentEvent, DocumentInfo, HubEvent};
use crate::code_shell::chips::{self, ChipItem, ChipState, FooterChip, Tone};

/// Restarts of a resident worker after crashes, and the waits before them.
const BACKOFF: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(2),
    Duration::from_secs(5),
];
/// How long a UI-side host call may take (a run's output, an agent launch).
const UI_CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// A worker nothing needs (no status item) stops after this long without a
/// command or an event. `Instant` does not count time the Mac slept.
const IDLE_AFTER: Duration = Duration::from_secs(5 * 60);
/// How often idle workers are looked for.
const IDLE_CHECK: Duration = Duration::from_secs(30);
/// Event deliveries one worker may have waiting; later ones are dropped.
const MAX_DELIVERIES: usize = 64;
/// How long a worker may take over one event.
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// An event does not start a worker that failed to start this recently;
/// a command (the user's own click) still tries.
const RETRY_AFTER_FAILURE: Duration = Duration::from_secs(30);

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
    /// A host method the UI side serves (`plugin_api`).
    Call(crate::plugin_api::Request),
    /// An event a worker sent (views, streams).
    Event {
        key: String,
        event: String,
        payload: Value,
    },
}

/// The app side of worker calls: hands everything to the main thread.
struct AppSide {
    asks: async_channel::Sender<Ask>,
}

/// The active project, as `workspace.readContext` answers it; set by the
/// shell when it changes.
static CONTEXT: LazyLock<RwLock<Value>> = LazyLock::new(|| RwLock::new(json!({})));

/// Records the active project; a change is `workspace.changed` for the
/// plugins that subscribe to it.
pub(crate) fn set_context(project: &str, cx: &mut App) {
    let changed = match CONTEXT.write() {
        Ok(mut context) if context["project"].as_str() != Some(project) => {
            *context = json!({ "project": project });
            Some(context.clone())
        }
        _ => None,
    };
    if let Some(context) = changed {
        cx.defer(move |cx| emit("workspace.changed", context, cx));
    }
}

/// The focused project's path, if one is open.
pub(crate) fn current_project() -> Option<String> {
    CONTEXT
        .read()
        .ok()
        .and_then(|c| c["project"].as_str().map(str::to_owned))
        .filter(|p| !p.is_empty())
}

/// The scheme last seen (`true`: dark); `None` before the first frame.
static DARK: LazyLock<Mutex<Option<bool>>> = LazyLock::new(Default::default);

/// Records the app's scheme; a change is `theme.changed`.
pub(crate) fn set_scheme(dark: bool, cx: &mut App) {
    let previous = DARK.lock().map(|mut d| d.replace(dark)).unwrap_or_default();
    if previous.is_some_and(|was| was != dark) {
        let scheme = if dark { "dark" } else { "light" };
        cx.defer(move |cx| emit("theme.changed", json!({ "scheme": scheme }), cx));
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
    /// Views, streams and sources (`ui.render`, `stream.data`, …) go to
    /// `plugin_views` on the main thread.
    fn event(&self, key: &str, event: &str, payload: Value) {
        let _ = self.asks.try_send(Ask::Event {
            key: key.into(),
            event: event.into(),
            payload,
        });
    }
    /// Hands the call to the main thread and waits for its answer (this runs
    /// on a worker's host-call thread, never the main one).
    fn call(
        &self,
        key: &str,
        method: &str,
        params: Value,
        granted: &Granted,
    ) -> Result<Value, WireError> {
        let (reply, answer) = std::sync::mpsc::channel();
        let request = crate::plugin_api::Request::new(
            key.to_owned(),
            method.to_owned(),
            params,
            granted.clone(),
            reply,
        );
        if self.asks.try_send(Ask::Call(request)).is_err() {
            return Err(WireError::new(
                ErrorCode::Unavailable,
                "SOCode is quitting.",
            ));
        }
        match answer.recv_timeout(UI_CALL_TIMEOUT) {
            Ok(result) => result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Err(WireError::new(
                ErrorCode::Timeout,
                format!("SOCode did not finish {method} in time."),
            )),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(WireError::new(
                ErrorCode::Unavailable,
                format!("SOCode dropped {method}."),
            )),
        }
    }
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

/// What runs once a starting worker is up (or failed to start).
type Waiter = Box<dyn FnOnce(Result<Worker, String>, &mut App)>;

pub(crate) struct Workers {
    host: Arc<HostApi>,
    running: HashMap<String, Worker>,
    /// Workers being started, with what waits for each.
    starting: HashMap<String, Vec<Waiter>>,
    /// Being stopped on purpose: their exit is not a crash.
    stopping: HashSet<String>,
    crashes: HashMap<String, usize>,
    /// Why a plugin's worker is not running, for its card.
    pub failures: HashMap<String, String>,
    statuses: HashMap<(String, String), Status>,
    specs: HashMap<String, Spec>,
    /// The settings each plugin was last granted (`Granted::settings`), to
    /// tell its worker which ones changed.
    granted_settings: HashMap<String, Value>,
    /// When each worker last served a command or an event.
    last_used: HashMap<String, Instant>,
    /// Event deliveries waiting on each worker.
    deliveries: HashMap<String, Arc<AtomicUsize>>,
    /// When each worker last failed to start.
    failed_at: HashMap<String, Instant>,
    /// Each plugin's latest worker, kept after it stops so its log can
    /// still be read, with the start it came from.
    last: HashMap<String, (u64, Worker)>,
    starts: u64,
}
impl Global for Workers {}

/// Starts the service: workers' asks reach the main thread from here on.
pub(crate) fn init(data_dir: std::path::PathBuf, cx: &mut App) {
    let (asks, receive) = async_channel::unbounded();
    let host = Arc::new(HostApi::new(data_dir, Arc::new(AppSide { asks })));
    cx.set_global(Workers {
        host,
        running: HashMap::new(),
        starting: HashMap::new(),
        stopping: HashSet::new(),
        crashes: HashMap::new(),
        failures: HashMap::new(),
        statuses: HashMap::new(),
        specs: HashMap::new(),
        granted_settings: HashMap::new(),
        last_used: HashMap::new(),
        deliveries: HashMap::new(),
        failed_at: HashMap::new(),
        last: HashMap::new(),
        starts: 0,
    });
    cx.spawn(async move |cx| {
        while let Ok(ask) = receive.recv().await {
            cx.update(|cx| handle(ask, cx));
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(IDLE_CHECK).await;
            cx.update(stop_idle);
        }
    })
    .detach();
    crate::plugin_api::init_run_events(cx);
    // Editor events come from the editors' hub.
    let hub = crate::code_editor::hub(cx);
    cx.subscribe(&hub, |_, event: &DocumentEvent, cx| {
        let (name, doc) = match event {
            DocumentEvent::Opened { doc, .. } => ("editor.opened", doc),
            DocumentEvent::Saved { doc, .. } => ("editor.saved", doc),
            DocumentEvent::Closed { doc } => ("editor.closed", doc),
            DocumentEvent::Changed { .. } => return,
        };
        emit(name, document(doc), cx);
    })
    .detach();
    cx.subscribe(&hub, |hub, event: &HubEvent, cx| {
        if let HubEvent::Diagnostics { path, .. } = event {
            let counts = hub.read(cx).diagnostic_counts(path);
            let count = counts.errors + counts.warnings + counts.infos + counts.hints;
            emit(
                "code.diagnosticsChanged",
                json!({ "path": path, "count": count }),
                cx,
            );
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
            register_chip(cx);
        }
        Ask::Exited(key) => {
            crate::plugin_views::worker_stopped(&key, cx);
            exited(key, cx)
        }
        Ask::Event {
            key,
            event,
            payload,
        } => {
            if !crate::plugin_views::on_event(&key, &event, payload, cx) {
                log::debug!("plugins: {key} sent an unknown event {event}");
            }
        }
        Ask::Call(request) => crate::plugin_api::call(request, cx),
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

pub(crate) fn plugin_name(key: &str, cx: &App) -> String {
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

/// The footer's one chip for every plugin status item: "Plugins", coloured
/// by the most urgent item, opening a list of the items with their
/// plugin's name; choosing one runs its command.
const PLUGINS_CHIP: &str = "plugins";

/// Separates a plugin key from a status item id in a list row's id.
const ROW_SEPARATOR: char = '\u{1f}';

/// The status items to show, by plugin name, then item.
fn shown_statuses(cx: &App) -> Vec<(String, String, Status)> {
    let Some(workers) = cx.try_global::<Workers>() else {
        return Vec::new();
    };
    let mut shown: Vec<(String, String, Status)> = workers
        .statuses
        .iter()
        .filter(|(_, s)| !s.hidden && !s.text.is_empty())
        .map(|((key, id), s)| (key.clone(), id.clone(), s.clone()))
        .collect();
    shown.sort_by_cached_key(|(key, id, _)| (plugin_name(key, cx).to_lowercase(), id.clone()));
    shown
}

fn urgency(tone: Tone) -> u8 {
    match tone {
        Tone::Quiet => 0,
        Tone::Good => 1,
        Tone::Busy => 2,
        Tone::Warning => 3,
        Tone::Error => 4,
    }
}

/// Registers the chip (again): its state and rows are read live, so this
/// only makes the footer draw it.
fn register_chip(cx: &mut App) {
    let state = Rc::new(|cx: &App| {
        let shown = shown_statuses(cx);
        if shown.is_empty() {
            return None;
        }
        let tone = shown
            .iter()
            .map(|(_, _, s)| s.tone)
            .max_by_key(|tone| urgency(*tone))
            .unwrap_or_default();
        let tooltip = shown
            .iter()
            .map(|(key, _, s)| format!("{}: {}", plugin_name(key, cx), s.text))
            .collect::<Vec<_>>()
            .join("\n");
        Some(ChipState {
            icon: "package",
            text: SharedString::from(if shown.len() == 1 {
                "Plugins".to_owned()
            } else {
                format!("Plugins {}", shown.len())
            }),
            tone,
            tooltip: SharedString::from(tooltip),
        })
    });
    let items = Rc::new(|cx: &App| {
        shown_statuses(cx)
            .into_iter()
            .map(|(key, id, status)| ChipItem {
                id: SharedString::from(format!("{key}{ROW_SEPARATOR}{id}")),
                title: SharedString::from(status.text.clone()),
                detail: Some(SharedString::from(plugin_name(&key, cx))),
                icon: Some("package"),
                tone: status.tone,
                actions: Vec::new(),
            })
            .collect()
    });
    chips::register(
        FooterChip {
            id: PLUGINS_CHIP,
            label: "Plugins",
            state,
            items,
            // A row runs its item's command, if it has one.
            pick: Rc::new(|row, _, cx| {
                let Some((key, id)) = row.split_once(ROW_SEPARATOR) else {
                    return;
                };
                let command = cx
                    .try_global::<Workers>()
                    .and_then(|w| w.statuses.get(&(key.to_owned(), id.to_owned())))
                    .and_then(|s| s.command.clone());
                if let Some(command) = command {
                    invoke(key.to_owned(), command, cx);
                }
            }),
            direct: false,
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
    // Read before the workers are borrowed: they come from `Plugins`.
    let settings: HashMap<String, Value> = specs
        .iter()
        .map(|s| (s.key.clone(), crate::plugins::granted_settings(&s.key, cx)))
        .collect();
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
        let granted = settings.get(&spec.key).cloned().unwrap_or(Value::Null);
        workers
            .host
            .grant(&spec.key, granted_of(&spec, granted.clone()));
        // A changed plugin (new version, edited dev folder) restarts. Its
        // settings are left out on purpose: a running worker hears of a
        // settings change instead (`data.changed`).
        let changed = workers.specs.get(&spec.key).is_some_and(|old| {
            old.root != spec.root || old.manifest != spec.manifest || old.revision != spec.revision
        });
        let before = workers
            .granted_settings
            .insert(spec.key.clone(), granted.clone())
            .unwrap_or(Value::Null);
        if changed && let Some(worker) = workers.running.remove(&spec.key) {
            workers.stopping.insert(spec.key.clone());
            std::thread::spawn(move || worker.stop());
        } else if let Some(worker) = workers.running.get(&spec.key).filter(|w| w.alive()) {
            // Settings changed elsewhere (the `plugin` command line).
            announce_settings(worker, &before, &granted);
        }
        if is_resident(&spec) {
            resident.push(spec.key.clone());
        }
        workers.specs.insert(spec.key.clone(), spec);
    }
    workers.specs.retain(|key, _| wanted.contains(key));
    workers
        .granted_settings
        .retain(|key, _| wanted.contains(key));
    if !removed_chips.is_empty() {
        register_chip(cx);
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
            register_chip(cx);
        }
        ensure(key, cx, |_, _| {});
    }
}

/// What `spec`'s plugin may do, from its approved manifest, with `settings`
/// as `crate::plugins::granted_settings` builds them.
fn granted_of(spec: &Spec, settings: Value) -> Granted {
    let manifest = &spec.manifest;
    Granted {
        tier: manifest.execution,
        capabilities: manifest.capabilities.clone(),
        status_items: manifest
            .contributes
            .status_items
            .iter()
            .map(|s| s.id.clone())
            .collect(),
        settings,
    }
}

/// Tells a running worker which settings changed, if any did.
fn announce_settings(worker: &Worker, before: &Value, after: &Value) {
    let keys = monocode_core::plugins::changed_settings(before, after);
    if !keys.is_empty() {
        worker.notify("data.changed", json!({ "area": "settings", "keys": keys }));
    }
}

/// The user changed one of `key`'s settings: the host answers with the new
/// values from now on, a worker started later gets them in `init`, and a
/// running worker hears `data.changed` (it is not restarted).
pub(crate) fn settings_changed(key: &str, cx: &mut App) {
    if !cx.has_global::<Workers>() {
        return;
    }
    let granted = crate::plugins::granted_settings(key, cx);
    let current = crate::plugins::current_settings(key, cx);
    let workers = cx.global_mut::<Workers>();
    let Some(spec) = workers.specs.get_mut(key) else {
        return;
    };
    spec.settings = Value::Object(current);
    let grant = granted_of(spec, granted.clone());
    workers.host.grant(key, grant);
    let before = workers
        .granted_settings
        .insert(key.to_owned(), granted.clone())
        .unwrap_or(Value::Null);
    if let Some(worker) = workers.running.get(key).filter(|w| w.alive()) {
        announce_settings(worker, &before, &granted);
    }
}

/// The user kept or removed one of `key`'s `secret` settings: a running
/// worker hears `data.changed` for the secret `settings.<setting>`.
pub(crate) fn secret_setting_changed(key: &str, setting: &str, cx: &mut App) {
    let Some(worker) = cx
        .try_global::<Workers>()
        .and_then(|w| w.running.get(key))
        .filter(|w| w.alive())
    else {
        return;
    };
    worker.notify(
        "data.changed",
        json!({
            "area": "secrets",
            "keys": [monocode_core::plugins::secret_setting_name(setting)],
        }),
    );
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
    // One start at a time: later callers wait for it.
    if let Some(waiting) = workers.starting.get_mut(&key) {
        waiting.push(Box::new(then));
        return;
    }
    let Some(spec) = workers.specs.get(&key).cloned() else {
        return then(Err("The plugin is not turned on.".into()), cx);
    };
    workers.starting.insert(key.clone(), Vec::new());
    let host = workers.host.clone();
    let env: HashMap<String, String> = std::env::vars().collect();
    let start = cx
        .background_executor()
        .spawn(async move { Worker::start(&spec, &env, host) });
    cx.spawn(async move |cx| {
        let result = start.await;
        cx.update(|cx| {
            let workers = cx.global_mut::<Workers>();
            let waiting = workers.starting.remove(&key).unwrap_or_default();
            let started = result.is_ok();
            match &result {
                Ok(worker) => {
                    workers.failures.remove(&key);
                    workers.failed_at.remove(&key);
                    workers.running.insert(key.clone(), worker.clone());
                    workers.last_used.insert(key.clone(), Instant::now());
                    workers.starts += 1;
                    let start = workers.starts;
                    workers.last.insert(key.clone(), (start, worker.clone()));
                }
                Err(error) => {
                    log::warn!("plugins: {key} did not start: {error}");
                    workers.failures.insert(key.clone(), error.clone());
                    workers.failed_at.insert(key.clone(), Instant::now());
                }
            }
            // Its open views are opened in it again (after a crash or an
            // idle stop).
            if started {
                crate::plugin_views::worker_started(&key, cx);
            }
            // A subscriber hears where the user is first thing.
            if started {
                let context = CONTEXT.read().map(|c| c.clone()).unwrap_or_default();
                send_event(&key, "workspace.changed", context, cx);
            }
            for waiter in waiting {
                waiter(result.clone(), cx);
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
    let resident = workers.specs.get(&key).is_some_and(is_resident);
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
    touch(&key, cx);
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

/// Whether a plugin's worker runs for as long as the plugin is on: one with
/// status items (hooks and open modes later).
fn is_resident(spec: &Spec) -> bool {
    !spec.manifest.contributes.status_items.is_empty()
        || crate::plugin_views::surfaces::keeps_running(&spec.key)
}

fn touch(key: &str, cx: &mut App) {
    if cx.has_global::<Workers>() {
        cx.global_mut::<Workers>()
            .last_used
            .insert(key.to_owned(), Instant::now());
    }
}

/// An editor document as events carry it.
fn document(doc: &DocumentInfo) -> Value {
    json!({ "path": doc.path, "language": doc.language })
}

/// Delivers `event` to every active plugin that subscribes to it and may
/// receive it, starting stopped workers.
pub(crate) fn emit(event: &'static str, payload: Value, cx: &mut App) {
    let Some(workers) = cx.try_global::<Workers>() else {
        return;
    };
    let keys: Vec<String> = workers
        .specs
        .values()
        .filter(|s| s.manifest.contributes.events.iter().any(|e| e.on == event))
        .map(|s| s.key.clone())
        .collect();
    for key in keys {
        send_event(&key, event, payload.clone(), cx);
    }
}

/// One delivery to one plugin, if it subscribes and holds the event's
/// capability; at most [`MAX_DELIVERIES`] waiting at once.
pub(crate) fn send_event(key: &str, event: &'static str, payload: Value, cx: &mut App) {
    let Some(workers) = cx.try_global::<Workers>() else {
        return;
    };
    let Some(spec) = workers.specs.get(key) else {
        return;
    };
    if !spec
        .manifest
        .contributes
        .events
        .iter()
        .any(|e| e.on == event)
        || !may_receive(event, &spec.manifest.capabilities)
    {
        return;
    }
    let running = workers.running.get(key).is_some_and(Worker::alive);
    let failed_lately = workers
        .failed_at
        .get(key)
        .is_some_and(|at| at.elapsed() < RETRY_AFTER_FAILURE);
    if !running {
        if failed_lately {
            return;
        }
        // Starting a worker already tells it where the user is.
        if event == "workspace.changed" {
            touch(key, cx);
            ensure(key.to_owned(), cx, |_, _| {});
            return;
        }
    }
    touch(key, cx);
    let key = key.to_owned();
    ensure(key.clone(), cx, move |worker, cx| {
        let Ok(worker) = worker else {
            return;
        };
        let waiting = cx
            .global_mut::<Workers>()
            .deliveries
            .entry(key)
            .or_default()
            .clone();
        if waiting.load(Ordering::SeqCst) >= MAX_DELIVERIES {
            worker.note(format!(
                "socode: dropped {event}: {MAX_DELIVERIES} events are waiting"
            ));
            return;
        }
        waiting.fetch_add(1, Ordering::SeqCst);
        // Its own thread: a slow handler may hold it for minutes, which the
        // app's few background threads must not wait out.
        let delivery = waiting.clone();
        let spawned = std::thread::Builder::new()
            .name("plugin-event".into())
            .spawn(move || {
                let _ = worker.request(
                    "event.deliver",
                    json!({ "event": event, "payload": payload }),
                    DELIVERY_TIMEOUT,
                );
                delivery.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            waiting.fetch_sub(1, Ordering::SeqCst);
        }
    });
}

/// Stops workers nothing has needed for [`IDLE_AFTER`]; the next command or
/// event starts them again.
fn stop_idle(cx: &mut App) {
    if !cx.has_global::<Workers>() {
        return;
    }
    let workers = cx.global_mut::<Workers>();
    let idle: Vec<String> = workers
        .running
        .iter()
        .filter(|(key, worker)| {
            !worker.busy()
                && !workers.specs.get(*key).is_some_and(is_resident)
                && workers
                    .last_used
                    .get(*key)
                    .is_none_or(|at| at.elapsed() >= IDLE_AFTER)
        })
        .map(|(key, _)| key.clone())
        .collect();
    if idle.is_empty() {
        return;
    }
    for key in idle {
        if let Some(worker) = workers.running.remove(&key) {
            workers.stopping.insert(key);
            std::thread::spawn(move || worker.stop_because("idle"));
        }
    }
    cx.refresh_windows();
}

/// `key`'s worker, if it runs now.
pub(crate) fn running_worker(key: &str, cx: &App) -> Option<Worker> {
    cx.try_global::<Workers>()?
        .running
        .get(key)
        .filter(|w| w.alive())
        .cloned()
}

/// A plugin's latest worker (running or not) and which start it was.
pub(crate) fn latest(key: &str, cx: &App) -> Option<(u64, Worker)> {
    cx.try_global::<Workers>()?.last.get(key).cloned()
}

/// What a plugin's worker is doing, for `plugin dev watch`: `running`,
/// `starting`, `errored` (with why), or `stopped`.
pub(crate) fn state(key: &str, cx: &App) -> (&'static str, Option<String>) {
    let Some(workers) = cx.try_global::<Workers>() else {
        return ("stopped", None);
    };
    if workers.running.get(key).is_some_and(Worker::alive) {
        ("running", None)
    } else if workers.starting.contains_key(key) {
        ("starting", None)
    } else if let Some(failure) = workers.failures.get(key) {
        ("errored", Some(failure.clone()))
    } else {
        ("stopped", None)
    }
}

/// Why `key` cannot receive `event`, if it cannot.
pub(crate) fn refuses_event(key: &str, event: &str, cx: &App) -> Option<String> {
    let Some(spec) = cx.try_global::<Workers>().and_then(|w| w.specs.get(key)) else {
        return Some(format!("{key} is not on, or runs no worker"));
    };
    if !spec
        .manifest
        .contributes
        .events
        .iter()
        .any(|e| e.on == event)
    {
        return Some(format!("{key} does not subscribe to {event}"));
    }
    if !may_receive(event, &spec.manifest.capabilities) {
        return Some(format!("{key} lacks the capability {event} needs"));
    }
    None
}

/// Stops `key`'s worker (reason `restart`) and starts it again; `then`
/// hears how the start went.
pub(crate) fn restart(
    key: String,
    cx: &mut App,
    then: impl FnOnce(Result<Worker, String>, &mut App) + 'static,
) {
    if !cx.has_global::<Workers>() {
        return then(Err("Plugins are not running.".into()), cx);
    }
    let workers = cx.global_mut::<Workers>();
    workers.failures.remove(&key);
    workers.failed_at.remove(&key);
    workers.crashes.remove(&key);
    let old = workers.running.remove(&key);
    if old.is_some() {
        workers.stopping.insert(key.clone());
    }
    let stop = cx.background_executor().spawn(async move {
        if let Some(worker) = old {
            worker.stop_because("restart");
        }
    });
    cx.spawn(async move |cx| {
        stop.await;
        cx.update(|cx| ensure(key, cx, then));
    })
    .detach();
}

/// A plugin's worker log, for its card.
pub(crate) fn log(key: &str, cx: &App) -> Vec<String> {
    latest(key, cx)
        .map(|(_, worker)| worker.log())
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
