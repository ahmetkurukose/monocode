//! `<data>/Plugins/plugins.lock.json`: what is installed and where it came
//! from. No consent and no enabled state live here. Unknown fields are kept
//! on rewrite so an older app does not erase a newer one's data.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, Result, Tier};

pub const LOCK_FILE: &str = "plugins.lock.json";
pub const LOCKFILE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Lockfile {
    pub lockfile_version: u32,
    #[serde(default)]
    pub plugins: BTreeMap<String, Entry>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub version: String,
    pub execution: Tier,
    pub content_hash: String,
    pub source: Source,
    /// SHA-256 of downloaded native binaries, per target.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub artifacts: BTreeMap<String, String>,
    /// First install; kept across updates (orders conflicts).
    pub installed_at: String,
    pub updated_at: String,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Source {
    Folder {
        path: String,
    },
    Git {
        url: String,
        #[serde(rename = "ref")]
        reference: String,
        commit: String,
        #[serde(default)]
        path: Option<String>,
    },
    Bundled,
}

impl Source {
    /// The identity used by the access-growth rule ("moved repository").
    pub fn identity(&self) -> String {
        match self {
            Source::Folder { path } => format!("folder:{path}"),
            Source::Git { url, path, .. } => match path {
                Some(path) => format!("git:{url}#{path}"),
                None => format!("git:{url}"),
            },
            Source::Bundled => "bundled".into(),
        }
    }
}

impl Default for Lockfile {
    fn default() -> Self {
        Self {
            lockfile_version: LOCKFILE_VERSION,
            plugins: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

impl Lockfile {
    pub fn path(plugins_root: &Path) -> PathBuf {
        plugins_root.join(LOCK_FILE)
    }

    /// Reads the lockfile; a missing file is an empty one.
    pub fn read(plugins_root: &Path) -> Result<Self> {
        let path = Self::path(plugins_root);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(Error::io(path.display(), e)),
        };
        let lock: Lockfile = serde_json::from_str(&text)
            .map_err(|e| Error::new("lockfile_invalid", format!("{}: {e}", path.display())))?;
        Ok(lock)
    }

    /// Whether this build may rewrite the file.
    pub fn writable(&self) -> bool {
        self.lockfile_version <= LOCKFILE_VERSION
    }

    /// Writes atomically (temporary file, then rename).
    pub fn write(&self, plugins_root: &Path) -> Result<()> {
        if !self.writable() {
            return Err(Error::new(
                "lockfile_newer",
                "the plugin lockfile was written by a newer SOCode; update SOCode to change plugins",
            ));
        }
        let text =
            serde_json::to_string_pretty(self).map_err(|e| Error::new("io", e.to_string()))?;
        write_atomic(&Self::path(plugins_root), text.as_bytes())
    }
}

/// Writes `bytes` to `path` through a temporary file in the same folder.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| Error::new("io", "path has no parent"))?;
    std::fs::create_dir_all(dir).map_err(|e| Error::io(dir.display(), e))?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    let temporary = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    std::fs::write(&temporary, bytes).map_err(|e| Error::io(temporary.display(), e))?;
    std::fs::rename(&temporary, path).map_err(|e| {
        let _ = std::fs::remove_file(&temporary);
        Error::io(path.display(), e)
    })
}

/// The current time as RFC 3339 UTC, seconds precision.
pub fn now_rfc3339() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_rfc3339(seconds)
}

pub fn format_rfc3339(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_dates() {
        assert_eq!(format_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_rfc3339(1_795_888_931), "2026-11-28T18:02:11Z");
        assert_eq!(format_rfc3339(951_782_400), "2000-02-29T00:00:00Z");
    }

    #[test]
    fn round_trips_and_keeps_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        let json = r#"{
          "lockfileVersion": 1,
          "future": {"x": 1},
          "plugins": {
            "local.dracula-theme": {
              "version": "1.0.0", "execution": "data", "contentHash": "ab",
              "source": {"kind": "folder", "path": "/tmp/d"},
              "installedAt": "2026-11-28T18:02:11Z", "updatedAt": "2026-11-28T18:02:11Z",
              "pinned": true
            }
          }
        }"#;
        std::fs::write(dir.path().join(LOCK_FILE), json).unwrap();
        let lock = Lockfile::read(dir.path()).unwrap();
        lock.write(dir.path()).unwrap();
        let again: Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join(LOCK_FILE)).unwrap())
                .unwrap();
        assert_eq!(again["future"]["x"], 1);
        assert_eq!(again["plugins"]["local.dracula-theme"]["pinned"], true);
        assert_eq!(
            again["plugins"]["local.dracula-theme"]["source"]["kind"],
            "folder"
        );
    }

    #[test]
    fn missing_is_empty_and_newer_is_read_only() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Lockfile::read(dir.path()).unwrap().plugins.is_empty());
        let newer = Lockfile {
            lockfile_version: 2,
            ..Default::default()
        };
        assert_eq!(newer.write(dir.path()).unwrap_err().code, "lockfile_newer");
    }

    #[test]
    fn git_source_identity() {
        let git = Source::Git {
            url: "https://github.com/a/b".into(),
            reference: "v1".into(),
            commit: "c".into(),
            path: Some("plugins/x".into()),
        };
        assert_eq!(git.identity(), "git:https://github.com/a/b#plugins/x");
        let json = serde_json::to_value(&git).unwrap();
        assert_eq!(json["ref"], "v1");
    }
}
