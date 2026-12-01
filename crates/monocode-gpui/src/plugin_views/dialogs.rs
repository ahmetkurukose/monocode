//! `ui.confirm` and `ui.dialog` (ui.md §1, host-api.md §3): host-drawn
//! modals over the app window, through the app's standard prompt card
//! (`crate::modal::prompt_builder` renders every `window.prompt`).
//!
//! - `ui.confirm { title, body? | message?, confirm? | confirmLabel?,
//!   cancel?, tone? }` → `{ confirmed }`. One at a time per plugin.
//! - `ui.dialog { title, message?, actions? }` → `{ action }`: `actions`
//!   are `[{ id, label }]` (or plain strings); the first is the default
//!   (Return). A Cancel button is added unless an action has the id
//!   `cancel`; Escape, the scrim and Cancel answer `{ action: null }` (or
//!   `"cancel"` for the plugin's own). Dialogs that draw a node `tree`
//!   come later: a `tree` is refused with `invalid_params`.
//!
//! The host's own wording frames the plugin's text: the plugin's name is
//! always shown, so a dialog cannot pass for SOCode's own.
//!
//! Other `ui.*` methods are not served here yet.

use std::collections::HashSet;

use gpui::{AnyWindowHandle, App, Global, PromptButton, PromptLevel};
use monocode_core::plugins::socode_plugins::protocol::ErrorCode;
use serde_json::{Value, json};
use socode_plugins::ui::limits::{MAX_LABEL_BYTES, MAX_TEXT_BYTES};

use crate::plugin_api::Request;

/// Plugins with a confirm on screen (one at a time each).
#[derive(Default)]
struct Confirming(HashSet<String>);
impl Global for Confirming {}

/// Most buttons a dialog shows, Cancel included.
const MAX_ACTIONS: usize = 4;

pub(crate) fn call(request: Request, cx: &mut App) {
    match request.method.as_str() {
        "ui.confirm" => confirm(request, cx),
        "ui.dialog" => dialog(request, cx),
        _ => request.unknown(),
    }
}

/// `text` cut to at most `max` bytes on a character boundary.
fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// An optional string param, under any of `names`.
fn text_param(request: &Request, names: &[&str]) -> Option<String> {
    names
        .iter()
        .find_map(|name| request.params.get(*name).and_then(Value::as_str))
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// The window a dialog opens over: the active one, else any.
fn target_window(cx: &App) -> Option<AnyWindowHandle> {
    cx.active_window()
        .or_else(|| cx.windows().into_iter().next())
}

fn level(tone: Option<&str>) -> PromptLevel {
    match tone {
        Some("danger") => PromptLevel::Critical,
        Some("warning") => PromptLevel::Warning,
        _ => PromptLevel::Info,
    }
}

/// The detail under the title: the plugin's text, then whose it is.
fn detail(body: Option<String>, key: &str, cx: &App) -> String {
    let name = crate::plugin_views::render::content::plugin_name(key, cx);
    match body {
        Some(body) => format!("{}\n\nFrom the plugin {name}.", clip(&body, MAX_TEXT_BYTES)),
        None => format!("From the plugin {name}."),
    }
}

/// Shows the prompt; `answer` hears the chosen button's index, or `None`
/// when the window went away.
fn ask(
    request: Request,
    level: PromptLevel,
    title: String,
    detail: String,
    buttons: Vec<PromptButton>,
    cx: &mut App,
    answer: impl FnOnce(Request, Option<usize>, &mut App) + 'static,
) {
    let Some(window) = target_window(cx) else {
        return request.fail(ErrorCode::Unavailable, "SOCode has no window to show it in");
    };
    let shown = window.update(cx, |_, window, cx| {
        window.prompt(level, &title, Some(&detail), &buttons, cx)
    });
    let receiver = match shown {
        Ok(receiver) => receiver,
        Err(_) => {
            return request.fail(ErrorCode::Unavailable, "SOCode has no window to show it in");
        }
    };
    cx.spawn(async move |cx| {
        let choice = receiver.await.ok();
        cx.update(|cx| answer(request, choice, cx));
    })
    .detach();
}

fn confirm(request: Request, cx: &mut App) {
    let title = match request.str_param("title") {
        Ok(title) => clip(title.trim(), MAX_LABEL_BYTES),
        Err(error) => return request.answer(Err(error)),
    };
    let key = request.key.clone();
    if cx
        .try_global::<Confirming>()
        .is_some_and(|open| open.0.contains(&key))
    {
        return request.fail(
            ErrorCode::Conflict,
            "a confirm from this plugin is already open",
        );
    }
    let body = text_param(&request, &["body", "message"]);
    let confirm = text_param(&request, &["confirm", "confirmLabel"])
        .map_or_else(|| "OK".to_owned(), |l| clip(&l, MAX_LABEL_BYTES));
    let cancel = text_param(&request, &["cancel", "cancelLabel"])
        .map_or_else(|| "Cancel".to_owned(), |l| clip(&l, MAX_LABEL_BYTES));
    let tone = request
        .params
        .get("tone")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let explained = detail(body, &key, cx);
    let buttons = vec![
        PromptButton::Other(confirm.into()),
        PromptButton::Cancel(cancel.into()),
    ];
    cx.default_global::<Confirming>().0.insert(key.clone());
    ask(
        request,
        level(tone.as_deref()),
        title,
        explained,
        buttons,
        cx,
        move |request, choice, cx| {
            cx.default_global::<Confirming>().0.remove(&key);
            request.ok(json!({ "confirmed": choice == Some(0) }));
        },
    );
}

fn dialog(request: Request, cx: &mut App) {
    if request
        .params
        .get("tree")
        .is_some_and(|tree| !tree.is_null())
    {
        return request.fail(
            ErrorCode::InvalidParams,
            "SOCode does not draw dialog trees yet; send \"title\", \"message\" and \"actions\"",
        );
    }
    let title = match request.str_param("title") {
        Ok(title) => clip(title.trim(), MAX_LABEL_BYTES),
        Err(error) => return request.answer(Err(error)),
    };
    let body = text_param(&request, &["message", "body"]);
    let mut actions: Vec<(String, String)> = Vec::new();
    if let Some(list) = request.params.get("actions") {
        let Some(list) = list.as_array() else {
            return request.fail(ErrorCode::InvalidParams, "\"actions\" must be a list");
        };
        for item in list {
            let action = match item {
                Value::String(id) => Some((id.clone(), id.clone())),
                Value::Object(fields) => fields.get("id").and_then(Value::as_str).map(|id| {
                    let label = fields.get("label").and_then(Value::as_str).unwrap_or(id);
                    (id.to_owned(), label.to_owned())
                }),
                _ => None,
            };
            let Some((id, label)) = action else {
                return request.fail(
                    ErrorCode::InvalidParams,
                    "each action must be a string or { id, label }",
                );
            };
            if id.trim().is_empty() || actions.iter().any(|(known, _)| *known == id) {
                return request.fail(
                    ErrorCode::InvalidParams,
                    "action ids must be unique and not empty",
                );
            }
            actions.push((id, clip(label.trim(), MAX_LABEL_BYTES)));
        }
    }
    if actions.is_empty() {
        actions.push(("ok".to_owned(), "OK".to_owned()));
    }
    let own_cancel = actions.iter().position(|(id, _)| id == "cancel");
    let others = actions.len() - usize::from(own_cancel.is_some());
    if others + 1 > MAX_ACTIONS {
        return request.fail(
            ErrorCode::InvalidParams,
            format!(
                "a dialog has at most {} actions besides Cancel",
                MAX_ACTIONS - 1
            ),
        );
    }
    // The plugin's actions in order, then the cancel button.
    let mut ids: Vec<Option<String>> = Vec::new();
    let mut buttons: Vec<PromptButton> = Vec::new();
    for (ix, (id, label)) in actions.iter().enumerate() {
        if Some(ix) == own_cancel {
            continue;
        }
        ids.push(Some(id.clone()));
        buttons.push(PromptButton::Other(label.clone().into()));
    }
    match own_cancel {
        Some(ix) => {
            ids.push(Some("cancel".to_owned()));
            buttons.push(PromptButton::Cancel(actions[ix].1.clone().into()));
        }
        None => {
            ids.push(None);
            buttons.push(PromptButton::Cancel("Cancel".into()));
        }
    }
    let tone = request
        .params
        .get("tone")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let explained = detail(body, &request.key.clone(), cx);
    ask(
        request,
        level(tone.as_deref()),
        title,
        explained,
        buttons,
        cx,
        move |request, choice, _| {
            // A window that went away counts as dismissed.
            let action = choice
                .and_then(|ix| ids.get(ix).cloned().flatten())
                .map_or(Value::Null, Value::String);
            request.ok(json!({ "action": action }));
        },
    );
}
