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
