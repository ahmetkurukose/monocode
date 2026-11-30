//! `project.*` and `workspace.*` host methods (docs/native/plugins/host-api.md
//! §3), and the `project.added` / `project.removed` events.
//!
//! Projects are named by their root folder: `id` and `root` are the same
//! absolute path, and the events carry it as `project`. A path a plugin
//! names must be absolute and inside one of the user's open projects (after
//! following symlinks), else the call fails with `capability_denied`.

use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use gpui::{App, WindowHandle};
use monocode_core::files::path_key;
use monocode_core::plugins::socode_plugins::protocol::{ErrorCode, WireError};
use serde_json::{Value, json};

use super::Request;
use crate::code_shell::context::{self, Checkout};
use crate::shell::Shell;

pub(super) fn call(request: Request, cx: &mut App) {
    match request.method.as_str() {
        "project.list" => list(request, cx),
        "workspace.openFile" => open_file(request, cx),
        "workspace.reveal" => reveal(request, cx),
        "workspace.openUrl" => open_url(request, cx),
        _ => request.unknown(),
    }
}

/// The window a plugin's action lands in: the focused SOCode window, else
/// the first one.
pub(super) fn focused_shell(cx: &App) -> Option<WindowHandle<Shell>> {
    cx.active_window()
        .and_then(|window| window.downcast::<Shell>())
        .or_else(|| (cx.windows().into_iter()).find_map(|window| window.downcast::<Shell>()))
}

/// A path a plugin names: absolute, without `.` or `..` parts, and inside
/// a checkout of an open project, also once symlinks are followed. Returns
/// the checkout holding it.
pub(super) fn project_path(raw: &str, cx: &App) -> Result<(PathBuf, Checkout), WireError> {
    let path = Path::new(raw);
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::CurDir | Component::ParentDir))
    {
        return Err(WireError::new(
            ErrorCode::InvalidParams,
            "\"path\" must be an absolute path without . or .. parts",
        ));
    }
    let denied = || {
        WireError::new(
            ErrorCode::CapabilityDenied,
            format!("{raw} is not inside one of the user's projects"),
        )
    };
    let checkout = context::checkout_for_path(raw, cx).ok_or_else(denied)?;
    // A symlink inside a project must not lead out of every project.
    if let Ok(real) = std::fs::canonicalize(path) {
        let inside = (context::snapshot(cx).checkouts.iter()).any(|known| {
            std::fs::canonicalize(&known.folder).is_ok_and(|folder| real.starts_with(folder))
        });
        if !inside {
            return Err(denied());
        }
    }
    Ok((path.to_path_buf(), checkout))
}

/// An optional positive integer param.
pub(super) fn count_param(request: &Request, name: &str) -> Result<Option<u64>, WireError> {
    match request.params.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value.as_u64().filter(|n| *n >= 1).map(Some).ok_or_else(|| {
            WireError::new(
                ErrorCode::InvalidParams,
                format!("\"{name}\" must be a whole number from 1"),
            )
        }),
    }
}

fn bool_param(request: &Request, name: &str) -> Result<bool, WireError> {
    match request.params.get(name) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(on)) => Ok(*on),
        Some(_) => Err(WireError::new(
            ErrorCode::InvalidParams,
            format!("\"{name}\" must be true or false"),
        )),
    }
}

fn no_window() -> WireError {
    WireError::new(ErrorCode::Unavailable, "SOCode has no window open")
}

/// `project.list`: the open projects in rail order, each with its checkouts
/// (the Git worktrees of its repository, the project folder first; for a
/// folder that is not a repository, the checkouts the app knows of).
fn list(request: Request, cx: &mut App) {
    let snapshot = context::snapshot(cx);
    let shell = focused_shell(cx);
    let shell = shell.as_ref().and_then(|window| window.read(cx).ok());
    let projects: Vec<String> = match shell {
        Some(shell) if !shell.workspace.projects.is_empty() => shell.workspace.projects.clone(),
        _ => snapshot.projects.clone(),
    };
    let projects: Vec<(String, String)> = projects
        .into_iter()
        .filter(|project| !project.is_empty() && project != "~")
        .map(|project| {
            let name = shell
                .and_then(|shell| shell.workspace.project_appearance.get(&project))
                .cloned()
                .unwrap_or_default()
                .label(&project);
            (project, name)
        })
        .collect();
    let known = snapshot.checkouts;
    // `git worktree list` runs a process: off the main thread.
    let spawned = std::thread::Builder::new()
        .name("plugin-projects".into())
        .spawn(move || {
            let projects: Vec<Value> = projects
                .into_iter()
                .map(|(root, name)| {
                    let checkouts = checkouts(&root, &known);
                    json!({ "id": root, "name": name, "root": root, "checkouts": checkouts })
                })
                .collect();
            request.ok(json!({ "projects": projects }));
        });
    // On failure the request was dropped with the closure: `unavailable`.
    drop(spawned);
}

/// A project's checkouts as `{ path, branch }`. Blocks on Git.
fn checkouts(root: &str, known: &[Checkout]) -> Vec<Value> {
    let mut found: Vec<(String, Option<String>)> =
        monocode_core::worktree::catalog::list_with(Path::new(root), &[])
            .unwrap_or_default()
            .into_iter()
            .filter(|entry| !entry.missing)
            .map(|entry| (entry.path.to_string_lossy().into_owned(), entry.branch))
            .collect();
    let listed = |found: &[(String, Option<String>)], folder: &str| {
        found
            .iter()
            .any(|(path, _)| path_key(path) == path_key(folder))
    };
    if !listed(&found, root) {
        found.insert(0, (root.to_owned(), None));
    }
    for checkout in known
        .iter()
        .filter(|c| path_key(&c.project) == path_key(root))
    {
        if !listed(&found, &checkout.folder) {
            found.push((checkout.folder.clone(), None));
        }
    }
    found
        .into_iter()
        .map(|(path, branch)| json!({ "path": path, "branch": branch }))
        .collect()
}

/// `workspace.openFile { path, line?, column?, preview? }`: the file in the
/// app's file editor in the focused window; `line` and `column` count from
/// 1 (the column in characters).
fn open_file(request: Request, cx: &mut App) {
    let parsed = (|| {
        let raw = request.str_param("path")?;
        let (path, checkout) = project_path(&raw, cx)?;
        if !path.is_file() {
            return Err(WireError::new(
                ErrorCode::NotFound,
                format!("{raw} is not a file"),
            ));
        }
        let line = count_param(&request, "line")?;
        let column = count_param(&request, "column")?;
        let preview = bool_param(&request, "preview")?;
        let at = line.map(|line| (line as usize, column.unwrap_or(1) as usize));
        Ok((raw, checkout, at, preview))
    })();
    let (raw, checkout, at, preview) = match parsed {
        Ok(parsed) => parsed,
        Err(error) => return request.answer(Err(error)),
    };
    let Some(window) = focused_shell(cx) else {
        return request.answer(Err(no_window()));
    };
    let opened = window.update(cx, |shell, window, cx| {
        shell.plugin_open_file(Some(checkout.folder), raw, at, preview, window, cx)
    });
    match opened {
        Ok(()) => request.ok(json!({})),
        Err(_) => request.answer(Err(no_window())),
    }
}

/// `workspace.reveal { path }`: the file tree opens on the path's row.
fn reveal(request: Request, cx: &mut App) {
    let raw = match request.str_param("path") {
        Ok(raw) => raw,
        Err(error) => return request.answer(Err(error)),
    };
    if let Err(error) = project_path(&raw, cx) {
        return request.answer(Err(error));
    }
    if !Path::new(&raw).exists() {
        return request.fail(ErrorCode::NotFound, format!("{raw} does not exist"));
    }
    let Some(window) = focused_shell(cx) else {
        return request.answer(Err(no_window()));
    };
    match window.update(cx, |shell, window, cx| {
        shell.plugin_reveal(&raw, window, cx)
    }) {
        Ok(()) => request.ok(json!({})),
        Err(_) => request.answer(Err(no_window())),
    }
}

/// `workspace.openUrl { url, background? }` → `{ tab }`: an http(s) page as
/// a browser tab of the project in front; `tab` is its pane id.
fn open_url(request: Request, cx: &mut App) {
    let parsed = (|| {
        let raw = request.str_param("url")?;
        let url = url::Url::parse(&raw).map_err(|error| {
            WireError::new(
                ErrorCode::InvalidParams,
                format!("\"url\" is not a URL: {error}"),
            )
        })?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(WireError::new(
                ErrorCode::InvalidParams,
                "\"url\" must be an http or https URL",
            ));
        }
        Ok((url.to_string(), bool_param(&request, "background")?))
    })();
    let (url, background) = match parsed {
        Ok(parsed) => parsed,
        Err(error) => return request.answer(Err(error)),
    };
    let Some(window) = focused_shell(cx) else {
        return request.answer(Err(no_window()));
    };
    // The request moves into `done`; a window that is gone drops it, which
    // answers `unavailable`.
    let done: Box<dyn FnOnce(i64)> = Box::new(move |pane| request.ok(json!({ "tab": pane })));
    let _ = window.update(cx, |shell, window, cx| {
        shell.plugin_open_url(url, background, window, cx, done)
    });
}

/// The open projects the last frame showed, to tell additions and removals.
static PROJECTS: Mutex<Option<Vec<String>>> = Mutex::new(None);

/// The shell's frame hook (through `code_shell::context`): `project.added`
/// and `project.removed` for what changed since the last call. The first
/// call only records the projects the app started with.
pub(crate) fn sync_projects(projects: &[String], cx: &mut App) {
    let Ok(mut known) = PROJECTS.lock() else {
        return;
    };
    if known.is_none() {
        *known = Some(projects.to_vec());
        return;
    }
    let Some(before) = known.as_mut() else {
        return;
    };
    if before.as_slice() == projects {
        return;
    }
    let added: Vec<String> = (projects.iter())
        .filter(|project| !before.contains(project))
        .cloned()
        .collect();
    let removed: Vec<String> = (before.iter())
        .filter(|project| !projects.contains(project))
        .cloned()
        .collect();
    *before = projects.to_vec();
    drop(known);
    if added.is_empty() && removed.is_empty() {
        return;
    }
    // Delivering may start workers: after the shell's frame.
    cx.defer(move |cx| {
        for project in added {
            crate::plugin_workers::emit("project.added", json!({ "project": project }), cx);
        }
        for project in removed {
            crate::plugin_workers::emit("project.removed", json!({ "project": project }), cx);
        }
    });
}
