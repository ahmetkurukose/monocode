//! Content components (ui.md §7): `Text`, `Heading`, `Badge`, `Icon`,
//! `Code`, `Link`, `Markdown`, `KeyValue`, `Callout`, `EmptyState`,
//! `RelativeTime`, `Progress`, `Steps`, `Spinner` and `Image`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, ClickEvent, Context, FontWeight, Global, IntoElement, ObjectFit,
    ParentElement, PromptLevel, Role, SharedString, Styled, Window, div, img, prelude::*, px,
    relative,
};
use serde_json::{Value, json};
use socode_plugins::ui::tree::Node;

use super::forms::{press, scalar_text};
use super::style::{self, eid};
use crate::markdown::{MarkdownRow, Part};
use crate::plugin_views::PluginView;
use crate::theme::{accent_color, content};

pub(crate) fn render(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> Option<AnyElement> {
    Some(match node.kind.as_str() {
        "Text" => text(node, path),
        "Heading" => heading(node, path),
        "Badge" => badge(node, path),
        "Icon" => icon(node, path),
        "Code" => code(node, path),
        "Link" => link(node, path, cx),
        "Markdown" => markdown(view, node, path),
        "KeyValue" => key_value(node, path),
        "Callout" => callout(view, node, path, window, cx),
        "EmptyState" => empty_state(view, node, path, window, cx),
        "RelativeTime" => relative_time(view, node, path, cx),
        "Progress" => progress(node, path),
        "Steps" => steps(node, path),
        "Spinner" => spinner(node, path),
        "Image" => image(view, node, path, cx),
        _ => return None,
    })
}

/// Gives a plain element the node's tooltip (it then needs an id).
fn finish(el: gpui::Div, node: &Node, path: &str) -> AnyElement {
    if node.str("tooltip").is_some() {
        style::with_tooltip(el.id(eid(path, "")), node).into_any_element()
    } else {
        el.into_any_element()
    }
}

// ---------------------------------------------------------------------------
// Text

fn text(node: &Node, path: &str) -> AnyElement {
    let size = node.str("size");
    // `selectable` is accepted; plugin text is not selectable yet.
    let el = div()
        .min_w_0()
        .text_size(px(style::text_size(size)))
        .line_height(px(style::line_height(size)))
        .text_color(style::tone_color(node.str("tone")))
        .font_weight(style::weight(node.str("weight")))
        .when(node.bool("mono") == Some(true), |d| {
            d.font_family(crate::fonts::mono())
        })
        .when(node.bool("truncate") == Some(true), |d| d.truncate())
        .child(node.text());
    finish(el, node, path)
}

fn heading(node: &Node, path: &str) -> AnyElement {
    let level = node.f64("level").unwrap_or(2.).clamp(1., 3.) as usize;
    let (size, line) = match level {
        1 => (20., 26.),
        2 => (16., 22.),
        _ => (14., 19.),
    };
    let el = div()
        .id(eid(path, ""))
        .role(Role::Heading)
        .aria_level(level)
        .min_w_0()
        .text_size(px(size))
        .line_height(px(line))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(content(1.))
        .child(node.text());
    style::with_tooltip(el, node).into_any_element()
}

fn badge(node: &Node, path: &str) -> AnyElement {
    let tone = node.str("tone");
    let ink = style::tone_color(tone);
    let el = div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(4.))
        .h(px(18.))
        .px(px(6.))
        .rounded_full()
        .bg(style::tone_fill(tone, 0.14))
        .text_size(px(11.))
        .line_height(px(14.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(ink)
        .whitespace_nowrap()
        .when_some(node.str("icon"), |d, name| {
            d.child(style::icon(name, 11., ink))
        })
        .child(node.text());
    finish(el, node, path)
}

fn icon(node: &Node, path: &str) -> AnyElement {
    let tone = node.str("tone");
    let ink = if tone.is_some() {
        style::tone_color(tone)
    } else {
        content(0.6)
    };
    let side = style::icon_size(node.str("size"));
    let el = div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(style::icon(node.str("name").unwrap_or_default(), side, ink));
    finish(el, node, path)
}

fn code(node: &Node, path: &str) -> AnyElement {
    let el = div()
        .flex_shrink_0()
        .px(px(4.))
        .rounded(px(4.))
        .bg(content(0.07))
        .font_family(crate::fonts::mono())
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(content(0.9))
        .child(node.text());
    finish(el, node, path)
}

// ---------------------------------------------------------------------------
// Links

/// The hosts (per plugin) the user already let open links, for this run of
/// the app.
#[derive(Default)]
struct LinkConsent(HashSet<(String, String)>);
impl Global for LinkConsent {}

/// What a link's `href` opens: http, https and mailto only. Returns the
/// URL and the "host" consent is asked for.
fn web_href(href: &str) -> Option<(String, String)> {
    let href = href.trim();
    let lower = href.to_ascii_lowercase();
    if let Some(address) = lower.strip_prefix("mailto:") {
        return (!address.is_empty()).then(|| (href.to_owned(), "mailto".to_owned()));
    }
    let host = crate::shell::browser_links::web_host(href)?;
    Some((href.to_owned(), host))
}

/// The plugin's display name (its key when it has no manifest).
pub(crate) fn plugin_name(key: &str, cx: &App) -> String {
    cx.try_global::<crate::plugins::Plugins>()
        .and_then(|plugins| plugins.list.iter().find(|p| p.key() == key))
        .and_then(|p| p.manifest().map(|m| m.name.clone()))
        .unwrap_or_else(|| key.to_owned())
}

/// Opens `url` through the app's link routing, asking the user first the
/// first time this plugin opens a link to `host`.
fn open_href(
    this: &mut PluginView,
    url: String,
    host: String,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) {
    let key = this.key.clone();
    let allowed = cx
        .try_global::<LinkConsent>()
        .is_some_and(|c| c.0.contains(&(key.clone(), host.clone())));
    if allowed {
        crate::shell::browser_links::open_link(&url, false, window, cx);
        return;
    }
    let name = plugin_name(&key, cx);
    let place = if host == "mailto" {
        "an email".to_owned()
    } else {
        host.clone()
    };
    let answer = window.prompt(
        PromptLevel::Info,
        &format!("Open {place}?"),
        Some(&format!("The plugin {name} wants to open {url}")),
        &["Open", "Cancel"],
        cx,
    );
    let handle = window.window_handle();
    cx.spawn(async move |_, cx| {
        if !matches!(answer.await, Ok(0)) {
            return;
        }
        cx.update(|cx| {
            cx.default_global::<LinkConsent>().0.insert((key, host));
            let _ = handle.update(cx, |_, window, cx| {
                crate::shell::browser_links::open_link(&url, false, window, cx)
            });
        });
    })
    .detach();
}

fn link(node: &Node, path: &str, cx: &mut Context<PluginView>) -> AnyElement {
    let text = node.text();
    let href = node.str("href").and_then(web_href);
    let cb = node.callback("onPress").map(str::to_owned);
    let active = href.is_some() || cb.is_some();
    let el = div()
        .id(eid(path, ""))
        .role(Role::Link)
        .aria_label(SharedString::from(text.clone()))
        .flex_shrink_0()
        .text_color(if active { accent_color() } else { content(0.6) })
        .child(text);
    let el = match (&href, node.str("tooltip")) {
        (_, Some(_)) => style::with_tooltip(el, node),
        (Some((url, _)), None) => el.tooltip(style::tip(url.clone())),
        _ => el,
    };
    if !active {
        return el.into_any_element();
    }
    el.cursor_pointer()
        .hover(|s| s.underline())
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            if let Some((url, host)) = href.clone() {
                open_href(this, url, host, window, cx);
            } else if let Some(cb) = &cb {
                press(this, cb, json!([]), cx);
            }
        }))
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Markdown

/// A `Markdown` node's rows, parsed once per source.
struct MarkdownState {
    source: String,
    rows: Vec<MarkdownRow>,
}

/// Keeps only web and mail links: a plugin's Markdown never opens files.
fn web_links_only(row: &mut MarkdownRow) {
    let keep = |link: &Option<String>| {
        link.as_deref().is_some_and(|url| {
            let lower = url.trim().to_ascii_lowercase();
            lower.starts_with("https://")
                || lower.starts_with("http://")
                || lower.starts_with("mailto:")
        })
    };
    let clean = |runs: &mut Vec<crate::markdown_model::InlineRun>| {
        for run in runs.iter_mut() {
            if !keep(&run.style.link) {
                run.style.link = None;
            }
        }
    };
    match &mut row.part {
        Part::Text { runs, .. } => clean(runs),
        Part::Table { cells, .. } => {
            for runs in cells.iter_mut().flatten() {
                clean(runs);
            }
        }
        _ => {}
    }
}

const MAX_MARKDOWN: usize = 64 * 1024;

fn markdown(view: &mut PluginView, node: &Node, path: &str) -> AnyElement {
    let mut source = node.str("source").unwrap_or_default();
    if source.len() > MAX_MARKDOWN {
        let mut end = MAX_MARKDOWN;
        while !source.is_char_boundary(end) {
            end -= 1;
        }
        source = &source[..end];
    }
    let state = view.node_state::<MarkdownState>(&format!("{path}#markdown"), || MarkdownState {
        source: String::new(),
        rows: Vec::new(),
    });
    if state.source != source || (state.rows.is_empty() && !source.is_empty()) {
        state.source = source.to_owned();
        state.rows = crate::markdown_model::parse_full(source)
            .blocks
            .iter()
            .flat_map(|b| crate::markdown::rows(&b.block))
            // The transcript's own visuals are not a plugin's to show.
            .filter(|row| !matches!(row.part, Part::Visual { .. }))
            .map(|mut row| {
                web_links_only(&mut row);
                row
            })
            .collect();
    }
    let now = Instant::now();
    // Links open through the app's link routing, like the transcript's;
    // `onLink` is not called yet.
    let el =
        div()
            .min_w_0()
            .w_full()
            .flex()
            .flex_col()
            .children(state.rows.iter().enumerate().map(|(ix, row)| {
                div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .child(crate::markdown::body(
                        row,
                        SharedString::from(format!("{path}#md-{ix}")),
                        crate::markdown::Tone::Normal,
                        None,
                        now,
                    ))
            }));
    finish(el, node, path)
}

// ---------------------------------------------------------------------------
// KeyValue, Callout, EmptyState

fn key_value(node: &Node, path: &str) -> AnyElement {
    let columns = node.f64("columns").unwrap_or(1.).clamp(1., 6.) as u16;
    let items = node
        .props
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let cells = items.iter().filter_map(|item| {
        let key = item.get("key").and_then(scalar_text)?;
        let value = item.get("value").and_then(scalar_text).unwrap_or_default();
        let tone = item.get("tone").and_then(Value::as_str);
        let mono = item.get("mono").and_then(Value::as_bool) == Some(true);
        Some(
            div()
                .min_w_0()
                .flex()
                .items_baseline()
                .gap(px(12.))
                .text_size(px(12.))
                .line_height(px(17.))
                .child(
                    div()
                        .w(px(110.))
                        .flex_shrink_0()
                        .truncate()
                        .text_color(content(0.5))
                        .child(key),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .text_color(if tone.is_some() {
                            style::tone_color(tone)
                        } else {
                            content(0.9)
                        })
                        .when(mono, |d| d.font_family(crate::fonts::mono()))
                        .child(value),
                ),
        )
    });
    let el = div()
        .min_w_0()
        .grid()
        .grid_cols(columns)
        .gap_x(px(20.))
        .gap_y(px(6.))
        .children(cells.collect::<Vec<_>>());
    finish(el, node, path)
}

/// A tone's default glyph.
fn tone_icon(tone: Option<&str>) -> &'static str {
    match tone {
        Some("success") => "check-circle",
        Some("danger") => "circle-x",
        _ => "alert-circle",
    }
}

fn callout(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let tone = node.str("tone");
    let ink = style::tone_color(tone);
    let glyph = node
        .str("icon")
        .map(style::icon_path)
        .unwrap_or_else(|| tone_icon(tone));
    let title = node.str("title").map(str::to_owned);
    let body = super::children(view, node, path, window, cx);
    let el = div()
        .id(eid(path, ""))
        .role(Role::Note)
        .min_w_0()
        .flex()
        .items_start()
        .gap(px(8.))
        .p(px(10.))
        .rounded_lg()
        .border_1()
        .border_color(style::tone_border(tone))
        .bg(style::tone_fill(tone, 0.08))
        .child(
            div()
                .pt(px(2.))
                .child(crate::theme::icon(glyph, 14.).text_color(ink)),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(4.))
                .when_some(title, |d, title| {
                    d.child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ink)
                            .child(title),
                    )
                })
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(4.))
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(content(0.8))
                        .children(body),
                ),
        );
    style::with_tooltip(el, node).into_any_element()
}

fn empty_state(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let actions = super::children(view, node, path, window, cx);
    let el = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .py(px(32.))
        .px(px(16.))
        .text_center()
        .when_some(node.str("icon"), |d, name| {
            d.child(div().mb(px(4.)).child(style::icon(name, 28., content(0.3))))
        })
        .when_some(node.str("title"), |d, title| {
            d.child(
                div()
                    .text_size(px(14.))
                    .line_height(px(19.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(content(0.85))
                    .child(title.to_owned()),
            )
        })
        .when_some(node.str("description"), |d, description| {
            d.child(
                div()
                    .max_w(px(420.))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(content(0.5))
                    .child(description.to_owned()),
            )
        })
        .when(!actions.is_empty(), |d| {
            d.child(
                div()
                    .mt(px(8.))
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .items_center()
                    .gap(px(8.))
                    .children(actions),
            )
        });
    finish(el, node, path)
}

// ---------------------------------------------------------------------------
// RelativeTime

/// Whether a redraw for relative times is already on its way.
struct Tick(bool);

const TICK_KEY: &str = "\u{1}relative-time-tick";
const TICK: Duration = Duration::from_secs(15);

/// Redraws the view in a while, so relative times move on. Only while the
/// view is visible; showing it again draws it, which schedules again.
fn schedule_tick(view: &mut PluginView, cx: &mut Context<PluginView>) {
    if !view.visible {
        return;
    }
    let pending = view.node_state::<Tick>(TICK_KEY, || Tick(false));
    if pending.0 {
        return;
    }
    pending.0 = true;
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(TICK).await;
        let _ = this.update(cx, |this, cx| {
            if let Some(tick) = this
                .state
                .get_mut(TICK_KEY)
                .and_then(|s| s.downcast_mut::<Tick>())
            {
                tick.0 = false;
            }
            cx.notify();
        });
    })
    .detach();
}

/// `at` as epoch milliseconds: a number, or an ISO 8601 string.
fn epoch_ms(value: &Value) -> Option<u64> {
    if let Some(n) = value.as_f64() {
        return (n.is_finite() && n > 0.).then_some(n as u64);
    }
    let ms = monocode_core::inbox::timestamp_ms(value.as_str()?.trim());
    (ms > 0).then_some(ms as u64)
}

/// "5 minutes ago" for `style: "long"`.
fn long_relative(at: u64, now: u64) -> String {
    let seconds = now.saturating_sub(at) / 1_000;
    let unit = |n: u64, one: &str| {
        if n == 1 {
            format!("1 {one} ago")
        } else {
            format!("{n} {one}s ago")
        }
    };
    match seconds {
        0..60 => "just now".to_owned(),
        60..3_600 => unit(seconds / 60, "minute"),
        3_600..86_400 => unit(seconds / 3_600, "hour"),
        86_400..604_800 => unit(seconds / 86_400, "day"),
        _ => monocode_core::time::relative(at, now),
    }
}

fn relative_time(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let at = node.props.get("at").and_then(epoch_ms);
    let now = monocode_core::time::now_ms();
    let label = match at {
        Some(at) if node.str("style") == Some("long") => long_relative(at, now),
        Some(at) => monocode_core::time::relative(at, now),
        None => String::new(),
    };
    if at.is_some() {
        schedule_tick(view, cx);
    }
    let exact = node
        .props
        .get("at")
        .and_then(scalar_text)
        .unwrap_or_default();
    let el = div()
        .id(eid(path, ""))
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_size(px(12.))
        .text_color(content(0.55))
        .child(label);
    let el = if node.str("tooltip").is_some() {
        style::with_tooltip(el, node)
    } else if !exact.is_empty() {
        el.tooltip(style::tip(exact))
    } else {
        el
    };
    el.into_any_element()
}

// ---------------------------------------------------------------------------
// Progress, Steps, Spinner

fn progress(node: &Node, path: &str) -> AnyElement {
    let tone = node.str("tone");
    let fill = if tone.is_some() {
        style::tone_color(tone)
    } else {
        accent_color()
    };
    let value = node.f64("value").map(|v| v.clamp(0., 1.) as f32);
    let label = node.str("label").map(str::to_owned);
    let track = div()
        .relative()
        .w_full()
        .h(px(4.))
        .rounded_full()
        .overflow_hidden()
        .bg(content(0.1));
    let track = match value {
        Some(value) => track.child(div().h_full().w(relative(value)).rounded_full().bg(fill)),
        None => track.child(crate::pulse::looping(
            eid(path, "indeterminate"),
            Duration::from_millis(1400),
            crate::pulse::Rate::Smooth,
            move |phase| {
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .w(relative(0.3))
                    .left(relative(phase * 1.3 - 0.3))
                    .rounded_full()
                    .bg(fill)
            },
        )),
    };
    let el = div()
        .id(eid(path, ""))
        .role(Role::ProgressIndicator)
        .aria_label(SharedString::from(
            label.clone().unwrap_or_else(|| "Progress".to_owned()),
        ))
        .when_some(value, |d, v| {
            d.aria_numeric_value(v as f64)
                .aria_min_numeric_value(0.)
                .aria_max_numeric_value(1.)
        })
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(4.))
        .when(label.is_some() || value.is_some(), |d| {
            d.child(
                div()
                    .flex()
                    .justify_between()
                    .gap(px(8.))
                    .text_size(px(11.))
                    .line_height(px(15.))
                    .text_color(content(0.6))
                    .child(div().min_w_0().truncate().child(label.unwrap_or_default()))
                    .when_some(value, |d, v| d.child(format!("{:.0}%", v * 100.))),
            )
        })
        .child(track);
    let el = style::apply_width(el, style::length(node, "width"));
    style::with_tooltip(el, node).into_any_element()
}

fn steps(node: &Node, path: &str) -> AnyElement {
    let items = node
        .props
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let rows = items.iter().enumerate().filter_map(|(ix, item)| {
        let title = item.get("title").and_then(scalar_text)?;
        let state = item
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("pending");
        let detail = item.get("detail").and_then(scalar_text);
        let id = item
            .get("id")
            .and_then(scalar_text)
            .unwrap_or_else(|| ix.to_string());
        let mark: AnyElement = match state {
            "running" => {
                crate::right_panel::spinner(eid(path, &format!("step-{id}")), "loader-03", 14.)
            }
            "done" => crate::theme::icon("check-circle", 14.)
                .text_color(style::success())
                .into_any_element(),
            "failed" => crate::theme::icon("circle-x", 14.)
                .text_color(style::danger())
                .into_any_element(),
            "skipped" => crate::theme::icon("minus", 14.)
                .text_color(content(0.35))
                .into_any_element(),
            _ => crate::theme::icon("circle-dashed", 14.)
                .text_color(content(0.35))
                .into_any_element(),
        };
        let ink = match state {
            "pending" | "skipped" => content(0.5),
            "failed" => style::danger(),
            _ => content(0.9),
        };
        Some(
            div()
                .id(eid(path, &format!("step-row-{id}")))
                .role(Role::ListItem)
                .aria_label(SharedString::from(format!("{title}: {state}")))
                .flex()
                .items_start()
                .gap(px(8.))
                .child(div().pt(px(1.)).flex_shrink_0().child(mark))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(px(12.))
                                .line_height(px(17.))
                                .text_color(ink)
                                .when(state == "running", |d| d.font_weight(FontWeight::MEDIUM))
                                .when(state == "skipped", |d| d.line_through())
                                .child(title),
                        )
                        .when_some(detail, |d, detail| {
                            d.child(
                                div()
                                    .text_size(px(11.))
                                    .line_height(px(15.))
                                    .text_color(content(0.5))
                                    .child(detail),
                            )
                        }),
                ),
        )
    });
    let el = div()
        .id(eid(path, ""))
        .role(Role::List)
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(8.))
        .children(rows.collect::<Vec<_>>());
    style::with_tooltip(el, node).into_any_element()
}

fn spinner(node: &Node, path: &str) -> AnyElement {
    let side = style::icon_size(node.str("size"));
    let el = div().flex_shrink_0().child(crate::right_panel::spinner(
        eid(path, "spinner"),
        "loader-03",
        side,
    ));
    finish(el, node, path)
}

// ---------------------------------------------------------------------------
// Image

/// An `Image` node's file, resolved once per `src`.
struct ImageState {
    src: String,
    file: Option<PathBuf>,
}

/// `src` as a file inside the plugin's folder: a PNG, JPEG, WebP or SVG
/// whose real path (after symlinks) stays under the plugin root.
fn plugin_file(key: &str, src: &str, cx: &App) -> Option<PathBuf> {
    let relative = Path::new(src.trim());
    if src.contains("://") || relative.is_absolute() {
        return None;
    }
    let extension = relative.extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "webp" | "svg") {
        return None;
    }
    let root = cx
        .try_global::<crate::plugins::Plugins>()?
        .list
        .iter()
        .find(|p| p.key() == key)?
        .discovered
        .root
        .canonicalize()
        .ok()?;
    let file = root.join(relative).canonicalize().ok()?;
    (file.starts_with(&root) && file.is_file()).then_some(file)
}

fn image(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let src = node.str("src").unwrap_or_default().to_owned();
    let alt = node.str("alt").unwrap_or("Image").to_owned();
    let key = view.key.clone();
    let state = view.node_state::<ImageState>(&format!("{path}#image"), || ImageState {
        src: String::new(),
        file: None,
    });
    if state.src != src || state.file.is_none() {
        state.file = plugin_file(&key, &src, cx);
        state.src = src;
    }
    let file = state.file.clone();
    let width = style::length(node, "width");
    let height = style::length(node, "height");
    let missing = {
        let alt = alt.clone();
        move || {
            div()
                .p(px(8.))
                .rounded_md()
                .border_1()
                .border_color(content(0.1))
                .text_size(px(11.))
                .text_color(content(0.45))
                .child(alt.clone())
                .into_any_element()
        }
    };
    let picture = match file {
        Some(file) => {
            let picture = img(file)
                .object_fit(ObjectFit::Contain)
                .with_fallback(missing);
            let picture = style::apply_width(picture, width.or(Some(style::Length::Fill)));
            style::apply_height(picture, height).into_any_element()
        }
        None => missing(),
    };
    let el = div()
        .id(eid(path, ""))
        .role(Role::Image)
        .aria_label(SharedString::from(alt))
        .min_w_0()
        .flex()
        .child(picture);
    let el = style::apply_size(el, node);
    style::with_tooltip(el, node).into_any_element()
}
