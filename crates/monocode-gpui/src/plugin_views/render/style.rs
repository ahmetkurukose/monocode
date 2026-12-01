//! Theme mapping for plugin views: tones, sizes and spaces to SOCode's
//! tokens, lengths to layout, plugin icon names to the app's icon set, and
//! the shared pieces (placeholder, skeleton, error band, tooltip).
//!
//! Plugins never send colours (ui.md §9): every colour here comes from the
//! theme, so a view follows the workspace theme, a project's appearance and
//! light or dark mode.

use std::collections::HashSet;
use std::sync::{LazyLock, Mutex};

use gpui::{
    AnyElement, AnyView, App, AssetSource, Context, ElementId, FontWeight, Hsla, IntoElement,
    ParentElement, Render, SharedString, Stateful, Styled, Svg, Window, div, prelude::*, px,
    relative, rgb,
};
use serde_json::Value;
use socode_plugins::ui::tree::Node;

use crate::theme::{accent_color, content, floating_fill, is_light};

// ---------------------------------------------------------------------------
// Tones

/// A tone's ink: `neutral` (the default), `accent`, `success`, `warning`,
/// `danger`, `muted`.
pub(crate) fn tone_color(tone: Option<&str>) -> Hsla {
    match tone {
        Some("accent") => accent_color(),
        Some("success") => success(),
        Some("warning") => warning(),
        Some("danger") => danger(),
        Some("muted") => content(0.5),
        _ => content(0.9),
    }
}

/// A tone's soft wash, for badges, callouts and tinted cards.
pub(crate) fn tone_fill(tone: Option<&str>, alpha: f32) -> Hsla {
    match tone {
        Some("accent" | "success" | "warning" | "danger") => tone_color(tone).opacity(alpha),
        _ => content(alpha * 0.6),
    }
}

/// A tone's hairline, for outlines and callout edges.
pub(crate) fn tone_border(tone: Option<&str>) -> Hsla {
    match tone {
        Some("accent" | "success" | "warning" | "danger") => tone_color(tone).opacity(0.35),
        _ => content(0.1),
    }
}

/// Success follows the theme's diff "added" ink, so colour-blind palettes
/// apply here too.
pub(crate) fn success() -> Hsla {
    crate::theme::diff_foreground(true)
}

/// Tailwind's amber 400 on dark surfaces, amber 700 on light ones.
pub(crate) fn warning() -> Hsla {
    if is_light() {
        rgb(0xb45309).into()
    } else {
        rgb(crate::right_panel::AMBER_400).into()
    }
}

/// The modal's destructive red.
pub(crate) fn danger() -> Hsla {
    crate::modal::danger(1.)
}

// ---------------------------------------------------------------------------
// Sizes and spaces

/// `size` (`s`, `m`, `l`) as a text size in points.
pub(crate) fn text_size(size: Option<&str>) -> f32 {
    match size {
        Some("s") => 11.,
        Some("l") => 15.,
        _ => 13.,
    }
}

/// The line height that goes with [`text_size`].
pub(crate) fn line_height(size: Option<&str>) -> f32 {
    match size {
        Some("s") => 15.,
        Some("l") => 21.,
        _ => 18.,
    }
}

/// `size` as an icon side.
pub(crate) fn icon_size(size: Option<&str>) -> f32 {
    match size {
        Some("s") => 12.,
        Some("l") => 20.,
        _ => 14.,
    }
}

/// `gap` / `padding` (`none`, `xs`, `s`, `m`, `l`, `xl`) in points;
/// `default` when the prop is absent.
pub(crate) fn space(value: Option<&str>, default: f32) -> f32 {
    match value {
        Some("none") => 0.,
        Some("xs") => 2.,
        Some("s") => 4.,
        Some("m") => 8.,
        Some("l") => 12.,
        Some("xl") => 20.,
        _ => default,
    }
}

/// `weight` (`regular`, `medium`, `bold`).
pub(crate) fn weight(value: Option<&str>) -> FontWeight {
    match value {
        Some("medium") => FontWeight::MEDIUM,
        Some("bold") => FontWeight::BOLD,
        _ => FontWeight::NORMAL,
    }
}

// ---------------------------------------------------------------------------
// Lengths

/// `width` / `height`: a number of points, a percentage string, `fill` or
/// `auto`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Length {
    Px(f32),
    /// A share of the parent, 0–1.
    Fraction(f32),
    Fill,
    Auto,
}

/// Parses a length value.
pub(crate) fn parse_length(value: &Value) -> Option<Length> {
    if let Some(n) = value.as_f64() {
        return (n.is_finite() && n >= 0.).then_some(Length::Px(n as f32));
    }
    let text = value.as_str()?.trim();
    match text {
        "fill" => Some(Length::Fill),
        "auto" => Some(Length::Auto),
        _ => {
            let percent = text.strip_suffix('%')?.trim().parse::<f32>().ok()?;
            (percent.is_finite() && percent >= 0.)
                .then(|| Length::Fraction((percent / 100.).min(1.)))
        }
    }
}

/// The node's length prop `prop`.
pub(crate) fn length(node: &Node, prop: &str) -> Option<Length> {
    node.props.get(prop).and_then(parse_length)
}

/// Applies a width.
pub(crate) fn apply_width<E: Styled>(el: E, length: Option<Length>) -> E {
    match length {
        Some(Length::Px(n)) => el.w(px(n)).flex_shrink_0(),
        Some(Length::Fraction(f)) => el.w(relative(f)),
        Some(Length::Fill) => el.w_full().min_w_0(),
        Some(Length::Auto) | None => el,
    }
}

/// Applies a height.
pub(crate) fn apply_height<E: Styled>(el: E, length: Option<Length>) -> E {
    match length {
        Some(Length::Px(n)) => el.h(px(n)).flex_shrink_0(),
        Some(Length::Fraction(f)) => el.h(relative(f)),
        Some(Length::Fill) => el.h_full().min_h_0(),
        Some(Length::Auto) | None => el,
    }
}

/// Applies a node's `width` and `height`.
pub(crate) fn apply_size<E: Styled>(el: E, node: &Node) -> E {
    apply_height(
        apply_width(el, length(node, "width")),
        length(node, "height"),
    )
}

// ---------------------------------------------------------------------------
// Ids

/// An element id for the node at `path` (and one of its parts). Paths are
/// unique within a view, so ids never collide between nodes.
pub(crate) fn eid(path: &str, part: &str) -> ElementId {
    if part.is_empty() {
        SharedString::from(path.to_owned()).into()
    } else {
        SharedString::from(format!("{path}#{part}")).into()
    }
}

// ---------------------------------------------------------------------------
// Icons

/// Plugin vocabulary that SOCode's set names differently.
fn alias(name: &str) -> &str {
    match name {
        "plug" | "box" | "cube" => "package",
        "info" | "warning" | "alert" | "alert-triangle" => "alert-circle",
        "error" | "x-circle" => "circle-x",
        "success" | "check-circle-2" => "check-circle",
        "spinner" => "loader-03",
        "gear" | "cog" => "settings",
        "branch" => "git-branch",
        "commit" => "git-commit",
        "merge" => "git-merge",
        "pull-request" => "git-pull-request",
        "link" => "external-link",
        "delete" | "trash-2" => "trash",
        "edit" => "pencil",
        "refresh-ccw" | "reload" => "refresh-cw",
        "time" => "clock",
        "more" | "ellipsis" => "more-horizontal",
        "add" => "plus",
        "remove" => "minus",
        "close" | "x-mark" => "x",
        "web" => "globe",
        "file-text" => "file",
        "list" => "list-bullet",
        other => other,
    }
}

/// The glyph drawn for an icon name SOCode does not have.
pub(crate) const FALLBACK_ICON: &str = "circle-dashed";

/// A plugin icon name as one of the app's icon paths, or the fallback glyph
/// for an unknown name. Known names are interned once each (the set is the
/// app's own, so it stays small).
pub(crate) fn icon_path(name: &str) -> &'static str {
    static NAMES: LazyLock<Mutex<HashSet<&'static str>>> = LazyLock::new(Default::default);
    let name = alias(name.trim());
    // Paths with a folder reach other asset families (file icons).
    if name.is_empty() || name.contains('/') || name.contains('.') || name.len() > 64 {
        return FALLBACK_ICON;
    }
    let mut names = NAMES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(known) = names.get(name) {
        return *known;
    }
    let exists = matches!(crate::assets::Assets.load(name), Ok(Some(_)));
    if !exists {
        return FALLBACK_ICON;
    }
    let interned: &'static str = Box::leak(name.to_owned().into_boxed_str());
    names.insert(interned);
    interned
}

/// A plugin icon at `side` points in `color`.
pub(crate) fn icon(name: &str, side: f32, color: Hsla) -> Svg {
    crate::theme::icon(icon_path(name), side).text_color(color)
}

// ---------------------------------------------------------------------------
// Tooltips

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .max_w(px(360.))
            .px_2()
            .py_1()
            .rounded_md()
            .bg(floating_fill())
            .border_1()
            .border_color(content(0.15))
            .text_size(px(12.))
            .line_height(px(17.))
            .text_color(content(1.))
            .child(self.0.clone())
    }
}

/// A tooltip builder showing `text`.
pub(crate) fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text: SharedString = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

/// Gives `el` the node's `tooltip`, if it has one.
pub(crate) fn with_tooltip(el: Stateful<gpui::Div>, node: &Node) -> Stateful<gpui::Div> {
    match node.str("tooltip").filter(|t| !t.is_empty()) {
        Some(text) => el.tooltip(tip(text.to_owned())),
        None => el,
    }
}

// ---------------------------------------------------------------------------
// Shared pieces

/// The "Unsupported" placeholder for a component this host does not draw.
pub(crate) fn unsupported(kind: &str) -> AnyElement {
    div()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(4.))
        .border_1()
        .border_color(content(0.1))
        .text_size(px(11.))
        .text_color(content(0.5))
        .child(format!("Unsupported: {kind}"))
        .into_any_element()
}

/// What a view shows before its first render.
pub(crate) fn skeleton(contribution: &str) -> AnyElement {
    let bar = |width: f32| {
        div()
            .h(px(10.))
            .w(relative(width))
            .rounded(px(3.))
            .bg(content(0.06))
    };
    div()
        .p(px(16.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(content(0.45))
                .child(format!("Opening {contribution}…")),
        )
        .child(bar(0.6))
        .child(bar(0.8))
        .child(bar(0.4))
        .into_any_element()
}

/// The band shown when a view cannot draw.
pub(crate) fn error_band(message: String) -> AnyElement {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(12.))
        .py(px(6.))
        .border_t_1()
        .border_color(danger().opacity(0.3))
        .bg(danger().opacity(0.08))
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(danger())
        .child(crate::theme::icon("alert-circle", 14.).text_color(danger()))
        .child(div().min_w_0().flex_1().child(message))
        .into_any_element()
}
