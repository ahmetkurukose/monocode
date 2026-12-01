//! The host API's spec table (docs/native/plugins/host-api.md): every method
//! a worker may call, with the capability it needs, the tiers that may call
//! it and whether it changes something. The gate every call passes reads
//! this table; docs and SDK typings are to be generated from it.

use serde_json::Value;

use crate::Tier;
use crate::capabilities::{Capability, Kind};
use crate::protocol::{ErrorCode, WireError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Method {
    pub name: &'static str,
    /// `None`: no capability (the method acts on what the plugin declared).
    pub capability: Option<Kind>,
    /// Lowest tier that may call it (`script` covers `native` too).
    pub min_tier: Tier,
    pub mutation: bool,
    /// The SOCode version that first serves it.
    pub since: &'static str,
}

const fn method(name: &'static str, capability: Option<Kind>, mutation: bool) -> Method {
    Method {
        name,
        capability,
        min_tier: Tier::Script,
        mutation,
        since: "0.16.0",
    }
}

/// API 1 as served today. Methods in host-api.md that are not here answer
/// `unknown_method` until they land.
pub const METHODS: &[Method] = &[
    method("workspace.readContext", Some(Kind::WorkspaceRead), false),
    method("notifications.show", Some(Kind::NotificationsShow), false),
    method("clipboard.write", Some(Kind::ClipboardWrite), true),
    method("storage.get", Some(Kind::Storage), false),
    method("storage.set", Some(Kind::Storage), true),
    method("storage.delete", Some(Kind::Storage), true),
    method("storage.keys", Some(Kind::Storage), false),
    method("settings.get", Some(Kind::Settings), false),
    method("statusItem.update", None, true),
    method("fs.stat", Some(Kind::FsRead), false),
    method("fs.readDir", Some(Kind::FsRead), false),
    method("fs.readText", Some(Kind::FsRead), false),
    method("fs.readBytes", Some(Kind::FsRead), false),
    method("fs.writeText", Some(Kind::FsWrite), true),
    method("fs.writeBytes", Some(Kind::FsWrite), true),
    method("fs.rename", Some(Kind::FsWrite), true),
    method("fs.delete", Some(Kind::FsWrite), true),
    method("net.fetch", Some(Kind::Net), true),
    method("process.run", Some(Kind::ProcessRun), true),
    method("secrets.get", Some(Kind::Secrets), false),
    method("secrets.set", Some(Kind::Secrets), true),
    method("secrets.delete", Some(Kind::Secrets), true),
    // Served by the app's UI side (`monocode-gpui` `plugin_api`).
    method("project.list", Some(Kind::WorkspaceRead), false),
    method("workspace.openFile", Some(Kind::WorkspaceWrite), true),
    method("workspace.reveal", Some(Kind::WorkspaceWrite), true),
    method("workspace.openUrl", Some(Kind::BrowserOpen), true),
    method("terminal.open", Some(Kind::TerminalOpen), true),
    // `terminal:open` (own terminals) or `terminal:read` (all): the
    // handler decides.
    method("terminal.list", None, false),
    // `terminal:open` for its own terminals, `terminal:send` for others.
    method("terminal.send", None, true),
    method("terminal.read", Some(Kind::TerminalRead), false),
    method("terminal.focus", Some(Kind::TerminalOpen), true),
    method("terminal.close", Some(Kind::TerminalOpen), true),
    method("run.list", Some(Kind::RunRead), false),
    method("run.output", Some(Kind::RunRead), false),
    method("run.start", Some(Kind::RunControl), true),
    method("run.stop", Some(Kind::RunControl), true),
    method("code.diagnostics", Some(Kind::CodeRead), false),
    method("code.symbols", Some(Kind::CodeRead), false),
    method("code.definition", Some(Kind::CodeRead), false),
    method("code.references", Some(Kind::CodeRead), false),
    method("code.hover", Some(Kind::CodeRead), false),
    method("editor.documents", Some(Kind::EditorRead), false),
    method("editor.read", Some(Kind::EditorRead), false),
    method("editor.edit", Some(Kind::EditorWrite), true),
    method("editor.decorate", Some(Kind::EditorWrite), true),
    method("agents.providers", Some(Kind::AgentRead), false),
    method("agents.sessions", Some(Kind::AgentRead), false),
    method("agents.launch", Some(Kind::AgentLaunch), true),
    method("agents.send", Some(Kind::AgentLaunch), true),
    // Views (P3): streams feed `LogView`, `Table` and `Terminal`; dialogs
    // and confirms are modal over the view that asks.
    method("stream.open", None, false),
    method("ui.dialog", None, false),
    method("ui.confirm", None, false),
];

/// Namespaces whose methods the app's UI side serves (on its main thread).
pub const UI_NAMESPACES: &[&str] = &[
    "stream.",
    "ui.",
    "project.",
    "workspace.",
    "terminal.",
    "run.",
    "code.",
    "editor.",
    "agents.",
];

/// Whether the app's UI side serves `method` (everything else is served
/// by `plugin_host` itself).
pub fn served_by_ui(method: &str) -> bool {
    method != "workspace.readContext" && UI_NAMESPACES.iter().any(|ns| method.starts_with(ns))
}

pub fn find(name: &str) -> Option<&'static Method> {
    METHODS.iter().find(|m| m.name == name)
}

/// The names served, for `init` (so `host.has` needs no round trip).
pub fn names() -> Vec<&'static str> {
    METHODS.iter().map(|m| m.name).collect()
}

/// Gate 1–4 of every call: the method exists, the tier may call it, and the
/// capability is granted. Params, scopes and the side effect are the
/// handler's.
pub fn gate(name: &str, tier: Tier, granted: &[Capability]) -> Result<&'static Method, WireError> {
    let Some(method) = find(name) else {
        return Err(WireError::new(
            ErrorCode::UnknownMethod,
            format!("SOCode does not serve \"{name}\""),
        ));
    };
    if tier < method.min_tier {
        return Err(WireError::new(
            ErrorCode::NotPermitted,
            format!("\"{name}\" is not available to {} plugins", tier.as_str()),
        ));
    }
    if let Some(kind) = method.capability
        && !granted.iter().any(|c| c.kind == kind)
    {
        return Err(WireError::new(
            ErrorCode::CapabilityDenied,
            format!("\"{name}\" needs the {} capability", kind.name()),
        ));
    }
    Ok(method)
}

/// The capability an event needs (host-api.md §4): `Some(None)` for one
/// anyone may receive, `None` for an event API 1 does not have.
pub fn event_capability(event: &str) -> Option<Option<Kind>> {
    Some(match event {
        "workspace.changed" | "project.added" | "project.removed" => Some(Kind::WorkspaceRead),
        "editor.opened" | "editor.saved" | "editor.closed" => Some(Kind::EditorRead),
        "code.diagnosticsChanged" => Some(Kind::CodeRead),
        "run.started" | "run.finished" => Some(Kind::RunRead),
        "agent.statusChanged" => Some(Kind::AgentRead),
        "theme.changed" => None,
        _ => return None,
    })
}

/// Whether a plugin granted `granted` may receive `event`.
pub fn may_receive(event: &str, granted: &[Capability]) -> bool {
    match event_capability(event) {
        Some(Some(kind)) => granted.iter().any(|c| c.kind == kind),
        Some(None) => true,
        None => false,
    }
}

/// A required string parameter.
pub fn param_str<'a>(params: &'a Value, name: &str) -> Result<&'a str, WireError> {
    params.get(name).and_then(Value::as_str).ok_or_else(|| {
        WireError::new(
            ErrorCode::InvalidParams,
            format!("\"{name}\" must be a string"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_checks_method_tier_and_capability() {
        let storage = [Capability::new(Kind::Storage)];
        assert!(gate("storage.get", Tier::Native, &storage).is_ok());
        assert_eq!(
            gate("storage.get", Tier::Native, &[]).unwrap_err().code,
            ErrorCode::CapabilityDenied
        );
        assert_eq!(
            gate("storage.get", Tier::Web, &storage).unwrap_err().code,
            ErrorCode::NotPermitted
        );
        assert_eq!(
            gate("made.up", Tier::Native, &storage).unwrap_err().code,
            ErrorCode::UnknownMethod
        );
        assert!(gate("statusItem.update", Tier::Script, &[]).is_ok());
    }

    #[test]
    fn every_event_has_its_capability() {
        for event in crate::contributions::EVENTS {
            assert!(event_capability(event).is_some(), "{event}");
        }
        let workspace = [Capability::new(Kind::WorkspaceRead)];
        assert!(may_receive("workspace.changed", &workspace));
        assert!(!may_receive("editor.saved", &workspace));
        assert!(may_receive("theme.changed", &[]));
        assert!(!may_receive("made.up", &workspace));
    }

    #[test]
    fn names_are_unique() {
        let mut names = names();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), METHODS.len());
    }
}
