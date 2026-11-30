//! The plugin service's app half: loads plugins off the main thread, turns
//! what active plugins contribute into the app's registries (P0: themes), and
//! runs the user's plugin actions from Settings → Plugins. The UI-free half
//! is `monocode_core::plugins`; the contract is
//! `docs/native/plugins/design.md`.

use std::path::PathBuf;

use gpui::{App, Global};
use monocode_core::plugins::{
    self, LoadedTheme, Plugin,
    socode_plugins::{discovery::Verify, theme::Variant},
};

use crate::runtime::{Database, locked};
use crate::settings::palettes::{Palette, PluginTheme, PluginVariant, set_plugin_themes};

pub(crate) struct Plugins {
    store: Database,
    pub list: Vec<Plugin>,
    /// Problems that are not one plugin's load error (a bad theme file).
    pub problems: Vec<String>,
    /// The last action's error, shown on the Plugins page.
    pub error: Option<String>,
    pub loading: bool,
    /// The development folders being watched, and the watch itself. Saving
    /// a file in one reloads plugins; dropping the watch ends its task.
    watched: Vec<PathBuf>,
    watch: Option<crate::fs_watch::Watch>,
}
impl Global for Plugins {}

/// A shortcut an active plugin adds to a built-in action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Binding {
    pub plugin: String,
    pub key: String,
    /// The action's keymap name (`App: Command Palette`).
    pub action: String,
}

/// The plugin editor chosen for a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EditorChoice {
    pub key: String,
    pub title: String,
    /// The HTML page inside the plugin.
    pub entry: String,
    /// The editor takes the file as bytes (`contentKind: bytes`).
    pub bytes: bool,
}

/// What starting each active plugin's worker needs: plugins whose
/// contributions are served by a worker and whose tier runs one (`script`
/// in the shared plugin host, `native` as its own program).
fn worker_specs(data_dir: &std::path::Path, cx: &App) -> Vec<monocode_core::plugin_worker::Spec> {
    let Some(plugins) = cx.try_global::<Plugins>() else {
        return Vec::new();
    };
    plugins
        .list
        .iter()
        .filter(|p| p.active())
        .filter_map(|p| Some((p, p.manifest()?)))
        .filter(|(_, m)| m.execution.has_worker() && m.contributes.needs_worker())
        .map(|(plugin, manifest)| monocode_core::plugin_worker::Spec {
            key: plugin.key().to_owned(),
            root: plugin.discovered.root.clone(),
            data_dir: plugins::plugin_data_dir(data_dir, plugin.key()),
            manifest: manifest.clone(),
            development: plugin.dev_folder().is_some(),
            // Declared settings at their defaults until the settings page
            // stores values (`plugins.settings.<key>`).
            settings: serde_json::Value::Object(
                manifest
                    .contributes
                    .settings
                    .iter()
                    .filter_map(|s| Some((s.key.clone(), s.default.clone()?)))
                    .collect(),
            ),
            dark: !crate::theme::is_light(),
            revision: plugin
                .discovered
                .loaded
                .as_ref()
                .map(|l| l.content_hash.clone())
                .unwrap_or_default(),
        })
        .collect()
}

/// A command a plugin's worker runs, for the command palette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HandlerCommand {
    pub key: String,
    pub plugin_name: String,
    pub id: String,
    pub title: String,
}

/// Where Chromium keeps its profiles in this data mode, as browser pages
/// use it: plugin editor pages start the same engine.
pub(crate) fn browser_profiles(cx: &App) -> Option<PathBuf> {
    let store = cx.try_global::<Plugins>()?.store.clone();
    let store = locked(&store).ok()?;
    Some(store.data_dir()?.join("Browser"))
}

/// A new-file template an active plugin offers in the "+" menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct NewFile {
    pub key: String,
    pub id: String,
    pub title: String,
    /// With the dot: `.excalidraw`.
    pub extension: String,
    pub template: PathBuf,
}

/// Largest template a new file is made from.
const MAX_TEMPLATE_BYTES: u64 = 1024 * 1024;

/// Copies `new_file`'s template into `folder` as `<id><extension>`, or
/// `<id>-2<extension>`… when taken. Never overwrites.
pub(crate) fn create_from_template(
    new_file: &NewFile,
    folder: &std::path::Path,
) -> Result<PathBuf, String> {
    let meta = std::fs::symlink_metadata(&new_file.template).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > MAX_TEMPLATE_BYTES {
        return Err("the template is missing or larger than 1 MiB".into());
    }
    let bytes = std::fs::read(&new_file.template).map_err(|e| e.to_string())?;
    for n in 1..1000 {
        let name = if n == 1 {
            format!("{}{}", new_file.id, new_file.extension)
        } else {
            format!("{}-{n}{}", new_file.id, new_file.extension)
        };
        let path = folder.join(name);
        // `create_new` refuses a name that exists, so two clicks never race.
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                use std::io::Write;
                file.write_all(&bytes).map_err(|e| e.to_string())?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("no free file name".into())
}

/// A palette entry an active plugin adds for a built-in action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Alias {
    pub plugin: String,
    pub plugin_name: String,
    pub id: String,
    pub title: String,
    pub action: String,
}

impl Plugins {
    /// Shortcuts of active plugins, in plugin order (first installed first).
    pub(crate) fn bindings(&self) -> Vec<Binding> {
        self.active()
            .flat_map(|(key, manifest)| {
                manifest
                    .contributes
                    .keybindings
                    .iter()
                    .filter_map(move |b| {
                        // Bindings to the plugin's own commands need its worker
                        // (P2); view-scoped ones need its views (P3).
                        let action = b.action.clone()?;
                        b.when.is_none().then(|| Binding {
                            plugin: key.to_owned(),
                            key: b.key.clone(),
                            action,
                        })
                    })
            })
            .collect()
    }

    /// Command palette aliases of active plugins.
    pub(crate) fn aliases(&self) -> Vec<Alias> {
        self.active()
            .flat_map(|(key, manifest)| {
                manifest.contributes.commands.iter().filter_map(move |c| {
                    Some(Alias {
                        plugin: key.to_owned(),
                        plugin_name: manifest.name.clone(),
                        id: c.id.clone(),
                        title: c.title.clone(),
                        action: c.action.clone()?,
                    })
                })
            })
            .collect()
    }

    /// Commands active script and native plugins run in their workers.
    pub(crate) fn handler_commands(&self) -> Vec<HandlerCommand> {
        self.active()
            .filter(|(_, m)| m.execution.has_worker())
            .flat_map(|(key, manifest)| {
                manifest
                    .contributes
                    .commands
                    .iter()
                    .filter(|c| c.action.is_none())
                    .map(move |c| HandlerCommand {
                        key: key.to_owned(),
                        plugin_name: manifest.name.clone(),
                        id: c.id.clone(),
                        title: c.title.clone(),
                    })
            })
            .collect()
    }

    /// New-file templates of active plugins.
    pub(crate) fn new_files(&self) -> Vec<NewFile> {
        self.list
            .iter()
            .filter(|p| p.active())
            .filter_map(|p| Some((p, p.manifest()?)))
            .flat_map(|(plugin, manifest)| {
                manifest.contributes.new_files.iter().map(move |f| NewFile {
                    key: plugin.key().to_owned(),
                    id: f.id.clone(),
                    title: f.title.clone(),
                    extension: f.extension.clone(),
                    template: plugin.discovered.root.join(&f.template),
                })
            })
            .collect()
    }

    /// The plugin editor that opens `path` by default: the active
    /// `customEditors` entry whose extension matches the longest, or whose
    /// file name matches exactly.
    pub(crate) fn editor_for(&self, path: &str) -> Option<EditorChoice> {
        use monocode_core::plugins::socode_plugins::contributions::{ContentKind, EditorPriority};
        let name = std::path::Path::new(path)
            .file_name()?
            .to_string_lossy()
            .to_lowercase();
        let mut best: Option<(usize, EditorChoice)> = None;
        for (key, manifest) in self.active() {
            for editor in &manifest.contributes.custom_editors {
                if editor.priority != EditorPriority::Default {
                    continue;
                }
                let score = if editor.filenames.iter().any(|f| f.to_lowercase() == name) {
                    usize::MAX
                } else {
                    editor
                        .extensions
                        .iter()
                        .filter(|ext| name.ends_with(&ext.to_lowercase()))
                        .map(|ext| ext.len())
                        .max()
                        .unwrap_or(0)
                };
                if score > 0 && best.as_ref().is_none_or(|(s, _)| score > *s) {
                    best = Some((
                        score,
                        EditorChoice {
                            key: key.to_owned(),
                            title: editor.title.clone(),
                            entry: editor.entry.clone(),
                            bytes: editor.content_kind == ContentKind::Bytes,
                        },
                    ));
                }
            }
        }
        best.map(|(_, choice)| choice)
    }

    fn active(
        &self,
    ) -> impl Iterator<Item = (&str, &monocode_core::plugins::socode_plugins::Manifest)> {
        self.list
            .iter()
            .filter(|p| p.active())
            .filter_map(|p| Some((p.key(), p.manifest()?)))
    }
}

/// Saves arrive in bursts (an editor writes, renames, touches); one reload
/// after the burst settles.
const SETTLE: std::time::Duration = std::time::Duration::from_millis(200);

/// Starts the plugin service: the first load trusts the lockfile so startup
/// costs only reading JSON; a second pass rehashes installed trees in the
/// background and drops any that changed on disk.
pub(crate) fn init(store: Database, cx: &mut App) {
    cx.set_global(Plugins {
        store,
        list: Vec::new(),
        problems: Vec::new(),
        error: None,
        loading: true,
        watched: Vec::new(),
        watch: None,
    });
    reload_with(Verify::Lockfile, cx);
    reload_with(Verify::Rehash, cx);
}

pub(crate) fn reload(cx: &mut App) {
    reload_with(Verify::Lockfile, cx);
}

fn reload_with(verify: Verify, cx: &mut App) {
    let Some(this) = cx.try_global::<Plugins>() else {
        return;
    };
    let store = this.store.clone();
    let task = cx.background_executor().spawn(async move {
        let stored = plugins::stored(&*locked(&store)?).ok_or("the app has no data folder")?;
        let list = plugins::load_stored(&stored, verify);
        let (themes, mut problems) = plugins::themes(&list);
        // Skills and MCP servers reach agents started from now on.
        if let Err(error) = plugins::publish_agent_contributions(&stored.data_dir, &list) {
            problems.push(format!("agent skills and MCP servers: {error}"));
        }
        Ok::<_, String>((list, themes, problems, stored.data_dir))
    });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| match result {
            Ok((list, themes, problems, data_dir)) => apply(list, themes, problems, data_dir, cx),
            Err(error) => {
                let this = cx.global_mut::<Plugins>();
                this.loading = false;
                this.error = Some(error);
            }
        });
    })
    .detach();
}

fn apply(
    list: Vec<Plugin>,
    themes: Vec<LoadedTheme>,
    problems: Vec<String>,
    data_dir: PathBuf,
    cx: &mut App,
) {
    for problem in &problems {
        log::warn!("plugins: {problem}");
    }
    let themes: Vec<PluginTheme> = themes.into_iter().map(plugin_theme).collect();
    set_plugin_themes(themes);
    let folders: Vec<PathBuf> = list
        .iter()
        .filter_map(|p| p.dev_folder().map(|f| f.to_owned()))
        .collect();
    // The files of active plugins with editors are served to their pages.
    crate::plugin_editors::publish(
        list.iter()
            .filter(|p| p.active())
            .filter(|p| {
                p.manifest()
                    .is_some_and(|m| !m.contributes.custom_editors.is_empty())
            })
            .map(|p| (p.key().to_owned(), p.discovered.root.clone()))
            .collect(),
    );
    let this = cx.global_mut::<Plugins>();
    this.list = list;
    this.problems = problems;
    this.loading = false;
    if this.watched != folders {
        watch_dev_folders(folders, cx);
    }
    crate::settings::reapply_keybindings(cx);
    // Workers of active script and native plugins: started when needed,
    // stopped when their plugin goes.
    if !cx.has_global::<crate::plugin_workers::Workers>() {
        crate::plugin_workers::init(data_dir.clone(), cx);
        crate::plugin_dev::init(&data_dir, cx);
    }
    let specs = worker_specs(&data_dir, cx);
    crate::plugin_workers::reconcile(specs, cx);
    cx.refresh_windows();
}

/// Watches development folders so a save reloads plugins, as `dev watch`
/// promises authors. Replacing the watch drops the old one, which ends its
/// task.
fn watch_dev_folders(folders: Vec<PathBuf>, cx: &mut App) {
    let this = cx.global_mut::<Plugins>();
    this.watched = folders.clone();
    this.watch = None;
    // FSEvents' own thread would wake GPUI's deterministic test scheduler.
    if folders.is_empty() || cfg!(test) {
        return;
    }
    let Some((watch, changes)) = crate::fs_watch::watch(&folders) else {
        log::warn!("plugins: cannot watch development folders; use Reload");
        return;
    };
    this.watch = Some(watch);
    cx.spawn(async move |cx| {
        while changes.recv().await.is_ok() {
            cx.background_executor().timer(SETTLE).await;
            while changes.try_recv().is_ok() {}
            cx.update(reload);
        }
    })
    .detach();
}

fn plugin_theme(theme: LoadedTheme) -> PluginTheme {
    let variant = |v: &Variant| PluginVariant {
        palette: Palette {
            surface: v.app.surface.rgb(),
            panel: v.app.panel.rgb(),
            solid: v.app.solid.rgb(),
            content: v.app.content.rgb(),
            accent: v.app.accent.rgb(),
        },
        syntax: v.syntax.as_ref().map(|syntax| {
            plugins::socode_plugins::theme::SYNTAX_KEYS
                .map(|key| syntax.get(key).map_or(0xebebeb, |c| c.rgb()))
        }),
        ansi: v.terminal.as_ref().and_then(|t| {
            let colors: Vec<u32> = t.ansi.iter().map(|c| c.rgb()).collect();
            colors.try_into().ok()
        }),
    };
    PluginTheme {
        id: theme.id,
        label: theme.title,
        dark: theme.file.variants.dark.as_ref().map(variant),
        light: theme.file.variants.light.as_ref().map(variant),
    }
}

/// Runs a change against the database off the main thread, then reloads.
fn change(
    cx: &mut App,
    work: impl FnOnce(&monocode_core::store::Store) -> Result<(), String> + Send + 'static,
) {
    let Some(this) = cx.try_global::<Plugins>() else {
        return;
    };
    let store = this.store.clone();
    let task = cx
        .background_executor()
        .spawn(async move { work(&*locked(&store)?) });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            cx.global_mut::<Plugins>().error = result.err();
            reload(cx);
        });
    })
    .detach();
}

/// Enables a plugin with the fingerprint shown to the user.
pub(crate) fn approve(key: String, fingerprint: String, cx: &mut App) {
    change(cx, move |store| plugins::approve(store, &key, &fingerprint));
}

pub(crate) fn disable(key: String, cx: &mut App) {
    change(cx, move |store| plugins::set_disabled(store, &key, true));
}

pub(crate) fn uninstall(key: String, cx: &mut App) {
    change(cx, move |store| plugins::uninstall(store, &key));
}

pub(crate) fn add_dev_folder(folder: PathBuf, cx: &mut App) {
    change(cx, move |store| plugins::add_dev_folder(store, &folder));
}

pub(crate) fn remove_dev_folder(folder: PathBuf, cx: &mut App) {
    change(cx, move |store| plugins::remove_dev_folder(store, &folder));
}

/// Installs a folder; a `data` plugin is approved in the same step, others
/// stay pending until the user reviews them.
pub(crate) fn install_folder(folder: PathBuf, cx: &mut App) {
    change(cx, move |store| {
        plugins::install_folder(store, &folder, None).map(|_| ())
    });
}
