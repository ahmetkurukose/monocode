//! `secrets.*` (host-api.md "storage, secrets, settings"): keychain items in
//! the service `dev.usemono.gpui.plugins`, account `<key>/<name>`. The names
//! a plugin keeps are listed in its data folder so the count can be bounded
//! and an uninstall can remove them.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use socode_plugins::host_api::param_str;
use socode_plugins::protocol::{ErrorCode, WireError};

use super::scope::invalid;

pub const SERVICE: &str = "dev.usemono.gpui.plugins";
pub const MAX_SECRET_BYTES: usize = 16 * 1024;
pub const MAX_SECRETS: usize = 64;

fn index_path(data_dir: &Path) -> PathBuf {
    data_dir.join("secrets.json")
}

pub(crate) fn names(data_dir: &Path) -> Vec<String> {
    std::fs::read(index_path(data_dir))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_names(data_dir: &Path, names: &[String]) -> Result<(), WireError> {
    std::fs::create_dir_all(data_dir).map_err(|e| failed(e.to_string()))?;
    let bytes = serde_json::to_vec(names).map_err(|e| failed(e.to_string()))?;
    socode_plugins::lockfile::write_atomic(&index_path(data_dir), &bytes)
        .map_err(|e| failed(e.message))
}

fn failed(message: impl Into<String>) -> WireError {
    WireError::new(ErrorCode::ActionFailed, message)
}

fn entry(key: &str, name: &str) -> Result<keyring::Entry, WireError> {
    crate::credentials::entry(SERVICE, &format!("{key}/{name}"))
        .map_err(|e| failed(format!("the keychain is unavailable: {e}")))
}

fn check_name(name: &str) -> Result<(), WireError> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(invalid(
            "\"name\" is 1–128 letters, digits, \".\", \"_\" or \"-\"",
        ))
    }
}

pub fn call(key: &str, data_dir: &Path, method: &str, params: &Value) -> Result<Value, WireError> {
    let name = param_str(params, "name")?;
    check_name(name)?;
    match method {
        "secrets.get" => match entry(key, name)?.get_password() {
            Ok(value) => Ok(json!({ "value": value })),
            Err(keyring::Error::NoEntry) => Ok(json!({ "value": null })),
            Err(e) => Err(failed(format!("the keychain refused: {e}"))),
        },
        "secrets.set" => {
            let value = param_str(params, "value")?;
            if value.len() > MAX_SECRET_BYTES {
                return Err(WireError::new(
                    ErrorCode::TooLarge,
                    "A secret is at most 16 KiB.",
                ));
            }
            let mut known = names(data_dir);
            if !known.iter().any(|n| n == name) {
                if known.len() >= MAX_SECRETS {
                    return Err(WireError::new(
                        ErrorCode::TooLarge,
                        "A plugin keeps at most 64 secrets.",
                    ));
                }
                known.push(name.to_owned());
                save_names(data_dir, &known)?;
            }
            entry(key, name)?
                .set_password(value)
                .map_err(|e| failed(format!("the keychain refused: {e}")))?;
            Ok(json!({}))
        }
        "secrets.delete" => {
            match entry(key, name)?.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(e) => return Err(failed(format!("the keychain refused: {e}"))),
            }
            let mut known = names(data_dir);
            known.retain(|n| n != name);
            save_names(data_dir, &known)?;
            Ok(json!({}))
        }
        _ => Err(WireError::new(ErrorCode::UnknownMethod, method.to_owned())),
    }
}

/// Removes every secret a plugin kept (on uninstall).
pub fn forget_all(key: &str, data_dir: &Path) {
    for name in names(data_dir) {
        if let Ok(entry) = entry(key, &name) {
            let _ = entry.delete_credential();
        }
    }
    let _ = std::fs::remove_file(index_path(data_dir));
}
