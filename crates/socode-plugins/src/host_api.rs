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
];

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
            gate("fs.delete", Tier::Native, &storage).unwrap_err().code,
            ErrorCode::UnknownMethod
        );
        assert!(gate("statusItem.update", Tier::Script, &[]).is_ok());
    }

    #[test]
    fn names_are_unique() {
        let mut names = names();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), METHODS.len());
    }
}
