//! Plugin keybindings scoped to a view (ui.md §9, contribution-points.md
//! §3): `{ "key": "l", "command": "logs.open", "when": "view:launchpad" }`
//! binds `l` in the key context `plugin:<key>/launchpad` only, so single
//! keys never reach the editor or a terminal, and a text control inside the
//! view still types them. A key runs the command in the plugin's worker as
//! `command.invoke` with the view's id.

use std::rc::Rc;
use std::sync::{LazyLock, Mutex};

use gpui::{App, KeyBinding, KeyBindingContextPredicate};
use serde_json::{Value, json};

/// A plugin command bound to a key in one of its views.
#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = plugin_views, no_json)]
pub(crate) struct RunViewCommand {
    /// The plugin's key.
    pub key: String,
    pub command: String,
}

/// The key context the app's text controls add: a binding without a
/// modifier gives way to typing there.
const TEXT_CONTEXT: &str = "Composer";

/// One binding as the keymap gets it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Spec {
    /// `plugin:<key>/<view id>`.
    context: String,
    keys: String,
    key: String,
    command: String,
}

/// The bindings the keymap was last built with.
static APPLIED: LazyLock<Mutex<Vec<Spec>>> = LazyLock::new(Default::default);

/// Whether the first keystroke of `keys` has a modifier.
fn has_modifier(keys: &str) -> bool {
    const MODIFIERS: [&str; 12] = [
        "cmd",
        "ctrl",
        "alt",
        "shift",
        "fn",
        "super",
        "win",
        "secondary",
        "platform",
        "control",
        "option",
        "command",
    ];
    let Some(first) = keys.split_whitespace().next() else {
        return false;
    };
    let parts: Vec<&str> = first.split('-').collect();
    parts.len() > 1
        && parts[..parts.len() - 1]
            .iter()
            .all(|part| MODIFIERS.contains(part))
}

/// View-scoped command bindings of active plugins, in plugin order. Within
/// one view's context the first binding of a chord keeps it.
fn specs(cx: &App) -> Vec<Spec> {
    let Some(plugins) = cx.try_global::<crate::plugins::Plugins>() else {
        return Vec::new();
    };
    let mut specs: Vec<Spec> = Vec::new();
    for plugin in plugins.list.iter().filter(|p| p.active()) {
        let Some(manifest) = plugin.manifest() else {
            continue;
        };
        if !manifest.execution.has_worker() {
            continue;
        }
        let contributes = &manifest.contributes;
        for binding in &contributes.keybindings {
            let (Some(command), Some(when)) = (&binding.command, &binding.when) else {
                continue;
            };
            let Some(view) = when.strip_prefix("view:") else {
                continue;
            };
            let known = contributes.modes.iter().any(|m| m.id == view)
                || contributes.panels.iter().any(|p| p.id == view);
            if !known || !contributes.commands.iter().any(|c| c.id == *command) {
                continue;
            }
            let spec = Spec {
                context: format!("plugin:{}/{view}", plugin.key()),
                keys: binding.key.clone(),
                key: plugin.key().to_owned(),
                command: command.clone(),
            };
            if specs
                .iter()
                .any(|s| s.context == spec.context && s.keys == spec.keys)
            {
                log::warn!(
                    "plugins: {} binds {} twice in {}; the first is kept",
                    spec.key,
                    spec.keys,
                    spec.context
                );
                continue;
            }
            specs.push(spec);
        }
    }
    specs
}

/// Whether active plugins' view bindings changed since the keymap was
/// built (`settings/keymap.rs` rebuilds then).
pub(crate) fn changed(cx: &App) -> bool {
    APPLIED.lock().map_or(true, |applied| *applied != specs(cx))
}

/// The key bindings of active plugins' views, for the keymap. Records them
/// as applied.
pub(crate) fn bindings(cx: &App) -> Vec<KeyBinding> {
    let specs = specs(cx);
    let mut bindings = Vec::new();
    for spec in &specs {
        let in_view = KeyBindingContextPredicate::Identifier(spec.context.clone().into());
        // A key without a modifier gives way to a text control in the view.
        let predicate = if has_modifier(&spec.keys) {
            in_view
        } else {
            KeyBindingContextPredicate::And(
                Box::new(in_view),
                Box::new(KeyBindingContextPredicate::Not(Box::new(
                    KeyBindingContextPredicate::Identifier(TEXT_CONTEXT.into()),
                ))),
            )
        };
        let action = RunViewCommand {
            key: spec.key.clone(),
            command: spec.command.clone(),
        };
        match KeyBinding::load(
            &spec.keys,
            Box::new(action),
            Some(Rc::new(predicate)),
            false,
            None,
            &gpui::DummyKeyboardMapper,
        ) {
            Ok(binding) => bindings.push(binding),
            Err(_) => log::warn!(
                "plugins: {} has an unreadable shortcut \"{}\"",
                spec.key,
                spec.keys
            ),
        }
    }
    if let Ok(mut applied) = APPLIED.lock() {
        *applied = specs;
    }
    bindings
}

/// Runs `command` of plugin `key` for a key pressed in view `view`
/// (`command.invoke` with the view's id); the answer's `message` shows as a
/// notice.
pub(crate) fn invoke_in_view(key: String, command: String, view: String, cx: &mut App) {
    let context = json!({
        "project": crate::plugin_workers::current_project().unwrap_or_default(),
    });
    crate::plugin_workers::ensure(key.clone(), cx, move |worker, cx| {
        let worker = match worker {
            Ok(worker) => worker,
            Err(error) => return notice(error, cx),
        };
        let params = json!({
            "command": command,
            "context": context,
            "view": view,
            "path": Value::Null,
        });
        let run = cx.background_executor().spawn(async move {
            worker.request(
                "command.invoke",
                params,
                monocode_core::plugin_worker::REQUEST_TIMEOUT,
            )
        });
        cx.spawn(async move |cx| {
            let result = run.await;
            cx.update(|cx| match result {
                Ok(answer) => {
                    if let Some(message) = answer["message"].as_str().filter(|m| !m.is_empty()) {
                        let name = crate::plugin_workers::plugin_name(&key, cx);
                        info(name, message.to_owned(), cx);
                    }
                }
                Err(error) => notice(error.message, cx),
            });
        })
        .detach();
    });
}

fn info(heading: String, message: String, cx: &mut App) {
    if let Some(window) = cx.windows().first().copied() {
        let _ = window.update(cx, |_, window, cx| {
            crate::code_shell::context::plugin_notice(heading, message, window, cx)
        });
    }
}

fn notice(text: String, cx: &mut App) {
    if let Some(window) = cx.windows().first().copied() {
        let _ = window.update(cx, |_, window, cx| {
            crate::code_shell::context::notice(text, window, cx)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_without_a_modifier_is_bare() {
        assert!(!has_modifier("l"));
        assert!(!has_modifier("g g"));
        assert!(has_modifier("cmd-shift-p"));
        assert!(has_modifier("ctrl-1"));
        assert!(!has_modifier("-"));
    }
}
