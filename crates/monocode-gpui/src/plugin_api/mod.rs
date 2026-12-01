//! Host methods the app's UI side serves to plugin workers
//! (docs/native/plugins/host-api.md §3): the workspace and projects,
//! terminals, runs, code intelligence, editors and agents. Calls arrive
//! here on the main thread after `monocode_core::plugin_host` passed the
//! gate (method, tier, capability); each namespace's module checks its
//! params and scopes and answers the request, now or later.

mod agents;
mod code;
mod editor;
mod run;
mod terminal;
mod workspace;

pub(crate) use run::init as init_run_events;
pub(crate) use workspace::sync_projects;

use std::sync::mpsc::Sender;

use gpui::App;
use monocode_core::plugin_host::Granted;
use monocode_core::plugins::socode_plugins::capabilities::Kind;
use monocode_core::plugins::socode_plugins::protocol::{ErrorCode, WireError};
use serde_json::Value;

/// One host call from a plugin, answered exactly once (dropping it unanswered
/// fails the call with `unavailable`).
pub(crate) struct Request {
    /// The plugin's key (`local.todo`).
    pub key: String,
    pub method: String,
    pub params: Value,
    /// What its approved manifest grants.
    pub granted: Granted,
    reply: Sender<Result<Value, WireError>>,
}

impl Request {
    pub(crate) fn new(
        key: String,
        method: String,
        params: Value,
        granted: Granted,
        reply: Sender<Result<Value, WireError>>,
    ) -> Self {
        Self {
            key,
            method,
            params,
            granted,
            reply,
        }
    }

    pub(crate) fn answer(self, result: Result<Value, WireError>) {
        let _ = self.reply.send(result);
    }

    pub(crate) fn ok(self, value: Value) {
        self.answer(Ok(value));
    }

    pub(crate) fn fail(self, code: ErrorCode, message: impl Into<String>) {
        self.answer(Err(WireError::new(code, message)));
    }

    /// Whether the plugin holds a capability of `kind`.
    pub(crate) fn has(&self, kind: Kind) -> bool {
        self.granted.capabilities.iter().any(|c| c.kind == kind)
    }

    /// A required string param, or the request fails with `invalid_params`.
    pub(crate) fn str_param(&self, name: &str) -> Result<String, WireError> {
        self.params
            .get(name)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                WireError::new(
                    ErrorCode::InvalidParams,
                    format!("\"{name}\" must be a string"),
                )
            })
    }

    /// Fails the request as not served (a method this namespace lacks).
    pub(crate) fn unknown(self) {
        let method = self.method.clone();
        self.fail(
            ErrorCode::UnknownMethod,
            format!("SOCode does not serve \"{method}\" yet"),
        );
    }
}

/// Routes a call to its namespace.
pub(crate) fn call(request: Request, cx: &mut App) {
    let namespace = request.method.split('.').next().unwrap_or_default();
    match namespace {
        "project" | "workspace" => workspace::call(request, cx),
        "terminal" => terminal::call(request, cx),
        "run" => run::call(request, cx),
        "code" => code::call(request, cx),
        "editor" => editor::call(request, cx),
        "agents" => agents::call(request, cx),
        "stream" => crate::plugin_views::streams::open(request, cx),
        "ui" => crate::plugin_views::dialogs::call(request, cx),
        _ => request.unknown(),
    }
}
