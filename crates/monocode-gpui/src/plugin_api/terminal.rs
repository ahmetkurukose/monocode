//! `terminal.*` host methods (docs/native/plugins/host-api.md §3).
//!
//! A plugin opens shells in the dock of the project in front, started with
//! the project's terminal setup like the user's Terminal: New. Each terminal
//! it opened is remembered under its key: with `terminal:open` alone it
//! sees, types into, focuses and closes only those; `terminal:read` lets it
//! list and read every dock terminal and `terminal:send` type into them.
//! Focusing and closing stay limited to its own. A terminal's id is its
//! entity's, as a string, stable for the terminal's life.

use std::collections::HashMap;
use std::path::Path;

use gpui::{App, Entity, EntityId, Global};
use monocode_core::plugins::socode_plugins::capabilities::Kind;
use monocode_core::plugins::socode_plugins::protocol::{ErrorCode, WireError};
use serde_json::{Value, json};

use super::Request;
use crate::code_shell::{self, context, dock::DockTabHandle};
use crate::terminal::Terminal;

/// The most lines `terminal.read` answers.
const MAX_LINES: usize = 2000;
/// The most text one `terminal.send` types.
const MAX_SEND: usize = 64 * 1024;

/// The plugin key that opened each terminal.
#[derive(Default)]
struct Owners(HashMap<EntityId, String>);
impl Global for Owners {}

pub(super) fn call(request: Request, cx: &mut App) {
    match request.method.as_str() {
        "terminal.open" => open(request, cx),
        "terminal.list" => list(request, cx),
        "terminal.send" => send(request, cx),
        "terminal.read" => read(request, cx),
        "terminal.focus" => focus(request, cx),
        "terminal.close" => close(request, cx),
        _ => request.unknown(),
    }
}

fn invalid(message: impl Into<String>) -> WireError {
    WireError::new(ErrorCode::InvalidParams, message)
}

fn opt_str(request: &Request, name: &str) -> Result<Option<String>, WireError> {
    match request.params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(invalid(format!("\"{name}\" must be a string"))),
    }
}

fn opt_bool(request: &Request, name: &str) -> Result<Option<bool>, WireError> {
    match request.params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(flag)) => Ok(Some(*flag)),
        Some(_) => Err(invalid(format!("\"{name}\" must be true or false"))),
    }
}

fn id_of(terminal: &Entity<Terminal>) -> String {
    terminal.entity_id().as_u64().to_string()
}

/// Every terminal in the docks, with its project. Empty before the window
/// has drawn.
fn dock_terminals(cx: &mut App) -> Vec<(String, Entity<Terminal>)> {
    let found = code_shell::in_window(cx, |window, cx| {
        code_shell::with_shell(window, cx, |shell, _, cx| shell.plugin_dock_terminals(cx))
    });
    let terminals = found.flatten().unwrap_or_default();
    // Forget the terminals that are gone.
    let open: Vec<EntityId> = terminals.iter().map(|(_, t)| t.entity_id()).collect();
    cx.default_global::<Owners>()
        .0
        .retain(|id, _| open.contains(id));
    terminals
}

fn owner_of(terminal: &Entity<Terminal>, cx: &App) -> Option<String> {
    cx.try_global::<Owners>()?
        .0
        .get(&terminal.entity_id())
        .cloned()
}

/// The terminal the `terminal` param names, and whether the caller opened
/// it. A terminal the caller may not see is reported as not found.
fn find(request: &Request, cx: &mut App) -> Result<(Entity<Terminal>, bool), WireError> {
    let id = match request.params.get("terminal") {
        Some(Value::String(text)) => text.trim().to_owned(),
        Some(Value::Number(number)) => number.to_string(),
        _ => return Err(invalid("\"terminal\" must be a terminal id")),
    };
    let not_found = || {
        WireError::new(
            ErrorCode::NotFound,
            format!("There is no terminal \"{id}\" (it may have been closed)"),
        )
    };
    let terminal = dock_terminals(cx)
        .into_iter()
        .map(|(_, terminal)| terminal)
        .find(|terminal| id_of(terminal) == id)
        .ok_or_else(not_found)?;
    let own = owner_of(&terminal, cx).as_deref() == Some(request.key.as_str());
    if !own && !request.has(Kind::TerminalRead) && !request.has(Kind::TerminalSend) {
        return Err(not_found());
    }
    Ok((terminal, own))
}

/// Only the terminals the plugin opened may be focused or closed.
fn own_only(request: &Request, cx: &mut App) -> Result<Entity<Terminal>, WireError> {
    let (terminal, own) = find(request, cx)?;
    if !own {
        return Err(WireError::new(
            ErrorCode::CapabilityDenied,
            "a plugin may focus and close only the terminals it opened",
        ));
    }
    Ok(terminal)
}

fn running(terminal: &Entity<Terminal>, cx: &App) -> bool {
    let terminal = terminal.read(cx);
    match terminal.run_handle() {
        Some(run) => run.read(cx).state().running(),
        None => !terminal.exited,
    }
}

/// `env` as variables: an object of strings with valid names.
fn environment(request: &Request) -> Result<Vec<(String, String)>, WireError> {
    let Some(env) = request.params.get("env").filter(|env| !env.is_null()) else {
        return Ok(Vec::new());
    };
    let Some(env) = env.as_object() else {
        return Err(invalid("\"env\" must be an object of strings"));
    };
    let mut variables = Vec::with_capacity(env.len());
    for (key, value) in env {
        let Some(value) = value.as_str() else {
            return Err(invalid(format!("\"env.{key}\" must be a string")));
        };
        let mut letters = key.chars();
        let valid = letters
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
            && letters.all(|letter| letter.is_ascii_alphanumeric() || letter == '_');
        if !valid {
            return Err(invalid(format!(
                "\"env.{key}\" is not a variable name (letters, digits and underscores, \
                 not starting with a digit)"
            )));
        }
        if value.contains('\0') {
            return Err(invalid(format!("\"env.{key}\" cannot hold a NUL")));
        }
        variables.push((key.clone(), value.to_owned()));
    }
    Ok(variables)
}

/// `terminal.open { title?, cwd?, command?, env?, focus? }` → `{ terminal }`.
/// The shell opens in `cwd` (absolute, an existing folder; the checkout in
/// front by default), in the dock of the project holding it, and types
/// `command` once its setup has run.
fn open(request: Request, cx: &mut App) {
    let parsed = (|| {
        let title = opt_str(&request, "title")?.filter(|title| !title.trim().is_empty());
        let cwd = opt_str(&request, "cwd")?;
        let command = opt_str(&request, "command")?.filter(|command| !command.trim().is_empty());
        let focus = opt_bool(&request, "focus")?.unwrap_or(false);
        let env = environment(&request)?;
        Ok::<_, WireError>((title, cwd, command, focus, env))
    })();
    let (title, cwd, command, focus, env) = match parsed {
        Ok(parsed) => parsed,
        Err(error) => return request.answer(Err(error)),
    };
    let Some(front) = context::focused_checkout(cx) else {
        return request.fail(ErrorCode::Unavailable, "No project is open in SOCode.");
    };
    let (project, cwd) = match cwd {
        Some(cwd) => {
            if !Path::new(&cwd).is_absolute() {
                return request.fail(ErrorCode::InvalidParams, "\"cwd\" must be an absolute path");
            }
            if !Path::new(&cwd).is_dir() {
                return request.fail(ErrorCode::NotFound, format!("{cwd} is not a folder"));
            }
            let project = context::checkout_for_path(&cwd, cx)
                .map(|checkout| checkout.project)
                .unwrap_or(front.project);
            (project, cwd)
        }
        None => (front.project, front.folder),
    };
    let opened = code_shell::in_window(cx, |window, cx| {
        code_shell::with_shell(window, cx, |shell, window, cx| {
            shell.plugin_open_terminal(&project, cwd, env, command, title, focus, window, cx)
        })
    })
    .flatten()
    .unwrap_or_else(|| Err("The window is not ready yet.".into()));
    match opened {
        Ok(terminal) => {
            cx.default_global::<Owners>()
                .0
                .insert(terminal.entity_id(), request.key.clone());
            code_shell::refresh(cx);
            request.ok(json!({ "terminal": id_of(&terminal) }));
        }
        Err(sentence) => request.fail(ErrorCode::ActionFailed, sentence),
    }
}

/// `terminal.list {}` → `{ terminals: [{ terminal, title, running, own }] }`:
/// the plugin's own with `terminal:open` alone, every dock terminal with
/// `terminal:read`.
fn list(request: Request, cx: &mut App) {
    let all = request.has(Kind::TerminalRead);
    if !all && !request.has(Kind::TerminalOpen) {
        return request.fail(
            ErrorCode::CapabilityDenied,
            "terminal.list needs terminal:open or terminal:read",
        );
    }
    let mut terminals = Vec::new();
    for (project, terminal) in dock_terminals(cx) {
        let own = owner_of(&terminal, cx).as_deref() == Some(request.key.as_str());
        if !own && !all {
            continue;
        }
        let (title, cwd) = {
            let read = terminal.read(cx);
            (read.title.clone(), read.cwd.clone())
        };
        terminals.push(json!({
            "terminal": id_of(&terminal),
            "title": title,
            "running": running(&terminal, cx),
            "own": own,
            "project": project,
            "cwd": cwd,
        }));
    }
    request.ok(json!({ "terminals": terminals }));
}

/// `terminal.send { terminal, text, enter? }` → `{}`: its own terminals
/// with `terminal:open`, others with `terminal:send`.
fn send(request: Request, cx: &mut App) {
    let parsed = (|| {
        let text = opt_str(&request, "text")?.unwrap_or_default();
        let enter = opt_bool(&request, "enter")?.unwrap_or(false);
        Ok::<_, WireError>((text, enter))
    })();
    let (text, enter) = match parsed {
        Ok(parsed) => parsed,
        Err(error) => return request.answer(Err(error)),
    };
    if text.len() > MAX_SEND {
        return request.fail(
            ErrorCode::TooLarge,
            format!("one terminal.send types at most {MAX_SEND} bytes"),
        );
    }
    if text.is_empty() && !enter {
        return request.answer(Err(invalid("\"text\" is empty and \"enter\" is not set")));
    }
    let (terminal, own) = match find(&request, cx) {
        Ok(found) => found,
        Err(error) => return request.answer(Err(error)),
    };
    let needed = if own {
        Kind::TerminalOpen
    } else {
        Kind::TerminalSend
    };
    if !request.has(needed) {
        let message = match own {
            true => "typing into its own terminals needs terminal:open",
            false => "typing into terminals the plugin did not open needs terminal:send",
        };
        return request.fail(ErrorCode::CapabilityDenied, message);
    }
    let typed = terminal.update(cx, |terminal, cx| terminal.plugin_send(&text, enter, cx));
    match typed {
        true => request.ok(json!({})),
        false => request.fail(ErrorCode::ActionFailed, "The terminal's process has ended."),
    }
}

/// `terminal.read { terminal, lines? }` → `{ lines, cursor }`: the end of
/// the scrollback and the screen, at most 2 000 lines; `cursor` is
/// `{ line, column }` from 0, `line` indexing `lines` (null when the cursor
/// is above them).
fn read(request: Request, cx: &mut App) {
    let limit = match request.params.get("lines") {
        None | Some(Value::Null) => MAX_LINES,
        Some(value) => match value.as_u64() {
            Some(lines) if lines > 0 => (lines as usize).min(MAX_LINES),
            _ => return request.answer(Err(invalid("\"lines\" must be a positive number"))),
        },
    };
    let (terminal, _) = match find(&request, cx) {
        Ok(found) => found,
        Err(error) => return request.answer(Err(error)),
    };
    let screen = terminal.read(cx).plugin_screen(limit);
    let (line, column) = screen.cursor;
    request.ok(json!({
        "lines": screen.lines,
        "cursor": { "line": line, "column": column },
    }));
}

/// `terminal.focus { terminal }` → `{}`: shows the plugin's terminal,
/// bringing its project to the front, and gives it the keyboard.
fn focus(request: Request, cx: &mut App) {
    let terminal = match own_only(&request, cx) {
        Ok(terminal) => terminal,
        Err(error) => return request.answer(Err(error)),
    };
    let tab = DockTabHandle(terminal.downgrade());
    let shown = code_shell::in_window(cx, |window, cx| tab.reveal(window, cx)).unwrap_or(false);
    match shown {
        true => request.ok(json!({})),
        false => request.fail(ErrorCode::Unavailable, "The terminal could not be shown."),
    }
}

/// `terminal.close { terminal }` → `{}`: closes the plugin's terminal
/// without asking, ending what runs in it.
fn close(request: Request, cx: &mut App) {
    let terminal = match own_only(&request, cx) {
        Ok(terminal) => terminal,
        Err(error) => return request.answer(Err(error)),
    };
    let tab = DockTabHandle(terminal.downgrade());
    code_shell::in_window(cx, |window, cx| tab.close(window, cx));
    cx.default_global::<Owners>()
        .0
        .remove(&terminal.entity_id());
    code_shell::refresh(cx);
    request.ok(json!({}));
}
