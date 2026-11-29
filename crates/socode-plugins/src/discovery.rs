//! Finds installed plugins and development folders and loads their
//! manifests. Discovery never runs plugin code; a plugin that fails to load
//! is reported with its error and skipped, never fatal for the others.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::consent::{self, Context};
use crate::hash;
use crate::identity::{self, Origin};
use crate::install::{self, skill_hashes};
use crate::lockfile::{Lockfile, Source};
use crate::manifest::{Main, Manifest};
use crate::version::Version;
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    /// Installed under `<data>/Plugins/<key>/<hash>/`.
    Installed { source: Source },
    /// A development folder: loaded in place, reloaded on save.
    Dev { folder: PathBuf },
}

#[derive(Debug, Clone)]
pub struct Loaded {
    pub manifest: Manifest,
    pub content_hash: String,
    pub fingerprint: String,
}

#[derive(Debug, Clone)]
pub struct Discovered {
    pub key: String,
    pub root: PathBuf,
    pub location: Location,
    pub loaded: Result<Loaded>,
}

impl Discovered {
    pub fn is_dev(&self) -> bool {
        matches!(self.location, Location::Dev { .. })
    }
}

/// How hard to check installed trees.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verify {
    /// Trust the lockfile's hash (startup: cheap).
    Lockfile,
    /// Rehash the tree and refuse it if it changed (in the background after
    /// startup, and before the first worker start).
    Rehash,
}

/// Loads every installed plugin and every development folder. A development
/// folder replaces an installed plugin with the same key.
pub fn discover(
    plugins_root: &Path,
    dev_folders: &[PathBuf],
    host: &Version,
    verify: Verify,
) -> Vec<Discovered> {
    let mut found: BTreeMap<String, Discovered> = BTreeMap::new();
    match Lockfile::read(plugins_root) {
        Ok(lock) => {
            for (key, entry) in lock.plugins {
                let root = match install::current_root(plugins_root, &key) {
                    Ok(Some(root)) => root,
                    Ok(None) => plugins_root.join(&key),
                    Err(error) => {
                        found.insert(
                            key.clone(),
                            Discovered {
                                root: plugins_root.join(&key),
                                key,
                                location: Location::Installed {
                                    source: entry.source,
                                },
                                loaded: Err(error),
                            },
                        );
                        continue;
                    }
                };
                let loaded = load_installed(&key, &root, &entry.content_hash, host, verify);
                found.insert(
                    key.clone(),
                    Discovered {
                        key,
                        root,
                        location: Location::Installed {
                            source: entry.source,
                        },
                        loaded,
                    },
                );
            }
        }
        Err(error) => {
            found.insert(
                "lockfile".into(),
                Discovered {
                    key: "lockfile".into(),
                    root: plugins_root.to_owned(),
                    location: Location::Installed {
                        source: Source::Bundled,
                    },
                    loaded: Err(error),
                },
            );
        }
    }
    for folder in dev_folders {
        let discovered = load_dev(folder, host);
        found.insert(discovered.key.clone(), discovered);
    }
    found.into_values().collect()
}

fn load_installed(
    key: &str,
    root: &Path,
    locked_hash: &str,
    host: &Version,
    verify: Verify,
) -> Result<Loaded> {
    let manifest = install::inspect(root, host)?;
    let (_, id) = identity::split_key(key)
        .ok_or_else(|| Error::new("install_corrupt", format!("\"{key}\" is not a plugin key")))?;
    if id != manifest.id {
        return Err(Error::new(
            "install_corrupt",
            format!("{key} holds a manifest for \"{}\"", manifest.id),
        ));
    }
    let folder_hash = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if folder_hash != locked_hash {
        return Err(Error::new(
            "install_corrupt",
            format!("{key}: the lockfile and the installed folder disagree"),
        ));
    }
    let content_hash = match verify {
        Verify::Lockfile => locked_hash.to_owned(),
        Verify::Rehash => {
            let binaries = binaries(&manifest);
            let binaries: Vec<&str> = binaries.iter().map(String::as_str).collect();
            let actual = hash::tree_hash(root, &binaries)?;
            if actual != locked_hash {
                return Err(Error::new(
                    "install_corrupt",
                    format!("{key}: installed files changed after install; reinstall it"),
                ));
            }
            actual
        }
    };
    let skills = skill_hashes(root, &manifest)?;
    let fingerprint = consent::fingerprint(
        &manifest,
        &Context {
            content_hash: Some(&content_hash),
            dev_path: None,
            skill_hashes: &skills,
        },
    );
    Ok(Loaded {
        manifest,
        content_hash,
        fingerprint,
    })
}

fn load_dev(folder: &Path, host: &Version) -> Discovered {
    let real = folder.canonicalize().unwrap_or_else(|_| folder.to_owned());
    let fallback_key = format!(
        "local.{}",
        real.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("plugin")
    );
    let result = (|| -> Result<(String, Loaded)> {
        let manifest = install::inspect(&real, host)?;
        let key = identity::plugin_key(&identity::publisher_for(&Origin::Local)?, &manifest.id);
        let binaries = binaries(&manifest);
        let binaries: Vec<&str> = binaries.iter().map(String::as_str).collect();
        let content_hash = hash::tree_hash(&real, &binaries)?;
        let skills = skill_hashes(&real, &manifest)?;
        let path = real.to_string_lossy();
        let fingerprint = consent::fingerprint(
            &manifest,
            &Context {
                content_hash: Some(&content_hash),
                dev_path: Some(&path),
                skill_hashes: &skills,
            },
        );
        Ok((
            key,
            Loaded {
                manifest,
                content_hash,
                fingerprint,
            },
        ))
    })();
    match result {
        Ok((key, loaded)) => Discovered {
            key,
            root: real.clone(),
            location: Location::Dev { folder: real },
            loaded: Ok(loaded),
        },
        Err(error) => Discovered {
            key: fallback_key,
            root: real.clone(),
            location: Location::Dev { folder: real },
            loaded: Err(error),
        },
    }
}

fn binaries(manifest: &Manifest) -> Vec<String> {
    match &manifest.main {
        Some(Main::Targets(targets)) => targets.values().cloned().collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::install::stage_folder;

    fn host() -> Version {
        Version::parse("0.16.0").unwrap()
    }

    fn plugin(id: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("socode-plugin.json"),
            format!(
                r#"{{"manifestVersion":1,"id":"{id}","name":"T","version":"1.0.0",
                "engines":{{"socode":">=0.16.0"}},"execution":"data",
                "contributes":{{"themes":[{{"id":"t","title":"T","path":"t.json"}}]}}}}"#
            ),
        )
        .unwrap();
        std::fs::write(dir.path().join("t.json"), "{}").unwrap();
        dir
    }

    #[test]
    fn finds_installed_and_dev_plugins_dev_wins() {
        let root = tempfile::tempdir().unwrap();
        let installed = plugin("dracula-theme");
        let staged = stage_folder(root.path(), installed.path(), &host()).unwrap();
        let fingerprint = staged.fingerprint.clone();
        staged.commit(&fingerprint).unwrap();

        let found = discover(root.path(), &[], &host(), Verify::Rehash);
        assert_eq!(found.len(), 1);
        assert!(found[0].loaded.is_ok());
        assert!(!found[0].is_dev());

        let dev = plugin("dracula-theme");
        let other = plugin("broken");
        std::fs::remove_file(other.path().join("t.json")).unwrap();
        let found = discover(
            root.path(),
            &[dev.path().to_owned(), other.path().to_owned()],
            &host(),
            Verify::Lockfile,
        );
        let dracula = found
            .iter()
            .find(|d| d.key == "local.dracula-theme")
            .unwrap();
        assert!(dracula.is_dev());
        let broken = found
            .iter()
            .find(|d| d.key != "local.dracula-theme")
            .unwrap();
        assert!(broken.loaded.is_err());
    }

    #[test]
    fn tampered_installs_fail_rehash() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let source = plugin("dracula-theme");
        let staged = stage_folder(root.path(), source.path(), &host()).unwrap();
        let fingerprint = staged.fingerprint.clone();
        let installed = staged.commit(&fingerprint).unwrap();
        let file = installed.root.join("t.json");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::fs::write(&file, "{\"x\":1}").unwrap();
        assert!(
            discover(root.path(), &[], &host(), Verify::Lockfile)[0]
                .loaded
                .is_ok()
        );
        let error = discover(root.path(), &[], &host(), Verify::Rehash)[0]
            .loaded
            .clone()
            .unwrap_err();
        assert_eq!(error.code, "install_corrupt");
    }
}
