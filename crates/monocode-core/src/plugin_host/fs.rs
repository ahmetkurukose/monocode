//! `fs.*` for `script` plugins (host-api.md "fs"): files inside the
//! `fs:read` and `fs:write` scopes, nothing else.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use base64::Engine as _;
use serde_json::{json, Value};
use socode_plugins::capabilities::{Capability, Kind};
use socode_plugins::host_api::param_str;
use socode_plugins::protocol::{ErrorCode, WireError};

use super::scope::{check_path, invalid, Roots};

/// Largest text `fs.readText` returns.
pub const MAX_TEXT_BYTES: u64 = 8 * 1024 * 1024;
/// Largest chunk `fs.readBytes` returns.
pub const MAX_CHUNK_BYTES: u64 = 1024 * 1024;
/// Entries `fs.readDir` lists at most.
pub const MAX_ENTRIES: usize = 10_000;

fn io(path: &Path, error: std::io::Error) -> WireError {
    let code = match error.kind() {
        std::io::ErrorKind::NotFound => ErrorCode::NotFound,
        std::io::ErrorKind::AlreadyExists => ErrorCode::Conflict,
        _ => ErrorCode::ActionFailed,
    };
    WireError::new(code, format!("{}: {error}", path.display()))
}

fn kind_of(meta: &std::fs::Metadata) -> &'static str {
    if meta.is_dir() {
        "directory"
    } else if meta.is_file() {
        "file"
    } else {
        "other"
    }
}

pub fn call(
    method: &str,
    params: &Value,
    granted: &[Capability],
    roots: &Roots,
) -> Result<Value, WireError> {
    let read = |name: &str| check_path(param_str(params, name)?, Kind::FsRead, granted, roots);
    let write = |name: &str| check_path(param_str(params, name)?, Kind::FsWrite, granted, roots);
    match method {
        "fs.stat" => {
            let path = read("path")?;
            let meta = std::fs::metadata(&path).map_err(|e| io(&path, e))?;
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as u64);
            Ok(json!({ "kind": kind_of(&meta), "size": meta.len(), "mtime": mtime }))
        }
        "fs.readDir" => {
            let path = read("path")?;
            let mut entries = Vec::new();
            for entry in std::fs::read_dir(&path).map_err(|e| io(&path, e))? {
                let entry = entry.map_err(|e| io(&path, e))?;
                if entries.len() >= MAX_ENTRIES {
                    return Err(WireError::new(
                        ErrorCode::TooLarge,
                        format!("{} has more than {MAX_ENTRIES} entries", path.display()),
                    ));
                }
                let kind = std::fs::metadata(entry.path())
                    .map(|m| kind_of(&m))
                    .unwrap_or("other");
                entries.push(json!({
                    "name": entry.file_name().to_string_lossy(),
                    "kind": kind,
                }));
            }
            entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            Ok(json!({ "entries": entries }))
        }
        "fs.readText" => {
            let path = read("path")?;
            let limit = params
                .get("maxBytes")
                .and_then(Value::as_u64)
                .unwrap_or(MAX_TEXT_BYTES)
                .min(MAX_TEXT_BYTES);
            let meta = std::fs::metadata(&path).map_err(|e| io(&path, e))?;
            if !meta.is_file() {
                return Err(invalid(format!("{} is not a file", path.display())));
            }
            if meta.len() > limit {
                return Err(WireError::new(
                    ErrorCode::TooLarge,
                    format!("{} is larger than {limit} bytes", path.display()),
                ));
            }
            let bytes = std::fs::read(&path).map_err(|e| io(&path, e))?;
            let text = String::from_utf8(bytes).map_err(|_| {
                WireError::new(
                    ErrorCode::ActionFailed,
                    format!("{} is not UTF-8 text; use fs.readBytes", path.display()),
                )
            })?;
            Ok(json!({ "text": text }))
        }
        "fs.readBytes" => {
            let path = read("path")?;
            let offset = params.get("offset").and_then(Value::as_u64).unwrap_or(0);
            let length = params
                .get("length")
                .and_then(Value::as_u64)
                .unwrap_or(MAX_CHUNK_BYTES)
                .min(MAX_CHUNK_BYTES);
            let mut file = std::fs::File::open(&path).map_err(|e| io(&path, e))?;
            file.seek(SeekFrom::Start(offset))
                .map_err(|e| io(&path, e))?;
            let mut data = Vec::new();
            file.take(length)
                .read_to_end(&mut data)
                .map_err(|e| io(&path, e))?;
            Ok(json!({ "data": base64::engine::general_purpose::STANDARD.encode(&data) }))
        }
        "fs.writeText" | "fs.writeBytes" => {
            let path = write("path")?;
            let bytes = if method == "fs.writeText" {
                param_str(params, "text")?.as_bytes().to_vec()
            } else {
                base64::engine::general_purpose::STANDARD
                    .decode(param_str(params, "data")?)
                    .map_err(|_| invalid("\"data\" must be base64"))?
            };
            let create = params
                .get("create")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if path.is_dir() {
                return Err(invalid(format!("{} is a folder", path.display())));
            }
            if !create && !path.exists() {
                return Err(WireError::new(
                    ErrorCode::NotFound,
                    format!("{} does not exist", path.display()),
                ));
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| io(parent, e))?;
            }
            socode_plugins::lockfile::write_atomic(&path, &bytes)
                .map_err(|e| WireError::new(ErrorCode::ActionFailed, e.message))?;
            Ok(json!({}))
        }
        "fs.rename" => {
            let from = write("from")?;
            let to = write("to")?;
            if !from.exists() {
                return Err(WireError::new(
                    ErrorCode::NotFound,
                    format!("{} does not exist", from.display()),
                ));
            }
            if to.exists() {
                return Err(WireError::new(
                    ErrorCode::Conflict,
                    format!("{} already exists", to.display()),
                ));
            }
            std::fs::rename(&from, &to).map_err(|e| io(&from, e))?;
            Ok(json!({}))
        }
        "fs.delete" => {
            let path = write("path")?;
            let meta = std::fs::metadata(&path).map_err(|e| io(&path, e))?;
            let recursive = params
                .get("recursive")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if meta.is_dir() && !recursive {
                let empty = std::fs::read_dir(&path)
                    .map(|mut d| d.next().is_none())
                    .unwrap_or(false);
                if !empty {
                    return Err(invalid(format!(
                        "{} is a folder with files; pass recursive: true",
                        path.display()
                    )));
                }
            }
            move_to_trash(&path)?;
            Ok(json!({}))
        }
        _ => Err(WireError::new(
            ErrorCode::UnknownMethod,
            format!("SOCode does not serve \"{method}\" yet"),
        )),
    }
}

/// Moves `path` into the user's Trash (`~/.Trash` on macOS, the XDG trash
/// elsewhere), under a free name.
fn move_to_trash(path: &Path) -> Result<(), WireError> {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| WireError::new(ErrorCode::ActionFailed, "no home folder"))?;
    let trash = if cfg!(target_os = "macos") {
        home.join(".Trash")
    } else {
        home.join(".local/share/Trash/files")
    };
    move_into(path, &trash)
}

/// Moves `path` into the folder `trash`, as "name 2.ext" and so on when the
/// name is taken.
fn move_into(path: &Path, trash: &Path) -> Result<(), WireError> {
    std::fs::create_dir_all(trash).map_err(|e| io(trash, e))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "item".into());
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => (stem.to_owned(), format!(".{ext}")),
        _ => (name.clone(), String::new()),
    };
    let mut target = trash.join(&name);
    let mut n = 2;
    while target.exists() {
        target = trash.join(format!("{stem} {n}{extension}"));
        n += 1;
    }
    std::fs::rename(path, &target).map_err(|e| {
        WireError::new(
            ErrorCode::ActionFailed,
            format!("{} could not be moved to the Trash: {e}", path.display()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleted_items_keep_free_names_in_the_trash() {
        let dir = tempfile::tempdir().unwrap();
        let trash = dir.path().join("Trash");
        for _ in 0..2 {
            let file = dir.path().join("notes.txt");
            std::fs::write(&file, "x").unwrap();
            move_into(&file, &trash).unwrap();
            assert!(!file.exists());
        }
        assert!(trash.join("notes.txt").is_file());
        assert!(trash.join("notes 2.txt").is_file());
    }
}
