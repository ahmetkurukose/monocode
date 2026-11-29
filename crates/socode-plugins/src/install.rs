//! Installs into `<data>/Plugins/<key>/<contentHash>/`, with a `current`
//! pointer and one previous version kept for rollback. Installing is two
//! steps so consent is decided before anything is published: `stage` copies
//! and inspects the plugin and returns its fingerprint; `Staged::commit`
//! publishes it. A crash at any point leaves the previous version working.
//! See `docs/native/plugins/packaging.md` §3.

use std::path::{Path, PathBuf};

use crate::consent::{self, Context};
use crate::hash;
use crate::identity::{self, Origin};
use crate::lockfile::{self, Entry, Lockfile, Source};
use crate::manifest::{Main, Manifest};
use crate::version::Version;
use crate::{Error, Result};

pub const CURRENT_FILE: &str = "current";
pub const STAGING_DIR: &str = ".staging";
pub const PROVENANCE_DIR: &str = ".provenance";

/// A plugin copied into staging and inspected, not yet published.
#[derive(Debug)]
pub struct Staged {
    plugins_root: PathBuf,
    staging: PathBuf,
    pub key: String,
    pub manifest: Manifest,
    pub content_hash: String,
    pub source: Source,
    /// The fingerprint a new install must be approved with.
    pub fingerprint: String,
    committed: bool,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.committed {
            let _ = remove_tree(&self.staging);
        }
    }
}

/// Copies `folder` into staging and inspects it. `host` is the running
/// SOCode version, checked against `engines.socode`.
pub fn stage_folder(plugins_root: &Path, folder: &Path, host: &Version) -> Result<Staged> {
    let folder = folder
        .canonicalize()
        .map_err(|e| Error::io(folder.display(), e))?;
    let source = Source::Folder {
        path: folder.to_string_lossy().into_owned(),
    };
    stage(plugins_root, &folder, &Origin::Local, source, host)
}

/// Stages an already fetched tree (a folder, or a Git export) from `origin`.
pub fn stage(
    plugins_root: &Path,
    tree: &Path,
    origin: &Origin,
    source: Source,
    host: &Version,
) -> Result<Staged> {
    // Inspect the source first so an invalid plugin is refused before any
    // copying.
    let manifest = inspect(tree, host)?;
    let publisher = identity::publisher_for(origin)?;
    let key = identity::plugin_key(&publisher, &manifest.id);

    let staging_root = plugins_root.join(STAGING_DIR);
    std::fs::create_dir_all(&staging_root).map_err(|e| Error::io(staging_root.display(), e))?;
    let staging = staging_root.join(unique_name());
    copy_tree(tree, &staging)?;

    let mut staged = Staged {
        plugins_root: plugins_root.to_owned(),
        staging,
        key,
        manifest,
        content_hash: String::new(),
        source,
        fingerprint: String::new(),
        committed: false,
    };
    // Re-read the copy: what is published is what was inspected.
    staged.manifest = inspect(&staged.staging, host)?;
    let binaries = binary_paths(&staged.manifest);
    let binaries: Vec<&str> = binaries.iter().map(String::as_str).collect();
    staged.content_hash = hash::tree_hash(&staged.staging, &binaries)?;
    let skills = skill_hashes(&staged.staging, &staged.manifest)?;
    staged.fingerprint = consent::fingerprint(
        &staged.manifest,
        &Context {
            content_hash: Some(&staged.content_hash),
            dev_path: None,
            skill_hashes: &skills,
        },
    );
    Ok(staged)
}

/// Parses and validates the manifest under `root`, including its files and
/// the engine range.
pub fn inspect(root: &Path, host: &Version) -> Result<Manifest> {
    let manifest = Manifest::read(root)?;
    manifest.validate()?;
    manifest.validate_files(root)?;
    let engine = manifest.engine()?;
    if !engine.accepts(host) {
        return Err(Error::new(
            "engine_unsupported",
            format!(
                "{} needs SOCode {} or later (this is {host})",
                manifest.name, engine.minimum
            ),
        ));
    }
    Ok(manifest)
}

/// `(skill path, tree hash)` for each skill folder.
pub fn skill_hashes(root: &Path, manifest: &Manifest) -> Result<Vec<(String, String)>> {
    manifest
        .contributes
        .skills
        .iter()
        .map(|skill| {
            Ok((
                skill.path.clone(),
                hash::tree_hash(&root.join(&skill.path), &[])?,
            ))
        })
        .collect()
}

fn binary_paths(manifest: &Manifest) -> Vec<String> {
    match &manifest.main {
        Some(Main::Targets(targets)) => targets.values().cloned().collect(),
        _ => Vec::new(),
    }
}

/// What `commit` did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub key: String,
    pub content_hash: String,
    pub root: PathBuf,
    /// The version that was current before, now the rollback target.
    pub previous: Option<String>,
}

impl Staged {
    /// Publishes the staged plugin. `approved` must be the fingerprint the
    /// user saw; it is checked so a plugin that changed between the dialog
    /// and the click cannot slip through.
    pub fn commit(mut self, approved: &str) -> Result<Installed> {
        if approved != self.fingerprint {
            return Err(Error::new(
                "approval_stale",
                format!(
                    "the plugin changed since it was reviewed; approve {} instead",
                    self.fingerprint
                ),
            ));
        }
        let mut lock = Lockfile::read(&self.plugins_root)?;
        if !lock.writable() {
            return Err(Error::new(
                "lockfile_newer",
                "the plugin lockfile was written by a newer SOCode",
            ));
        }
        if let Some(existing) = lock.plugins.get(&self.key)
            && existing.source.identity() != self.source.identity()
            && !matches!(existing.source, Source::Folder { .. })
        {
            return Err(Error::new(
                "plugin_source_conflict",
                format!(
                    "{} is installed from {}; remove it before installing it from somewhere else",
                    self.key,
                    existing.source.identity()
                ),
            ));
        }

        let plugin_dir = self.plugins_root.join(&self.key);
        std::fs::create_dir_all(&plugin_dir).map_err(|e| Error::io(plugin_dir.display(), e))?;
        let target = plugin_dir.join(&self.content_hash);
        if target.exists() {
            // Same bytes already installed (reinstall or rollforward).
            remove_tree(&self.staging)?;
        } else {
            std::fs::rename(&self.staging, &target).map_err(|e| Error::io(target.display(), e))?;
            set_read_only(&target, true)?;
        }
        self.committed = true;

        let previous = read_current(&plugin_dir)?;
        let now = lockfile::now_rfc3339();
        let installed_at = lock
            .plugins
            .get(&self.key)
            .map_or_else(|| now.clone(), |e| e.installed_at.clone());
        let entry = Entry {
            version: self.manifest.version.clone(),
            execution: self.manifest.execution,
            content_hash: self.content_hash.clone(),
            source: self.source.clone(),
            artifacts: Default::default(),
            installed_at,
            updated_at: now,
            extra: lock
                .plugins
                .get(&self.key)
                .map(|e| e.extra.clone())
                .unwrap_or_default(),
        };

        // Provenance, then the pointer, then the lockfile.
        let provenance = plugin_dir
            .join(PROVENANCE_DIR)
            .join(format!("{}.json", self.content_hash));
        let provenance_json =
            serde_json::to_vec_pretty(&entry).map_err(|e| Error::new("io", e.to_string()))?;
        lockfile::write_atomic(&provenance, &provenance_json)?;
        lockfile::write_atomic(&plugin_dir.join(CURRENT_FILE), self.content_hash.as_bytes())?;
        lock.plugins.insert(self.key.clone(), entry);
        if let Err(error) = lock.write(&self.plugins_root) {
            // Put the pointer back so the lockfile and the disk agree.
            match &previous {
                Some(hash) => {
                    let _ = lockfile::write_atomic(&plugin_dir.join(CURRENT_FILE), hash.as_bytes());
                }
                None => {
                    let _ = std::fs::remove_file(plugin_dir.join(CURRENT_FILE));
                }
            }
            return Err(error);
        }

        let previous = previous.filter(|hash| *hash != self.content_hash);
        prune(&plugin_dir, &self.content_hash, previous.as_deref())?;
        Ok(Installed {
            key: self.key.clone(),
            content_hash: self.content_hash.clone(),
            root: target,
            previous,
        })
    }
}

/// The content hash `current` points at, if any.
pub fn read_current(plugin_dir: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(plugin_dir.join(CURRENT_FILE)) {
        Ok(text) => {
            let hash = text.trim();
            let ok = hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit());
            if ok {
                Ok(Some(hash.to_owned()))
            } else {
                Err(Error::new(
                    "install_corrupt",
                    format!("{} has a bad current pointer", plugin_dir.display()),
                ))
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::io(plugin_dir.display(), e)),
    }
}

/// Points `current` back at the kept previous version.
pub fn rollback(plugins_root: &Path, key: &str) -> Result<String> {
    let plugin_dir = plugins_root.join(key);
    let current = read_current(&plugin_dir)?
        .ok_or_else(|| Error::new("not_found", format!("{key} is not installed")))?;
    let previous = version_dirs(&plugin_dir)?
        .into_iter()
        .find(|hash| *hash != current)
        .ok_or_else(|| Error::new("not_found", format!("{key} has no previous version")))?;
    let provenance_path = plugin_dir
        .join(PROVENANCE_DIR)
        .join(format!("{previous}.json"));
    let provenance = std::fs::read_to_string(&provenance_path)
        .map_err(|e| Error::io(provenance_path.display(), e))?;
    let mut entry: Entry = serde_json::from_str(&provenance)
        .map_err(|e| Error::new("install_corrupt", e.to_string()))?;
    let mut lock = Lockfile::read(plugins_root)?;
    if let Some(existing) = lock.plugins.get(key) {
        entry.installed_at = existing.installed_at.clone();
    }
    entry.updated_at = lockfile::now_rfc3339();
    lockfile::write_atomic(&plugin_dir.join(CURRENT_FILE), previous.as_bytes())?;
    lock.plugins.insert(key.to_owned(), entry);
    lock.write(plugins_root)?;
    Ok(previous)
}

/// Removes a plugin's files and lock entry. The caller clears its consent,
/// enabled state and selections first, so a crash halfway never leaves an
/// approved half-removed plugin.
pub fn uninstall(plugins_root: &Path, key: &str) -> Result<()> {
    if identity::split_key(key).is_none() {
        return Err(Error::invalid(format!("\"{key}\" is not a plugin key")));
    }
    let plugin_dir = plugins_root.join(key);
    if plugin_dir.exists() {
        remove_tree(&plugin_dir)?;
    }
    let mut lock = Lockfile::read(plugins_root)?;
    if lock.plugins.remove(key).is_some() {
        lock.write(plugins_root)?;
    }
    Ok(())
}

/// Deletes leftover staging folders (from a crash). Call at startup.
pub fn clean_staging(plugins_root: &Path) {
    let _ = remove_tree(&plugins_root.join(STAGING_DIR));
}

fn version_dirs(plugin_dir: &Path) -> Result<Vec<String>> {
    let mut dirs = Vec::new();
    let entries = match std::fs::read_dir(plugin_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(dirs),
        Err(e) => return Err(Error::io(plugin_dir.display(), e)),
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.len() == 64 && name.bytes().all(|b| b.is_ascii_hexdigit()) && entry.path().is_dir()
        {
            dirs.push(name);
        }
    }
    // Newest first, by modification time of the folder.
    dirs.sort_by_key(|name| {
        std::cmp::Reverse(
            std::fs::metadata(plugin_dir.join(name))
                .and_then(|m| m.modified())
                .ok(),
        )
    });
    Ok(dirs)
}

fn prune(plugin_dir: &Path, current: &str, previous: Option<&str>) -> Result<()> {
    for hash in version_dirs(plugin_dir)? {
        if hash != current && Some(hash.as_str()) != previous {
            remove_tree(&plugin_dir.join(&hash))?;
            let _ =
                std::fs::remove_file(plugin_dir.join(PROVENANCE_DIR).join(format!("{hash}.json")));
        }
    }
    Ok(())
}

fn unique_name() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}-{nanos:x}", std::process::id())
}

/// Copies regular files and folders, skipping the root `.git` and Finder
/// files; refuses links (the hash walk refuses them too).
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to).map_err(|e| Error::io(to.display(), e))?;
    copy_dir(from, from, to)
}

fn copy_dir(root: &Path, from: &Path, to: &Path) -> Result<()> {
    for entry in std::fs::read_dir(from).map_err(|e| Error::io(from.display(), e))? {
        let entry = entry.map_err(|e| Error::io(from.display(), e))?;
        let name = entry.file_name();
        if (from == root && name == ".git") || name == ".DS_Store" {
            continue;
        }
        let source = entry.path();
        let target = to.join(&name);
        let meta =
            std::fs::symlink_metadata(&source).map_err(|e| Error::io(source.display(), e))?;
        if meta.is_dir() {
            std::fs::create_dir(&target).map_err(|e| Error::io(target.display(), e))?;
            copy_dir(root, &source, &target)?;
        } else if meta.is_file() {
            std::fs::copy(&source, &target).map_err(|e| Error::io(source.display(), e))?;
        } else {
            return Err(Error::invalid(format!(
                "{} is a link or special file; plugins cannot contain them",
                source.display()
            )));
        }
    }
    Ok(())
}

/// Installed files are read-only so nothing edits them in place; the
/// executable bit of binaries is kept.
fn set_read_only(path: &Path, read_only: bool) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::symlink_metadata(path).map_err(|e| Error::io(path.display(), e))?;
    if meta.is_dir() {
        for entry in std::fs::read_dir(path).map_err(|e| Error::io(path.display(), e))? {
            let entry = entry.map_err(|e| Error::io(path.display(), e))?;
            set_read_only(&entry.path(), read_only)?;
        }
    }
    let mode = meta.permissions().mode();
    let new = match (meta.is_dir(), read_only) {
        (true, true) => 0o555,
        (true, false) => 0o755,
        (false, true) => 0o444 | (mode & 0o111),
        (false, false) => 0o644 | (mode & 0o111),
    };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(new))
        .map_err(|e| Error::io(path.display(), e))
}

fn remove_tree(path: &Path) -> Result<()> {
    if !path.exists() {
        return Ok(());
    }
    // Restore write access first: installed folders are read-only.
    let _ = set_read_only(path, false);
    std::fs::remove_dir_all(path).map_err(|e| Error::io(path.display(), e))
}

/// The folder of the installed, current version of `key`.
pub fn current_root(plugins_root: &Path, key: &str) -> Result<Option<PathBuf>> {
    let plugin_dir = plugins_root.join(key);
    Ok(read_current(&plugin_dir)?.map(|hash| plugin_dir.join(hash)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> Version {
        Version::parse("0.16.0").unwrap()
    }

    fn theme_plugin(color: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("socode-plugin.json"),
            r#"{"manifestVersion":1,"id":"dracula-theme","name":"Dracula","version":"1.0.0",
               "engines":{"socode":">=0.16.0"},"execution":"data",
               "contributes":{"themes":[{"id":"dracula","title":"Dracula","path":"themes/dracula.json"}]}}"#,
        )
        .unwrap();
        std::fs::create_dir(dir.path().join("themes")).unwrap();
        std::fs::write(
            dir.path().join("themes/dracula.json"),
            format!("{{\"c\":\"{color}\"}}"),
        )
        .unwrap();
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), "x").unwrap();
        dir
    }

    #[test]
    fn install_update_rollback_uninstall() {
        let root = tempfile::tempdir().unwrap();
        let v1 = theme_plugin("#282a36");
        let staged = stage_folder(root.path(), v1.path(), &host()).unwrap();
        assert_eq!(staged.key, "local.dracula-theme");
        let fingerprint = staged.fingerprint.clone();
        let first = staged.commit(&fingerprint).unwrap();
        assert!(first.previous.is_none());
        assert!(first.root.join("themes/dracula.json").is_file());
        assert!(!first.root.join(".git").exists());
        assert_eq!(
            current_root(root.path(), "local.dracula-theme")
                .unwrap()
                .unwrap(),
            first.root
        );
        // Installed files are read-only.
        assert!(std::fs::write(first.root.join("themes/dracula.json"), "x").is_err());

        let v2 = theme_plugin("#000000");
        let staged = stage_folder(root.path(), v2.path(), &host()).unwrap();
        let fingerprint = staged.fingerprint.clone();
        let second = staged.commit(&fingerprint).unwrap();
        assert_eq!(
            second.previous.as_deref(),
            Some(first.content_hash.as_str())
        );
        let lock = Lockfile::read(root.path()).unwrap();
        assert_eq!(
            lock.plugins["local.dracula-theme"].content_hash,
            second.content_hash
        );

        let back = rollback(root.path(), "local.dracula-theme").unwrap();
        assert_eq!(back, first.content_hash);
        let lock = Lockfile::read(root.path()).unwrap();
        assert_eq!(
            lock.plugins["local.dracula-theme"].content_hash,
            first.content_hash
        );

        uninstall(root.path(), "local.dracula-theme").unwrap();
        assert!(!root.path().join("local.dracula-theme").exists());
        assert!(Lockfile::read(root.path()).unwrap().plugins.is_empty());
    }

    #[test]
    fn stale_approval_is_refused_and_staging_cleaned() {
        let root = tempfile::tempdir().unwrap();
        let plugin = theme_plugin("#282a36");
        let staged = stage_folder(root.path(), plugin.path(), &host()).unwrap();
        let error = staged.commit("spf1-wrong").unwrap_err();
        assert_eq!(error.code, "approval_stale");
        let leftovers = std::fs::read_dir(root.path().join(STAGING_DIR))
            .unwrap()
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn prunes_to_current_and_previous() {
        let root = tempfile::tempdir().unwrap();
        for color in ["#1", "#2", "#3"] {
            let plugin = theme_plugin(color);
            let staged = stage_folder(root.path(), plugin.path(), &host()).unwrap();
            let fingerprint = staged.fingerprint.clone();
            staged.commit(&fingerprint).unwrap();
            // Distinct folder mtimes for newest-first ordering.
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let versions = version_dirs(&root.path().join("local.dracula-theme")).unwrap();
        assert_eq!(versions.len(), 2);
    }

    #[test]
    fn engine_and_validation_are_checked_before_copying() {
        let root = tempfile::tempdir().unwrap();
        let plugin = theme_plugin("#1");
        let old_host = Version::parse("0.15.0").unwrap();
        assert_eq!(
            stage_folder(root.path(), plugin.path(), &old_host)
                .unwrap_err()
                .code,
            "engine_unsupported"
        );
        std::fs::remove_file(plugin.path().join("themes/dracula.json")).unwrap();
        assert!(stage_folder(root.path(), plugin.path(), &host()).is_err());
        assert!(!root.path().join(STAGING_DIR).exists());
    }

    /// The example plugins in `examples/plugins/` stay valid.
    #[test]
    fn dracula_example_installs() {
        use crate::theme::ThemeFile;
        let example =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/dracula-theme");
        let manifest = inspect(&example, &host()).unwrap();
        for theme in &manifest.contributes.themes {
            let text = std::fs::read_to_string(example.join(&theme.path)).unwrap();
            let file = ThemeFile::parse(&text).unwrap();
            assert!(file.variant(true).is_some() && file.variant(false).is_some());
        }
        let root = tempfile::tempdir().unwrap();
        let staged = stage_folder(root.path(), &example, &host()).unwrap();
        assert_eq!(staged.key, "local.dracula-theme");
        let fingerprint = staged.fingerprint.clone();
        staged.commit(&fingerprint).unwrap();
    }
}
