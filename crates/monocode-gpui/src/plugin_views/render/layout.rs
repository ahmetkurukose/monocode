//! Layout components (ui.md §7): `Stack`, `Row`, `Grid`, `Split`, `Tabs` /
//! `Tab`, `Toolbar`, `Card`, `Separator`, `Scroll`, `Collapsible` and
//! `Field`. `Tabs` and `Collapsible` are value controls: the host owns the
//! selected tab and the open state (§6, through [`super::forms::held`]).

use gpui::{
    AnyElement, ClickEvent, Context, CursorStyle, Div, FontWeight, IntoElement, MouseButton,
    MouseDownEvent, ParentElement, Pixels, Point, Role, ScrollHandle, SharedString, Stateful,
    Styled, Window, div, prelude::*, px, relative,
};
use serde_json::{Value, json};
use socode_plugins::ui::tree::{Child, Node, join};

use super::forms::{Held, change, drag_tracker, editable, held, press, scalar_text};
use super::style::{self, Length, eid};
use crate::plugin_views::PluginView;
use crate::popover::AnchorSlot;
use crate::theme::{accent_color, content};

pub(crate) fn render(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> Option<AnyElement> {
    Some(match node.kind.as_str() {
        "Stack" => flex(view, node, path, false, window, cx),
        "Row" => flex(view, node, path, true, window, cx),
        "Grid" => grid(view, node, path, window, cx),
        "Split" => split(view, node, path, window, cx),
        "Tabs" => tabs(view, node, path, window, cx),
        // A `Tab` only draws inside `Tabs` (the parser refuses it
        // elsewhere); alone, its content shows.
        "Tab" => stack_of(super::children(view, node, path, window, cx)),
        "Toolbar" => toolbar(view, node, path, window, cx),
        "Card" => card(view, node, path, window, cx),
        "Separator" => separator(node),
        "Scroll" => scroll(view, node, path, window, cx),
        "Collapsible" => collapsible(view, node, path, window, cx),
        "Field" => field(view, node, path, window, cx),
        _ => return None,
    })
}

fn stack_of(children: Vec<AnyElement>) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .min_w_0()
        .children(children)
        .into_any_element()
}

/// A flex container's children, where `fill` along its direction (`height`
/// in a column, `width` in a row) means the room the other children leave:
/// such a child sits in a box that grows into it, and its own `fill` then
/// takes that box whole. `fill` as a plain 100% would collapse in a parent
/// whose own size comes from its content.
pub(crate) fn flex_children(
    view: &mut PluginView,
    parent: &Node,
    path: &str,
    row: bool,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> Vec<AnyElement> {
    let main = if row { "width" } else { "height" };
    parent
        .children
        .iter()
        .map(|child| match child {
            Child::Node(n) => {
                let child_path = socode_plugins::ui::tree::join(path, &n.key);
                let el = super::node(view, n, &child_path, window, cx);
                if n.str(main) == Some("fill") {
                    grow(el, row)
                } else {
                    el
                }
            }
            Child::Text(text) => div().child(text.clone()).into_any_element(),
        })
        .collect()
}

/// A box that takes the room its flex parent has left along its direction.
fn grow(el: AnyElement, row: bool) -> AnyElement {
    div()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .flex()
        .map(|d| if row { d.flex_row() } else { d.flex_col() })
        .child(el)
        .into_any_element()
}

/// Gives an element the node's tooltip: it then needs an id.
fn tooltip_wrap(el: Div, node: &Node, path: &str) -> AnyElement {
    if node.str("tooltip").is_some() {
        style::with_tooltip(el.id(eid(path, "")), node).into_any_element()
    } else {
        el.into_any_element()
    }
}

// ---------------------------------------------------------------------------
// Stack, Row, Grid, Toolbar

fn flex(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    row: bool,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let children = flex_children(view, node, path, row, window, cx);
    let el = div()
        .flex()
        .min_w_0()
        .gap(px(style::space(node.str("gap"), 8.)))
        .p(px(style::space(node.str("padding"), 0.)))
        .map(|d| if row { d.flex_row() } else { d.flex_col() })
        .map(|d| match node.str("align") {
            Some("start") => d.items_start(),
            Some("center") => d.items_center(),
            Some("end") => d.items_end(),
            Some("stretch") => d.items_stretch(),
            // Rows centre their items, as toolbars and headers want.
            _ if row => d.items_center(),
            _ => d,
        })
        .map(|d| match node.str("justify") {
            Some("center") => d.justify_center(),
            Some("end") => d.justify_end(),
            Some("between") => d.justify_between(),
            Some("start") => d.justify_start(),
            _ => d,
        })
        .when(row && node.bool("wrap") == Some(true), |d| d.flex_wrap())
        .children(children);
    tooltip_wrap(style::apply_size(el, node), node, path)
}

fn grid(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let gap = style::space(node.str("gap"), 8.);
    let padding = style::space(node.str("padding"), 0.);
    let children = super::children(view, node, path, window, cx);
    let widths: Option<Vec<Option<Length>>> = node
        .props
        .get("columns")
        .and_then(Value::as_array)
        .map(|list| list.iter().map(style::parse_length).collect());
    let el = match widths.filter(|w| !w.is_empty()) {
        // A list of widths: rows of that many cells, each cell its width.
        Some(widths) => {
            let columns = widths.len();
            let mut rows = Vec::new();
            let mut cells = children.into_iter().peekable();
            while cells.peek().is_some() {
                let row = (0..columns).filter_map(|ix| {
                    let cell = cells.next()?;
                    let el = div().min_w_0().child(cell);
                    Some(match widths[ix] {
                        Some(Length::Px(n)) => el.w(px(n)).flex_shrink_0(),
                        Some(Length::Fraction(f)) => el.w(relative(f)),
                        _ => el.flex_1(),
                    })
                });
                rows.push(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(gap))
                        .children(row.collect::<Vec<_>>()),
                );
            }
            div().flex().flex_col().gap(px(gap)).children(rows)
        }
        None => {
            let columns = node.f64("columns").unwrap_or(2.).clamp(1., 24.) as u16;
            div()
                .grid()
                .grid_cols(columns)
                .gap(px(gap))
                .children(children)
        }
    };
    let el = el.min_w_0().p(px(padding));
    tooltip_wrap(style::apply_size(el, node), node, path)
}

fn toolbar(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let children = super::children(view, node, path, window, cx);
    let el = div()
        .id(eid(path, ""))
        .role(Role::Toolbar)
        .aria_label(SharedString::from(
            node.str("tooltip").unwrap_or("Toolbar").to_owned(),
        ))
        .min_w_0()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(style::space(node.str("gap"), 4.)))
        .children(children);
    style::with_tooltip(el, node).into_any_element()
}

// ---------------------------------------------------------------------------
// Split

/// A split's pane sizes once the user resized it, and the drag in progress.
#[derive(Default)]
struct SplitState {
    /// Each pane's share of the container, set by the first drag.
    fractions: Option<Vec<f32>>,
    /// The `sizes` prop the fractions were made against: new sizes from
    /// the plugin replace them.
    sizes: Option<Value>,
    /// The handle being dragged (between pane `i` and `i + 1`).
    drag: Option<usize>,
    container: AnchorSlot,
    panes: Vec<AnchorSlot>,
}

const HANDLE: f32 = 5.;
const MIN_PANE: f32 = 40.;

fn split_key(path: &str) -> String {
    format!("{path}#split")
}

fn along(point: Point<Pixels>, horizontal: bool) -> f32 {
    if horizontal {
        point.x.as_f32()
    } else {
        point.y.as_f32()
    }
}

/// A drag starts on handle `ix`: the panes' measured sizes become shares.
fn start_resize(this: &mut PluginView, path: &str, ix: usize, horizontal: bool) {
    let state = this.node_state::<SplitState>(&split_key(path), SplitState::default);
    let Some(container) = state.container.get() else {
        return;
    };
    let total = if horizontal {
        container.size.width.as_f32()
    } else {
        container.size.height.as_f32()
    };
    if total <= 0. {
        return;
    }
    if state.fractions.is_none() {
        let fractions: Option<Vec<f32>> = state
            .panes
            .iter()
            .map(|slot| {
                slot.get().map(|b| {
                    (if horizontal {
                        b.size.width.as_f32()
                    } else {
                        b.size.height.as_f32()
                    }) / total
                })
            })
            .collect();
        let Some(fractions) = fractions else {
            return;
        };
        state.fractions = Some(fractions);
    }
    state.drag = Some(ix);
}

fn resize(
    this: &mut PluginView,
    path: &str,
    at: Point<Pixels>,
    horizontal: bool,
    cx: &mut Context<PluginView>,
) {
    let state = this.node_state::<SplitState>(&split_key(path), SplitState::default);
    let (Some(ix), Some(container)) = (state.drag, state.container.get()) else {
        return;
    };
    let Some(fractions) = state.fractions.as_mut() else {
        return;
    };
    if ix + 1 >= fractions.len() {
        return;
    }
    let (start, total) = if horizontal {
        (container.left().as_f32(), container.size.width.as_f32())
    } else {
        (container.top().as_f32(), container.size.height.as_f32())
    };
    if total <= 0. {
        return;
    }
    let before: f32 = fractions[..ix].iter().sum::<f32>() * total + ix as f32 * HANDLE;
    let pair = fractions[ix] + fractions[ix + 1];
    let min = (MIN_PANE / total).min(pair / 2.);
    let wanted = (along(at, horizontal) - start - before - HANDLE / 2.) / total;
    let first = wanted.clamp(min, pair - min);
    if (fractions[ix] - first).abs() > f32::EPSILON {
        fractions[ix] = first;
        fractions[ix + 1] = pair - first;
        cx.notify();
    }
}

/// The drag ended: `onResize` hears each pane's share as a percentage,
/// which the plugin can send back as `sizes`.
fn resized(this: &mut PluginView, path: &str, cb: Option<&str>, cx: &mut Context<PluginView>) {
    let state = this.node_state::<SplitState>(&split_key(path), SplitState::default);
    if state.drag.take().is_none() {
        return;
    }
    let sizes: Vec<String> = state
        .fractions
        .iter()
        .flatten()
        .map(|f| format!("{:.1}%", f * 100.))
        .collect();
    if let Some(cb) = cb {
        press(this, cb, json!([sizes]), cx);
    }
    cx.notify();
}

fn split(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let horizontal = node.str("direction") != Some("vertical");
    let resizable = node.bool("resizable") == Some(true);
    let sizes_prop = node.props.get("sizes").cloned();
    let sizes: Vec<Option<Length>> = sizes_prop
        .as_ref()
        .and_then(Value::as_array)
        .map(|list| list.iter().map(style::parse_length).collect())
        .unwrap_or_default();
    let panes: Vec<&Node> = node.nodes().collect();
    let count = panes.len();
    let (fractions, dragging, container, slots) = {
        let state = view.node_state::<SplitState>(&split_key(path), SplitState::default);
        if state.panes.len() != count {
            state.panes = vec![AnchorSlot::default(); count];
            state.fractions = None;
        }
        if state.sizes != sizes_prop {
            state.sizes = sizes_prop;
            if state.drag.is_none() {
                state.fractions = None;
            }
        }
        (
            state.fractions.clone(),
            state.drag.is_some(),
            state.container.clone(),
            state.panes.clone(),
        )
    };
    let on_resize = node.callback("onResize").map(str::to_owned);
    let mut parts: Vec<AnyElement> = Vec::new();
    for (ix, pane) in panes.into_iter().enumerate() {
        if ix > 0 {
            parts.push(split_handle(path, ix - 1, horizontal, resizable, cx));
        }
        let child = super::node(view, pane, &join(path, &pane.key), window, cx);
        let cell = div()
            .relative()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(slots[ix].probe())
            .child(child)
            .map(|d| if horizontal { d.h_full() } else { d.w_full() });
        let size = match &fractions {
            Some(f) => Some(Length::Fraction(f.get(ix).copied().unwrap_or(0.))),
            None => sizes.get(ix).copied().flatten(),
        };
        let cell = match (size, horizontal) {
            (Some(Length::Px(n)), true) => cell.w(px(n)).flex_shrink_0(),
            (Some(Length::Px(n)), false) => cell.h(px(n)).flex_shrink_0(),
            (Some(Length::Fraction(f)), true) => cell.w(relative(f)),
            (Some(Length::Fraction(f)), false) => cell.h(relative(f)),
            _ => cell.flex_1(),
        };
        parts.push(cell.into_any_element());
    }
    let weak = cx.weak_entity();
    let el = div()
        .id(eid(path, ""))
        .relative()
        .size_full()
        .min_w_0()
        .min_h_0()
        .flex()
        .map(|d| {
            if horizontal {
                d.flex_row()
            } else {
                d.flex_col()
            }
        })
        .child(container.probe())
        .children(parts)
        .when(dragging, |d| {
            let (moving, ending) = (path.to_owned(), path.to_owned());
            d.child(drag_tracker(
                weak,
                move |this, at, cx| resize(this, &moving, at, horizontal, cx),
                move |this, cx| resized(this, &ending, on_resize.as_deref(), cx),
            ))
        });
    let el = style::apply_size(el, node);
    style::with_tooltip(el, node).into_any_element()
}

fn split_handle(
    path: &str,
    ix: usize,
    horizontal: bool,
    resizable: bool,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let line = div().bg(content(0.08)).map(|d| {
        if horizontal {
            d.w(px(1.)).h_full()
        } else {
            d.h(px(1.)).w_full()
        }
    });
    if !resizable {
        return line.flex_shrink_0().into_any_element();
    }
    let path = path.to_owned();
    div()
        .id(eid(&path, &format!("handle-{ix}")))
        .role(Role::Splitter)
        .aria_label("Resize")
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .map(|d| {
            if horizontal {
                d.w(px(HANDLE))
                    .h_full()
                    .cursor(CursorStyle::ResizeLeftRight)
            } else {
                d.h(px(HANDLE)).w_full().cursor(CursorStyle::ResizeUpDown)
            }
        })
        .hover(|s| s.bg(content(0.06)))
        .child(line)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                start_resize(this, &path, ix, horizontal);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Tabs

/// A `Tab`'s id: its `id` prop, or its key.
fn tab_id(tab: &Node) -> String {
    tab.props
        .get("id")
        .and_then(scalar_text)
        .unwrap_or_else(|| tab.key.clone())
}

fn tabs(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let tabs: Vec<&Node> = node.nodes().filter(|n| n.kind == "Tab").collect();
    let first = tabs.first().map(|t| tab_id(t)).unwrap_or_default();
    let plugin_value = node.props.get("value").and_then(scalar_text);
    let mut value = held(view, path, node, plugin_value, || first.clone());
    if !tabs.iter().any(|t| tab_id(t) == value) {
        value = first;
    }
    let can_change = editable(node, "value", "onChange");
    let cb = node.callback("onChange").map(str::to_owned);
    let count = tabs.len();
    let mut strip = Vec::with_capacity(count);
    let mut panel = None;
    for (ix, tab) in tabs.into_iter().enumerate() {
        let id = tab_id(tab);
        let selected = id == value;
        let tab_path = join(path, &tab.key);
        let title = tab
            .str("title")
            .map(str::to_owned)
            .unwrap_or_else(|| id.clone());
        let badge = tab.props.get("badge").and_then(scalar_text);
        let button = div()
            .id(eid(&tab_path, "tab"))
            .role(Role::Tab)
            .aria_label(SharedString::from(title.clone()))
            .aria_selected(selected)
            .aria_position_in_set(ix + 1)
            .aria_size_of_set(count)
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.))
            .h(px(30.))
            .px(px(10.))
            .border_b_2()
            .border_color(if selected {
                accent_color()
            } else {
                gpui::transparent_black()
            })
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(content(if selected { 1. } else { 0.55 }))
            .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
            .when_some(tab.str("icon"), |d, name| {
                d.child(style::icon(
                    name,
                    13.,
                    content(if selected { 0.9 } else { 0.5 }),
                ))
            })
            .child(title)
            .when_some(badge, |d, badge| {
                d.child(
                    div()
                        .px(px(5.))
                        .rounded_full()
                        .bg(content(0.08))
                        .text_size(px(10.))
                        .line_height(px(14.))
                        .text_color(content(0.7))
                        .child(badge),
                )
            });
        let button = style::with_tooltip(button, tab);
        let button = if can_change && !selected {
            let (path, cb) = (path.to_owned(), cb.clone());
            button
                .cursor_pointer()
                .hover(|s| s.text_color(content(0.85)))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    change(this, &path, id.clone(), cb.as_deref(), json!(id), cx)
                }))
        } else {
            button
        };
        strip.push(button.into_any_element());
        if selected {
            // A tab's content fills the panel: one child takes it whole, and
            // `fill` children share it as in a Stack.
            let single = tab.nodes().count() == 1 && tab.children.len() == 1;
            let mut children = flex_children(view, tab, &tab_path, false, window, cx);
            if single && let Some(only) = children.pop() {
                children.push(grow(only, false));
            }
            panel = Some(
                div()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .children(children)
                    .into_any_element(),
            );
        }
    }
    let el = div()
        .min_w_0()
        .flex()
        .flex_col()
        .child(
            div()
                .id(eid(path, "tabs"))
                .role(Role::TabList)
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_end()
                .overflow_x_scroll()
                .border_b_1()
                .border_color(content(0.08))
                .children(strip),
        )
        .child(
            div()
                .id(eid(path, "panel"))
                .role(Role::TabPanel)
                .min_w_0()
                .min_h_0()
                .flex_1()
                .pt(px(10.))
                .flex()
                .flex_col()
                .children(panel),
        );
    tooltip_wrap(style::apply_size(el, node), node, path)
}

// ---------------------------------------------------------------------------
// Card, Separator

fn card(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let tone = node.str("tone");
    let title = node.str("title").map(str::to_owned);
    let subtitle = node.str("subtitle").map(str::to_owned);
    let children = super::children(view, node, path, window, cx);
    let cb = node.callback("onPress").map(str::to_owned);
    let toned = matches!(tone, Some("accent" | "success" | "warning" | "danger"));
    let el = div()
        .id(eid(path, ""))
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(style::space(node.str("padding"), 12.)))
        .rounded_lg()
        .border_1()
        .border_color(style::tone_border(tone))
        .bg(if toned {
            style::tone_fill(tone, 0.06)
        } else {
            content(0.03)
        })
        .when(title.is_some() || subtitle.is_some(), |d| {
            d.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .when_some(title.clone(), |d, title| {
                        d.child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(18.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if toned {
                                    style::tone_color(tone)
                                } else {
                                    content(1.)
                                })
                                .child(title),
                        )
                    })
                    .when_some(subtitle, |d, subtitle| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(16.))
                                .text_color(content(0.5))
                                .child(subtitle),
                        )
                    }),
            )
        })
        .children(children);
    let el = style::with_tooltip(style::apply_size(el, node), node);
    match cb {
        Some(cb) => el
            .role(Role::Button)
            .aria_label(SharedString::from(title.unwrap_or_else(|| "Card".into())))
            .cursor_pointer()
            .hover(|s| s.bg(content(0.06)))
            .on_click(
                cx.listener(move |this, _: &ClickEvent, _, cx| press(this, &cb, json!([]), cx)),
            )
            .into_any_element(),
        None => el.into_any_element(),
    }
}

fn separator(node: &Node) -> AnyElement {
    let vertical = node.str("direction") == Some("vertical");
    div()
        .flex_shrink_0()
        .bg(content(0.08))
        .map(|d| {
            if vertical {
                d.w(px(1.)).h_full().min_h(px(12.))
            } else {
                d.h(px(1.)).w_full()
            }
        })
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Scroll

/// A scroll area's handle, and whether it follows its end.
struct ScrollState {
    handle: ScrollHandle,
}

fn scroll(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let direction = node.str("direction").unwrap_or("vertical");
    let stick = node.bool("stickToBottom") == Some(true);
    let handle = view
        .node_state::<ScrollState>(&format!("{path}#scroll"), || ScrollState {
            handle: ScrollHandle::new(),
        })
        .handle
        .clone();
    if stick {
        // At the end when last laid out (or nothing to scroll yet): stay
        // there as content arrives. Scrolling up lets go until the user
        // comes back down.
        let (offset, max) = (handle.offset(), handle.max_offset());
        let at_end = max.y.as_f32() <= 0. || (-offset.y.as_f32()) >= max.y.as_f32() - 4.;
        if at_end {
            handle.scroll_to_bottom();
        }
    }
    let children = super::children(view, node, path, window, cx);
    let el: Stateful<Div> = div()
        .id(eid(path, ""))
        .min_w_0()
        .min_h_0()
        .track_scroll(&handle)
        .map(|d| match direction {
            "horizontal" => d.overflow_x_scroll(),
            "both" => d.overflow_scroll(),
            _ => d.overflow_y_scroll(),
        })
        .flex()
        .map(|d| {
            if direction == "horizontal" {
                d.flex_row()
            } else {
                d.flex_col()
            }
        })
        .children(children);
    let el = match style::length(node, "height") {
        Some(height) => style::apply_height(el, Some(height)),
        None => el.flex_1(),
    };
    let el = style::apply_width(el, style::length(node, "width"));
    style::with_tooltip(el, node).into_any_element()
}

// ---------------------------------------------------------------------------
// Collapsible, Field

fn collapsible(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let open = held(view, path, node, node.bool("open"), || false);
    let can_change = editable(node, "open", "onToggle");
    let cb = node.callback("onToggle").map(str::to_owned);
    let title = node.str("title").unwrap_or_default().to_owned();
    let header = div()
        .id(eid(path, "header"))
        .role(Role::Button)
        .aria_label(SharedString::from(title.clone()))
        .aria_expanded(open)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(26.))
        .rounded_md()
        .px(px(4.))
        .text_size(px(12.))
        .line_height(px(16.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(content(0.85))
        .child(
            crate::theme::icon("chevron-right", 12.)
                .text_color(content(0.5))
                .when(open, |s| {
                    s.with_transformation(gpui::Transformation::rotate(gpui::percentage(0.25)))
                }),
        )
        .child(div().min_w_0().truncate().child(title));
    let header = if can_change {
        let path = path.to_owned();
        header
            .cursor_pointer()
            .hover(|s| s.bg(content(0.05)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                let next = !this
                    .state
                    .get(&path)
                    .and_then(|s| s.downcast_ref::<Held<bool>>())
                    .is_some_and(|h| h.0);
                change(this, &path, next, cb.as_deref(), json!(next), cx);
            }))
    } else {
        header
    };
    let body = open.then(|| {
        div()
            .pl(px(18.))
            .pt(px(4.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .min_w_0()
            .children(super::children(view, node, path, window, cx))
    });
    let el = div()
        .min_w_0()
        .flex()
        .flex_col()
        .child(style::with_tooltip(header, node))
        .children(body);
    style::apply_size(el, node).into_any_element()
}

fn field(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let label = node.str("label").map(str::to_owned);
    let help = node.str("help").map(str::to_owned);
    let error = node
        .str("error")
        .filter(|e| !e.is_empty())
        .map(str::to_owned);
    let control = super::children(view, node, path, window, cx);
    let el = div()
        .id(eid(path, ""))
        .role(Role::Group)
        .when_some(label.clone(), |d, label| {
            d.aria_label(SharedString::from(label))
        })
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(4.))
        .when_some(label, |d, label| {
            d.child(
                div()
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(content(0.8))
                    .child(label),
            )
        })
        .children(control)
        .when_some(help.filter(|_| error.is_none()), |d, help| {
            d.child(
                div()
                    .text_size(px(11.))
                    .line_height(px(15.))
                    .text_color(content(0.5))
                    .child(help),
            )
        })
        .when_some(error, |d, error| {
            d.child(
                div()
                    .id(eid(path, "error"))
                    .role(Role::Alert)
                    .text_size(px(11.))
                    .line_height(px(15.))
                    .text_color(style::danger())
                    .child(error),
            )
        });
    let el = style::apply_size(el, node);
    style::with_tooltip(el, node).into_any_element()
}
