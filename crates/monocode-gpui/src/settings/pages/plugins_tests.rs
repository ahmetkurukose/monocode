use std::sync::{Arc, Mutex};

use crate::settings::{
    Preferences, Section, SettingsContext, SettingsView, palette, theme_options,
};
use gpui::{
    AppContext, Bounds, TestAppContext, VisualTestContext, WindowBounds, WindowHandle,
    WindowOptions, point, px, size,
};
use monocode_core::store::Store;

const DRACULA: &str = "plugin:local.dracula-theme/dracula";

fn example() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/dracula-theme")
}

/// An app database whose data folder lists the Dracula example as a
/// development folder (not yet approved).
fn store(dir: &std::path::Path) -> crate::runtime::Database {
    let store = Store::open_monocode(&dir.join("monocode.db")).unwrap();
    monocode_core::plugins::add_dev_folder(&store, &example()).unwrap();
    Arc::new(Mutex::new(store))
}

fn window(store: crate::runtime::Database, cx: &mut TestAppContext) -> WindowHandle<SettingsView> {
    cx.update(|cx| crate::plugins::init(store, cx));
    let window = cx.update(|cx| {
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(1200.), px(2000.)),
                ))),
                ..Default::default()
            },
            |_, cx| {
                cx.new(|cx| {
                    SettingsView::new(
                        Section::Plugins,
                        Preferences::default(),
                        SettingsContext::default(),
                        cx,
                    )
                })
            },
        )
        .unwrap()
    });
    cx.run_until_parked();
    window
}

fn click(visual: &mut VisualTestContext, selector: &'static str) {
    let at = visual
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not drawn"))
        .center();
    visual.simulate_click(at, Default::default());
    visual.run_until_parked();
}

fn offered() -> bool {
    theme_options().iter().any(|(id, ..)| id == DRACULA)
}

#[gpui::test]
fn turning_a_theme_plugin_on_offers_its_theme_and_off_removes_it(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let window = window(store(dir.path()), cx);
    let visual = &mut VisualTestContext::from_window(window.into(), cx);

    // Found, waiting for the user: nothing it contributes is live yet.
    cx.update(|cx| {
        let plugins = cx.global::<crate::plugins::Plugins>();
        assert_eq!(plugins.list.len(), 1);
        assert_eq!(plugins.list[0].key(), "local.dracula-theme");
        assert!(!plugins.list[0].active());
    });
    assert!(!offered());
    assert!(visual.debug_bounds("settings-plugin-0").is_some());

    click(visual, "settings-plugin-enable-0");
    assert!(offered());
    // One click applies the theme the plugin brings.
    click(visual, "settings-plugin-use-theme-0-0");
    window
        .update(visual, |view, _, _| {
            assert_eq!(view.prefs.workspace_theme, DRACULA)
        })
        .unwrap();
    assert_eq!(palette(DRACULA, false).surface, 0x282a36);
    assert_eq!(palette(DRACULA, true).surface, 0xfffbeb);
    assert_eq!(
        crate::settings::palettes::plugin_ansi(DRACULA, false).unwrap()[1],
        0xff5555
    );

    click(visual, "settings-plugin-disable-0");
    assert!(!offered());
    // An unknown theme id falls back to the default palette.
    assert_eq!(
        palette(DRACULA, false).surface,
        palette("default", false).surface
    );

    click(visual, "settings-plugin-remove-folder-0");
    cx.update(|cx| assert!(cx.global::<crate::plugins::Plugins>().list.is_empty()));
}

/// A content-only plugin with a shortcut and a palette alias for Settings,
/// plus a shortcut on a key the app already uses.
fn shortcut_plugin() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("socode-plugin.json"),
        r#"{"manifestVersion":1,"id":"settings-keys","name":"Settings keys","version":"1.0.0",
            "engines":{"socode":">=0.16.0"},"execution":"data",
            "contributes":{
              "keybindings":[
                {"key":"cmd-alt-shift-y","action":"App: Settings"},
                {"key":"cmd-,","action":"App: Search"}
              ],
              "commands":[{"id":"open-settings","title":"Open SOCode settings","action":"App: Settings"}]
            }}"#,
    )
    .unwrap();
    dir
}

fn binding_for(keys: &str, cx: &gpui::App) -> Option<&'static str> {
    // GPUI prints modifiers in its own order (alt-cmd-shift-y).
    let keys = keys
        .split(' ')
        .map(|k| gpui::Keystroke::parse(k).unwrap().unparse())
        .collect::<Vec<_>>()
        .join(" ");
    cx.key_bindings()
        .borrow()
        .bindings()
        .find(|b| {
            b.keystrokes()
                .iter()
                .map(|k| k.unparse())
                .collect::<Vec<_>>()
                .join(" ")
                == keys
        })
        .map(|b| b.action().name())
}

#[gpui::test]
fn plugin_shortcuts_add_free_keys_and_aliases_reach_builtin_actions(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let plugin = shortcut_plugin();
    let store = Store::open_monocode(&dir.path().join("monocode.db")).unwrap();
    // Content-only: approved with the fingerprint discovery computes.
    monocode_core::plugins::add_dev_folder(&store, plugin.path()).unwrap();
    let found = monocode_core::plugins::load(
        &store,
        monocode_core::plugins::socode_plugins::discovery::Verify::Lockfile,
    );
    monocode_core::plugins::approve(&store, found[0].key(), found[0].fingerprint().unwrap())
        .unwrap();
    let store = Arc::new(Mutex::new(store));

    cx.update(|cx| {
        crate::shell::bind_keys(cx);
        crate::settings::apply_keybindings(&Preferences::default(), cx);
        crate::plugins::init(store, cx);
    });
    cx.run_until_parked();

    cx.update(|cx| {
        assert_eq!(
            binding_for("cmd-alt-shift-y", cx),
            Some("workspace::OpenSettings")
        );
        // The app keeps its own key: the plugin's second shortcut is skipped.
        assert_eq!(binding_for("cmd-,", cx), Some("workspace::OpenSettings"));
        let aliases = cx.global::<crate::plugins::Plugins>().aliases();
        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases[0].title, "Open SOCode settings");
        let action = crate::settings::builtin_action(&aliases[0].action, cx).unwrap();
        assert_eq!(action.name(), "workspace::OpenSettings");
    });

    // Turned off, its shortcut goes away.
    cx.update(|cx| crate::plugins::disable("local.settings-keys".into(), cx));
    cx.run_until_parked();
    cx.update(|cx| assert_eq!(binding_for("cmd-alt-shift-y", cx), None));
}

#[gpui::test]
fn a_native_plugin_offers_its_commands_and_its_worker_waits_for_use(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let plugin = tempfile::tempdir().unwrap();
    std::fs::write(
        plugin.path().join("socode-plugin.json"),
        r#"{"manifestVersion":1,"id":"ops","name":"Ops","version":"1.0.0",
            "engines":{"socode":">=0.16.0"},"execution":"native","pluginApi":1,
            "main":"main.py","runtime":"python3",
            "contributes":{"commands":[{"id":"deploy","title":"Ops: Deploy"},
                                       {"id":"palette","title":"Palette","action":"App: Command Palette"}]}}"#,
    )
    .unwrap();
    std::fs::write(plugin.path().join("main.py"), "").unwrap();
    let store = Store::open_monocode(&dir.path().join("monocode.db")).unwrap();
    monocode_core::plugins::add_dev_folder(&store, plugin.path()).unwrap();
    let found = monocode_core::plugins::load(
        &store,
        monocode_core::plugins::socode_plugins::discovery::Verify::Lockfile,
    );
    monocode_core::plugins::approve(&store, found[0].key(), found[0].fingerprint().unwrap())
        .unwrap();
    cx.update(|cx| crate::plugins::init(Arc::new(Mutex::new(store)), cx));
    cx.run_until_parked();
    cx.update(|cx| {
        let commands = cx.global::<crate::plugins::Plugins>().handler_commands();
        assert_eq!(commands.len(), 1, "aliases are not worker commands");
        assert_eq!(commands[0].title, "Ops: Deploy");
        // No status items: nothing starts until a command runs.
        assert!(!crate::plugin_workers::running("local.ops", cx));
        assert!(cx.has_global::<crate::plugin_workers::Workers>());
    });
}
