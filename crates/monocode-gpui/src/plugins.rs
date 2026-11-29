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
}
impl Global for Plugins {}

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
        let (themes, problems) = plugins::themes(&list);
        Ok::<_, String>((list, themes, problems))
    });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| match result {
            Ok((list, themes, problems)) => apply(list, themes, problems, cx),
            Err(error) => {
                let this = cx.global_mut::<Plugins>();
                this.loading = false;
                this.error = Some(error);
            }
        });
    })
    .detach();
}

fn apply(list: Vec<Plugin>, themes: Vec<LoadedTheme>, problems: Vec<String>, cx: &mut App) {
    for problem in &problems {
        log::warn!("plugins: {problem}");
    }
    let themes: Vec<PluginTheme> = themes.into_iter().map(plugin_theme).collect();
    set_plugin_themes(themes);
    let this = cx.global_mut::<Plugins>();
    this.list = list;
    this.problems = problems;
    this.loading = false;
    cx.refresh_windows();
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
