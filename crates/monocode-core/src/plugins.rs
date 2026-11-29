//! The plugin service's UI-free half: where plugins live, their stored state
//! (enabled, consent, development folders), discovery with that state, and
//! loading what approved `data` plugins contribute. The package model itself
//! is the `socode-plugins` crate; the contract is
//! `docs/native/plugins/design.md`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub use socode_plugins;
use socode_plugins::consent::{self, State};
use socode_plugins::discovery::{self, Discovered, Location, Verify};
use socode_plugins::install;
use socode_plugins::theme::ThemeFile;
use socode_plugins::version::Version;
use socode_plugins::{Manifest, Tier};

use crate::store::Store;

/// `<data>/Plugins`: installed plugins and the lockfile.
pub fn plugins_root(data_dir: &Path) -> PathBuf {
    data_dir.join("Plugins")
}

/// `<data>/Plugin Data/<key>`: a plugin's own storage.
pub fn plugin_data_dir(data_dir: &Path, key: &str) -> PathBuf {
    data_dir.join("Plugin Data").join(key)
}

/// The running SOCode version, as plugins see it.
pub fn host_version() -> Version {
    Version::parse(socode_plugins::HOST_VERSION).unwrap_or(Version {
        major: 0,
        minor: 0,
        patch: 0,
        pre: None,
    })
}

const DISABLED: &str = "plugins.disabled";
const DEV_FOLDERS: &str = "plugins.devFolders";
const CONSENT_PREFIX: &str = "plugins.consent.";

fn read_list(store: &Store, key: &str) -> Vec<String> {
    store
        .setting(key)
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn write_list(store: &Store, key: &str, list: &[String]) -> Result<(), String> {
    let text = serde_json::to_string(list).map_err(|e| e.to_string())?;
    store.save_setting(key, &text)
}

pub fn disabled(store: &Store) -> BTreeSet<String> {
    read_list(store, DISABLED).into_iter().collect()
}

pub fn set_disabled(store: &Store, key: &str, disabled: bool) -> Result<(), String> {
    let mut list: BTreeSet<String> = read_list(store, DISABLED).into_iter().collect();
    if disabled {
        list.insert(key.to_owned());
    } else {
        list.remove(key);
    }
    write_list(store, DISABLED, &list.into_iter().collect::<Vec<_>>())
}

pub fn consent(store: &Store, key: &str) -> Option<String> {
    store
        .setting(&format!("{CONSENT_PREFIX}{key}"))
        .ok()
        .flatten()
}

/// Records the user's approval of exactly `fingerprint`.
pub fn approve(store: &Store, key: &str, fingerprint: &str) -> Result<(), String> {
    store.save_setting(&format!("{CONSENT_PREFIX}{key}"), fingerprint)?;
    set_disabled(store, key, false)
}

pub fn clear_consent(store: &Store, key: &str) -> Result<(), String> {
    store.delete_setting(&format!("{CONSENT_PREFIX}{key}"))
}

pub fn dev_folders(store: &Store) -> Vec<PathBuf> {
    read_list(store, DEV_FOLDERS)
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

pub fn add_dev_folder(store: &Store, folder: &Path) -> Result<(), String> {
    let folder = folder.canonicalize().map_err(|e| e.to_string())?;
    let text = folder.to_string_lossy().into_owned();
    let mut list = read_list(store, DEV_FOLDERS);
    if !list.contains(&text) {
        list.push(text);
    }
    write_list(store, DEV_FOLDERS, &list)
}

pub fn remove_dev_folder(store: &Store, folder: &Path) -> Result<(), String> {
    let text = folder.to_string_lossy();
    let list: Vec<String> = read_list(store, DEV_FOLDERS)
        .into_iter()
        .filter(|f| f != text.as_ref())
        .collect();
    write_list(store, DEV_FOLDERS, &list)
}

/// One plugin as the app sees it: what discovery found plus its state.
#[derive(Debug, Clone)]
pub struct Plugin {
    pub discovered: Discovered,
    pub state: State,
}

impl Plugin {
    pub fn key(&self) -> &str {
        &self.discovered.key
    }
    pub fn manifest(&self) -> Option<&Manifest> {
        self.discovered.loaded.as_ref().ok().map(|l| &l.manifest)
    }
    pub fn fingerprint(&self) -> Option<&str> {
        self.discovered
            .loaded
            .as_ref()
            .ok()
            .map(|l| l.fingerprint.as_str())
    }
    pub fn error(&self) -> Option<String> {
        self.discovered
            .loaded
            .as_ref()
            .err()
            .map(|e| e.message.clone())
    }
    pub fn dev_folder(&self) -> Option<&Path> {
        match &self.discovered.location {
            Location::Dev { folder } => Some(folder),
            Location::Installed { .. } => None,
        }
    }
    /// Approved, enabled and loaded: its contributions are live.
    pub fn active(&self) -> bool {
        self.state == State::Approved && self.discovered.loaded.is_ok()
    }
}

/// The stored plugin state, read in one go so discovery (which hashes
/// development folders) runs without holding the database.
#[derive(Debug, Clone)]
pub struct Stored {
    pub data_dir: PathBuf,
    pub disabled: BTreeSet<String>,
    pub dev_folders: Vec<PathBuf>,
    pub consents: std::collections::BTreeMap<String, String>,
}

pub fn stored(store: &Store) -> Option<Stored> {
    let data_dir = store.data_dir()?.to_owned();
    let consents = store
        .settings_by_prefix(CONSENT_PREFIX)
        .unwrap_or_default()
        .into_iter()
        .map(|(key, value)| (key[CONSENT_PREFIX.len()..].to_owned(), value))
        .collect();
    Some(Stored {
        data_dir,
        disabled: disabled(store),
        dev_folders: dev_folders(store),
        consents,
    })
}

/// Discovers every plugin and joins it with its stored state.
pub fn load(store: &Store, verify: Verify) -> Vec<Plugin> {
    stored(store).map_or_else(Vec::new, |stored| load_stored(&stored, verify))
}

pub fn load_stored(stored: &Stored, verify: Verify) -> Vec<Plugin> {
    let root = plugins_root(&stored.data_dir);
    install::clean_staging(&root);
    discovery::discover(&root, &stored.dev_folders, &host_version(), verify)
        .into_iter()
        .map(|discovered| {
            let disabled = stored.disabled.contains(&discovered.key);
            let state = match &discovered.loaded {
                Ok(loaded) => consent::state(
                    disabled,
                    stored.consents.get(&discovered.key).map(String::as_str),
                    &loaded.fingerprint,
                ),
                Err(_) if disabled => State::Disabled,
                Err(_) => State::Pending,
            };
            Plugin { discovered, state }
        })
        .collect()
}

/// A theme an active plugin contributes, parsed and checked.
#[derive(Debug, Clone)]
pub struct LoadedTheme {
    /// `plugin:<key>/<theme id>`, the value `workspace_theme` stores.
    pub id: String,
    pub title: String,
    pub file: ThemeFile,
}

/// Themes of active plugins. A theme file that fails to load is skipped
/// with its error; the plugin's other themes still load.
pub fn themes(plugins: &[Plugin]) -> (Vec<LoadedTheme>, Vec<String>) {
    let mut themes = Vec::new();
    let mut errors = Vec::new();
    for plugin in plugins.iter().filter(|p| p.active()) {
        let Some(manifest) = plugin.manifest() else {
            continue;
        };
        for entry in &manifest.contributes.themes {
            let path = plugin.discovered.root.join(&entry.path);
            let parsed = std::fs::read_to_string(&path)
                .map_err(|e| format!("{}: {e}", path.display()))
                .and_then(|text| ThemeFile::parse(&text).map_err(|e| e.message));
            match parsed {
                Ok(file) => themes.push(LoadedTheme {
                    id: format!("plugin:{}/{}", plugin.key(), entry.id),
                    title: entry.title.clone(),
                    file,
                }),
                Err(error) => errors.push(format!("{} theme {}: {error}", plugin.key(), entry.id)),
            }
        }
    }
    (themes, errors)
}

/// Approves a plugin that needs no review: a `data` plugin is approved by
/// the user's one click on Enable, with the fingerprint discovery computed.
pub fn one_click(plugin: &Plugin) -> bool {
    plugin.manifest().is_some_and(|m| m.execution == Tier::Data)
}

/// Installs the plugin in `folder` and approves it with the fingerprint the
/// user reviewed. Returns its key.
pub fn install_folder(
    store: &Store,
    folder: &Path,
    approved: Option<&str>,
) -> Result<String, String> {
    let data_dir = store.data_dir().ok_or("the app has no data folder")?;
    let root = plugins_root(data_dir);
    let staged = install::stage_folder(&root, folder, &host_version()).map_err(|e| e.message)?;
    let fingerprint = staged.fingerprint.clone();
    let approved = match approved {
        Some(approved) => approved.to_owned(),
        // Content-only plugins are installed and approved in one step.
        None if staged.manifest.execution == Tier::Data => fingerprint.clone(),
        None => {
            return Err(format!(
                "approval_required: {} needs review; approve {fingerprint}",
                staged.key
            ));
        }
    };
    let installed = staged.commit(&approved).map_err(|e| e.message)?;
    approve(store, &installed.key, &approved)?;
    Ok(installed.key)
}

/// Removes an installed plugin, clearing its state first so a crash halfway
/// never leaves an approved, half-removed plugin.
pub fn uninstall(store: &Store, key: &str) -> Result<(), String> {
    let data_dir = store.data_dir().ok_or("the app has no data folder")?;
    clear_consent(store, key)?;
    set_disabled(store, key, false)?;
    install::uninstall(&plugins_root(data_dir), key).map_err(|e| e.message)?;
    let data = plugin_data_dir(data_dir, key);
    if data.exists() {
        std::fs::remove_dir_all(&data).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("monocode.db")).unwrap();
        (dir, store)
    }

    fn dracula() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/dracula-theme")
    }

    #[test]
    fn installs_a_theme_plugin_and_loads_its_theme() {
        let (_dir, store) = store();
        let key = install_folder(&store, &dracula(), None).unwrap();
        assert_eq!(key, "local.dracula-theme");
        let plugins = load(&store, Verify::Rehash);
        assert_eq!(plugins.len(), 1);
        assert!(plugins[0].active(), "{:?}", plugins[0].error());
        let (themes, errors) = themes(&plugins);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(themes[0].id, "plugin:local.dracula-theme/dracula");

        set_disabled(&store, &key, true).unwrap();
        let plugins = load(&store, Verify::Lockfile);
        assert_eq!(plugins[0].state, State::Disabled);
        assert!(themes_of(&plugins).is_empty());

        uninstall(&store, &key).unwrap();
        assert!(load(&store, Verify::Lockfile).is_empty());
        assert!(consent(&store, &key).is_none());
    }

    fn themes_of(plugins: &[Plugin]) -> Vec<LoadedTheme> {
        themes(plugins).0
    }

    #[test]
    fn dev_folders_need_approval_and_are_listed() {
        let (_dir, store) = store();
        add_dev_folder(&store, &dracula()).unwrap();
        let plugins = load(&store, Verify::Lockfile);
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].state, State::Pending);
        assert!(plugins[0].dev_folder().is_some());
        assert!(one_click(&plugins[0]));
        let fingerprint = plugins[0].fingerprint().unwrap().to_owned();
        approve(&store, plugins[0].key(), &fingerprint).unwrap();
        assert!(load(&store, Verify::Lockfile)[0].active());
        remove_dev_folder(&store, plugins[0].dev_folder().unwrap()).unwrap();
        assert!(load(&store, Verify::Lockfile).is_empty());
    }
}
