//! `monocode-gpui plugin check` and the `plugin_check` MCP tool
//! (docs/native/plugins/ui.md §12, authoring.md §5): runs a plugin folder
//! headless against the real host API and reports, as text and JSON, what
//! each of its views would draw.
//!
//! The plugin runs with the capabilities its manifest asks for, against a
//! temporary data folder. Host methods the app's UI side serves (terminals,
//! runs, agents, dialogs, …) are answered `unavailable` and listed as calls
//! the plugin would make; notifications, the clipboard and status items are
//! recorded instead of shown. Each declared mode and panel is opened with
//! `view.open`, given 2 s for its first render, then replayed through its
//! scenarios, and its tree is summarized once renders settle.
//!
//! Scenarios live in `<root>/<view>.check.json` or
//! `<root>/checks/<view>.json`:
//!
//! ```json
//! { "scenarios": [{
//!     "name": "one pod",
//!     "state": { "tab": "pods" },
//!     "answers": { "agents.sessions": { "sessions": [] } },
//!     "settleMs": 200,
//!     "events": [
//!       { "cb": "root/toolbar/add:onPress", "args": [] },
//!       { "cbId": "c4f2", "args": ["x"], "edit": true }
//!     ]
//! }]}
//! ```
//!
//! `state` is sent in `view.open`; `answers` answer UI-side host methods by
//! name (the capability gate still applies); `cb` names a callback by node
//! path and prop in the tree on screen when the event is sent, `cbId` by its
//! `$cb` id; `edit: true` sends a new edit id for the node (§6).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use socode_plugins::contributions::PanelArea;
use socode_plugins::protocol::{ErrorCode, WireError};
use socode_plugins::ui::data::{LogRing, TableSource, TreeSource};
use socode_plugins::ui::limits::{DEFAULT_LOG_LINES, MAX_LOG_LINES, MAX_SAVED_STATE_BYTES};
use socode_plugins::ui::tree::{self, Node};
use socode_plugins::ui::view::{Ack, ViewModel};
use socode_plugins::Manifest;

use crate::plugin_host::{App, Granted, HostApi};
use crate::plugin_worker::{Host, Spec, Worker};

/// How long a view has for its first render after `view.open`.
pub const FIRST_RENDER: Duration = Duration::from_secs(2);
/// Renders have settled after this long without one.
pub const QUIET: Duration = Duration::from_millis(200);
/// The longest a view is waited on to settle.
pub const MAX_SETTLE: Duration = Duration::from_secs(5);
/// How long a `ui.event` may take to be answered.
const EVENT_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(10);
/// Outline lines per view.
const MAX_OUTLINE: usize = 400;
/// Calls and effects kept.
const MAX_RECORDS: usize = 300;
/// Quoted text is cut to this many characters.
const QUOTE_CHARS: usize = 60;

/// A failure with a stable code, as the plugin CLI reports it.
pub type Failure = (&'static str, String);

/// What to check.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Only this mode or panel.
    pub view: Option<String>,
    /// Only this scenario (and not the plain open).
    pub scenario: Option<String>,
}

/// A declared view: a mode or a panel.
#[derive(Debug, Clone)]
struct Target {
    id: String,
    area: &'static str,
}

/// One event of a scenario.
#[derive(Debug, Clone)]
enum Callback {
    /// A node path and a prop: `root/toolbar/add:onPress`.
    Path(String, String),
    /// A `$cb` id.
    Id(String),
}

#[derive(Debug, Clone)]
struct ScenarioEvent {
    callback: Callback,
    args: Value,
    edit: bool,
}

#[derive(Debug, Clone)]
struct Scenario {
    name: String,
    state: Option<Value>,
    answers: Map<String, Value>,
    settle: Duration,
    events: Vec<ScenarioEvent>,
}

/// A stream opened with `stream.open`.
#[derive(Debug)]
struct Stream {
    kind: String,
    seq: u64,
    bytes: usize,
    ended: Option<String>,
}

/// Host-owned data: table and tree sources, log rings and streams.
#[derive(Default)]
struct Data {
    tables: HashMap<String, TableSource>,
    trees: HashMap<String, TreeSource>,
    logs: HashMap<String, LogRing>,
    streams: HashMap<String, Stream>,
    next_stream: u64,
}

/// One opened view.
struct ViewRun {
    contribution: String,
    area: &'static str,
    scenario: Option<String>,
    model: ViewModel,
    warnings: Vec<String>,
    refusals: Vec<String>,
    errors: Vec<String>,
    problems: Vec<String>,
    saved_state: Option<Value>,
    disabled: Vec<String>,
}

struct State {
    views: HashMap<String, ViewRun>,
    data: Data,
    calls: Vec<Value>,
    effects: Vec<Value>,
    problems: Vec<String>,
    /// Answers for UI-side methods from the running scenario.
    answers: Map<String, Value>,
    last_activity: Instant,
    exited: bool,
}

struct Shared {
    state: Mutex<State>,
    worker: Mutex<Option<Worker>>,
}

impl Shared {
    fn new() -> Self {
        Shared {
            state: Mutex::new(State {
                views: HashMap::new(),
                data: Data::default(),
                calls: Vec::new(),
                effects: Vec::new(),
                problems: Vec::new(),
                answers: Map::new(),
                last_activity: Instant::now(),
                exited: false,
            }),
            worker: Mutex::new(None),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn worker(&self) -> Option<Worker> {
        self.worker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn effect(&self, effect: Value) {
        let mut state = self.state();
        if state.effects.len() < MAX_RECORDS {
            state.effects.push(effect);
        }
    }
}

fn push_unique(list: &mut Vec<String>, line: String) {
    if !list.contains(&line) {
        list.push(line);
    }
}

/// The app side of the headless host: records what would show, serves
/// `stream.open`, and answers every other UI-side method `unavailable`.
struct Recorder {
    shared: Arc<Shared>,
}

impl App for Recorder {
    fn notify(&self, _key: &str, title: &str, body: &str) {
        self.shared
            .effect(json!({ "kind": "notification", "title": title, "body": body }));
    }

    fn clipboard(&self, _key: &str, text: &str) {
        self.shared
            .effect(json!({ "kind": "clipboard", "text": cut(text, 200), "bytes": text.len() }));
    }

    fn context(&self) -> Value {
        json!({ "project": Value::Null, "file": Value::Null })
    }

    fn status_item(&self, _key: &str, id: &str, update: Value) {
        self.shared
            .effect(json!({ "kind": "statusItem", "id": id, "update": update }));
    }

    fn event(&self, _key: &str, event: &str, payload: Value) {
        self.shared
            .effect(json!({ "kind": "event", "event": event, "payload": payload }));
    }

    fn call(
        &self,
        _key: &str,
        method: &str,
        params: Value,
        _granted: &Granted,
    ) -> Result<Value, WireError> {
        if method == "stream.open" {
            return self.open_stream(&params);
        }
        if let Some(answer) = self.shared.state().answers.get(method).cloned() {
            return Ok(answer);
        }
        if method == "ui.confirm" {
            self.shared
                .effect(json!({ "kind": "confirm", "params": params, "answer": false }));
            return Ok(json!({ "confirmed": false }));
        }
        Err(WireError::new(
            ErrorCode::Unavailable,
            format!(
                "plugin check runs without a window: the plugin would call {method} here (answer it with a scenario's \"answers\")"
            ),
        ))
    }

    fn exited(&self, _key: &str) {}
}

impl Recorder {
    /// `stream.open { kind, title?, capacity? }` → `{ stream }`.
    fn open_stream(&self, params: &Value) -> Result<Value, WireError> {
        let kind = params
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("log")
            .to_owned();
        if !matches!(kind.as_str(), "log" | "lines" | "table" | "bytes") {
            return Err(WireError::new(
                ErrorCode::InvalidParams,
                "\"kind\" is \"log\", \"table\" or \"bytes\"",
            ));
        }
        let capacity = params
            .get("capacity")
            .and_then(Value::as_u64)
            .map_or(DEFAULT_LOG_LINES, |c| (c as usize).min(MAX_LOG_LINES));
        let mut state = self.shared.state();
        let data = &mut state.data;
        data.next_stream += 1;
        let id = format!("s{}", data.next_stream);
        match kind.as_str() {
            "table" => {
                data.tables.insert(id.clone(), TableSource::default());
            }
            "bytes" => {}
            _ => {
                data.logs.insert(id.clone(), LogRing::new(capacity));
            }
        }
        data.streams.insert(
            id.clone(),
            Stream {
                kind,
                seq: 0,
                bytes: 0,
                ended: None,
            },
        );
        Ok(json!({ "stream": id }))
    }
}

/// The worker's host: every call goes through [`HostApi`] (and is
/// recorded); view events build the models here.
struct CheckHost {
    api: HostApi,
    shared: Arc<Shared>,
}

impl Host for CheckHost {
    fn call(&self, key: &str, method: &str, params: Value) -> Result<Value, WireError> {
        let answer = self.api.call(key, method, params);
        let record = match &answer {
            Ok(_) => json!({ "method": method, "outcome": "ok" }),
            Err(error) => {
                let outcome = match error.code {
                    ErrorCode::CapabilityDenied
                    | ErrorCode::NotPermitted
                    | ErrorCode::ConsentRequired
                    | ErrorCode::UnknownMethod => "refused",
                    ErrorCode::Unavailable => "unavailable",
                    _ => "failed",
                };
                json!({
                    "method": method,
                    "outcome": outcome,
                    "code": error.code,
                    "message": error.message,
                })
            }
        };
        let mut state = self.shared.state();
        if state.calls.len() < MAX_RECORDS {
            state.calls.push(record);
        }
        answer
    }

    fn event(&self, key: &str, event: &str, payload: Value) {
        let reply = {
            let mut state = self.shared.state();
            state.last_activity = Instant::now();
            on_event(&mut state, event, &payload)
        };
        match reply {
            Some((name, payload)) => {
                if let Some(worker) = self.shared.worker() {
                    worker.notify(name, payload);
                }
            }
            None if !is_view_event(event) => self.api.event(key, event, payload),
            None => {}
        }
    }

    fn exited(&self, _key: &str) {
        self.shared.state().exited = true;
    }
}

fn is_view_event(event: &str) -> bool {
    matches!(
        event,
        "ui.render"
            | "ui.patch"
            | "ui.error"
            | "view.saveState"
            | "view.setFlags"
            | "table.patch"
            | "tree.patch"
            | "stream.data"
            | "stream.end"
            | "stream.cancel"
    )
}

/// Applies a view event; the ack to send back, if any.
fn on_event(state: &mut State, event: &str, payload: &Value) -> Option<(&'static str, Value)> {
    let view = payload["view"].as_str().unwrap_or_default().to_owned();
    match event {
        "ui.render" | "ui.patch" => {
            let run = state.views.get_mut(&view)?;
            let rev = payload["rev"].as_u64().unwrap_or_default();
            let ack = if event == "ui.render" {
                run.model.render(rev, &payload["tree"])
            } else {
                let base = payload["base"].as_u64().unwrap_or_default();
                run.model.patch(rev, base, &payload["ops"])
            };
            Some(match ack {
                Ack::Accepted { rev, warnings } => {
                    for warning in warnings {
                        push_unique(&mut run.warnings, warning);
                    }
                    (
                        "ui.ack",
                        json!({ "view": view, "rev": rev, "accepted": true }),
                    )
                }
                Ack::Refused { rev, reason } => {
                    run.refusals.push(format!("rev {rev}: {reason}"));
                    (
                        "ui.ack",
                        json!({ "view": view, "rev": rev, "accepted": false, "reason": reason }),
                    )
                }
                Ack::Resync => {
                    push_unique(
                        &mut run.warnings,
                        format!(
                            "a patch to rev {rev} was based on another revision than the one on screen; asked for a full render (ui.resync)"
                        ),
                    );
                    ("ui.resync", json!({ "view": view }))
                }
            })
        }
        "ui.error" => {
            if let Some(run) = state.views.get_mut(&view) {
                let message = payload["message"]
                    .as_str()
                    .unwrap_or("the view failed to draw");
                let line = match payload["stack"].as_str() {
                    Some(stack) if !stack.is_empty() => format!("ui.error: {message}\n{stack}"),
                    _ => format!("ui.error: {message}"),
                };
                run.errors.push(line);
            }
            None
        }
        "view.saveState" => {
            if let Some(run) = state.views.get_mut(&view) {
                let size = serde_json::to_vec(&payload["state"]).map_or(usize::MAX, |b| b.len());
                if size <= MAX_SAVED_STATE_BYTES {
                    run.saved_state = Some(payload["state"].clone());
                } else {
                    push_unique(
                        &mut run.warnings,
                        "view.saveState over 64 KiB dropped".to_owned(),
                    );
                }
            }
            None
        }
        "view.setFlags" => {
            if let Some(run) = state.views.get_mut(&view) {
                run.disabled = payload["disabled"]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|i| i.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
            }
            None
        }
        "table.patch" | "tree.patch" => {
            let source = payload["source"].as_str().unwrap_or_default().to_owned();
            if source.is_empty() {
                push_unique(&mut state.problems, format!("{event} without a \"source\""));
                return None;
            }
            let applied = if event == "table.patch" {
                state
                    .data
                    .tables
                    .entry(source.clone())
                    .or_default()
                    .apply(&payload["ops"])
            } else {
                state
                    .data
                    .trees
                    .entry(source.clone())
                    .or_default()
                    .apply(&payload["ops"])
            };
            if let Err(error) = applied {
                state
                    .problems
                    .push(format!("{event} for {source} refused: {error}"));
            }
            None
        }
        "stream.data" | "stream.end" | "stream.cancel" => {
            stream_event(state, event, payload);
            None
        }
        _ => None,
    }
}

fn stream_event(state: &mut State, event: &str, payload: &Value) {
    let id = payload["stream"]
        .as_str()
        .or_else(|| payload["id"].as_str())
        .unwrap_or_default()
        .to_owned();
    let data = &mut state.data;
    let Some(stream) = data.streams.get_mut(&id) else {
        push_unique(
            &mut state.problems,
            format!("{event} for stream \"{id}\", which stream.open did not give"),
        );
        return;
    };
    match event {
        "stream.data" => {
            if stream.ended.is_some() {
                push_unique(
                    &mut state.problems,
                    format!("stream.data for stream {id} after it ended"),
                );
                return;
            }
            if let Some(seq) = payload["seq"].as_u64() {
                if seq != stream.seq + 1 {
                    state.problems.push(format!(
                        "stream {id}: seq {seq} after {}; the app closes the stream with an error",
                        stream.seq
                    ));
                }
                stream.seq = seq;
            }
            stream.bytes += serde_json::to_vec(payload).map_or(0, |b| b.len());
            let applied = match stream.kind.as_str() {
                "table" => data
                    .tables
                    .entry(id.clone())
                    .or_default()
                    .apply(&payload["ops"]),
                "bytes" => Ok(()),
                _ => match data.logs.get_mut(&id) {
                    Some(ring) => ring.push(&payload["lines"]),
                    None => Ok(()),
                },
            };
            if let Err(error) = applied {
                state
                    .problems
                    .push(format!("stream.data for {id} refused: {error}"));
            }
        }
        "stream.end" => {
            let reason = payload["reason"].as_str().unwrap_or("done").to_owned();
            if reason == "error" {
                let message = payload["message"].as_str().unwrap_or("no message");
                state
                    .problems
                    .push(format!("stream {id} ended with an error: {message}"));
            }
            stream.ended = Some(reason);
        }
        _ => stream.ended = Some("cancelled".to_owned()),
    }
}

/// Runs the plugin in `folder` headless and reports what its views draw.
pub fn check(folder: &Path, options: &Options) -> Result<Value, Failure> {
    let manifest = socode_plugins::install::inspect(folder, &crate::plugins::host_version())
        .map_err(|e| (e.code, e.message))?;
    if !manifest.execution.has_worker() {
        return Err((
            "not_runnable",
            format!(
                "{} is a {} plugin: plugin check runs script and native plugins",
                manifest.name,
                manifest.execution.as_str()
            ),
        ));
    }
    let root = folder.canonicalize().unwrap_or_else(|_| folder.to_owned());
    let mut targets = declared_views(&manifest);
    if let Some(view) = &options.view {
        targets.retain(|t| t.id == *view);
        if targets.is_empty() {
            return Err((
                "not_found",
                format!("{} declares no mode or panel \"{view}\"", manifest.name),
            ));
        }
    }

    let mut plans: Vec<(Target, Option<Scenario>)> = Vec::new();
    let mut scenario_errors = Vec::new();
    for target in &targets {
        if options.scenario.is_none() {
            plans.push((target.clone(), None));
        }
        match load_scenarios(&root, &target.id) {
            Ok(scenarios) => plans.extend(
                scenarios
                    .into_iter()
                    .filter(|s| options.scenario.as_ref().is_none_or(|n| *n == s.name))
                    .map(|s| (target.clone(), Some(s))),
            ),
            Err(error) => scenario_errors.push(error),
        }
    }
    if let Some(name) = &options.scenario {
        if plans.is_empty() {
            return Err(match scenario_errors.is_empty() {
                true => ("not_found", format!("no view has a scenario \"{name}\"")),
                false => ("scenario_invalid", scenario_errors.join("; ")),
            });
        }
    }

    let temp = tempfile::tempdir().map_err(|e| ("io", e.to_string()))?;
    let key = format!("local.{}", manifest.id);
    let shared = Arc::new(Shared::new());
    shared.state().problems.extend(scenario_errors);
    let api = HostApi::new(
        temp.path().to_owned(),
        Arc::new(Recorder {
            shared: shared.clone(),
        }),
    );
    let no_values = crate::plugins::SettingValues::default();
    api.grant(
        &key,
        Granted {
            tier: manifest.execution,
            capabilities: manifest.capabilities.clone(),
            status_items: manifest
                .contributes
                .status_items
                .iter()
                .map(|s| s.id.clone())
                .collect(),
            settings: crate::plugins::granted_settings(&manifest.contributes.settings, &no_values),
        },
    );
    let spec = Spec {
        key: key.clone(),
        root: root.clone(),
        data_dir: crate::plugin_worker::data_dir(temp.path(), &key),
        settings: Value::Object(crate::plugins::resolve_settings(
            &manifest.contributes.settings,
            &no_values,
            None,
        )),
        manifest: manifest.clone(),
        development: true,
        dark: true,
        revision: String::new(),
    };
    let host = Arc::new(CheckHost {
        api,
        shared: shared.clone(),
    });
    let env: HashMap<String, String> = std::env::vars().collect();
    let worker = Worker::start(&spec, &env, host).map_err(|e| ("worker_failed", e))?;
    *shared.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(worker.clone());

    let mut views = Vec::new();
    let mut summary = vec![format!(
        "plugin {} {} ({}), {}",
        manifest.name,
        manifest.version,
        manifest.execution.as_str(),
        key
    )];
    if targets.is_empty() {
        summary.push("no modes or panels to open".to_owned());
    }
    for (index, (target, scenario)) in plans.iter().enumerate() {
        let id = format!("v{}", index + 1);
        if !worker.handlers.views.is_empty() && !worker.handlers.views.contains(&target.id) {
            push_unique(
                &mut shared.state().problems,
                format!(
                    "the plugin registered no handler for view \"{}\"",
                    target.id
                ),
            );
        }
        run_view(&worker, &shared, &id, target, scenario.as_ref());
        let (value, lines) = report(&shared, &id);
        views.push(value);
        summary.extend(lines);
        if shared.state().exited {
            break;
        }
    }

    let crashed = shared.state().exited;
    let log = worker.log();
    worker.stop();
    *shared.worker.lock().unwrap_or_else(|e| e.into_inner()) = None;

    let state = shared.state();
    let mut problems = state.problems.clone();
    if crashed {
        problems.push("the plugin's worker exited during the check".to_owned());
    }
    let refused: Vec<String> = state
        .calls
        .iter()
        .filter(|c| c["outcome"] == "refused")
        .map(|c| {
            format!(
                "{} ({}: {})",
                c["method"].as_str().unwrap_or_default(),
                c["code"].as_str().unwrap_or_default(),
                c["message"].as_str().unwrap_or_default()
            )
        })
        .collect();
    let unavailable: Vec<&str> = state
        .calls
        .iter()
        .filter(|c| c["outcome"] == "unavailable")
        .filter_map(|c| c["method"].as_str())
        .collect();
    let mut refused_unique = Vec::new();
    for line in refused {
        push_unique(&mut refused_unique, line);
    }
    let mut would_call: Vec<String> = Vec::new();
    for method in unavailable {
        push_unique(&mut would_call, method.to_owned());
    }
    if !refused_unique.is_empty() {
        summary.push("host calls refused by the capabilities:".to_owned());
        summary.extend(refused_unique.iter().map(|l| format!("  {l}")));
    }
    if !would_call.is_empty() {
        summary.push(format!(
            "would call (no window here): {}",
            would_call.join(", ")
        ));
    }
    for effect in &state.effects {
        match effect["kind"].as_str() {
            Some("notification") => summary.push(format!(
                "notification {}",
                quote(effect["title"].as_str().unwrap_or_default())
            )),
            Some("statusItem") => summary.push(format!(
                "status item {}: {}",
                effect["id"].as_str().unwrap_or_default(),
                quote(effect["update"]["text"].as_str().unwrap_or_default())
            )),
            _ => {}
        }
    }
    if !problems.is_empty() {
        summary.push("problems:".to_owned());
        summary.extend(problems.iter().map(|p| format!("  {p}")));
    }
    let noteworthy: Vec<&String> = log
        .iter()
        .filter(|l| {
            let lower = l.to_lowercase();
            lower.starts_with("error")
                || lower.starts_with("warn")
                || lower.starts_with("socode:")
                || lower.contains("exception")
                || lower.contains("traceback")
        })
        .collect();
    if !noteworthy.is_empty() {
        summary.push("log:".to_owned());
        summary.extend(noteworthy.iter().map(|l| format!("  {l}")));
    }

    let ok = problems.is_empty()
        && views.len() == plans.len()
        && views.iter().all(|v| v["ok"] == json!(true));
    Ok(json!({
        "ok": ok,
        "key": key,
        "name": manifest.name,
        "version": manifest.version,
        "execution": manifest.execution.as_str(),
        "views": views,
        "calls": state.calls,
        "effects": state.effects,
        "problems": problems,
        "log": log,
        "summary": summary.join("\n"),
    }))
}

/// The modes and panels the manifest declares.
fn declared_views(manifest: &Manifest) -> Vec<Target> {
    let contributes = &manifest.contributes;
    contributes
        .modes
        .iter()
        .flat_map(|m| {
            // A mode with its own rail draws it as a second view.
            let rail = m.sidebar.then(|| Target {
                id: m.id.clone(),
                area: "sidebar",
            });
            std::iter::once(Target {
                id: m.id.clone(),
                area: "mode",
            })
            .chain(rail)
        })
        .chain(contributes.panels.iter().map(|p| Target {
            id: p.id.clone(),
            area: match p.area {
                PanelArea::Right => "right",
                PanelArea::Dock => "dock",
                PanelArea::Tab => "tab",
            },
        }))
        .collect()
}

/// The scenarios of view `id`: `<root>/<id>.check.json`, else
/// `<root>/checks/<id>.json`; none when neither exists.
fn load_scenarios(root: &Path, id: &str) -> Result<Vec<Scenario>, String> {
    let candidates: [PathBuf; 2] = [
        root.join(format!("{id}.check.json")),
        root.join("checks").join(format!("{id}.json")),
    ];
    let Some(path) = candidates.iter().find(|p| p.is_file()) else {
        return Ok(Vec::new());
    };
    let shown = path
        .strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string();
    let text = std::fs::read_to_string(path).map_err(|e| format!("{shown}: {e}"))?;
    let value: Value = serde_json::from_str(&text).map_err(|e| format!("{shown}: {e}"))?;
    parse_scenarios(&value).map_err(|e| format!("{shown}: {e}"))
}

fn parse_scenarios(value: &Value) -> Result<Vec<Scenario>, String> {
    let list = match value {
        Value::Array(list) => list,
        _ => value
            .get("scenarios")
            .and_then(Value::as_array)
            .ok_or("expected { \"scenarios\": [...] }")?,
    };
    let mut scenarios = Vec::new();
    for (index, item) in list.iter().enumerate() {
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .filter(|n| !n.is_empty())
            .ok_or_else(|| format!("scenario {index} has no \"name\""))?
            .to_owned();
        if scenarios.iter().any(|s: &Scenario| s.name == name) {
            return Err(format!("two scenarios are named \"{name}\""));
        }
        let answers = match item.get("answers") {
            None | Some(Value::Null) => Map::new(),
            Some(Value::Object(answers)) => answers.clone(),
            Some(_) => return Err(format!("{name}: \"answers\" must be an object")),
        };
        let settle = match item.get("settleMs") {
            None | Some(Value::Null) => QUIET,
            Some(ms) => Duration::from_millis(
                ms.as_u64()
                    .ok_or_else(|| format!("{name}: \"settleMs\" must be a number"))?
                    .min(MAX_SETTLE.as_millis() as u64),
            ),
        };
        let mut events = Vec::new();
        let raw_events = match item.get("events") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(list)) => list.clone(),
            Some(_) => return Err(format!("{name}: \"events\" must be a list")),
        };
        for (n, event) in raw_events.iter().enumerate() {
            let callback = if let Some(id) = event.get("cbId").and_then(Value::as_str) {
                Callback::Id(id.to_owned())
            } else if let Some(at) = event.get("cb").and_then(Value::as_str) {
                let (path, prop) = at.rsplit_once(':').ok_or_else(|| {
                    format!("{name}: event {n}: \"cb\" is a node path and a prop, like root/toolbar/add:onPress")
                })?;
                Callback::Path(path.to_owned(), prop.to_owned())
            } else {
                return Err(format!("{name}: event {n} has no \"cb\" or \"cbId\""));
            };
            events.push(ScenarioEvent {
                callback,
                args: match event.get("args") {
                    None | Some(Value::Null) => json!([]),
                    Some(args) => args.clone(),
                },
                edit: event.get("edit").and_then(Value::as_bool).unwrap_or(false),
            });
        }
        scenarios.push(Scenario {
            name,
            state: item.get("state").filter(|s| !s.is_null()).cloned(),
            answers,
            settle,
            events,
        });
    }
    Ok(scenarios)
}

/// Waits until renders stop for `quiet` (at most [`MAX_SETTLE`]) or the
/// worker exits.
fn settle(shared: &Shared, quiet: Duration) {
    let started = Instant::now();
    loop {
        {
            let state = shared.state();
            if state.exited || state.last_activity.elapsed() >= quiet {
                return;
            }
        }
        if started.elapsed() >= MAX_SETTLE {
            return;
        }
        std::thread::sleep(POLL);
    }
}

/// Opens `target` as view `id`, waits for its first render, replays the
/// scenario, and closes it.
fn run_view(
    worker: &Worker,
    shared: &Shared,
    id: &str,
    target: &Target,
    scenario: Option<&Scenario>,
) {
    {
        let mut state = shared.state();
        state.views.insert(
            id.to_owned(),
            ViewRun {
                contribution: target.id.clone(),
                area: target.area,
                scenario: scenario.map(|s| s.name.clone()),
                model: ViewModel::new(id),
                warnings: Vec::new(),
                refusals: Vec::new(),
                errors: Vec::new(),
                problems: Vec::new(),
                saved_state: None,
                disabled: Vec::new(),
            },
        );
        state.answers = scenario.map(|s| s.answers.clone()).unwrap_or_default();
        state.last_activity = Instant::now();
    }
    let opened = Instant::now();
    let params = json!({
        "contribution": target.id,
        "view": id,
        "area": target.area,
        "state": scenario.and_then(|s| s.state.clone()),
        "visible": true,
    });
    if let Err(error) = worker.request("view.open", params, FIRST_RENDER) {
        with_view(shared, id, |run| {
            run.errors.push(format!(
                "view.open: {}: {}",
                code_name(error.code),
                error.message
            ))
        });
    }
    loop {
        {
            let state = shared.state();
            let run = state.views.get(id);
            if state.exited || run.is_none_or(|r| r.model.rev > 0 || !r.errors.is_empty()) {
                break;
            }
        }
        if opened.elapsed() >= FIRST_RENDER {
            break;
        }
        std::thread::sleep(POLL);
    }
    let rendered = shared
        .state()
        .views
        .get(id)
        .is_some_and(|r| r.model.rev > 0);
    if !rendered {
        with_view(shared, id, |run| {
            run.problems
                .push("no ui.render within 2 s of view.open".to_owned())
        });
        close(worker, shared, id);
        return;
    }
    settle(shared, QUIET);

    if let Some(scenario) = scenario {
        for (n, event) in scenario.events.iter().enumerate() {
            let label = match &event.callback {
                Callback::Path(path, prop) => format!("{path}:{prop}"),
                Callback::Id(cb) => format!("cbId {cb}"),
            };
            let resolved = {
                let mut state = shared.state();
                let Some(run) = state.views.get_mut(id) else {
                    break;
                };
                let rev = run.model.rev;
                let cb = match &event.callback {
                    Callback::Id(cb) => Some(cb.clone()),
                    Callback::Path(path, prop) => run
                        .model
                        .root
                        .as_ref()
                        .and_then(|root| tree::find(root, path))
                        .and_then(|node| node.callback(prop))
                        .map(str::to_owned),
                };
                match cb {
                    None => {
                        run.problems.push(format!(
                            "scenario {}: event {n}: no callback at {label} in rev {rev}",
                            scenario.name
                        ));
                        None
                    }
                    Some(cb) => {
                        let edit = match (&event.callback, event.edit) {
                            (Callback::Path(path, _), true) => Some(run.model.next_edit(path)),
                            _ => None,
                        };
                        Some((rev, cb, edit))
                    }
                }
            };
            let Some((rev, cb, edit)) = resolved else {
                continue;
            };
            shared.state().last_activity = Instant::now();
            let params = json!({
                "view": id,
                "rev": rev,
                "cb": cb,
                "args": event.args,
                "edit": edit,
            });
            if let Err(error) = worker.request("ui.event", params, EVENT_TIMEOUT) {
                with_view(shared, id, |run| {
                    run.errors.push(format!(
                        "ui.event {label}: {}: {}",
                        code_name(error.code),
                        error.message
                    ))
                });
            }
            settle(shared, scenario.settle);
            if shared.state().exited {
                break;
            }
        }
    }
    close(worker, shared, id);
}

/// Runs `f` on view `id`'s run, if it is there.
fn with_view(shared: &Shared, id: &str, f: impl FnOnce(&mut ViewRun)) {
    if let Some(run) = shared.state().views.get_mut(id) {
        f(run);
    }
}

fn close(worker: &Worker, shared: &Shared, id: &str) {
    worker.notify("view.close", json!({ "view": id }));
    shared.state().answers = Map::new();
}

fn code_name(code: ErrorCode) -> String {
    serde_json::to_value(code)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| format!("{code:?}"))
}

/// One view's JSON report and its summary lines.
fn report(shared: &Shared, id: &str) -> (Value, Vec<String>) {
    let state = shared.state();
    let Some(run) = state.views.get(id) else {
        return (json!({ "view": id, "ok": false }), Vec::new());
    };
    let nodes = run.model.root.as_ref().map_or(0, count);
    let outline = run
        .model
        .root
        .as_ref()
        .map(|root| outline(root, &state.data))
        .unwrap_or_default();
    let ok = run.model.rev > 0
        && run.refusals.is_empty()
        && run.errors.is_empty()
        && run.problems.is_empty();
    let mut lines = vec![format!(
        "view {} ({}) rev {}, {} nodes{}",
        run.contribution,
        run.area,
        run.model.rev,
        nodes,
        run.scenario
            .as_ref()
            .map(|s| format!(", scenario {}", quote(s)))
            .unwrap_or_default()
    )];
    lines.extend(outline.iter().map(|l| format!("  {l}")));
    for (title, list) in [
        ("warnings", &run.warnings),
        ("refused", &run.refusals),
        ("errors", &run.errors),
        ("problems", &run.problems),
    ] {
        if !list.is_empty() {
            lines.push(format!("  {title}:"));
            lines.extend(list.iter().map(|l| format!("    {l}")));
        }
    }
    let value = json!({
        "view": id,
        "contribution": run.contribution,
        "area": run.area,
        "scenario": run.scenario,
        "ok": ok,
        "rev": run.model.rev,
        "nodes": nodes,
        "outline": outline,
        "warnings": run.warnings,
        "refusals": run.refusals,
        "errors": run.errors,
        "problems": run.problems,
        "savedState": run.saved_state,
        "disabledCommands": run.disabled,
    });
    (value, lines)
}

fn count(node: &Node) -> usize {
    1 + node.nodes().map(count).sum::<usize>()
}

/// The indented outline of a tree: one line per node drawn.
fn outline(root: &Node, data: &Data) -> Vec<String> {
    let mut lines = Vec::new();
    let mut left_out = 0;
    walk(root, &root.key, 0, data, &mut lines, &mut left_out);
    if left_out > 0 {
        lines.push(format!("… {left_out} more nodes"));
    }
    lines
}

fn walk(
    node: &Node,
    path: &str,
    depth: usize,
    data: &Data,
    lines: &mut Vec<String>,
    left_out: &mut usize,
) {
    if lines.len() >= MAX_OUTLINE {
        *left_out += count(node);
        return;
    }
    lines.push(format!(
        "{}{}",
        "  ".repeat(depth),
        describe(node, path, data)
    ));
    if node.bool("hidden") == Some(true) {
        return;
    }
    if node.kind == "Tabs" {
        // Only the selected tab's content is drawn.
        if let Some(tab) = selected_tab(node) {
            walk(
                tab,
                &tree::join(path, &tab.key),
                depth + 1,
                data,
                lines,
                left_out,
            );
        }
        return;
    }
    for child in node.nodes() {
        walk(
            child,
            &tree::join(path, &child.key),
            depth + 1,
            data,
            lines,
            left_out,
        );
    }
}

fn tab_id(tab: &Node) -> &str {
    tab.str("id").unwrap_or(&tab.key)
}

fn selected_tab(tabs: &Node) -> Option<&Node> {
    let mut all = tabs.nodes().filter(|n| n.kind == "Tab");
    match tabs.str("value") {
        Some(value) => tabs
            .nodes()
            .filter(|n| n.kind == "Tab")
            .find(|t| tab_id(t) == value)
            .or_else(|| all.next()),
        None => all.next(),
    }
}

fn cut(text: &str, chars: usize) -> String {
    let flat = text.replace(['\n', '\r'], " ");
    if flat.chars().count() <= chars {
        flat
    } else {
        let mut short: String = flat.chars().take(chars).collect();
        short.push('…');
        short
    }
}

fn quote(text: &str) -> String {
    format!("\"{}\"", cut(text, QUOTE_CHARS))
}

fn count_of(node: &Node, prop: &str) -> usize {
    node.props
        .get(prop)
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

/// One node as a line: its component and what it shows.
fn describe(node: &Node, path: &str, data: &Data) -> String {
    let text = node.text();
    let s = |prop: &str| node.str(prop).unwrap_or_default();
    let tone = || match node.str("tone") {
        Some(tone) if tone != "neutral" => format!(" ({tone})"),
        _ => String::new(),
    };
    let mut line = match node.kind.as_str() {
        "Heading" => format!(
            "Heading{} {}",
            node.f64("level")
                .map(|l| format!(" h{l}"))
                .unwrap_or_default(),
            quote(&text)
        ),
        "Text" | "Badge" | "Code" | "Link" => format!("{} {}{}", node.kind, quote(&text), tone()),
        "Button" => {
            let mut line = format!("Button {}{}", quote(s("label")), tone());
            if node.bool("disabled") == Some(true) {
                line.push_str(" disabled");
            }
            if node.bool("loading") == Some(true) {
                line.push_str(" loading");
            }
            line
        }
        "IconButton" => format!("IconButton {} icon {}", quote(s("label")), s("icon")),
        "Tabs" => {
            let selected = selected_tab(node).map(|t| t.key.clone());
            let titles: Vec<String> = node
                .nodes()
                .filter(|n| n.kind == "Tab")
                .map(|t| {
                    let title = t.str("title").unwrap_or(tab_id(t));
                    if selected.as_deref() == Some(t.key.as_str()) {
                        format!("{title}*")
                    } else {
                        title.to_owned()
                    }
                })
                .collect();
            format!("Tabs [{}]", titles.join(", "))
        }
        "Tab" => format!("Tab {}", quote(node.str("title").unwrap_or(tab_id(node)))),
        "Card" => {
            let mut line = format!("Card {}", quote(s("title")));
            if let Some(sub) = node.str("subtitle") {
                line.push_str(&format!(" — {}", quote(sub)));
            }
            line
        }
        "Collapsible" => format!(
            "Collapsible {} {}",
            quote(s("title")),
            if node.bool("open") == Some(true) {
                "open"
            } else {
                "closed"
            }
        ),
        "Field" => {
            let mut line = format!("Field {}", quote(s("label")));
            if let Some(error) = node.str("error") {
                line.push_str(&format!(" error {}", quote(error)));
            }
            line
        }
        "Callout" => format!("Callout{} {}: {}", tone(), quote(s("title")), quote(&text)),
        "EmptyState" => {
            let mut line = format!("EmptyState {}", quote(s("title")));
            if let Some(description) = node.str("description") {
                line.push_str(&format!(" — {}", quote(description)));
            }
            line
        }
        "Table" => describe_table(node, data),
        "Tree" => {
            let source = s("source");
            match data.trees.get(source) {
                Some(tree) => format!("Tree {source}: {} items", tree.items.len()),
                None => format!("Tree {source}: no items sent"),
            }
        }
        "LogView" => {
            let stream = s("stream");
            let mut line = match data.logs.get(stream) {
                Some(ring) => {
                    let mut line = format!("LogView {stream}: {} lines", ring.len());
                    if ring.pushed() > ring.len() as u64 {
                        line.push_str(&format!(" ({} pushed)", ring.pushed()));
                    }
                    line
                }
                None => format!("LogView {stream}: no such stream"),
            };
            if node.bool("follow") == Some(true) {
                line.push_str(", follow");
            }
            if data
                .streams
                .get(stream)
                .is_some_and(|st| st.ended.is_some())
            {
                line.push_str(", ended");
            }
            line
        }
        "List" => {
            let items = node.nodes().filter(|n| n.kind == "ListItem").count();
            if items == 0 {
                match node.str("emptyText") {
                    Some(empty) => format!("List empty: {}", quote(empty)),
                    None => "List empty".to_owned(),
                }
            } else {
                format!("List {items} items")
            }
        }
        "ListItem" => {
            let mut line = format!("ListItem {}{}", quote(s("title")), tone());
            if let Some(sub) = node.str("subtitle") {
                line.push_str(&format!(" — {}", quote(sub)));
            }
            line
        }
        "KeyValue" | "Steps" | "Menu" => {
            format!("{} {} items", node.kind, count_of(node, "items"))
        }
        "Progress" => match node.f64("value") {
            Some(value) => format!("Progress {}%", (value * 100.0).round()),
            None => "Progress indeterminate".to_owned(),
        },
        "Markdown" => format!("Markdown {} chars", s("source").chars().count()),
        "Input" | "Textarea" => match node.str("value").filter(|v| !v.is_empty()) {
            Some(value) => format!("{} {}", node.kind, quote(value)),
            None => format!("{} placeholder {}", node.kind, quote(s("placeholder"))),
        },
        "Switch" | "Checkbox" => format!(
            "{} {} {}",
            node.kind,
            quote(s("label")),
            if node.bool("checked") == Some(true) {
                "on"
            } else {
                "off"
            }
        ),
        "Select" | "Radio" => format!(
            "{} {} of {} options",
            node.kind,
            node.props.get("value").map_or_else(
                || "nothing".to_owned(),
                |v| cut(&v.to_string(), QUOTE_CHARS)
            ),
            count_of(node, "options")
        ),
        "Slider" => format!(
            "Slider {}",
            node.props
                .get("value")
                .map_or_else(String::new, Value::to_string)
        ),
        "Icon" => format!("Icon {}", s("name")),
        "Image" => format!("Image {} {}", s("src"), quote(s("alt"))),
        "RelativeTime" => format!(
            "RelativeTime {}",
            node.props.get("at").map_or_else(String::new, |v| v
                .as_str()
                .map_or_else(|| v.to_string(), str::to_owned))
        ),
        "DiffView" => match node.str("stream") {
            Some(stream) => format!("DiffView stream {stream}"),
            None => format!("DiffView {} files", count_of(node, "files").max(1)),
        },
        "Terminal" => {
            let command: Vec<&str> = node
                .props
                .get("command")
                .and_then(Value::as_array)
                .map(|c| c.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            match node.str("stream") {
                Some(stream) => format!("Terminal stream {stream}"),
                None => format!("Terminal {} {}", quote(s("title")), command.join(" ")),
            }
        }
        "CodeView" => match node.str("stream") {
            Some(stream) => format!("CodeView stream {stream}"),
            None => format!("CodeView {} lines", s("text").lines().count()),
        },
        "Split" => format!("Split {}", node.str("direction").unwrap_or("horizontal")),
        "Unsupported" => format!("Unsupported {}: {}", s("name"), s("reason")),
        _ if !text.is_empty() => format!("{} {}", node.kind, quote(&text)),
        _ => node.kind.clone(),
    };
    let callbacks: Vec<&str> = node
        .props
        .iter()
        .filter(|(_, v)| v.get("$cb").is_some())
        .map(|(k, _)| k.as_str())
        .collect();
    if !callbacks.is_empty() {
        line.push_str(&format!("  @{path} {}", callbacks.join(" ")));
    }
    if node.bool("hidden") == Some(true) {
        line.push_str(" (hidden)");
    }
    line
}

fn describe_table(node: &Node, data: &Data) -> String {
    let source = node.str("source").unwrap_or_default();
    let columns: Vec<&Value> = node
        .props
        .get("columns")
        .and_then(Value::as_array)
        .map(|c| c.iter().collect())
        .unwrap_or_default();
    let titles: Vec<&str> = columns
        .iter()
        .filter_map(|c| c["title"].as_str().or_else(|| c["id"].as_str()))
        .collect();
    let mut line = format!(
        "Table {source}: {} columns ({})",
        columns.len(),
        titles.join(", ")
    );
    match data.tables.get(source) {
        Some(table) => {
            line.push_str(&format!(", {} rows", table.rows.len()));
            if let Some(filter) = node.str("filter").filter(|f| !f.is_empty()) {
                let ids: Vec<&str> = columns.iter().filter_map(|c| c["id"].as_str()).collect();
                let shown = table.visible(filter, &ids, None).len();
                line.push_str(&format!(", {shown} match {}", quote(filter)));
            }
            if table.rows.is_empty() {
                if let Some(empty) = node.str("emptyText") {
                    line.push_str(&format!(", shows {}", quote(empty)));
                }
            }
        }
        None => line.push_str(", no rows sent"),
    }
    if let Some(column) = node.props.get("sort").and_then(|s| s["column"].as_str()) {
        let direction = node.props["sort"]["direction"].as_str().unwrap_or("asc");
        line.push_str(&format!(", sort {column} {direction}"));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scenarios_parse_with_paths_ids_and_defaults() {
        let parsed = parse_scenarios(&json!({ "scenarios": [
            { "name": "a", "state": { "tab": 1 }, "settleMs": 50, "events": [
                { "cb": "root/toolbar/add:onPress" },
                { "cbId": "c4", "args": ["x"], "edit": true }
            ]},
            { "name": "b" }
        ]}))
        .unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].settle, Duration::from_millis(50));
        assert_eq!(parsed[0].state, Some(json!({ "tab": 1 })));
        assert!(matches!(
            &parsed[0].events[0].callback,
            Callback::Path(path, prop) if path == "root/toolbar/add" && prop == "onPress"
        ));
        assert_eq!(parsed[0].events[0].args, json!([]));
        assert!(parsed[0].events[1].edit);
        assert_eq!(parsed[1].settle, QUIET);
        assert!(parse_scenarios(&json!({ "scenarios": [{ "events": [] }] })).is_err());
        assert!(parse_scenarios(&json!([{ "name": "a", "events": [{ "cb": "root" }] }])).is_err());
        assert!(parse_scenarios(&json!([{ "name": "a" }, { "name": "a" }])).is_err());
    }

    /// A native plugin in Python with one mode: it answers `view.open`,
    /// opens a log stream, sends table rows, calls the host, and renders a
    /// tree; pressing Add renders again with a higher count.
    const WORKER: &str = r##"
import json, sys
pending = []
def read_raw():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line: sys.exit(0)
        line = line.strip()
        if not line: break
        name, value = line.split(b":", 1)
        if name.lower() == b"content-length": length = int(value)
    return json.loads(sys.stdin.buffer.read(length))
def read():
    if pending: return pending.pop(0)
    return read_raw()
def send(message):
    message["v"] = 1
    body = json.dumps(message).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(body) + body)
    sys.stdout.buffer.flush()
next_id = [1000]
def call(method, params):
    next_id[0] += 1
    mine = next_id[0]
    send({"kind": "req", "id": mine, "method": method, "params": params})
    while True:
        message = read_raw()
        if message["kind"] == "res" and message.get("id") == mine: return message
        pending.append(message)
def event(name, payload):
    send({"kind": "evt", "event": name, "payload": payload})
count = 0
rev = 0
streams = {}
def render(view):
    global rev
    rev += 1
    event("ui.render", {"view": view, "rev": rev, "tree": {"type": "Stack", "key": "root", "children": [
        {"type": "Heading", "key": "title", "props": {"level": 1}, "children": ["Board"]},
        {"type": "Button", "key": "add", "props": {"label": "Add", "colour": "red", "onPress": {"$cb": "c1"}}},
        {"type": "Text", "key": "count", "children": ["count %d" % count]},
        {"type": "Table", "key": "items", "props": {"source": "items",
            "columns": [{"id": "name", "title": "Name"}, {"id": "state", "title": "State"}]}},
        {"type": "LogView", "key": "logs", "props": {"stream": streams[view], "follow": True}},
    ]}})
while True:
    message = read()
    kind = message["kind"]
    method = message.get("method")
    if kind != "req": continue
    if method == "init":
        send({"kind": "res", "id": message["id"], "result": {"protocol": 1, "encoding": "json",
              "handlers": {"views": ["board"]}}})
    elif method == "view.open":
        view = message["params"]["view"]
        send({"kind": "res", "id": message["id"], "result": {}})
        streams[view] = call("stream.open", {"kind": "log"})["result"]["stream"]
        event("stream.data", {"stream": streams[view], "seq": 1,
              "lines": ["one", "two", {"text": "three", "level": "error"}]})
        event("table.patch", {"source": "items", "ops": [{"op": "upsert", "rows": [
              {"key": "a", "cells": {"name": "A", "state": "ok"}},
              {"key": "b", "cells": {"name": "B", "state": "down"}}]}]})
        call("notifications.show", {"title": "Opened"})
        call("terminal.open", {"command": ["sh"]})
        render(view)
    elif method == "ui.event":
        send({"kind": "res", "id": message["id"], "result": {}})
        if message["params"]["cb"] == "c1":
            count += 1
            render(message["params"]["view"])
    elif method == "shutdown":
        send({"kind": "res", "id": message["id"], "result": {}})
        sys.exit(0)
    else:
        send({"kind": "res", "id": message["id"], "result": {}})
"##;

    const MANIFEST: &str = r#"{
      "manifestVersion": 1, "id": "board", "name": "Board", "version": "0.1.0",
      "engines": { "socode": ">=0.16.0" }, "execution": "native", "pluginApi": 1,
      "main": "main.py", "runtime": "python3",
      "contributes": { "modes": [{ "id": "board", "title": "Board", "icon": "rocket" }] },
      "capabilities": [{ "kind": "notifications:show" }]
    }"#;

    #[test]
    fn a_native_plugin_is_opened_replayed_and_outlined() {
        if crate::process::program_on_path("python3", std::env::var_os("PATH").unwrap_or_default())
            .as_os_str()
            .is_empty()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("socode-plugin.json"), MANIFEST).unwrap();
        std::fs::write(dir.path().join("main.py"), WORKER).unwrap();
        std::fs::write(
            dir.path().join("board.check.json"),
            r#"{ "scenarios": [{ "name": "add", "events": [{ "cb": "root/add:onPress" }] }] }"#,
        )
        .unwrap();

        let report = check(dir.path(), &Options::default()).unwrap();
        let shown = serde_json::to_string_pretty(&report).unwrap();
        assert_eq!(report["ok"], json!(true), "{shown}");
        let views = report["views"].as_array().unwrap();
        assert_eq!(views.len(), 2, "{shown}");
        let outline = |n: usize| -> Vec<String> {
            views[n]["outline"]
                .as_array()
                .unwrap()
                .iter()
                .map(|l| l.as_str().unwrap().to_owned())
                .collect()
        };
        let has = |lines: &[String], text: &str| lines.iter().any(|l| l.contains(text));

        let plain = outline(0);
        assert_eq!(views[0]["contribution"], "board");
        assert_eq!(views[0]["area"], "mode");
        assert_eq!(views[0]["scenario"], Value::Null);
        assert_eq!(views[0]["nodes"], 6, "{shown}");
        assert!(plain[0].starts_with("Stack"), "{plain:?}");
        assert!(has(&plain, "Heading h1 \"Board\""), "{plain:?}");
        assert!(
            has(&plain, "Button \"Add\"  @root/add onPress"),
            "{plain:?}"
        );
        assert!(has(&plain, "Text \"count 0\""), "{plain:?}");
        assert!(
            has(&plain, "Table items: 2 columns (Name, State), 2 rows"),
            "{plain:?}"
        );
        assert!(has(&plain, ": 3 lines, follow"), "{plain:?}");
        assert!(
            views[0]["warnings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|w| w.as_str().unwrap().contains("colour")),
            "{shown}"
        );

        assert_eq!(views[1]["scenario"], "add");
        let added = outline(1);
        assert!(has(&added, "Text \"count 1\""), "{added:?}");

        let calls = report["calls"].as_array().unwrap();
        assert!(
            calls
                .iter()
                .any(|c| c["method"] == "terminal.open" && c["outcome"] == "refused"),
            "{shown}"
        );
        assert!(calls
            .iter()
            .any(|c| c["method"] == "stream.open" && c["outcome"] == "ok"));
        assert!(report["effects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["kind"] == "notification" && e["title"] == "Opened"));
        let summary = report["summary"].as_str().unwrap();
        assert!(
            summary.contains("view board (mode) rev 1, 6 nodes"),
            "{summary}"
        );
        assert!(
            summary.contains("terminal.open (capability_denied"),
            "{summary}"
        );

        // One view, one scenario.
        let only = check(
            dir.path(),
            &Options {
                view: Some("board".into()),
                scenario: Some("add".into()),
            },
        )
        .unwrap();
        assert_eq!(only["views"].as_array().unwrap().len(), 1);
        assert_eq!(
            check(
                dir.path(),
                &Options {
                    view: Some("nope".into()),
                    scenario: None
                }
            )
            .unwrap_err()
            .0,
            "not_found"
        );
    }

    #[test]
    fn a_missing_render_fails_the_check() {
        if crate::process::program_on_path("python3", std::env::var_os("PATH").unwrap_or_default())
            .as_os_str()
            .is_empty()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("socode-plugin.json"), MANIFEST).unwrap();
        // Answers view.open and never renders.
        std::fs::write(
            dir.path().join("main.py"),
            WORKER.replace("        render(view)\n", ""),
        )
        .unwrap();
        let report = check(dir.path(), &Options::default()).unwrap();
        assert_eq!(report["ok"], json!(false), "{report}");
        assert_eq!(report["views"][0]["rev"], 0);
        assert!(report["views"][0]["problems"][0]
            .as_str()
            .unwrap()
            .contains("no ui.render"));
    }
}
