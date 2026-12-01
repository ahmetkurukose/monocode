//! A plugin's modes on its card in Settings → Plugins: each mode's place on
//! the mode bar with Pin / Unpin, and whether its program keeps running
//! once a mode was opened or stops while its modes are hidden.

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, SharedString, Window, div, px};

use super::store::{set_stop_when_hidden, stops_when_hidden};
use super::{Kind, PluginModeId, Surfaces, entries};
use crate::modes::{AppMode, MAX_MODES};
use crate::theme::content;

/// The card's mode rows for plugin `key`, when it has modes and is on.
pub(crate) fn card(key: &str, cx: &App) -> Option<AnyElement> {
    let modes: Vec<PluginModeId> = entries()
        .into_iter()
        .filter(|(_, e)| e.kind == Kind::Mode && e.key == key && e.available)
        .map(|(ix, _)| PluginModeId(ix))
        .collect();
    if modes.is_empty() {
        return None;
    }
    let pins = cx
        .try_global::<Surfaces>()
        .map(|s| s.records.pins.clone())
        .unwrap_or_default();
    let mut rows = div().pt_1().flex().flex_col().gap_1();
    for id in modes {
        let slot = pins.iter().find(|p| p.mode == id.id()).map(|p| p.slot);
        let place = match slot {
            Some(slot) => format!("{} mode · on the mode bar, ⌃{slot}", id.title()),
            None => format!(
                "{} mode · not pinned; open it from the palette or the mode bar's +",
                id.title()
            ),
        };
        let pinned = slot.is_some();
        rows = rows.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(content(0.6))
                        .child(place),
                )
                .child(button(
                    ElementId::Name(SharedString::from(format!("plugin-pin-{}", id.id()))),
                    if pinned { "Unpin" } else { "Pin" },
                    move |window, cx| pin(id, !pinned, window, cx),
                )),
        );
    }
    let stop = stops_when_hidden(key, cx);
    let warm_key = key.to_owned();
    rows = rows.child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(content(0.6))
                    .child(if stop {
                        "Its program stops while its modes are hidden."
                    } else {
                        "Its program keeps running once a mode was opened, until SOCode quits."
                    }),
            )
            .child(button(
                ElementId::Name(SharedString::from(format!("plugin-keep-warm-{key}"))),
                if stop {
                    "Keep running"
                } else {
                    "Stop when hidden"
                },
                move |_, cx| set_stop_when_hidden(&warm_key, !stop, cx),
            )),
    );
    Some(rows.into_any_element())
}

fn button(
    id: ElementId,
    label: &'static str,
    run: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex_shrink_0()
        .cursor_pointer()
        .px_2()
        .py(px(3.))
        .rounded(px(6.))
        .border_1()
        .border_color(content(0.12))
        .text_size(px(12.))
        .text_color(content(0.85))
        .hover(|s| s.bg(content(0.06)))
        .child(label)
        .on_click(move |_, window, cx| run(window, cx))
}

/// Pins plugin mode `id` to the bar's next free slot, or unpins it.
fn pin(id: PluginModeId, pin: bool, window: &mut Window, cx: &mut App) {
    let mode = AppMode::Plugin(id);
    let done = crate::code_shell::with_shell(window, cx, |shell, _, cx| {
        let bar = &mut shell.workspace.mode_bar;
        let done = if pin { bar.show(mode) } else { bar.hide(mode) };
        if done {
            shell.plugin_modes_changed(cx);
        }
        done
    });
    if done == Some(false) {
        let why = if pin {
            format!(
                "The mode bar holds {MAX_MODES} modes: hide one to pin {}.",
                id.title()
            )
        } else {
            "The mode bar keeps at least one mode.".to_owned()
        };
        crate::code_shell::context::notice(why, window, cx);
    }
    cx.refresh_windows();
}
