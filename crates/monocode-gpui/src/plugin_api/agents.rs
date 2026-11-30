//! `agents.*` host methods (docs/native/plugins/host-api.md §3).
//!
//! `agents.providers` is answered here; the rest need the shell's sessions
//! and are served by `shell/plugin_agents.rs`, which also emits
//! `agent.statusChanged`. Plugins see sessions, their metadata and status,
//! never conversation contents (security.md).

use gpui::App;
use monocode_core::plugins::socode_plugins::protocol::ErrorCode;
use monocode_core::provider::Kind;
use serde_json::{Value, json};

use super::Request;

pub(super) fn call(request: Request, cx: &mut App) {
    match request.method.as_str() {
        "agents.providers" => providers(request, cx),
        "agents.sessions" | "agents.launch" | "agents.send" => on_shell(request, cx),
        _ => request.unknown(),
    }
}

/// Every provider SOCode knows, and whether its CLI is found (looking runs
/// off the main thread: it reads the file system).
fn providers(request: Request, cx: &mut App) {
    cx.background_executor()
        .spawn(async move {
            let providers: Vec<Value> = Kind::ALL
                .into_iter()
                .map(|kind| {
                    json!({
                        "kind": kind.id(),
                        "name": kind.label(),
                        "available": monocode_core::provider::resolve(kind).is_some(),
                    })
                })
                .collect();
            request.ok(json!({ "providers": providers }));
        })
        .detach();
}

/// Hands the call to the shell; before its window has drawn there is none.
fn on_shell(request: Request, cx: &mut App) {
    let mut pending = Some(request);
    crate::code_shell::in_window(cx, |window, cx| {
        crate::code_shell::with_shell(window, cx, |shell, window, cx| {
            if let Some(request) = pending.take() {
                shell.plugin_agents_call(request, window, cx);
            }
        })
    });
    if let Some(request) = pending {
        request.fail(ErrorCode::Unavailable, "SOCode's window is not open yet");
    }
}
