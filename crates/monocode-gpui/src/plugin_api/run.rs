//! `run.*` host methods (docs/native/plugins/host-api.md §3) and the
//! `run.started` / `run.finished` events (§4).
//!
//! Runs live in the core's registry, which the user's dock tabs and the
//! agents' tools share, so a plugin lists, reads and stops the same runs the
//! footer shows. A plugin's own starts run without a tab, the way the
//! agents' `run_start` does, and are started as the user's (the user
//! approved the plugin's `run:control`); they never become the project's
//! "last run".

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{App, Global};
use monocode_core::code::{
    run::{
        self, RunConfig, RunContext, RunEvent, RunId, RunInfo, RunState, StartedBy, builtin_tasks,
    },
    services::services,
    spawn::Spawn,
    toolchain::Toolchain,
};
use monocode_core::files::path_key;
use monocode_core::plugins::socode_plugins::protocol::{ErrorCode, WireError};
use serde_json::{Value, json};

use super::Request;
use crate::code_shell::{
    context::{self, Checkout},
    settings,
};

/// What this module remembers about runs between registry events.
#[derive(Default)]
struct Runs {
    /// The configuration a plugin started a run from, for the events.
    configs: HashMap<RunId, String>,
    /// Runs whose `run.finished` was sent.
    finished: HashSet<RunId>,
}
impl Global for Runs {}

/// Follows the registry to send `run.started` and `run.finished` to the
/// plugins that subscribe to them. Called once at startup.
pub(crate) fn init(cx: &mut App) {
    cx.set_global(Runs::default());
    let events = services().runs().subscribe();
    cx.spawn(async move |cx| {
        while let Ok(event) = events.recv().await {
            if matches!(event, RunEvent::Output(_)) {
                continue;
            }
            cx.update(|cx| registry_event(event, cx));
        }
    })
    .detach();
}

fn registry_event(event: RunEvent, cx: &mut App) {
    match event {
        RunEvent::Started(id) => {
            let config = cx
                .try_global::<Runs>()
                .and_then(|runs| runs.configs.get(&id).cloned());
            crate::plugin_workers::emit("run.started", event_payload(id, config, None), cx);
        }
        RunEvent::Changed(id) => {
            let Some(info) = services().runs().get(id) else {
                return;
            };
            if info.state.is_running() {
                return;
            }
            let runs = cx.default_global::<Runs>();
            if !runs.finished.insert(id) {
                return;
            }
            let config = runs.configs.get(&id).cloned();
            let code = match info.state {
                RunState::Exited(code) => code,
                RunState::Running | RunState::Stopped => None,
            };
            crate::plugin_workers::emit("run.finished", event_payload(id, config, code), cx);
        }
        RunEvent::Removed(id) => {
            let runs = cx.default_global::<Runs>();
            runs.configs.remove(&id);
            runs.finished.remove(&id);
        }
        RunEvent::Output(_) | RunEvent::StopRequested(_) => {}
    }
}

fn event_payload(id: RunId, config: Option<String>, code: Option<i32>) -> Value {
    let mut payload = json!({ "run": id.0 });
    if let Some(config) = config {
        payload["config"] = json!(config);
    }
    if let Some(code) = code {
        payload["code"] = json!(code);
    }
    payload
}

pub(super) fn call(request: Request, cx: &mut App) {
    match request.method.as_str() {
        "run.list" => list(request, cx),
        "run.start" => start(request, cx),
        "run.output" => output(request),
        "run.stop" => stop(request),
        _ => request.unknown(),
    }
}

fn invalid(message: impl Into<String>) -> WireError {
    WireError::new(ErrorCode::InvalidParams, message)
}

/// An optional string param; any other type is an error.
fn opt_str(request: &Request, name: &str) -> Result<Option<String>, WireError> {
    match request.params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(invalid(format!("\"{name}\" must be a string"))),
    }
}

/// The `run` param: the number `run.start` and `run.list` answered (a
/// string of digits is taken too).
fn run_id(request: &Request) -> Result<RunId, WireError> {
    let id = match request.params.get("run") {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    };
    id.map(RunId)
        .ok_or_else(|| invalid("\"run\" must be a run id from run.start or run.list"))
}

fn known_run(request: &Request) -> Result<RunInfo, WireError> {
    let id = run_id(request)?;
    services().runs().get(id).ok_or_else(|| {
        WireError::new(
            ErrorCode::NotFound,
            format!(
                "There is no run {} (finished runs are kept for a while).",
                id.0
            ),
        )
    })
}

/// An absolute path to an existing folder.
fn folder_param(request: &Request) -> Result<Option<String>, WireError> {
    let Some(cwd) = opt_str(request, "cwd")? else {
        return Ok(None);
    };
    if !Path::new(&cwd).is_absolute() {
        return Err(invalid("\"cwd\" must be an absolute path"));
    }
    if !Path::new(&cwd).is_dir() {
        return Err(WireError::new(
            ErrorCode::NotFound,
            format!("{cwd} is not a folder"),
        ));
    }
    Ok(Some(cwd))
}

/// The open project `path` names, as the workspace writes it.
fn open_project(path: &str, cx: &App) -> Option<String> {
    let key = path_key(path);
    (context::snapshot(cx).projects.into_iter()).find(|project| path_key(project) == key)
}

fn no_project() -> WireError {
    WireError::new(ErrorCode::Unavailable, "No project is open in SOCode.")
}

/// The project a run belongs to: the one holding its checkout.
fn run_project(info: &RunInfo, cx: &App) -> String {
    let checkout = info.checkout.to_string_lossy();
    context::checkout_for_path(&checkout, cx)
        .map(|checkout| checkout.project)
        .unwrap_or_else(|| checkout.into_owned())
}

fn millis(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

fn command_line(spawn: &Spawn) -> String {
    let mut words = vec![spawn.command.as_str()];
    words.extend(spawn.args.iter().map(String::as_str));
    shlex::try_join(words.iter().copied()).unwrap_or_else(|_| words.join(" "))
}

fn run_json(info: &RunInfo, cx: &App) -> Value {
    let (state, code) = match info.state {
        RunState::Running => ("running", None),
        RunState::Exited(code) => ("exited", code),
        RunState::Stopped => ("stopped", None),
    };
    let started_by = match info.started_by {
        StartedBy::User => "user",
        StartedBy::Agent(_) => "agent",
    };
    json!({
        "run": info.id.0,
        "label": info.label,
        "command": command_line(&info.spawn),
        "cwd": info.spawn.cwd.to_string_lossy(),
        "project": run_project(info, cx),
        "state": state,
        "code": code,
        "pid": info.pid,
        "url": info.url,
        "startedBy": started_by,
        "startedAt": millis(info.started_at),
        "endedAt": info.ended_at.map(millis),
        "inTerminal": !info.headless,
    })
}

fn config_json(config: &RunConfig) -> Value {
    json!({
        "id": config.id,
        "name": config.name,
        "label": config.label(),
        "command": config.command,
        "args": config.args,
        "cwd": config.cwd,
    })
}

/// `run.list { project? }` → `{ configs, runs }`: the project's run
/// configurations and the runs of its checkouts, the oldest first.
fn list(request: Request, cx: &mut App) {
    let project = match opt_str(&request, "project") {
        Ok(Some(path)) => match open_project(&path, cx) {
            Some(project) => project,
            None => {
                return request.fail(
                    ErrorCode::NotFound,
                    format!("{path} is not a project open in SOCode"),
                );
            }
        },
        Ok(None) => match context::focused_checkout(cx) {
            Some(checkout) => checkout.project,
            None => return request.answer(Err(no_project())),
        },
        Err(error) => return request.answer(Err(error)),
    };
    let configs: Vec<Value> = (settings::runs(&project, cx).configs.iter())
        .map(config_json)
        .collect();
    let key = path_key(&project);
    let app: &App = cx;
    let runs: Vec<Value> = (services().runs().list().iter())
        .filter(|info| path_key(&run_project(info, app)) == key)
        .map(|info| run_json(info, app))
        .collect();
    request.ok(json!({ "project": project, "configs": configs, "runs": runs }));
}

/// `run.start { config?, command?, cwd? }` → `{ run }`: a configuration of
/// the project (by id or name, or a built-in task's id) or a command line,
/// resolved for the checkout like the user's runs and started without a
/// tab. `cwd` replaces the configuration's folder.
fn start(request: Request, cx: &mut App) {
    let parsed = (|| {
        let config = opt_str(&request, "config")?;
        let command = opt_str(&request, "command")?;
        let cwd = folder_param(&request)?;
        Ok::<_, WireError>((config, command, cwd))
    })();
    let (config, command, cwd) = match parsed {
        Ok(parsed) => parsed,
        Err(error) => return request.answer(Err(error)),
    };
    let checkout: Option<Checkout> = cwd
        .as_deref()
        .and_then(|cwd| context::checkout_for_path(cwd, cx))
        .or_else(|| context::focused_checkout(cx));
    let Some(checkout) = checkout else {
        return request.answer(Err(no_project()));
    };
    let run_context = RunContext::new(&checkout.folder, &checkout.project);
    let (mut config, from) = match (config, command) {
        (Some(_), Some(_)) => {
            return request.answer(Err(invalid("give \"config\" or \"command\", not both")));
        }
        (None, None) => {
            return request.answer(Err(invalid(
                "give \"config\" (a configuration from run.list) or \"command\"",
            )));
        }
        (None, Some(command)) => {
            if command.trim().is_empty() {
                return request.answer(Err(invalid("\"command\" is empty")));
            }
            let config = RunConfig {
                command: command.trim().to_owned(),
                ..RunConfig::default()
            };
            (config, None)
        }
        (Some(name), None) => {
            let runs = settings::runs(&checkout.project, cx);
            let named =
                |config: &&RunConfig| config.id == name || config.name.eq_ignore_ascii_case(&name);
            let tasks = builtin_tasks(&run_context, runs.test_runner);
            let found = (runs.configs.iter().find(named))
                .or_else(|| tasks.iter().find(named))
                .cloned();
            match found {
                Some(config) => {
                    let id = config.id.clone();
                    (config, Some(id))
                }
                None => {
                    return request.fail(
                        ErrorCode::NotFound,
                        format!("The project has no run configuration \"{name}\" (see run.list)"),
                    );
                }
            }
        }
    };
    if let Some(cwd) = cwd {
        config.cwd = cwd;
    }
    let setup = context::terminal_setup(&checkout.project, cx);
    cx.spawn(async move |cx| {
        // Finding the interpreter reads the disk.
        let (folder, project) = (checkout.folder.clone(), checkout.project.clone());
        let (resolved, toolchain) = cx
            .background_executor()
            .spawn(async move {
                let toolchain =
                    Toolchain::for_folder(&setup, Path::new(&folder), Path::new(&project));
                let resolved = run::resolve(&config, &run_context, &toolchain)
                    .map_err(|unresolved| format!("{} cannot run. {unresolved}", config.label()));
                (resolved, toolchain)
            })
            .await;
        cx.update(|cx| {
            let spawn = match resolved {
                Ok(spawn) => spawn,
                Err(sentence) => return request.fail(ErrorCode::ActionFailed, sentence),
            };
            // Started here on the UI thread, so the configuration is known
            // before the registry's `Started` is handled.
            let started = services().runs().start_headless(
                spawn,
                Path::new(&checkout.folder),
                StartedBy::User,
                &toolchain,
            );
            match started {
                Ok(id) => {
                    if let Some(from) = from {
                        cx.default_global::<Runs>().configs.insert(id, from);
                    }
                    request.ok(json!({ "run": id.0 }));
                }
                Err(sentence) => request.fail(ErrorCode::ActionFailed, sentence),
            }
        });
    })
    .detach();
}

/// `run.output { run, stream? }` → `{ text }`: what the registry keeps of
/// the run's output, without escape codes. Streams come in P3.
fn output(request: Request) {
    if request.params.get("stream").and_then(Value::as_bool) == Some(true) {
        return request.fail(ErrorCode::NotPermitted, "streams come in P3");
    }
    let info = match known_run(&request) {
        Ok(info) => info,
        Err(error) => return request.answer(Err(error)),
    };
    let Some(output) = services().runs().output(info.id, 0) else {
        return request.fail(
            ErrorCode::NotFound,
            format!("There is no run {}", info.id.0),
        );
    };
    let state = match info.state {
        RunState::Running => "running",
        RunState::Exited(_) => "exited",
        RunState::Stopped => "stopped",
    };
    request.ok(json!({
        "text": output.text,
        "truncated": output.truncated,
        "state": state,
    }));
}

/// `run.stop { run }` → `{}`: asks the run to end, whoever started it and
/// wherever it runs. A run that has already ended is not an error.
fn stop(request: Request) {
    let info = match known_run(&request) {
        Ok(info) => info,
        Err(error) => return request.answer(Err(error)),
    };
    if info.state.is_running() {
        crate::run_ui::stop(info.id);
    }
    request.ok(json!({}));
}
