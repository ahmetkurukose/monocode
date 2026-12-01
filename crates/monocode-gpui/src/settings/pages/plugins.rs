//! Settings → Plugins (docs/native/plugins/design.md): every installed plugin
//! and development folder with what it may do, enabling it with the exact
//! access shown (its consent fingerprint), turning it off, and removing it,
//! and the values of the settings an enabled plugin declares.
use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

use crate::{
    input::{self, Input},
    plugins::{self, Plugins},
    settings::{
        SettingsView,
        widgets::{note, primary_button, red, secondary_button},
    },
    theme::*,
};
use gpui::{
    AnyElement, Context, ElementId, Entity, PathPromptOptions, SharedString, div, prelude::*, px,
};
use monocode_core::plugins::{
    Plugin,
    socode_plugins::{
        consent::State,
        contributions::{SettingEntry, SettingScope, SettingType},
    },
};
use serde_json::{Value, json};

impl SettingsView {
    pub(super) fn plugins_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (list, error, problems, loading) = match cx.try_global::<Plugins>() {
            Some(p) => (
                p.list.clone(),
                p.error.clone(),
                p.problems.clone(),
                p.loading,
            ),
            None => (Vec::new(), None, Vec::new(), false),
        };
        let actions = div()
            .px_4()
            .py(px(14.))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                primary_button("plugins-install-folder", "Install from folder…", false)
                    .child("Install from folder…")
                    .on_click(cx.listener(|_, _, _, cx| pick_folder(false, cx))),
            )
            .child(
                secondary_button("plugins-add-dev", "Add development folder…", false, false)
                    .child("Add development folder…")
                    .on_click(cx.listener(|_, _, _, cx| pick_folder(true, cx))),
            )
            .child(
                secondary_button("plugins-reload", "Reload", false, false)
                    .child("Reload")
                    .on_click(cx.listener(|_, _, _, cx| plugins::reload(cx))),
            )
            .into_any_element();
        let mut add = vec![actions];
        for line in error.into_iter().chain(problems) {
            add.push(
                div()
                    .px_4()
                    .pb(px(12.))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(red(0.9))
                    .child(line)
                    .into_any_element(),
            );
        }
        let mut page = vec![self.group(
            Some("plugins-add"),
            true,
            "Add plugin",
            Some("A plugin is a folder with a socode-plugin.json. Installing copies it into SOCode; a development folder is loaded in place and reloaded when you press Reload. Content-only plugins (themes) run no code.".into()),
            None,
            add,
        )];
        let mut rows = Vec::new();
        if list.is_empty() {
            rows.push(note(if loading {
                "Loading plugins…"
            } else {
                "No plugins yet. Install one from a folder above."
            }));
        }
        for (ix, plugin) in list.into_iter().enumerate() {
            rows.push(self.plugin_row(ix, plugin, cx));
        }
        page.push(self.group(
            Some("plugins-installed"),
            false,
            "Plugins",
            None,
            None,
            rows,
        ));
        page
    }

    fn plugin_row(&mut self, ix: usize, plugin: Plugin, cx: &mut Context<Self>) -> AnyElement {
        let key = plugin.key().to_owned();
        let manifest = plugin.manifest().cloned();
        let name = manifest
            .as_ref()
            .map_or_else(|| key.clone(), |m| m.name.clone());
        let small = |text: String, alpha: f32| {
            div()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(content(alpha))
                .child(text)
        };
        let mut facts = vec![key.clone()];
        if let Some(m) = &manifest {
            facts.push(format!("v{}", m.version));
            facts.push(m.execution.as_str().to_owned());
        }
        if plugin.dev_folder().is_some() {
            facts.push("development folder".into());
        }
        let state = match (plugin.state, plugin.error()) {
            (_, Some(_)) => "Can't load",
            (State::Approved, None) => "On",
            (State::Disabled, None) => "Off",
            (State::Pending, None) => "Needs review",
        };
        let mut details = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(content(1.))
                            .child(name.clone()),
                    )
                    .child(small(state.into(), 0.55)),
            )
            .child(small(facts.join(" · "), 0.4));
        if let Some(description) = manifest.as_ref().and_then(|m| m.description.clone()) {
            details = details.child(small(description, 0.6));
        }
        if let Some(error) = plugin.error() {
            details = details.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(red(0.9))
                    .child(error),
            );
        }
        // What enabling grants, shown before the user enables it.
        if plugin.state != State::Approved
            && let Some(m) = &manifest
        {
            details = details.child(small(m.execution.consent_text().into(), 0.7));
            for capability in &m.capabilities {
                details =
                    details.child(small(format!("• {}", capability.kind.consent_text()), 0.7));
            }
            let themes = m.contributes.themes.len();
            if themes > 0 {
                details = details.child(small(
                    format!(
                        "Adds {themes} theme{} to Appearance.",
                        if themes == 1 { "" } else { "s" }
                    ),
                    0.6,
                ));
            }
            let editors: Vec<String> = m
                .contributes
                .custom_editors
                .iter()
                .flat_map(|e| e.extensions.iter().cloned())
                .collect();
            if !editors.is_empty() {
                details = details.child(small(
                    format!("Opens {} files in its own editor.", editors.join(", ")),
                    0.6,
                ));
            }
        }
        // A worker's state, once the plugin is on.
        if plugin.active()
            && manifest
                .as_ref()
                .is_some_and(|m| m.contributes.needs_worker() && m.execution.has_worker())
        {
            let failure = cx
                .try_global::<crate::plugin_workers::Workers>()
                .and_then(|w| w.failures.get(&key).cloned());
            let line = if crate::plugin_workers::running(&key, cx) {
                small("Its program is running.".into(), 0.55)
            } else if let Some(failure) = failure {
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(red(0.9))
                    .child(failure)
            } else {
                small("Its program starts when you use it.".into(), 0.45)
            };
            details = details.child(line);
            if let Some(last) = crate::plugin_workers::log(&key, cx).last() {
                details = details.child(small(format!("Log: {last}"), 0.4));
            }
        }
        // Its declared settings, drawn by SOCode, once it is on.
        if plugin.state == State::Approved
            && plugin.error().is_none()
            && let Some(m) = &manifest
            && !m.contributes.settings.is_empty()
        {
            details = details.child(self.plugin_settings(&key, &m.contributes.settings, cx));
        }
        // Its modes: their place on the mode bar, and "stop when hidden".
        if plugin.active()
            && let Some(modes) = crate::plugin_views::surfaces::settings::card(&key, cx)
        {
            details = details.child(modes);
        }

        let mut buttons = div().flex().flex_shrink_0().items_center().gap_2();
        // Installing a theme only offers it; one click here applies it.
        if plugin.active()
            && let Some(m) = &manifest
        {
            for (theme_ix, theme) in m.contributes.themes.iter().enumerate() {
                let id = format!("plugin:{key}/{}", theme.id);
                let label = if self.prefs.workspace_theme == id {
                    format!("{} in use", theme.title)
                } else {
                    format!("Use {}", theme.title)
                };
                let in_use = self.prefs.workspace_theme == id;
                buttons = buttons.child(
                    secondary_button(
                        ElementId::NamedInteger(
                            "plugin-use-theme".into(),
                            (ix * 64 + theme_ix) as u64,
                        ),
                        label.clone(),
                        false,
                        in_use,
                    )
                    .debug_selector(move || format!("settings-plugin-use-theme-{ix}-{theme_ix}"))
                    .child(label)
                    .when(!in_use, |b| {
                        b.on_click(cx.listener(move |this, _, _, cx| {
                            let id = id.clone();
                            this.update(cx, |p| p.apply_workspace_theme(id));
                        }))
                    }),
                );
            }
        }
        if plugin.error().is_none() {
            if plugin.state == State::Approved {
                let off_key = key.clone();
                buttons = buttons.child(
                    secondary_button(
                        ElementId::NamedInteger("plugin-disable".into(), ix as u64),
                        "Turn off",
                        false,
                        false,
                    )
                    .debug_selector(move || format!("settings-plugin-disable-{ix}"))
                    .child("Turn off")
                    .on_click(
                        cx.listener(move |_, _, _, cx| plugins::disable(off_key.clone(), cx)),
                    ),
                );
            } else if let Some(fingerprint) = plugin.fingerprint().map(str::to_owned) {
                let on_key = key.clone();
                buttons = buttons.child(
                    primary_button(
                        ElementId::NamedInteger("plugin-enable".into(), ix as u64),
                        "Turn on",
                        false,
                    )
                    .debug_selector(move || format!("settings-plugin-enable-{ix}"))
                    .child("Turn on")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        plugins::approve(on_key.clone(), fingerprint.clone(), cx)
                    })),
                );
            }
        }
        if let Some(folder) = plugin.dev_folder().map(|f| f.to_owned()) {
            buttons = buttons.child(
                secondary_button(
                    ElementId::NamedInteger("plugin-stop-dev".into(), ix as u64),
                    "Remove folder",
                    false,
                    false,
                )
                .debug_selector(move || format!("settings-plugin-remove-folder-{ix}"))
                .child("Remove folder")
                .on_click(
                    cx.listener(move |_, _, _, cx| plugins::remove_dev_folder(folder.clone(), cx)),
                ),
            );
        } else {
            let confirming = self.plugin_confirm_remove.as_deref() == Some(key.as_str());
            let label = if confirming {
                "Remove with its data"
            } else {
                "Remove"
            };
            let remove_key = key.clone();
            buttons = buttons.child(
                secondary_button(
                    ElementId::NamedInteger("plugin-remove".into(), ix as u64),
                    label,
                    true,
                    false,
                )
                .debug_selector(move || format!("settings-plugin-remove-{ix}"))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.plugin_confirm_remove.as_deref() == Some(remove_key.as_str()) {
                        this.plugin_confirm_remove = None;
                        plugins::uninstall(remove_key.clone(), cx);
                    } else {
                        this.plugin_confirm_remove = Some(remove_key.clone());
                    }
                    cx.notify();
                })),
            );
        }

        div()
            .id(ElementId::NamedInteger("plugin-row".into(), ix as u64))
            .debug_selector(move || format!("settings-plugin-{ix}"))
            .aria_label(SharedString::from(name))
            .px_4()
            .py(px(12.))
            .flex()
            .items_start()
            .gap_3()
            .when(ix > 0, |d| d.border_t_1().border_color(content(0.06)))
            .child(details)
            .child(buttons)
            .into_any_element()
    }
}

impl SettingsView {
    /// One line per declared setting: its title and description beside a
    /// control for its type.
    fn plugin_settings(
        &mut self,
        key: &str,
        entries: &[SettingEntry],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = plugins::current_settings(key, cx);
        let (kept, error) = cx
            .try_global::<Plugins>()
            .map(|p| {
                (
                    p.kept_secrets.get(key).cloned().unwrap_or_default(),
                    p.setting_error
                        .clone()
                        .filter(|(k, _)| k == key)
                        .map(|(_, e)| e),
                )
            })
            .unwrap_or_default();
        let project = crate::plugin_workers::current_project();
        let small = |text: String, alpha: f32| {
            div()
                .text_size(px(12.))
                .line_height(px(17.))
                .text_color(content(alpha))
                .child(text)
        };
        let mut list = div()
            .mt_2()
            .pt_2()
            .border_t_1()
            .border_color(content(0.06))
            .flex()
            .flex_col()
            .gap_3();
        for entry in entries {
            let is_kept = kept.contains(&entry.key);
            let controls =
                self.plugin_setting_controls(key, entry, current.get(&entry.key), is_kept, cx);
            let mut label = div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(content(0.9))
                        .child(entry.title.clone()),
                );
            if let Some(description) = &entry.description {
                label = label.child(small(description.clone(), 0.5));
            }
            if entry.scope == SettingScope::Project {
                let scope = match &project {
                    Some(path) => format!(
                        "For this project ({})",
                        std::path::Path::new(path)
                            .file_name()
                            .map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned())
                    ),
                    None => "For projects without their own value".to_owned(),
                };
                label = label.child(small(scope, 0.4));
            }
            if entry.kind == SettingType::Secret {
                let state = if is_kept {
                    "Kept in the keychain"
                } else {
                    "Not set"
                };
                label = label.child(small(state.into(), 0.4));
            }
            list = list.child(
                div().flex().items_start().gap_3().child(label).child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap_1()
                        .children(controls),
                ),
            );
        }
        if let Some(error) = error {
            list = list.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(red(0.9))
                    .child(error),
            );
        }
        list.into_any_element()
    }

    fn plugin_setting_controls(
        &mut self,
        key: &str,
        entry: &SettingEntry,
        value: Option<&Value>,
        kept: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let id = intern(format!("plugin-setting-{key}-{}", entry.key));
        let (plugin, setting) = (key.to_owned(), entry.key.clone());
        match entry.kind {
            SettingType::Boolean => {
                let on = value.and_then(Value::as_bool).unwrap_or(false);
                vec![
                    self.toggle(id, entry.title.clone(), on, false, cx, move |_, on, cx| {
                        plugins::set_setting(plugin.clone(), setting.clone(), Some(json!(on)), cx)
                    }),
                ]
            }
            SettingType::Enum => {
                let selected = value.and_then(Value::as_str).unwrap_or_default().to_owned();
                let options = entry
                    .options
                    .iter()
                    .map(|o| (o.clone(), SharedString::from(o.clone()), None))
                    .collect();
                vec![self.select(
                    id,
                    intern(entry.title.clone()),
                    &selected,
                    options,
                    Some(180.),
                    cx,
                    move |_, choice, cx| {
                        plugins::set_setting(
                            plugin.clone(),
                            setting.clone(),
                            Some(json!(choice)),
                            cx,
                        )
                    },
                )]
            }
            SettingType::String | SettingType::Text | SettingType::Number | SettingType::Secret => {
                let text = match value {
                    Some(Value::String(text)) => text.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => String::new(),
                };
                let input = self.plugin_setting_field(id, key, entry, text, cx);
                let multiline = entry.kind == SettingType::Text;
                let field = div()
                    .w(px(if entry.kind == SettingType::Number {
                        100.
                    } else {
                        220.
                    }))
                    .when(!multiline, |d| d.h(px(28.)))
                    .when(multiline, |d| d.py_1())
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded_md()
                    .border_1()
                    .border_color(content(0.1))
                    .bg(content(0.04))
                    .child(input)
                    .into_any_element();
                let save_entry = entry.clone();
                let save_key = key.to_owned();
                let mut controls = vec![
                    field,
                    secondary_button(
                        SharedString::from(format!("{id}-save")),
                        "Save",
                        false,
                        false,
                    )
                    .child("Save")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.save_plugin_setting(id, save_key.clone(), save_entry.clone(), cx)
                    }))
                    .into_any_element(),
                ];
                if entry.kind == SettingType::Secret && kept {
                    controls.push(
                        secondary_button(
                            SharedString::from(format!("{id}-clear")),
                            "Clear",
                            true,
                            false,
                        )
                        .child("Clear")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            plugins::set_secret_setting(plugin.clone(), setting.clone(), None, cx)
                        }))
                        .into_any_element(),
                    );
                }
                controls
            }
        }
    }

    /// The text field of a `string`, `text`, `number` or `secret` setting,
    /// made once and filled with the value it had then (a secret's never).
    fn plugin_setting_field(
        &mut self,
        id: &'static str,
        key: &str,
        entry: &SettingEntry,
        text: String,
        cx: &mut Context<Self>,
    ) -> Entity<Input> {
        if let Some(input) = self.fields.get(id) {
            return input.clone();
        }
        let kind = entry.kind;
        let title = entry.title.clone();
        let input = cx.new(|cx| {
            let mut input = match kind {
                SettingType::Text => Input::multiline_field(&title, "", cx),
                SettingType::Secret => {
                    let mut input =
                        Input::field(title.clone(), "Enter a new value", content(0.35), cx);
                    input.set_secret(true);
                    input
                }
                _ => Input::field(title.clone(), "Default", content(0.35), cx),
            };
            input.set_font_size(12.);
            if kind != SettingType::Secret {
                input.set_text(text, cx);
            }
            input
        });
        self._subscriptions
            .push(cx.subscribe(&input, |_, _, _: &input::Changed, cx| cx.notify()));
        if kind != SettingType::Text {
            let (key, entry) = (key.to_owned(), entry.clone());
            self._subscriptions.push(cx.subscribe(
                &input,
                move |this, _, _: &input::Submitted, cx| {
                    this.save_plugin_setting(id, key.clone(), entry.clone(), cx)
                },
            ));
        }
        self.fields.insert(id, input.clone());
        input
    }

    /// Saves what the field `id` holds as `entry`'s value: empty resets a
    /// value to its default; a secret goes to the keychain and leaves the
    /// field.
    fn save_plugin_setting(
        &mut self,
        id: &'static str,
        key: String,
        entry: SettingEntry,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.fields.get(id).cloned() else {
            return;
        };
        let text = input.read(cx).content.to_string();
        match entry.kind {
            SettingType::Secret => {
                if text.is_empty() {
                    return;
                }
                plugins::set_secret_setting(key, entry.key, Some(text), cx);
                input.update(cx, |input, cx| input.set_text(String::new(), cx));
            }
            SettingType::Number => {
                let text = text.trim();
                let value = if text.is_empty() {
                    None
                } else if let Ok(n) = text.parse::<i64>() {
                    Some(json!(n))
                } else {
                    match text
                        .parse::<f64>()
                        .ok()
                        .and_then(serde_json::Number::from_f64)
                    {
                        Some(n) => Some(Value::Number(n)),
                        None => {
                            return plugins::setting_failed(
                                key,
                                format!("\"{}\" must be a number", entry.title),
                                cx,
                            );
                        }
                    }
                };
                plugins::set_setting(key, entry.key, value, cx);
            }
            SettingType::String | SettingType::Text => {
                let value = (!text.is_empty()).then(|| json!(text));
                plugins::set_setting(key, entry.key, value, cx);
            }
            SettingType::Boolean | SettingType::Enum => {}
        }
        cx.notify();
    }
}

/// Element ids and labels the settings widgets take as `&'static str`, made
/// once per distinct text (a plugin's settings are few and fixed).
fn intern(text: String) -> &'static str {
    static NAMES: LazyLock<Mutex<HashSet<&'static str>>> = LazyLock::new(Default::default);
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(name) = names.get(text.as_str()) {
        return *name;
    }
    let name: &'static str = Box::leak(text.into_boxed_str());
    names.insert(name);
    name
}

/// Asks for a plugin folder, then installs it or adds it as a development
/// folder.
fn pick_folder(dev: bool, cx: &mut gpui::App) {
    let picker = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(if dev {
            "Add folder".into()
        } else {
            "Install".into()
        }),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = picker.await else {
            return;
        };
        let Some(folder) = paths.into_iter().next() else {
            return;
        };
        cx.update(|cx| {
            if dev {
                plugins::add_dev_folder(folder, cx)
            } else {
                plugins::install_folder(folder, cx)
            }
        });
    })
    .detach();
}

#[cfg(test)]
#[path = "plugins_tests.rs"]
mod tests;
