//! Forms and actions (ui.md §7): `Button`, `IconButton`, `Input`,
//! `Textarea`, `Switch`, `Checkbox`, `Select`, `Radio`, `Slider` and
//! `Menu`, drawn with SOCode's own controls (the app's text field, menus,
//! searchable menu and button metrics).
//!
//! Value controls follow §6: the host keeps the value ([`Held`]) and changes
//! it as soon as the user acts; the plugin hears with an edit id
//! ([`change`]); the plugin's `value` / `checked` is taken only when
//! `ViewModel::takes_value` says its render is not a stale one, made before the
//! user's latest change ([`held`]).
//!
//! Event arguments are a list: `[]` for a press, `[value]` for a change.

use std::rc::Rc;

use gpui::{
    AnyElement, ClickEvent, Context, DispatchPhase, Entity, Focusable, FontWeight, Hsla,
    IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, Role, SharedString, Styled, Subscription, Toggled, WeakEntity, Window, canvas, div,
    prelude::*, px, relative,
};
use serde_json::{Value, json};
use socode_plugins::ui::tree::{Node, find};

use super::style::{self, eid};
use crate::input::{self, Input};
use crate::plugin_views::PluginView;
use crate::popover::{Anchor, AnchorSlot, Menu, MenuAction, MenuEvent, MenuItem, menu_popover};
use crate::pr_metadata::{BuildItems, SearchMenu};
use crate::theme::{accent_color, background_base, black, content, white};

pub(crate) fn render(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> Option<AnyElement> {
    Some(match node.kind.as_str() {
        "Button" => button(node, path, cx),
        "IconButton" => icon_button(node, path, cx),
        "Input" => text_field(view, node, path, false, window, cx),
        "Textarea" => text_field(view, node, path, true, window, cx),
        "Switch" => toggle(view, node, path, true, cx),
        "Checkbox" => toggle(view, node, path, false, cx),
        "Select" => select(view, node, path, cx),
        "Radio" => radio(view, node, path, cx),
        "Slider" => slider(view, node, path, cx),
        "Menu" => menu(view, node, path, window, cx),
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Host-owned values (§6)

/// A value control's host-owned value, kept at the control's path.
pub(crate) struct Held<T>(pub T);

/// The value to draw for the control at `path`: the host's, after taking
/// `plugin` (the node's own value) if the plugin's render is current.
pub(crate) fn held<T: Clone + 'static>(
    view: &mut PluginView,
    path: &str,
    node: &Node,
    plugin: Option<T>,
    default: impl FnOnce() -> T,
) -> T {
    let takes = view.model.takes_value(path, node);
    let first = plugin.clone();
    let held = view.node_state::<Held<T>>(path, move || Held(first.unwrap_or_else(default)));
    if takes && let Some(value) = plugin {
        held.0 = value;
    }
    held.0.clone()
}

/// The user changed the control at `path` to `value`: the host's value
/// changes now, and the plugin's `cb` (if any) hears `[arg]` with a new
/// edit id.
pub(crate) fn change<T: 'static>(
    this: &mut PluginView,
    path: &str,
    value: T,
    cb: Option<&str>,
    arg: Value,
    cx: &mut Context<PluginView>,
) {
    this.state.insert(path.to_owned(), Box::new(Held(value)));
    if let Some(cb) = cb {
        let edit = this.model.next_edit(path);
        this.fire(cb, json!([arg]), Some(edit), cx);
    }
    cx.notify();
}

/// A press: the plugin's `cb` hears `args` (no edit id).
pub(crate) fn press(this: &mut PluginView, cb: &str, args: Value, cx: &mut Context<PluginView>) {
    this.fire(cb, args, None, cx);
}

/// Whether the user may change a value control: not disabled, and not
/// read-only (§6: a `value_prop` with no change callback).
pub(crate) fn editable(node: &Node, value_prop: &str, cb: &str) -> bool {
    node.bool("disabled") != Some(true)
        && (node.callback(cb).is_some() || !node.props.contains_key(value_prop))
}

/// A JSON scalar as the text the controls compare by.
pub(crate) fn scalar_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// The callback `prop` of the node at `path` in the tree on screen now.
fn current_callback(this: &PluginView, path: &str, prop: &str) -> Option<String> {
    let root = this.root.clone()?;
    find(&root, path)?.callback(prop).map(str::to_owned)
}

// ---------------------------------------------------------------------------
// Drags

/// While drawn, follows the pointer anywhere in the window: `on_move` with
/// each position while the left button is held, `on_end` once it is let go.
/// Draw it only while a drag runs.
pub(crate) fn drag_tracker(
    weak: WeakEntity<PluginView>,
    on_move: impl Fn(&mut PluginView, Point<Pixels>, &mut Context<PluginView>) + 'static,
    on_end: impl Fn(&mut PluginView, &mut Context<PluginView>) + 'static,
) -> impl IntoElement {
    let on_move = Rc::new(on_move);
    let on_end = Rc::new(on_end);
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let (moved, ended, target) = (on_move.clone(), on_end.clone(), weak.clone());
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                let _ = target.update(cx, |this, cx| {
                    if event.pressed_button == Some(MouseButton::Left) {
                        moved(this, event.position, cx);
                    } else {
                        ended(this, cx);
                    }
                });
            });
            let (ended, target) = (on_end.clone(), weak.clone());
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                    let _ = target.update(cx, |this, cx| ended(this, cx));
                }
            });
        },
    )
    .absolute()
    .size(px(0.))
}

// ---------------------------------------------------------------------------
// Buttons

/// Readable ink on a solid `fill`, by its relative luminance.
fn ink_on(fill: Hsla) -> Hsla {
    let rgba = fill.to_rgb();
    let linear = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let luminance = 0.2126 * linear(rgba.r) + 0.7152 * linear(rgba.g) + 0.0722 * linear(rgba.b);
    if luminance > 0.179 {
        black(1.)
    } else {
        white(1.)
    }
}

/// A shortcut as SOCode shows keys: `cmd-shift-k` → `⌘⇧K`.
fn shortcut_label(shortcut: &str) -> String {
    shortcut
        .split(['-', '+', ' '])
        .filter(|part| !part.is_empty())
        .map(|part| match part.to_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" => "⌘".to_owned(),
            "shift" => "⇧".to_owned(),
            "alt" | "option" | "opt" => "⌥".to_owned(),
            "ctrl" | "control" => "⌃".to_owned(),
            "enter" | "return" => "↵".to_owned(),
            "escape" | "esc" => "⎋".to_owned(),
            "backspace" => "⌫".to_owned(),
            "tab" => "⇥".to_owned(),
            "up" => "↑".to_owned(),
            "down" => "↓".to_owned(),
            "left" => "←".to_owned(),
            "right" => "→".to_owned(),
            "space" => "Space".to_owned(),
            _ => part.to_uppercase(),
        })
        .collect()
}

/// The settings buttons' metrics (SecondaryButton.tsx): 12px text in a
/// rounded frame.
fn button_frame(path: &str, label: &str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(eid(path, ""))
        .role(Role::Button)
        .aria_label(SharedString::from(label.to_owned()))
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded_md()
        .border_1()
        .border_color(gpui::transparent_black())
        .px(px(10.))
        .py_1()
        .text_size(px(12.))
        .line_height(px(16.))
        .whitespace_nowrap()
}

fn button(node: &Node, path: &str, cx: &mut Context<PluginView>) -> AnyElement {
    let label = node
        .str("label")
        .map(str::to_owned)
        .unwrap_or_else(|| node.text());
    let tone = node.str("tone");
    let variant = node.str("variant").unwrap_or("outline");
    let loading = node.bool("loading") == Some(true);
    let disabled = node.bool("disabled") == Some(true);
    let cb = node.callback("onPress").map(str::to_owned);
    let inert = disabled || loading || cb.is_none();
    let neutral = matches!(tone, None | Some("neutral" | "muted"));

    let frame = match (variant, neutral) {
        // The app's own buttons where they fit.
        ("solid", true) => {
            crate::settings::widgets::primary_button(eid(path, ""), label.clone(), inert)
        }
        ("outline", true) => {
            crate::settings::widgets::secondary_button(eid(path, ""), label.clone(), false, inert)
        }
        ("outline", false) if tone == Some("danger") => {
            crate::settings::widgets::secondary_button(eid(path, ""), label.clone(), true, inert)
        }
        ("solid", false) => {
            let fill = style::tone_color(tone);
            let ink = ink_on(fill);
            button_frame(path, &label)
                .bg(fill)
                .text_color(ink)
                .font_weight(FontWeight::MEDIUM)
                .map(|d| {
                    if inert {
                        d.opacity(0.4)
                    } else {
                        d.cursor_pointer().hover(move |s| s.bg(fill.opacity(0.85)))
                    }
                })
        }
        ("outline", false) => {
            let ink = style::tone_color(tone);
            button_frame(path, &label)
                .border_color(style::tone_border(tone))
                .text_color(ink)
                .map(|d| {
                    if inert {
                        d.opacity(0.4)
                    } else {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(style::tone_fill(tone, 0.12)))
                    }
                })
        }
        // Ghost.
        _ => {
            let ink = if neutral {
                content(0.7)
            } else {
                style::tone_color(tone)
            };
            button_frame(path, &label).text_color(ink).map(|d| {
                if inert {
                    d.opacity(0.4)
                } else {
                    d.cursor_pointer().hover(move |s| {
                        s.bg(content(0.08))
                            .text_color(if neutral { content(1.) } else { ink })
                    })
                }
            })
        }
    };
    // The icon takes the button's ink.
    let icon_ink = match (variant, neutral) {
        ("solid", true) => background_base(),
        ("solid", false) => ink_on(style::tone_color(tone)),
        (_, true) => content(0.7),
        _ => style::tone_color(tone),
    };
    let icon = node.str("icon").map(style::icon_path);
    let shortcut = node.str("shortcut").map(shortcut_label);
    let element = frame
        .when(loading, |d| {
            d.aria_description("Busy")
                .child(crate::right_panel::spinner(
                    eid(path, "spinner"),
                    "loader-03",
                    12.,
                ))
        })
        .when_some(icon.filter(|_| !loading), |d, glyph| {
            d.child(crate::theme::icon(glyph, 13.).text_color(icon_ink))
        })
        .child(label.clone())
        .when_some(shortcut, |d, keys| {
            d.aria_keyshortcuts(keys.clone()).child(
                div()
                    .text_size(px(11.))
                    .text_color(content(0.4))
                    .child(keys),
            )
        });
    let element = style::with_tooltip(element, node);
    match cb.filter(|_| !inert) {
        Some(cb) => element
            .on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| press(this, &cb, json!([]), cx)),
            )
            .into_any_element(),
        None => element.into_any_element(),
    }
}

fn icon_button(node: &Node, path: &str, cx: &mut Context<PluginView>) -> AnyElement {
    let label = node.str("label").unwrap_or("Button").to_owned();
    let glyph = style::icon_path(node.str("icon").unwrap_or_default());
    let tone = node.str("tone");
    let cb = node.callback("onPress").map(str::to_owned);
    let enabled = node.bool("disabled") != Some(true) && cb.is_some();
    let element = if matches!(tone, None | Some("neutral" | "muted")) {
        // The panels' own icon action.
        crate::right_panel::icon_action(eid(path, ""), label.clone(), glyph, enabled)
    } else {
        let ink = style::tone_color(tone);
        div()
            .id(eid(path, ""))
            .role(Role::Button)
            .aria_label(SharedString::from(label.clone()))
            .size(px(20.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .when(!enabled, |d| d.opacity(0.4))
            .when(enabled, |d| {
                d.hover(move |s| s.bg(style::tone_fill(tone, 0.15)))
            })
            .child(crate::theme::icon(glyph, 14.).text_color(ink))
    };
    // The accessible name doubles as the tooltip unless one is given.
    let element = if node.str("tooltip").is_some() {
        style::with_tooltip(element, node)
    } else {
        element.tooltip(style::tip(label))
    };
    match cb.filter(|_| enabled) {
        Some(cb) => element
            .cursor_pointer()
            .on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| press(this, &cb, json!([]), cx)),
            )
            .into_any_element(),
        None => element.into_any_element(),
    }
}

// ---------------------------------------------------------------------------
// Text fields

/// An `Input` / `Textarea`'s field and what the host last showed in it.
struct FieldState {
    input: Entity<Input>,
    /// The host-owned value: what the field holds.
    value: String,
    read_only: bool,
    placeholder: String,
    /// The table or tree `source` this field filters (`filterFor`).
    filter_for: Option<String>,
    _subscriptions: Vec<Subscription>,
}

/// What a `filterFor` field last held, keyed by source.
struct FilterText(String);

fn filter_key(source: &str) -> String {
    format!("\u{1}filter:{source}")
}

/// The text typed into the field whose `filterFor` names `source` (a
/// `Table` or `Tree` source id), applied by the host without a round trip
/// through the plugin (ui.md §8.1). `None` while no such field exists.
pub(crate) fn filter_for(view: &PluginView, source: &str) -> Option<String> {
    view.state
        .get(&filter_key(source))?
        .downcast_ref::<FilterText>()
        .map(|f| f.0.clone())
}

fn set_filter(view: &mut PluginView, source: &str, text: &str) {
    view.state
        .insert(filter_key(source), Box::new(FilterText(text.to_owned())));
}

/// A field's text as the argument its `onChange` hears: a number for
/// `kind: "number"` (`null` while it is not one), the text otherwise.
fn field_arg(kind: Option<&str>, text: &str) -> Value {
    if kind == Some("number") {
        let trimmed = text.trim();
        if let Ok(n) = trimmed.parse::<i64>() {
            return json!(n);
        }
        return trimmed
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map_or(Value::Null, Value::Number);
    }
    json!(text)
}

/// The user typed in the field at `path`.
fn typed(this: &mut PluginView, path: &str, input: &Entity<Input>, cx: &mut Context<PluginView>) {
    let text = input.read(cx).content.to_string();
    let Some(state) = this
        .state
        .get_mut(path)
        .and_then(|s| s.downcast_mut::<FieldState>())
    else {
        return;
    };
    // The host's own `set_text` (taking the plugin's value) lands here too.
    if state.value == text {
        return;
    }
    state.value = text.clone();
    let filter = state.filter_for.clone();
    if let Some(source) = filter {
        set_filter(this, &source, &text);
    }
    let kind = this
        .root
        .clone()
        .and_then(|root| find(&root, path).and_then(|n| n.str("kind").map(str::to_owned)));
    let cb = current_callback(this, path, "onChange");
    if let Some(cb) = cb {
        let edit = this.model.next_edit(path);
        let arg = field_arg(kind.as_deref(), &text);
        this.fire(&cb, json!([arg]), Some(edit), cx);
    }
    cx.notify();
}

/// Enter in a field with `onSubmit`: submits the text on screen.
fn submitted(
    this: &mut PluginView,
    path: &str,
    input: &Entity<Input>,
    cx: &mut Context<PluginView>,
) {
    let text = input.read(cx).content.to_string();
    if let Some(cb) = current_callback(this, path, "onSubmit") {
        let kind = this
            .root
            .clone()
            .and_then(|root| find(&root, path).and_then(|n| n.str("kind").map(str::to_owned)));
        press(this, &cb, json!([field_arg(kind.as_deref(), &text)]), cx);
    }
}

fn text_field(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    multiline: bool,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let kind = node.str("kind");
    let placeholder = node.str("placeholder").unwrap_or_default().to_owned();
    let label = node
        .str("tooltip")
        .or(node.str("placeholder"))
        .filter(|l| !l.is_empty())
        .unwrap_or(if multiline { "Text" } else { "Text field" })
        .to_owned();
    let disabled = node.bool("disabled") == Some(true);
    let filter_source = node.str("filterFor").map(str::to_owned);
    // §6: `value` without `onChange` is read-only (a filter field still
    // types: its text goes to the table).
    let read_only = disabled
        || (node.props.contains_key("value")
            && node.callback("onChange").is_none()
            && filter_source.is_none());
    let plugin_value = node.props.get("value").and_then(scalar_text);

    if !view.state.get(path).is_some_and(|s| s.is::<FieldState>()) {
        let input = cx.new(|cx| {
            let mut input = if multiline {
                let mut input = Input::multiline_field(&label, &placeholder, cx);
                if let Some(rows) = node.f64("rows").filter(|r| *r >= 1.) {
                    let height = (rows.min(40.) as f32) * 20.;
                    input.set_max_height(height);
                    input.set_min_height(height);
                }
                input
            } else {
                Input::field(label.clone(), placeholder.clone(), content(0.35), cx)
            };
            input.set_font_size(12.);
            input.set_secret(kind == Some("password"));
            input.set_read_only(read_only);
            input
        });
        let subscriptions = vec![
            cx.subscribe(&input, {
                let path = path.to_owned();
                move |this, input, _: &input::Changed, cx| typed(this, &path, &input, cx)
            }),
            cx.subscribe(&input, {
                let path = path.to_owned();
                move |this, input, _: &input::Submitted, cx| submitted(this, &path, &input, cx)
            }),
        ];
        if node.bool("autoFocus") == Some(true) && !disabled {
            let focus = input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
        }
        view.state.insert(
            path.to_owned(),
            Box::new(FieldState {
                input,
                value: String::new(),
                read_only,
                placeholder: placeholder.clone(),
                filter_for: None,
                _subscriptions: subscriptions,
            }),
        );
    }

    let takes = view.model.takes_value(path, node);
    let Some(state) = view
        .state
        .get_mut(path)
        .and_then(|s| s.downcast_mut::<FieldState>())
    else {
        return style::unsupported(&node.kind);
    };
    let input = state.input.clone();
    if state.read_only != read_only {
        state.read_only = read_only;
        input.update(cx, |i, _| i.set_read_only(read_only));
    }
    if state.placeholder != placeholder {
        state.placeholder = placeholder.clone();
        input.update(cx, |i, cx| i.set_placeholder(placeholder, cx));
    }
    state.filter_for = filter_source.clone();
    let mut adopted = None;
    if takes
        && let Some(value) = plugin_value
        && value != state.value
    {
        state.value = value.clone();
        adopted = Some(value);
    }
    let shown = state.value.clone();
    if let Some(value) = adopted {
        input.update(cx, |i, cx| i.set_text(value, cx));
    }
    if let Some(source) = &filter_source {
        set_filter(view, source, &shown);
    }

    let field = div()
        .id(eid(path, ""))
        .role(if multiline {
            Role::MultilineTextInput
        } else {
            Role::TextInput
        })
        .aria_label(SharedString::from(label))
        .min_w_0()
        .w_full()
        .flex()
        .items_center()
        .gap(px(6.))
        .rounded_md()
        .border_1()
        .border_color(content(0.1))
        .bg(content(0.05))
        .px_2()
        .when(!multiline, |d| d.h(px(28.)))
        .when(multiline, |d| d.py(px(6.)))
        .when(disabled, |d| d.opacity(0.5))
        .when(kind == Some("search"), |d| {
            d.child(crate::theme::icon("search-01", 13.).text_color(content(0.45)))
        })
        .child(div().min_w_0().flex_1().child(input));
    let field = style::apply_width(field, style::length(node, "width"));
    style::with_tooltip(field, node).into_any_element()
}

// ---------------------------------------------------------------------------
// Switch and Checkbox

fn toggle(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    switch: bool,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let checked = held(view, path, node, node.bool("checked"), || false);
    let can_change = editable(node, "checked", "onChange");
    let cb = node.callback("onChange").map(str::to_owned);
    let disabled = node.bool("disabled") == Some(true);
    let label = node.str("label").map(str::to_owned);
    let control = if switch {
        // SettingsView's Toggle.
        div()
            .relative()
            .h(px(20.))
            .w(px(36.))
            .flex_shrink_0()
            .rounded_full()
            .bg(if checked {
                accent_color()
            } else {
                content(0.2)
            })
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(px(if checked { 18. } else { 2. }))
                    .size(px(16.))
                    .rounded_full()
                    .bg(white(1.)),
            )
    } else {
        div()
            .size(px(14.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .border_1()
            .border_color(if checked {
                accent_color()
            } else {
                content(0.3)
            })
            .when(checked, |d| d.bg(accent_color()))
            .when(checked, |d| {
                d.child(crate::theme::icon("check-hi", 11.).text_color(ink_on(accent_color())))
            })
    };
    let element = div()
        .id(eid(path, ""))
        .role(if switch { Role::Switch } else { Role::CheckBox })
        .aria_label(SharedString::from(
            label.clone().unwrap_or_else(|| "Toggle".to_owned()),
        ))
        .aria_toggled(if checked {
            Toggled::True
        } else {
            Toggled::False
        })
        .flex()
        .items_center()
        .gap(px(8.))
        .when(disabled, |d| d.opacity(0.4))
        .child(control)
        .when_some(label, |d, label| {
            d.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(content(0.85))
                    .child(label),
            )
        });
    let element = style::with_tooltip(element, node);
    if !can_change {
        return element.into_any_element();
    }
    let path = path.to_owned();
    element
        .cursor_pointer()
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            let next = !this
                .state
                .get(&path)
                .and_then(|s| s.downcast_ref::<Held<bool>>())
                .is_some_and(|h| h.0);
            change(this, &path, next, cb.as_deref(), json!(next), cx);
        }))
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Options (Select, Radio)

#[derive(Clone)]
struct Choice {
    /// The option's value as text, for comparing and menu ids.
    id: String,
    /// Its value as the plugin sent it, for the change callback.
    raw: Value,
    label: String,
    icon: Option<&'static str>,
}

fn choices(node: &Node) -> Vec<Choice> {
    let Some(items) = node.props.get("options").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            if let Some(id) = scalar_text(item) {
                return Some(Choice {
                    label: id.clone(),
                    id,
                    raw: item.clone(),
                    icon: None,
                });
            }
            let raw = item.get("value")?.clone();
            let id = scalar_text(&raw)?;
            Some(Choice {
                label: item
                    .get("label")
                    .and_then(Value::as_str)
                    .map_or_else(|| id.clone(), str::to_owned),
                icon: item
                    .get("icon")
                    .and_then(Value::as_str)
                    .map(style::icon_path),
                id,
                raw,
            })
        })
        .collect()
}

/// A picked option: the host value changes and `onChange` hears it.
fn pick(this: &mut PluginView, path: &str, id: &str, cx: &mut Context<PluginView>) {
    let root = this.root.clone();
    let Some(node) = root.as_deref().and_then(|r| find(r, path)) else {
        return;
    };
    let Some(choice) = choices(node).into_iter().find(|c| c.id == id) else {
        return;
    };
    let cb = node.callback("onChange").map(str::to_owned);
    change(this, path, choice.id, cb.as_deref(), choice.raw, cx);
}

enum OpenMenu {
    Plain(Entity<Menu>),
    Search(Entity<SearchMenu>),
}

/// A `Select`'s or `Menu`'s open menu and the trigger it hangs from.
#[derive(Default)]
struct MenuState {
    open: Option<OpenMenu>,
    slot: AnchorSlot,
    _subscription: Option<Subscription>,
}

fn menu_key(path: &str) -> String {
    format!("{path}#menu")
}

fn close_menu(this: &mut PluginView, path: &str, cx: &mut Context<PluginView>) {
    if let Some(state) = this
        .state
        .get_mut(&menu_key(path))
        .and_then(|s| s.downcast_mut::<MenuState>())
    {
        state.open = None;
        state._subscription = None;
    }
    cx.notify();
}

/// The open menu's popover under its trigger, if one is open.
fn open_popover(
    view: &mut PluginView,
    path: &str,
    cx: &mut Context<PluginView>,
) -> Option<AnyElement> {
    let state = view.node_state::<MenuState>(&menu_key(path), MenuState::default);
    let anchor = Anchor::Slot(state.slot.clone());
    match &state.open {
        Some(OpenMenu::Plain(menu)) => Some(
            menu_popover(menu, anchor, cx)
                .gap(4.)
                .max_height(360.)
                .into_any_element(),
        ),
        Some(OpenMenu::Search(menu)) => Some(menu.read(cx).popover(anchor, cx).into_any_element()),
        None => None,
    }
}

fn select_items(choices: &[Choice], value: &str, query: &str) -> Vec<MenuItem> {
    let query = query.trim().to_lowercase();
    choices
        .iter()
        .filter(|c| query.is_empty() || c.label.to_lowercase().contains(&query))
        .map(|c| {
            let mut action = MenuAction::new(c.id.clone(), c.label.clone()).checked(c.id == value);
            if let Some(icon) = c.icon {
                action = action.icon(icon);
            }
            action.into()
        })
        .collect()
}

fn select(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let options = choices(node);
    let plugin_value = node.props.get("value").and_then(scalar_text);
    let value = held(view, path, node, plugin_value, String::new);
    let can_change = editable(node, "value", "onChange");
    let disabled = node.bool("disabled") == Some(true);
    let searchable = node.bool("searchable") == Some(true);
    let selected = options.iter().find(|c| c.id == value).cloned();
    let (shown, placeholder) = match &selected {
        Some(choice) => (choice.label.clone(), false),
        None if !value.is_empty() => (value.clone(), false),
        None => (
            node.str("placeholder").unwrap_or("Select…").to_owned(),
            true,
        ),
    };
    let popover = open_popover(view, path, cx);
    let open = popover.is_some();
    let slot = view
        .node_state::<MenuState>(&menu_key(path), MenuState::default)
        .slot
        .clone();
    let label = node.str("tooltip").unwrap_or("Select").to_owned();

    let trigger = div()
        .id(eid(path, ""))
        .role(Role::ComboBox)
        .aria_label(SharedString::from(format!("{label}: {shown}")))
        .aria_expanded(open)
        .relative()
        .min_w(px(120.))
        .max_w(px(280.))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(content(if open { 0.2 } else { 0.1 }))
        .bg(content(0.05))
        .px_2()
        .h(px(28.))
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(content(if placeholder { 0.45 } else { 1. }))
        .when(disabled, |d| d.opacity(0.4))
        .child(slot.probe())
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(6.))
                .when_some(selected.as_ref().and_then(|c| c.icon), |d, icon| {
                    d.child(crate::theme::icon(icon, 13.).text_color(content(0.7)))
                })
                .child(div().min_w_0().truncate().child(shown)),
        )
        .child(
            crate::theme::icon("chevron-down-hi", 14.)
                .text_color(content(0.5))
                .when(open, |s| {
                    s.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.5)))
                }),
        );
    let trigger = style::with_tooltip(trigger, node);
    let trigger = if can_change {
        let path = path.to_owned();
        trigger
            .cursor_pointer()
            .hover(|s| s.border_color(content(0.2)))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                let key = menu_key(&path);
                let is_open = this
                    .state
                    .get(&key)
                    .and_then(|s| s.downcast_ref::<MenuState>())
                    .is_some_and(|s| s.open.is_some());
                if is_open {
                    close_menu(this, &path, cx);
                    return;
                }
                let root = this.root.clone();
                let Some(node) = root.as_deref().and_then(|r| find(r, &path)) else {
                    return;
                };
                let options = choices(node);
                let current = this
                    .state
                    .get(&path)
                    .and_then(|s| s.downcast_ref::<Held<String>>())
                    .map(|h| h.0.clone())
                    .unwrap_or_default();
                let (open, subscription) = if searchable {
                    let build: BuildItems = {
                        let (options, current) = (options.clone(), current.clone());
                        Rc::new(move |query: &str| select_items(&options, &current, query))
                    };
                    let menu =
                        cx.new(|cx| SearchMenu::new("Options", "Search…", 260., build, window, cx));
                    let path = path.clone();
                    let subscription =
                        cx.subscribe(&menu, move |this, _, event: &MenuEvent, cx| {
                            close_menu(this, &path, cx);
                            if let MenuEvent::Picked(id, _) = event {
                                pick(this, &path, id, cx);
                            }
                        });
                    (OpenMenu::Search(menu), subscription)
                } else {
                    let items = select_items(&options, &current, "");
                    let menu = cx.new(|cx| {
                        Menu::new("Options", items, window, cx)
                            .width(260.)
                            .select_value(&current)
                    });
                    let path = path.clone();
                    let subscription =
                        cx.subscribe(&menu, move |this, _, event: &MenuEvent, cx| {
                            close_menu(this, &path, cx);
                            if let MenuEvent::Picked(id, _) = event {
                                pick(this, &path, id, cx);
                            }
                        });
                    (OpenMenu::Plain(menu), subscription)
                };
                let state = this.node_state::<MenuState>(&key, MenuState::default);
                state.open = Some(open);
                state._subscription = Some(subscription);
                cx.notify();
            }))
    } else {
        trigger
    };
    div()
        .relative()
        .flex_shrink_0()
        .child(trigger)
        .children(popover)
        .into_any_element()
}

fn radio(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let options = choices(node);
    let plugin_value = node.props.get("value").and_then(scalar_text);
    let value = held(view, path, node, plugin_value, String::new);
    let can_change = editable(node, "value", "onChange");
    let disabled = node.bool("disabled") == Some(true);
    let horizontal = node.str("direction") == Some("horizontal");
    let count = options.len();
    let rows = options.into_iter().enumerate().map(|(ix, choice)| {
        let on = choice.id == value;
        let dot = div()
            .size(px(14.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(if on { accent_color() } else { content(0.3) })
            .when(on, |d| {
                d.child(div().size(px(6.)).rounded_full().bg(accent_color()))
            });
        let row = div()
            .id(eid(path, &format!("option-{ix}")))
            .role(Role::RadioButton)
            .aria_label(SharedString::from(choice.label.clone()))
            .aria_selected(on)
            .aria_position_in_set(ix + 1)
            .aria_size_of_set(count)
            .flex()
            .items_center()
            .gap(px(8.))
            .child(dot)
            .when_some(choice.icon, |d, icon| {
                d.child(crate::theme::icon(icon, 13.).text_color(content(0.7)))
            })
            .child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(content(if on { 1. } else { 0.75 }))
                    .child(choice.label),
            );
        if can_change && !on {
            let (path, id) = (path.to_owned(), choice.id);
            row.cursor_pointer()
                .on_click(
                    cx.listener(move |this, _: &ClickEvent, _, cx| pick(this, &path, &id, cx)),
                )
                .into_any_element()
        } else {
            row.into_any_element()
        }
    });
    let group = div()
        .id(eid(path, "group"))
        .role(Role::RadioGroup)
        .aria_label(SharedString::from(
            node.str("tooltip").unwrap_or("Options").to_owned(),
        ))
        .flex()
        .when(horizontal, |d| d.flex_row().flex_wrap().gap(px(14.)))
        .when(!horizontal, |d| d.flex_col().gap(px(8.)))
        .when(disabled, |d| d.opacity(0.4))
        .children(rows);
    style::with_tooltip(group, node).into_any_element()
}

// ---------------------------------------------------------------------------
// Slider

/// A slider's track bounds and whether the user is dragging it.
#[derive(Default)]
struct SliderState {
    track: AnchorSlot,
    dragging: bool,
}

fn slider_key(path: &str) -> String {
    format!("{path}#slider")
}

struct Range {
    min: f64,
    max: f64,
    step: f64,
}

impl Range {
    fn of(node: &Node) -> Self {
        let min = node.f64("min").unwrap_or(0.);
        let max = node.f64("max").unwrap_or(100.).max(min);
        let step = node.f64("step").filter(|s| *s > 0.).unwrap_or(1.);
        Self { min, max, step }
    }
    fn snap(&self, value: f64) -> f64 {
        let steps = ((value - self.min) / self.step).round();
        (self.min + steps * self.step).clamp(self.min, self.max)
    }
    fn fraction(&self, value: f64) -> f32 {
        if self.max > self.min {
            ((value - self.min) / (self.max - self.min)).clamp(0., 1.) as f32
        } else {
            0.
        }
    }
}

/// Moves the slider at `path` to the pointer's `x`. The host value follows
/// the pointer; the plugin hears once the drag ends ([`slid`]).
fn slide(this: &mut PluginView, path: &str, x: Pixels, cx: &mut Context<PluginView>) {
    let Some(bounds) = this
        .state
        .get(&slider_key(path))
        .and_then(|s| s.downcast_ref::<SliderState>())
        .and_then(|s| s.track.get())
    else {
        return;
    };
    let root = this.root.clone();
    let Some(node) = root.as_deref().and_then(|r| find(r, path)) else {
        return;
    };
    let range = Range::of(node);
    let travel = (bounds.size.width.as_f32() - 12.).max(1.);
    let fraction = (((x - bounds.left()).as_f32() - 6.).clamp(0., travel) / travel) as f64;
    let value = range.snap(range.min + (range.max - range.min) * fraction);
    let held = this.node_state::<Held<f64>>(path, || Held(value));
    if held.0 != value {
        held.0 = value;
        cx.notify();
    }
}

/// The drag ended: `onChange` hears the value the slider rests on.
fn slid(this: &mut PluginView, path: &str, cx: &mut Context<PluginView>) {
    let Some(state) = this
        .state
        .get_mut(&slider_key(path))
        .and_then(|s| s.downcast_mut::<SliderState>())
    else {
        return;
    };
    if !state.dragging {
        return;
    }
    state.dragging = false;
    let Some(value) = this
        .state
        .get(path)
        .and_then(|s| s.downcast_ref::<Held<f64>>())
        .map(|h| h.0)
    else {
        return;
    };
    let cb = current_callback(this, path, "onChange");
    change(this, path, value, cb.as_deref(), json!(value), cx);
}

fn slider(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let range = Range::of(node);
    let value = held(view, path, node, node.f64("value"), || range.min);
    let fraction = range.fraction(value);
    let can_change = editable(node, "value", "onChange");
    let disabled = node.bool("disabled") == Some(true);
    let (track, dragging) = {
        let state = view.node_state::<SliderState>(&slider_key(path), SliderState::default);
        (state.track.clone(), state.dragging)
    };
    let display = if range.step.fract() == 0. && value.fract() == 0. {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    };
    let weak = cx.weak_entity();
    let bar = div()
        .id(eid(path, ""))
        .role(Role::Slider)
        .aria_label(SharedString::from(
            node.str("tooltip").unwrap_or("Slider").to_owned(),
        ))
        .aria_numeric_value(value)
        .aria_min_numeric_value(range.min)
        .aria_max_numeric_value(range.max)
        .aria_numeric_value_step(range.step)
        .min_w_0()
        .flex_1()
        .h(px(12.))
        .relative()
        .flex()
        .items_center()
        .child(track.layout_probe())
        .child(
            div()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .bg(content(0.15))
                .child(
                    div()
                        .h_full()
                        .w(relative(fraction))
                        .rounded_full()
                        .bg(accent_color().opacity(0.6)),
                ),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .left(relative(fraction))
                .ml(px(-6. + 12. * (0.5 - fraction)))
                .size(px(12.))
                .rounded_full()
                .bg(content(1.)),
        )
        .when(dragging, |d| {
            let (moving, ending) = (path.to_owned(), path.to_owned());
            d.child(drag_tracker(
                weak,
                move |this, at, cx| slide(this, &moving, at.x, cx),
                move |this, cx| slid(this, &ending, cx),
            ))
        });
    let bar = if can_change {
        let path = path.to_owned();
        bar.cursor_pointer().on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                this.node_state::<SliderState>(&slider_key(&path), SliderState::default)
                    .dragging = true;
                slide(this, &path, event.position.x, cx);
                cx.stop_propagation();
                cx.notify();
            }),
        )
    } else {
        bar
    };
    let row = div()
        .id(eid(path, "row"))
        .w(px(224.))
        .max_w_full()
        .flex()
        .items_center()
        .gap_3()
        .when(disabled, |d| d.opacity(0.4))
        .child(bar)
        .child(
            div()
                .w(px(40.))
                .flex_shrink_0()
                .text_right()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(content(1.))
                .child(display),
        );
    let row = style::apply_width(row, style::length(node, "width"));
    style::with_tooltip(row, node).into_any_element()
}

// ---------------------------------------------------------------------------
// Menu

#[derive(Clone)]
struct MenuEntry {
    id: String,
    label: String,
    icon: Option<&'static str>,
    shortcut: Option<String>,
    danger: bool,
    disabled: bool,
    separator: bool,
}

fn menu_entries(node: &Node) -> Vec<MenuEntry> {
    let Some(items) = node.props.get("items").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            if item.get("separator").and_then(Value::as_bool) == Some(true) {
                return Some(MenuEntry {
                    id: String::new(),
                    label: String::new(),
                    icon: None,
                    shortcut: None,
                    danger: false,
                    disabled: false,
                    separator: true,
                });
            }
            let id = item.get("id").and_then(scalar_text)?;
            Some(MenuEntry {
                label: item
                    .get("label")
                    .and_then(Value::as_str)
                    .map_or_else(|| id.clone(), str::to_owned),
                icon: item
                    .get("icon")
                    .and_then(Value::as_str)
                    .map(style::icon_path),
                shortcut: item
                    .get("shortcut")
                    .and_then(Value::as_str)
                    .map(shortcut_label),
                danger: item.get("tone").and_then(Value::as_str) == Some("danger"),
                disabled: item.get("disabled").and_then(Value::as_bool) == Some(true),
                separator: false,
                id,
            })
        })
        .collect()
}

fn menu_items(entries: &[MenuEntry]) -> Vec<MenuItem> {
    entries
        .iter()
        .map(|entry| {
            if entry.separator {
                return MenuItem::Separator;
            }
            let mut action =
                MenuAction::new(entry.id.clone(), entry.label.clone()).disabled(entry.disabled);
            if let Some(icon) = entry.icon {
                action = action.icon(icon);
            }
            if let Some(keys) = &entry.shortcut {
                action = action.shortcut(keys.clone());
            }
            if entry.danger {
                action = action.danger();
            }
            action.into()
        })
        .collect()
}

fn menu(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let popover = open_popover(view, path, cx);
    let open = popover.is_some();
    let slot = view
        .node_state::<MenuState>(&menu_key(path), MenuState::default)
        .slot
        .clone();
    let trigger = super::children(view, node, path, window, cx);
    let label = node.str("tooltip").unwrap_or("Menu").to_owned();
    let path = path.to_owned();
    let wrapper = div()
        .id(eid(&path, "menu"))
        .role(Role::Button)
        .aria_label(SharedString::from(label.clone()))
        .aria_expanded(open)
        .relative()
        .flex()
        .flex_shrink_0()
        .items_center()
        .child(slot.probe())
        .children(trigger)
        .cursor_pointer()
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            let key = menu_key(&path);
            let is_open = this
                .state
                .get(&key)
                .and_then(|s| s.downcast_ref::<MenuState>())
                .is_some_and(|s| s.open.is_some());
            if is_open {
                close_menu(this, &path, cx);
                return;
            }
            let root = this.root.clone();
            let Some(node) = root.as_deref().and_then(|r| find(r, &path)) else {
                return;
            };
            let items = menu_items(&menu_entries(node));
            if items.is_empty() {
                return;
            }
            let label = label.clone();
            let menu = cx.new(|cx| Menu::new(label, items, window, cx));
            let subscription = {
                let path = path.clone();
                cx.subscribe(&menu, move |this, _, event: &MenuEvent, cx| {
                    close_menu(this, &path, cx);
                    if let MenuEvent::Picked(id, _) = event
                        && let Some(cb) = current_callback(this, &path, "onSelect")
                    {
                        press(this, &cb, json!([id.to_string()]), cx);
                    }
                })
            };
            let state = this.node_state::<MenuState>(&key, MenuState::default);
            state.open = Some(OpenMenu::Plain(menu));
            state._subscription = Some(subscription);
            cx.notify();
        }));
    let wrapper = style::with_tooltip(wrapper, node);
    div()
        .relative()
        .flex_shrink_0()
        .child(wrapper)
        .children(popover)
        .into_any_element()
}
