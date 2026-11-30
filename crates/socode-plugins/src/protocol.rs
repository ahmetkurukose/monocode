//! The plugin protocol's envelope and errors (docs/native/plugins/protocol.md
//! §2–§3). One envelope on every transport between SOCode and `script` or
//! `native` workers: `req`, `res`, `evt`, `cancel`, framed like LSP.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PROTOCOL: u32 = 1;
pub const ENVELOPE: u32 = 1;

/// Largest frame a worker may send with a request or event.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// Largest frame carrying a result (and `ui.render`, `stream.data`).
pub const MAX_RESULT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum Message {
    Req {
        v: u32,
        id: u64,
        method: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        params: Option<Value>,
        /// The plugin a multiplexed frame belongs to (`plugin-host`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin: Option<String>,
    },
    Res {
        v: u32,
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        result: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<WireError>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin: Option<String>,
    },
    Evt {
        v: u32,
        event: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin: Option<String>,
    },
    Cancel {
        v: u32,
        id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin: Option<String>,
    },
}

impl Message {
    pub fn request(id: u64, method: &str, params: Value) -> Self {
        Message::Req {
            v: ENVELOPE,
            id,
            method: method.to_owned(),
            params: Some(params),
            plugin: None,
        }
    }

    pub fn ok(id: u64, result: Value) -> Self {
        Message::Res {
            v: ENVELOPE,
            id,
            result: Some(result),
            error: None,
            plugin: None,
        }
    }

    pub fn err(id: u64, error: WireError) -> Self {
        Message::Res {
            v: ENVELOPE,
            id,
            result: None,
            error: Some(error),
            plugin: None,
        }
    }

    pub fn event(event: &str, payload: Value) -> Self {
        Message::Evt {
            v: ENVELOPE,
            event: event.to_owned(),
            payload: Some(payload),
            plugin: None,
        }
    }

    pub fn cancel(id: u64) -> Self {
        Message::Cancel {
            v: ENVELOPE,
            id,
            plugin: None,
        }
    }

    /// The plugin a multiplexed frame belongs to.
    pub fn plugin(&self) -> Option<&str> {
        match self {
            Message::Req { plugin, .. }
            | Message::Res { plugin, .. }
            | Message::Evt { plugin, .. }
            | Message::Cancel { plugin, .. } => plugin.as_deref(),
        }
    }

    /// The same message addressed to `key` (one `plugin-host` pipe carries
    /// several plugins).
    pub fn with_plugin(mut self, key: &str) -> Self {
        match &mut self {
            Message::Req { plugin, .. }
            | Message::Res { plugin, .. }
            | Message::Evt { plugin, .. }
            | Message::Cancel { plugin, .. } => *plugin = Some(key.to_owned()),
        }
        self
    }

    /// Parses one frame's body. A wrong envelope version, an unknown kind or
    /// unknown fields are protocol errors (the connection closes).
    pub fn parse(body: &[u8]) -> Result<Self, String> {
        let message: Message =
            serde_json::from_slice(body).map_err(|e| format!("not a protocol message: {e}"))?;
        let v = match &message {
            Message::Req { v, .. }
            | Message::Res { v, .. }
            | Message::Evt { v, .. }
            | Message::Cancel { v, .. } => *v,
        };
        if v != ENVELOPE {
            return Err(format!("envelope version {v} is not {ENVELOPE}"));
        }
        if let Message::Res { result, error, .. } = &message
            && result.is_some() == error.is_some()
        {
            return Err("a response carries exactly one of result and error".into());
        }
        Ok(message)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }
}

/// The closed set of error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    InvalidParams,
    UnknownMethod,
    CapabilityDenied,
    ConsentRequired,
    NotPermitted,
    NotFound,
    Conflict,
    Timeout,
    RateLimited,
    TooLarge,
    Unavailable,
    Cancelled,
    ActionFailed,
}

impl ErrorCode {
    pub fn retryable(self) -> bool {
        matches!(
            self,
            ErrorCode::Conflict
                | ErrorCode::Timeout
                | ErrorCode::RateLimited
                | ErrorCode::Unavailable
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireError {
    #[serde(deserialize_with = "code_or_action_failed")]
    pub code: ErrorCode,
    pub message: String,
    #[serde(default)]
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// A worker sending a code outside the set has it rewritten to
/// `action_failed`.
fn code_or_action_failed<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ErrorCode, D::Error> {
    let value = Value::deserialize(d)?;
    Ok(serde_json::from_value(value).unwrap_or(ErrorCode::ActionFailed))
}

impl WireError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retryable: code.retryable(),
            retry_after_ms: None,
            data: None,
        }
    }
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({:?})", self.message, self.code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_trips_every_kind() {
        for message in [
            Message::request(1, "storage.get", json!({"key": "x"})),
            Message::ok(1, json!({"value": 1})),
            Message::err(2, WireError::new(ErrorCode::CapabilityDenied, "no")),
            Message::event("log", json!({"level": "info", "message": "hi"})),
            Message::cancel(3),
        ] {
            assert_eq!(Message::parse(&message.to_bytes()).unwrap(), message);
        }
        let wire = String::from_utf8(Message::cancel(3).to_bytes()).unwrap();
        assert_eq!(wire, r#"{"kind":"cancel","v":1,"id":3}"#);
    }

    #[test]
    fn refuses_what_is_not_the_protocol() {
        assert!(Message::parse(br#"{"kind":"req","v":2,"id":1,"method":"x"}"#).is_err());
        assert!(Message::parse(br#"{"kind":"req","v":1,"id":1,"method":"x","extra":1}"#).is_err());
        assert!(Message::parse(br#"{"kind":"res","v":1,"id":1}"#).is_err());
        assert!(Message::parse(br#"{"kind":"ping","v":1}"#).is_err());
    }

    #[test]
    fn unknown_error_codes_become_action_failed() {
        let message =
            Message::parse(br#"{"kind":"res","v":1,"id":1,"error":{"code":"boom","message":"m"}}"#)
                .unwrap();
        let Message::Res {
            error: Some(error), ..
        } = message
        else {
            panic!()
        };
        assert_eq!(error.code, ErrorCode::ActionFailed);
        assert!(ErrorCode::Timeout.retryable());
    }
}
