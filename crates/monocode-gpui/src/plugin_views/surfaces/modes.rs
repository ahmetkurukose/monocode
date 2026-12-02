//! Plugin modes on screen: the mode's whole body, its page in the rail's
//! slide, and what the mode bar shows of plugin modes (greyed slots of
//! missing plugins, the overflow of unpinned ones).

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, div, px};

use super::{PluginModeId, available_modes, ensure_mode, missing_text, mode_from_id, placeholder};
use crate::modes::AppMode;
use crate::popover::{MenuAction, MenuItem};
use crate::theme::{TITLE_BAR_HEIGHT, content, icon, inset_pane_fill};

/// The menu action that opens an unpinned plugin mode.
const OPEN: &str = "plugin-open:";

/// Plugin mode `id` on screen: a rail with its title and the mode bar
/// (`bar`), and the plugin's view on an inset card.
pub(crate) fn mode_body(
    id: PluginModeId,
    bar: AnyElement,
    rail_width: f32,
    catcher: AnyElement,
    cx: &mut App,
) -> AnyElement {
    // A mode that draws its own rail shows it there; others get their name.
    let sidebar = super::ensure_sidebar(id, cx);
    let body = match ensure_mode(id, cx) {
        Some(surface) => surface.into_any_element(),
        None => placeholder(missing_text(id.title(), id.missing() == Some("Turned off"))),
    };
    let header = div()
        .px_3()
        .py_2()
        .flex()
        .items_center()
        .gap_2()
        .child(icon(id.icon(), 16.).text_color(content(0.7)))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(content(0.9))
                .child(id.title()),
        );
    let middle = match sidebar {
        Some(sidebar) => div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(sidebar),
        None => div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(header)
            .child(div().flex_1().min_h_0()),
    };
    let rail = div()
        .relative()
        .w(px(rail_width))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(
            crate::shell::titlebar_drag_area()
                .w_full()
                .h(px(TITLE_BAR_HEIGHT))
                .flex_shrink_0(),
        )
        .child(middle)
        .child(div().py_2().pl(px(6.)).pr_2().flex_shrink_0().child(bar))
        // A sideways two-finger swipe over the rail moves between modes, as
        // in Dev and Browser.
        .child(catcher);
    let card = div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .overflow_hidden()
        .rounded(px(10.))
        .border_1()
        .border_color(content(0.08))
        .bg(inset_pane_fill())
        .child(body);
    let id_text = id.id();
    div()
        .debug_selector(move || format!("plugin-mode-{id_text}"))
        .relative()
        .flex_1()
        .min_h_0()
        .size_full()
        .flex()
        .child(rail)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .pt(px(8.))
                .pr(px(8.))
                .pb(px(8.))
                .flex()
                .child(card),
        )
        .into_any_element()
}

/// Plugin mode `id`'s page in the rail while the rail slides past it.
pub(crate) fn rail_body(id: PluginModeId, compact: bool) -> AnyElement {
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .child(icon(id.icon(), 20.).text_color(content(0.5)))
        .when(!compact, |d| {
            d.child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.5))
                    .child(id.title()),
            )
        })
        .into_any_element()
}

/// The mode menu's rows for plugin modes the bar does not show: each opens
/// its mode without pinning it.
pub(crate) fn overflow_items(shown: &[AppMode]) -> Vec<MenuItem> {
    let unpinned: Vec<AppMode> = (available_modes().into_iter())
        .filter(|mode| !shown.contains(mode))
        .collect();
    if unpinned.is_empty() {
        return Vec::new();
    }
    let mut items = vec![MenuItem::Separator, MenuItem::Header("Plugin modes".into())];
    for mode in unpinned {
        let AppMode::Plugin(id) = mode else {
            continue;
        };
        items.push(
            MenuAction::new(format!("{OPEN}{}", id.id()), format!("Open {}", id.title()))
                .icon(id.icon())
                .into(),
        );
    }
    items
}

/// The plugin mode a mode-menu action opens, if it is one of
/// [`overflow_items`].
pub(crate) fn overflow_pick(action: &str) -> Option<AppMode> {
    mode_from_id(action.strip_prefix(OPEN)?)
}

/// A mode button's tooltip: "Launchpad mode", or why it cannot open.
pub(crate) fn mode_tip(mode: AppMode) -> String {
    match mode {
        AppMode::Plugin(id) => match id.missing() {
            Some(why) => format!("{}: {why}", id.title()),
            None => format!("{} mode", id.title()),
        },
        mode => format!("{} mode", mode.label()),
    }
}

/// A pinned plugin mode whose plugin is missing or off: its button is
/// greyed and does not switch.
pub(crate) fn unavailable(mode: AppMode) -> bool {
    matches!(mode, AppMode::Plugin(id) if !id.available())
}
