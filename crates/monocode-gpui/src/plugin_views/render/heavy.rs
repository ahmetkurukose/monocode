//! Heavy host views (ui.md §7, §8.3–8.5): `LogView`, `CodeView`,
//! `DiffView` and `Terminal`.
//!
//! - `LogView` (and `Terminal` with `stream`) draws a stream's lines with
//!   GPUI's `list` in tail-follow mode: only the rows on screen are drawn,
//!   new lines are spliced in, the oldest spliced out as the ring drops them.
//!   `list` rather than `uniform_list` because it follows the tail by itself
//!   (scrolling up pauses it, scrolling back down resumes it) and because
//!   `wrap` needs rows of different heights.
//! - `CodeView` splits its text once per change, colours it off the UI
//!   thread with the app's highlighter (`crate::syntax`) and draws lines
//!   with `uniform_list`.
//! - `DiffView` is the app's own diff view (`diff_view.rs`) embedded, fed
//!   with `monocode_core::diff` models built off the UI thread.
//! - `Terminal` with `command` is the app's terminal emulator running the
//!   command in a PTY (`Terminal::for_run`), ended when the view closes; with
//!   `stream` it is a read-only display of a bytes stream; with
//!   `openInDock` the command opens in a dock terminal instead.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, Entity, FollowMode, FontStyle, FontWeight, HighlightStyle, Hsla,
    ListAlignment, ListState, MouseButton, MouseDownEvent, SharedString, StyledText, Subscription,
    Task, UnderlineStyle, UniformListScrollHandle, Window, div, list, prelude::*, px, rgb,
    uniform_list,
};
use monocode_core::diff::{self, Block, Line, LineKind};
use serde_json::{Value, json};
use socode_plugins::ui::data::LogLine;
use socode_plugins::ui::tree::{Node, find};

use super::style;
use crate::diff_view::{DiffEvent, DiffFile, DiffView};
use crate::plugin_views::PluginView;
use crate::plugin_views::streams::{self, Ended};
use crate::syntax::{HighlightRequest, HighlightSpan};
use crate::terminal::Terminal;
use crate::terminal::run::{Program, RunEvent};
use crate::theme::{accent_color, content};

const LINE: f32 = 18.;
const CODE_SIZE: f32 = 12.;
/// `CodeView`'s `text` limit (ui.md §7).
const MAX_CODE_BYTES: usize = 1024 * 1024;
/// Above this many lines, `wrap` gives way to a virtualized list.
const MAX_WRAPPED_CODE_LINES: usize = 3_000;
/// The longest search a `LogView` highlights.
const MAX_SEARCH: usize = 256;

pub(crate) fn render(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    _window: &mut Window,
    cx: &mut Context<PluginView>,
) -> Option<AnyElement> {
    match node.kind.as_str() {
        "LogView" => Some(log_view(view, node, path, cx)),
        "CodeView" => Some(code_view(view, node, path, cx)),
        "DiffView" => Some(diff_view(view, node, path, cx)),
        "Terminal" => Some(terminal(view, node, path, cx)),
        _ => None,
    }
}

fn callback_at(view: &PluginView, path: &str, prop: &str) -> Option<String> {
    let root = view.root.as_ref()?;
    find(root, path)?.callback(prop).map(str::to_owned)
}

fn fire_at(
    view: &mut PluginView,
    path: &str,
    prop: &str,
    args: Value,
    cx: &mut Context<PluginView>,
) {
    if let Some(cb) = callback_at(view, path, prop) {
        view.fire(&cb, args, None, cx);
    }
}

fn state_mut<'a, T: 'static>(view: &'a mut PluginView, path: &str) -> Option<&'a mut T> {
    view.state.get_mut(path)?.downcast_mut::<T>()
}

fn note_line(text: impl Into<SharedString>, color: Hsla) -> AnyElement {
    div()
        .flex_shrink_0()
        .px(px(10.))
        .py(px(5.))
        .text_size(px(12.))
        .text_color(color)
        .child(text.into())
        .into_any_element()
}

/// The band under a stream's view: why it ended, if it failed.
fn ended_band(ended: Option<&Ended>) -> Option<AnyElement> {
    match ended? {
        Ended::Error(message) => Some(note_line(message.clone(), style::danger())),
        Ended::Cancelled => Some(note_line("The stream was stopped.", content(0.45))),
        Ended::Done => None,
    }
}

fn hash_of(parts: &[&str]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for part in parts {
        part.hash(&mut hasher);
    }
    hasher.finish()
}

// ---------------------------------------------------------------------------
// Lines: LogView, and Terminal with a stream

#[derive(Clone, Copy, PartialEq, Eq)]
enum Highlight {
    Auto,
    Ansi,
    None,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Feed {
    Log,
    Term,
}

/// A stream's lines in a `list`.
struct Lines {
    stream: String,
    list: ListState,
    /// The ring's length and lines ever pushed, as last spliced in.
    len: usize,
    pushed: u64,
    /// The `follow` prop last taken, and whether the list follows now.
    follow_prop: Option<bool>,
    following: bool,
}

struct LineOptions {
    highlight: Highlight,
    /// Lowercased.
    search: String,
    wrap: bool,
}

/// Brings `list` up to the ring: lines leave from the front and arrive at
/// the back.
fn splice(lines: &mut Lines, len: usize, pushed: u64) {
    if pushed < lines.pushed {
        lines.list.reset(len);
    } else if pushed > lines.pushed {
        let added = (pushed - lines.pushed) as usize;
        let dropped = (lines.len + added).saturating_sub(len);
        if dropped >= lines.len || added >= len {
            lines.list.reset(len);
        } else {
            if dropped > 0 {
                lines.list.splice(0..dropped, 0);
            }
            let kept = lines.len - dropped;
            lines.list.splice(kept..kept, len - kept);
        }
    } else if len != lines.len {
        lines.list.reset(len);
    }
    lines.len = len;
    lines.pushed = pushed;
}

fn feed_counts(feed: Feed, key: &str, stream: &str, cx: &App) -> (usize, u64) {
    match feed {
        Feed::Log => streams::with_log(key, stream, cx, |ring| (ring.len(), ring.pushed())),
        Feed::Term => streams::with_bytes(key, stream, cx, |bytes| {
            (bytes.text.len(), bytes.text.pushed())
        }),
    }
    .unwrap_or((0, 0))
}

/// The list of a stream's lines, following the tail while `follow` holds.
fn lines_list(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    feed: Feed,
    options: LineOptions,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let key = view.key.clone();
    let stream = node.str("stream").unwrap_or_default().to_owned();
    let follow = node
        .bool("follow")
        .or_else(|| node.bool("stickToBottom"))
        .unwrap_or(true);
    let (len, pushed) = feed_counts(feed, &key, &stream, cx);
    let uniform = !options.wrap;
    let weak = cx.weak_entity();
    let list_state = {
        let fresh = |stream: &str| {
            let list = ListState::new(0, ListAlignment::Top, px(400.));
            let list = if uniform {
                list.with_uniform_item_height(px(LINE))
            } else {
                list
            };
            let weak = weak.clone();
            let path = path.to_owned();
            list.set_scroll_handler(move |event, _, cx| {
                let following = event.is_following_tail;
                let _ = weak.update(cx, |view, cx| follow_changed(view, &path, following, cx));
            });
            Lines {
                stream: stream.to_owned(),
                list,
                len: 0,
                pushed: 0,
                follow_prop: None,
                following: false,
            }
        };
        let state = view.node_state(path, || fresh(&stream));
        if state.stream != stream {
            *state = fresh(&stream);
        }
        splice(state, len, pushed);
        if state.follow_prop != Some(follow) {
            state.follow_prop = Some(follow);
            state.following = follow;
            state.list.set_follow_mode(if follow {
                FollowMode::Tail
            } else {
                FollowMode::Normal
            });
        }
        state.list.clone()
    };
    if len == 0 {
        let text = match streams::status(&key, &stream, cx) {
            None if !stream.is_empty() => "Waiting for the stream…",
            _ => "No lines yet",
        };
        return note_line(text, content(0.45));
    }
    let options = Rc::new(options);
    list(list_state, move |ix, _, cx| match feed {
        Feed::Log => {
            let line = streams::with_log(&key, &stream, cx, |ring| ring.get(ix).cloned()).flatten();
            match line {
                Some(line) => log_row(&line, &options),
                None => div().h(px(LINE)).into_any_element(),
            }
        }
        Feed::Term => {
            let line = streams::with_bytes(&key, &stream, cx, |bytes| {
                bytes.text.get(ix).map(str::to_owned)
            })
            .flatten();
            match line {
                Some(line) => text_row(&line, &options),
                None => div().h(px(LINE)).into_any_element(),
            }
        }
    })
    .flex_1()
    .min_h_0()
    .into_any_element()
}

/// The list stopped or went back to following the tail: the plugin hears
/// `onFollowChange { follow }`.
fn follow_changed(
    view: &mut PluginView,
    path: &str,
    following: bool,
    cx: &mut Context<PluginView>,
) {
    let Some(state) = state_mut::<Lines>(view, path) else {
        return;
    };
    if state.following == following {
        return;
    }
    state.following = following;
    fire_at(
        view,
        path,
        "onFollowChange",
        json!({ "follow": following }),
        cx,
    );
}

fn row_box(wrap: bool) -> gpui::Div {
    let row = div()
        .w_full()
        .px(px(8.))
        .flex()
        .gap(px(8.))
        .font_family(crate::fonts::mono())
        .text_size(px(CODE_SIZE))
        .line_height(px(LINE));
    if wrap {
        row.min_h(px(LINE))
    } else {
        row.h(px(LINE)).overflow_hidden().whitespace_nowrap()
    }
}

fn log_row(line: &LogLine, options: &LineOptions) -> AnyElement {
    let mut row = row_box(options.wrap);
    if let Some(ts) = line.ts.as_deref().filter(|t| !t.is_empty()) {
        row = row.child(
            div()
                .flex_shrink_0()
                .text_color(content(0.4))
                .child(ts.to_owned()),
        );
    }
    if let Some(level) = line.level.as_deref().filter(|l| !l.is_empty()) {
        row = row.child(
            div()
                .flex_shrink_0()
                .text_color(level_color(level).unwrap_or_else(|| content(0.55)))
                .child(level.to_uppercase()),
        );
    }
    row.child(
        div()
            .flex_1()
            .min_w_0()
            .text_color(content(0.85))
            .child(styled(&line.text, options)),
    )
    .into_any_element()
}

fn text_row(line: &str, options: &LineOptions) -> AnyElement {
    row_box(options.wrap)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(content(0.85))
                .child(styled(line, options)),
        )
        .into_any_element()
}

/// A line with its colours and search matches.
fn styled(text: &str, options: &LineOptions) -> StyledText {
    let (text, runs) = match options.highlight {
        Highlight::Ansi => ansi(text),
        Highlight::Auto => {
            let runs = auto_runs(text);
            (text.to_owned(), runs)
        }
        Highlight::None => (text.to_owned(), Vec::new()),
    };
    let runs = if options.search.is_empty() {
        runs
    } else {
        with_matches(&text, runs, &options.search)
    };
    StyledText::new(text).with_highlights(runs)
}

fn color_run(color: Hsla) -> HighlightStyle {
    HighlightStyle {
        color: Some(color),
        ..Default::default()
    }
}

fn level_color(level: &str) -> Option<Hsla> {
    match level.to_ascii_lowercase().as_str() {
        "error" | "err" | "fatal" | "panic" | "critical" | "crit" => Some(style::danger()),
        "warn" | "warning" => Some(style::warning()),
        "info" | "notice" => Some(accent_color()),
        "debug" | "trace" | "verbose" => Some(content(0.45)),
        _ => None,
    }
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// `highlight: "auto"`: timestamps, levels, numbers, URLs and quoted
/// strings, as sorted runs that do not overlap.
fn auto_runs(text: &str) -> Vec<(Range<usize>, HighlightStyle)> {
    let bytes = text.as_bytes();
    let mut runs = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        let after_word = i > 0 && is_word(bytes[i - 1]);
        // URLs.
        if (byte == b'h') && !after_word {
            let rest = &text[i..];
            if rest.starts_with("https://") || rest.starts_with("http://") {
                let end = rest
                    .find(|c: char| {
                        c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']')
                    })
                    .map_or(bytes.len(), |n| i + n);
                runs.push((
                    i..end,
                    HighlightStyle {
                        color: Some(accent_color()),
                        underline: Some(UnderlineStyle {
                            thickness: px(1.),
                            color: None,
                            wavy: false,
                        }),
                        ..Default::default()
                    },
                ));
                i = end;
                continue;
            }
        }
        // Quoted strings.
        if (byte == b'"' || (byte == b'\'' && !after_word))
            && let Some(close) = text[i + 1..].find(byte as char)
        {
            let end = i + 1 + close + 1;
            runs.push((
                i..end,
                color_run(crate::theme::syntax_color("var(--syntax-string)")),
            ));
            i = end;
            continue;
        }
        if byte.is_ascii_digit() && !after_word {
            // Timestamps.
            if let Some(end) = timestamp_end(bytes, i) {
                runs.push((
                    i..end,
                    color_run(crate::theme::syntax_color("var(--syntax-comment)")),
                ));
                i = end;
                continue;
            }
            // Numbers.
            let mut end = i;
            while end < bytes.len() && (bytes[end].is_ascii_digit() || bytes[end] == b'.') {
                end += 1;
            }
            while end > i && bytes[end - 1] == b'.' {
                end -= 1;
            }
            if end == bytes.len() || !bytes[end].is_ascii_alphabetic() {
                runs.push((
                    i..end,
                    color_run(crate::theme::syntax_color("var(--syntax-number)")),
                ));
            }
            i = end.max(i + 1);
            continue;
        }
        // Levels.
        if byte.is_ascii_alphabetic() && !after_word {
            let mut end = i;
            while end < bytes.len() && is_word(bytes[end]) {
                end += 1;
            }
            if let Some(color) = level_color(&text[i..end]) {
                runs.push((
                    i..end,
                    HighlightStyle {
                        color: Some(color),
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                ));
            }
            i = end;
            continue;
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    runs
}

/// The end of a timestamp starting at `i`: `2026-11-28`, with an optional
/// `T`/space time, fraction and zone, or a bare `10:00:00(.123)`.
fn timestamp_end(bytes: &[u8], i: usize) -> Option<usize> {
    let digits = |at: usize, n: usize| {
        at + n <= bytes.len() && bytes[at..at + n].iter().all(u8::is_ascii_digit)
    };
    let at = |at: usize, byte: u8| bytes.get(at) == Some(&byte);
    let time = |start: usize| -> Option<usize> {
        if !(digits(start, 2) && at(start + 2, b':') && digits(start + 3, 2)) {
            return None;
        }
        let mut end = start + 5;
        if at(end, b':') && digits(end + 1, 2) {
            end += 3;
            if at(end, b'.') || at(end, b',') {
                let mut frac = end + 1;
                while frac < bytes.len() && bytes[frac].is_ascii_digit() {
                    frac += 1;
                }
                if frac > end + 1 {
                    end = frac;
                }
            }
        }
        Some(end)
    };
    if digits(i, 4) && at(i + 4, b'-') && digits(i + 5, 2) && at(i + 7, b'-') && digits(i + 8, 2) {
        let mut end = i + 10;
        if (at(end, b'T') || at(end, b' '))
            && let Some(time_end) = time(end + 1)
        {
            end = time_end;
            if at(end, b'Z') {
                end += 1;
            } else if (at(end, b'+') || at(end, b'-')) && digits(end + 1, 2) {
                end += 3;
                if at(end, b':') && digits(end + 1, 2) {
                    end += 3;
                } else if digits(end, 2) {
                    end += 2;
                }
            }
        }
        return Some(end);
    }
    time(i).filter(|end| *end >= i + 8)
}

/// Adds a background to case-insensitive matches of `search` (lowercased)
/// over the colour runs, splitting them where they meet.
fn with_matches(
    text: &str,
    runs: Vec<(Range<usize>, HighlightStyle)>,
    search: &str,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let lowered = text.to_ascii_lowercase();
    let matches: Vec<Range<usize>> = lowered
        .match_indices(search)
        .map(|(at, found)| at..at + found.len())
        .take(256)
        .collect();
    if matches.is_empty() {
        return runs;
    }
    let mut cuts: Vec<usize> = vec![0, text.len()];
    for range in runs.iter().map(|(r, _)| r).chain(matches.iter()) {
        cuts.push(range.start);
        cuts.push(range.end);
    }
    cuts.sort_unstable();
    cuts.dedup();
    let found = accent_color().opacity(0.35);
    let mut out = Vec::new();
    for pair in cuts.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end {
            continue;
        }
        let base = runs
            .iter()
            .find(|(r, _)| r.start <= start && end <= r.end)
            .map(|(_, s)| *s);
        let hit = matches.iter().any(|m| m.start <= start && end <= m.end);
        let style = match (base, hit) {
            (base, true) => HighlightStyle {
                background_color: Some(found),
                ..base.unwrap_or_default()
            },
            (Some(base), false) => base,
            (None, false) => continue,
        };
        out.push((start..end, style));
    }
    out
}

// ---------------------------------------------------------------------------
// ANSI colours (SGR)

#[derive(Clone, Copy, Default, PartialEq)]
struct Sgr {
    fg: Option<Hsla>,
    bg: Option<Hsla>,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
}

impl Sgr {
    fn style(&self) -> Option<HighlightStyle> {
        if *self == Sgr::default() {
            return None;
        }
        Some(HighlightStyle {
            color: self.fg,
            background_color: self.bg,
            font_weight: self.bold.then_some(FontWeight::BOLD),
            font_style: self.italic.then_some(FontStyle::Italic),
            underline: self.underline.then_some(UnderlineStyle {
                thickness: px(1.),
                color: None,
                wavy: false,
            }),
            fade_out: self.dim.then_some(0.4),
            ..Default::default()
        })
    }

    fn apply(&mut self, params: &str) {
        let codes: Vec<u16> = params
            .split([';', ':'])
            .map(|p| p.parse().unwrap_or(0))
            .collect();
        let mut i = 0;
        while i < codes.len() {
            match codes[i] {
                0 => *self = Sgr::default(),
                1 => self.bold = true,
                2 => self.dim = true,
                3 => self.italic = true,
                4 => self.underline = true,
                22 => {
                    self.bold = false;
                    self.dim = false;
                }
                23 => self.italic = false,
                24 => self.underline = false,
                code @ 30..=37 => self.fg = Some(palette((code - 30) as usize)),
                code @ 90..=97 => self.fg = Some(palette((code - 90 + 8) as usize)),
                code @ 40..=47 => self.bg = Some(palette((code - 40) as usize)),
                code @ 100..=107 => self.bg = Some(palette((code - 100 + 8) as usize)),
                39 => self.fg = None,
                49 => self.bg = None,
                code @ (38 | 48) => {
                    let (color, used) = extended(&codes[i + 1..]);
                    if code == 38 {
                        self.fg = color.or(self.fg);
                    } else {
                        self.bg = color.or(self.bg);
                    }
                    i += used;
                }
                _ => {}
            }
            i += 1;
        }
    }
}

/// `5;n` or `2;r;g;b` after 38/48: the colour and how many codes it took.
fn extended(codes: &[u16]) -> (Option<Hsla>, usize) {
    match codes {
        [5, n, ..] => (Some(color_256(*n as usize)), 2),
        [2, r, g, b, ..] => {
            let value = ((*r as u32 & 0xff) << 16) | ((*g as u32 & 0xff) << 8) | (*b as u32 & 0xff);
            (Some(rgb(value).into()), 4)
        }
        _ => (None, codes.len().min(1)),
    }
}

/// The 16 base colours: the theme's terminal colours when it has them.
fn palette(index: usize) -> Hsla {
    const DEFAULT: [u32; 16] = [
        0x1e1e1e, 0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xcccccc, 0x666666,
        0xf14c4c, 0x23d18b, 0xf5f543, 0x3b8eea, 0xd670d6, 0x29b8db, 0xe5e5e5,
    ];
    let colors = crate::theme::terminal_ansi().unwrap_or(DEFAULT);
    rgb(colors[index.min(15)]).into()
}

fn color_256(index: usize) -> Hsla {
    match index {
        0..16 => palette(index),
        16..232 => {
            let i = index - 16;
            let level = |n: usize| if n == 0 { 0 } else { 55 + n as u32 * 40 };
            let value = (level(i / 36) << 16) | (level((i / 6) % 6) << 8) | level(i % 6);
            rgb(value).into()
        }
        _ => {
            let gray = 8 + (index.min(255) - 232) as u32 * 10;
            rgb((gray << 16) | (gray << 8) | gray).into()
        }
    }
}

/// A line with SGR sequences as plain text and colour runs; other escape
/// sequences are dropped.
fn ansi(text: &str) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let mut out = String::with_capacity(text.len());
    let mut runs = Vec::new();
    let mut sgr = Sgr::default();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        if ch != '\u{1b}' {
            out.push(ch);
            continue;
        }
        if chars.peek().map(|(_, c)| *c) != Some('[') {
            chars.next();
            continue;
        }
        chars.next();
        let params_start = at + 2;
        let mut end = None;
        for (i, c) in chars.by_ref() {
            if ('\u{40}'..='\u{7e}').contains(&c) {
                end = Some((i, c));
                break;
            }
        }
        let Some((final_at, 'm')) = end else {
            continue;
        };
        if let Some(style) = sgr.style()
            && out.len() > start
        {
            runs.push((start..out.len(), style));
        }
        sgr.apply(&text[params_start..final_at]);
        start = out.len();
    }
    if let Some(style) = sgr.style()
        && out.len() > start
    {
        runs.push((start..out.len(), style));
    }
    (out, runs)
}

// ---------------------------------------------------------------------------
// LogView

fn highlight_of(node: &Node, default: Highlight) -> Highlight {
    match node.str("highlight") {
        Some("auto") => Highlight::Auto,
        Some("ansi") => Highlight::Ansi,
        Some("none") => Highlight::None,
        _ => default,
    }
}

fn log_view(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let key = view.key.clone();
    let stream = node.str("stream").unwrap_or_default().to_owned();
    let mut search = node.str("search").unwrap_or_default().to_ascii_lowercase();
    if search.len() > MAX_SEARCH {
        search.clear();
    }
    let options = LineOptions {
        highlight: highlight_of(node, Highlight::Auto),
        search,
        wrap: node.bool("wrap") == Some(true),
    };
    let body = lines_list(view, node, path, Feed::Log, options, cx);
    let ended = streams::status(&key, &stream, cx).and_then(|s| s.ended);
    let frame = div()
        .id(style::eid(path, ""))
        .w_full()
        .h_full()
        .min_h(px(120.))
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(body)
        .children(ended_band(ended.as_ref()));
    style::apply_size(frame, node).into_any_element()
}

// ---------------------------------------------------------------------------
// CodeView

/// What the text was last read from: the revision on screen, and the
/// stream's generation when it comes from a stream.
#[derive(Clone, Copy, PartialEq)]
struct CodeSeen {
    rev: u64,
    stream: Option<u64>,
}

struct CodeState {
    seen: Option<CodeSeen>,
    hash: u64,
    lines: Rc<Vec<String>>,
    spans: Option<Rc<Vec<Vec<HighlightSpan>>>>,
    job: Option<Task<()>>,
    scroll: UniformListScrollHandle,
}

/// What `crate::syntax` takes as the language: an id (`rust`) as it is, a
/// file name by its extension.
fn language_tag(language: &str) -> String {
    let language = language.trim();
    match language.rsplit_once('.') {
        Some((_, ext)) => ext.to_ascii_lowercase(),
        None => language.to_ascii_lowercase(),
    }
}

fn expand_tabs(line: &str) -> String {
    if line.contains('\t') {
        line.replace('\t', "    ")
    } else {
        line.to_owned()
    }
}

fn highlight_lines(node: &Node) -> HashSet<usize> {
    let mut lines = HashSet::new();
    if let Some(items) = node.props.get("highlightLines").and_then(Value::as_array) {
        for item in items.iter().take(10_000) {
            if let Some(n) = item.as_u64() {
                lines.insert(n as usize);
            } else if let Some([from, to]) = item.as_array().map(Vec::as_slice)
                && let (Some(from), Some(to)) = (from.as_u64(), to.as_u64())
            {
                for n in from..=to.min(from + 10_000) {
                    lines.insert(n as usize);
                }
            }
        }
    }
    lines
}

fn code_view(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let key = view.key.clone();
    let stream = node.str("stream").map(str::to_owned);
    let status = stream
        .as_deref()
        .and_then(|id| streams::status(&key, id, cx));
    let seen = CodeSeen {
        rev: view.model.rev,
        stream: status.as_ref().map(|s| s.generation),
    };
    let language = node.str("language").map(language_tag);
    // Colour a stream's text once it is whole.
    let complete = stream.is_none() || status.as_ref().is_some_and(|s| s.ended.is_some());
    let (lines, spans, scroll) = {
        let state = view.node_state(path, || CodeState {
            seen: None,
            hash: 0,
            lines: Rc::default(),
            spans: None,
            job: None,
            scroll: UniformListScrollHandle::new(),
        });
        if state.seen != Some(seen) {
            state.seen = Some(seen);
            let mut text = match &stream {
                Some(id) => streams::with_bytes(&key, id, cx, |b| b.utf8()).unwrap_or_default(),
                None => node.str("text").unwrap_or_default().to_owned(),
            };
            if text.len() > MAX_CODE_BYTES {
                let mut end = MAX_CODE_BYTES;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
            }
            let hash = hash_of(&[
                &text,
                language.as_deref().unwrap_or_default(),
                if complete { "1" } else { "0" },
            ]);
            if hash != state.hash {
                state.hash = hash;
                let lines: Vec<String> = text.split('\n').map(expand_tabs).collect();
                state.lines = Rc::new(lines);
                state.spans = None;
                state.job = None;
                if complete && let Some(language) = language.clone() {
                    let source = state.lines.join("\n");
                    let path = path.to_owned();
                    state.job = Some(cx.spawn(async move |this, cx| {
                        let job = cx.background_executor().spawn(async move {
                            crate::syntax::highlight(HighlightRequest {
                                source: &source,
                                path: None,
                                fence_tag: Some(language.as_str()),
                            })
                            .ok()
                            .map(|doc| doc.lines)
                        });
                        let Some(spans) = job.await else {
                            return;
                        };
                        let _ = this.update(cx, |view, cx| {
                            if let Some(state) = state_mut::<CodeState>(view, &path)
                                && state.hash == hash
                            {
                                state.spans = Some(Rc::new(spans));
                                cx.notify();
                            }
                        });
                    }));
                }
            }
        }
        (
            state.lines.clone(),
            state.spans.clone(),
            state.scroll.clone(),
        )
    };

    let numbers = node.bool("lineNumbers") != Some(false);
    let wrap = node.bool("wrap") == Some(true) && lines.len() <= MAX_WRAPPED_CODE_LINES;
    let marked = Rc::new(highlight_lines(node));
    let clickable = node.callback("onLineClick").is_some();
    let gutter = numbers.then(|| (lines.len().to_string().len().max(2) as f32) * 7.5 + 12.);
    let rows = Rc::new(CodeRows {
        path: path.to_owned(),
        lines: lines.clone(),
        spans,
        marked,
        gutter,
        wrap,
        clickable,
    });
    let body = if wrap {
        let mut column = div()
            .id(style::eid(path, "lines"))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        for i in 0..lines.len() {
            column = column.child(code_row(&rows, i, cx));
        }
        column.into_any_element()
    } else {
        let entity = cx.entity();
        let list_rows = rows.clone();
        uniform_list(
            style::eid(path, "lines"),
            lines.len(),
            move |range, _, cx| {
                entity.update(cx, |_, cx| {
                    range
                        .map(|i| code_row(&list_rows, i, cx))
                        .collect::<Vec<_>>()
                })
            },
        )
        .track_scroll(&scroll)
        .flex_1()
        .min_h_0()
        .into_any_element()
    };
    let ended = status.as_ref().and_then(|s| s.ended.clone());
    let frame = div()
        .id(style::eid(path, ""))
        .w_full()
        .h_full()
        .min_h(px(80.))
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(6.))
        .bg(content(0.03))
        .py(px(4.))
        .child(body)
        .children(ended_band(ended.as_ref()));
    style::apply_size(frame, node).into_any_element()
}

struct CodeRows {
    path: String,
    lines: Rc<Vec<String>>,
    spans: Option<Rc<Vec<Vec<HighlightSpan>>>>,
    /// 1-based line numbers to mark.
    marked: Rc<HashSet<usize>>,
    gutter: Option<f32>,
    wrap: bool,
    clickable: bool,
}

fn code_row(rows: &CodeRows, i: usize, cx: &mut Context<PluginView>) -> AnyElement {
    let Some(text) = rows.lines.get(i) else {
        return div().h(px(LINE)).into_any_element();
    };
    let number = i + 1;
    let marked = rows.marked.contains(&number);
    let runs: Vec<(Range<usize>, HighlightStyle)> = rows
        .spans
        .as_ref()
        .and_then(|spans| spans.get(i))
        .map(|spans| {
            spans
                .iter()
                .filter(|s| {
                    s.range.start < s.range.end
                        && s.range.end <= text.len()
                        && text.is_char_boundary(s.range.start)
                        && text.is_char_boundary(s.range.end)
                })
                .map(|s| (s.range.clone(), color_run(rgb(s.color).into())))
                .collect()
        })
        .unwrap_or_default();
    let mut row = row_box(rows.wrap)
        .px(px(0.))
        .gap(px(0.))
        .when(marked, |d| d.bg(accent_color().opacity(0.14)));
    if let Some(width) = rows.gutter {
        row = row.child(
            div()
                .w(px(width))
                .flex_shrink_0()
                .pr(px(10.))
                .flex()
                .justify_end()
                .text_color(content(if marked { 0.7 } else { 0.3 }))
                .child(number.to_string()),
        );
    }
    let row = row
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pl(px(if rows.gutter.is_some() { 0. } else { 10. }))
                .text_color(content(0.88))
                .child(StyledText::new(text.clone()).with_highlights(runs)),
        )
        .id(style::eid(&rows.path, &format!("l{i}")));
    if !rows.clickable {
        return row.into_any_element();
    }
    let path = rows.path.clone();
    row.cursor_pointer()
        .hover(|s| s.bg(content(0.04)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                fire_at(view, &path, "onLineClick", json!({ "line": number }), cx);
            }),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// DiffView

struct DiffState {
    diff: Entity<DiffView>,
    seen: Option<CodeSeen>,
    hash: u64,
    job: Option<Task<()>>,
    split: Option<bool>,
    file: Option<String>,
    _events: Subscription,
}

/// One file to show: `old`/`new` text or a unified `patch`.
struct FileInput {
    path: String,
    old: Option<String>,
    new: Option<String>,
    patch: Option<String>,
}

fn diff_id(path: &str) -> SharedString {
    SharedString::from(format!("plugin-diff-{path}"))
}

fn diff_view(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let key = view.key.clone();
    let stream = node.str("stream").map(str::to_owned);
    let status = stream
        .as_deref()
        .and_then(|id| streams::status(&key, id, cx));
    let seen = CodeSeen {
        rev: view.model.rev,
        stream: status.as_ref().map(|s| s.generation),
    };
    let split = node.str("layout") != Some("unified");
    let file = node.str("file").map(str::to_owned);
    let waiting = stream.is_some() && status.as_ref().is_none_or(|s| s.ended.is_none());
    let diff = {
        let state = view.node_state(path, || {
            let diff = cx.new(DiffView::new);
            let comment_path = path.to_owned();
            let events = cx.subscribe(&diff, move |view, _, event: &DiffEvent, cx| {
                if let DiffEvent::Comment(text) = event {
                    fire_at(
                        view,
                        &comment_path,
                        "onLineComment",
                        json!({ "text": text }),
                        cx,
                    );
                }
            });
            DiffState {
                diff,
                seen: None,
                hash: 0,
                job: None,
                split: None,
                file: None,
                _events: events,
            }
        });
        if state.seen != Some(seen) && !waiting {
            state.seen = Some(seen);
            let inputs = match &stream {
                Some(id) => {
                    let text = streams::with_bytes(&key, id, cx, |b| b.utf8()).unwrap_or_default();
                    vec![FileInput {
                        path: String::new(),
                        old: None,
                        new: None,
                        patch: Some(text),
                    }]
                }
                None => diff_inputs(node),
            };
            let hash = {
                let mut parts: Vec<&str> = Vec::new();
                for input in &inputs {
                    parts.push(&input.path);
                    parts.push(input.old.as_deref().unwrap_or("\u{0}"));
                    parts.push(input.new.as_deref().unwrap_or("\u{0}"));
                    parts.push(input.patch.as_deref().unwrap_or("\u{0}"));
                }
                hash_of(&parts)
            };
            if hash != state.hash {
                state.hash = hash;
                let diff = state.diff.downgrade();
                state.job = Some(cx.spawn(async move |_, cx| {
                    let files = cx
                        .background_executor()
                        .spawn(async move { build_files(inputs) })
                        .await;
                    let _ = diff.update(cx, |diff, cx| diff.set_files(files, cx));
                }));
            }
        }
        if state.split != Some(split) {
            state.split = Some(split);
            state.diff.update(cx, |diff, cx| {
                diff.allow_split = true;
                diff.set_split(split, cx);
            });
        }
        if state.file != file {
            state.file = file.clone();
            let id = file.as_deref().map(diff_id);
            state.diff.update(cx, |diff, cx| diff.focus_file(id, cx));
        }
        state.diff.clone()
    };
    let mut frame = div()
        .id(style::eid(path, ""))
        .w_full()
        .h_full()
        .min_h(px(200.))
        .flex()
        .flex_col()
        .overflow_hidden();
    frame = if waiting {
        frame.child(note_line("Loading the diff…", content(0.45)))
    } else {
        frame.child(div().flex_1().min_h_0().child(diff))
    };
    let ended = status.as_ref().and_then(|s| s.ended.clone());
    let frame = frame.children(ended_band(ended.as_ref()));
    style::apply_size(frame, node).into_any_element()
}

/// The `files` prop, or a whole multi-file `patch`.
fn diff_inputs(node: &Node) -> Vec<FileInput> {
    let text = |v: &Value, prop: &str| v.get(prop).and_then(Value::as_str).map(str::to_owned);
    if let Some(files) = node.props.get("files").and_then(Value::as_array) {
        return files
            .iter()
            .take(1_000)
            .map(|f| FileInput {
                path: text(f, "path").unwrap_or_default(),
                old: text(f, "old"),
                new: text(f, "new"),
                patch: text(f, "patch"),
            })
            .collect();
    }
    match node.str("patch") {
        Some(patch) => vec![FileInput {
            path: String::new(),
            old: None,
            new: None,
            patch: Some(patch.to_owned()),
        }],
        None => Vec::new(),
    }
}

/// Builds the diff models (off the UI thread).
fn build_files(inputs: Vec<FileInput>) -> Vec<DiffFile> {
    let mut files = Vec::new();
    for input in inputs {
        if let Some(patch) = &input.patch {
            for (path, blocks) in patch_files(patch, &input.path) {
                let (additions, deletions) = counts(&blocks);
                files.push(model(&path, blocks, additions, deletions));
            }
        } else {
            let old = input.old.as_deref().unwrap_or_default();
            let new = input.new.as_deref().unwrap_or_default();
            let unified = diff::build_unified_file(old, new, diff::CONTEXT_DEFAULT);
            files.push(model(
                &input.path,
                unified.blocks,
                unified.additions,
                unified.deletions,
            ));
        }
    }
    files
}

fn model(path: &str, blocks: Vec<Block>, additions: u32, deletions: u32) -> DiffFile {
    DiffFile {
        id: diff_id(path),
        path: path.to_owned(),
        label: path.to_owned(),
        binary: false,
        too_large: false,
        empty_message: None,
        additions,
        deletions,
        blocks: Arc::new(blocks),
        can_stage: false,
        can_discard: false,
        can_stage_hunk: false,
    }
}

fn counts(blocks: &[Block]) -> (u32, u32) {
    let mut additions = 0;
    let mut deletions = 0;
    for line in blocks.iter().flat_map(Block::lines) {
        match line.kind {
            LineKind::Add => additions += 1,
            LineKind::Del => deletions += 1,
            _ => {}
        }
    }
    (additions, deletions)
}

/// A unified patch as files: split on `diff --git` headers (one file when
/// there are none, named `fallback` unless the patch names it).
fn patch_files(patch: &str, fallback: &str) -> Vec<(String, Vec<Block>)> {
    let sections: Vec<&str> = if patch.contains("diff --git ") {
        patch.split("diff --git ").skip(1).collect()
    } else {
        vec![patch]
    };
    sections
        .into_iter()
        .map(|section| {
            let path = patch_path(section)
                .filter(|_| fallback.is_empty())
                .unwrap_or_else(|| fallback.to_owned());
            (path, patch_blocks(section))
        })
        .collect()
}

fn patch_path(section: &str) -> Option<String> {
    let strip = |path: &str| {
        let path = path.trim();
        let path = path.split('\t').next().unwrap_or(path);
        path.strip_prefix("b/")
            .or_else(|| path.strip_prefix("a/"))
            .unwrap_or(path)
            .to_owned()
    };
    let new = section
        .lines()
        .find_map(|line| line.strip_prefix("+++ "))
        .filter(|path| path.trim() != "/dev/null")
        .map(strip);
    new.or_else(|| {
        section
            .lines()
            .find_map(|line| line.strip_prefix("--- "))
            .filter(|path| path.trim() != "/dev/null")
            .map(strip)
    })
    .or_else(|| {
        // `a/x b/x` on the header line.
        let header = section.lines().next()?;
        header.split_whitespace().nth(1).map(strip)
    })
}

fn hunk_start(value: &str) -> u32 {
    value
        .trim_start_matches(['+', '-'])
        .split(',')
        .next()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1)
}

fn patch_blocks(section: &str) -> Vec<Block> {
    let (mut old, mut new) = (0, 0);
    let mut lines = Vec::new();
    let mut in_hunk = false;
    for raw in section.lines() {
        if raw.starts_with("@@ ") {
            let mut parts = raw.split_whitespace().skip(1);
            old = hunk_start(parts.next().unwrap_or("-1"));
            new = hunk_start(parts.next().unwrap_or("+1"));
            in_hunk = true;
            lines.push(Line {
                kind: LineKind::Hunk,
                text: raw.into(),
                old_number: None,
                new_number: None,
                chunk: None,
            });
            continue;
        }
        if !in_hunk {
            continue;
        }
        let (kind, old_number, new_number) = match raw.as_bytes().first() {
            Some(b'+') => {
                let n = new;
                new += 1;
                (LineKind::Add, None, Some(n))
            }
            Some(b'-') => {
                let n = old;
                old += 1;
                (LineKind::Del, Some(n), None)
            }
            Some(b' ') | None => {
                let (o, n) = (old, new);
                old += 1;
                new += 1;
                (LineKind::Context, Some(o), Some(n))
            }
            _ => continue,
        };
        lines.push(Line {
            kind,
            text: raw.get(1..).unwrap_or_default().into(),
            old_number,
            new_number,
            chunk: None,
        });
    }
    if lines.is_empty() {
        Vec::new()
    } else {
        vec![Block::Hunk { lines, chunk: None }]
    }
}

// ---------------------------------------------------------------------------
// Terminal

/// A command running in the view.
struct TermState {
    /// The command, folder and environment it was started with.
    spec: String,
    terminal: Entity<Terminal>,
    _exit: Option<Subscription>,
}

/// A command sent to a dock terminal.
struct DockState {
    spec: String,
    outcome: Option<Result<String, String>>,
}

fn may_open_terminals(key: &str, cx: &App) -> bool {
    use monocode_core::plugins::socode_plugins::capabilities::Kind;
    cx.try_global::<crate::plugins::Plugins>()
        .and_then(|plugins| plugins.list.iter().find(|p| p.key() == key))
        .filter(|plugin| plugin.active())
        .and_then(|plugin| plugin.manifest())
        .is_some_and(|manifest| {
            manifest
                .capabilities
                .iter()
                .any(|c| c.kind == Kind::TerminalOpen)
        })
}

/// `command` as a program and its arguments: a list of strings, or a
/// string run by `/bin/sh -c`.
fn command_of(node: &Node) -> Option<Vec<String>> {
    match node.props.get("command")? {
        Value::Array(items) => {
            let words: Vec<String> = items
                .iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect();
            (!words.is_empty() && words.len() == items.len()).then_some(words)
        }
        Value::String(line) if !line.trim().is_empty() => {
            Some(vec!["/bin/sh".to_owned(), "-c".to_owned(), line.clone()])
        }
        _ => None,
    }
}

/// `env`: valid variable names with string values.
fn env_of(node: &Node) -> Vec<(String, String)> {
    let Some(env) = node.props.get("env").and_then(Value::as_object) else {
        return Vec::new();
    };
    env.iter()
        .filter_map(|(name, value)| {
            let value = value.as_str()?;
            let mut letters = name.chars();
            let valid = letters
                .next()
                .is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
                && letters.all(|c| c.is_ascii_alphanumeric() || c == '_')
                && !value.contains('\0');
            valid.then(|| (name.clone(), value.to_owned()))
        })
        .collect()
}

/// `cwd`: `~` and `~/…` from the home folder, a relative path from the
/// project in front, an absolute path as it is; the project in front (or
/// home) by default.
fn cwd_of(node: &Node, cx: &App) -> String {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_owned());
    let front = crate::code_shell::context::focused_checkout(cx).map(|c| c.folder);
    let base = front.clone().unwrap_or_else(|| home.clone());
    let folder = match node.str("cwd").map(str::trim).filter(|c| !c.is_empty()) {
        None => base,
        Some("~") => home.clone(),
        Some(path) if path.starts_with("~/") => format!("{home}/{}", &path[2..]),
        Some(path) if path.starts_with('/') => path.to_owned(),
        Some(path) => format!("{}/{path}", base.trim_end_matches('/')),
    };
    if std::path::Path::new(&folder).is_dir() {
        folder
    } else {
        front.unwrap_or(home)
    }
}

/// A command as one line a shell reads back as the same words.
fn shell_line(words: &[String]) -> String {
    words
        .iter()
        .map(|word| {
            let plain = !word.is_empty()
                && word
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "-_./=:,@%+".contains(c));
            if plain {
                word.clone()
            } else {
                format!("'{}'", word.replace('\'', "'\\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn terminal(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let frame = div()
        .id(style::eid(path, ""))
        .w_full()
        .h_full()
        .min_h(px(160.))
        .flex()
        .flex_col()
        .overflow_hidden()
        .rounded(px(6.))
        .bg(content(0.03));
    let body = if node.str("stream").is_some() && node.props.get("command").is_none() {
        let options = LineOptions {
            highlight: highlight_of(node, Highlight::Ansi),
            search: String::new(),
            wrap: false,
        };
        let key = view.key.clone();
        let stream = node.str("stream").unwrap_or_default().to_owned();
        let list = lines_list(view, node, path, Feed::Term, options, cx);
        let ended = streams::status(&key, &stream, cx).and_then(|s| s.ended);
        div()
            .size_full()
            .flex()
            .flex_col()
            .py(px(4.))
            .child(list)
            .children(ended_band(ended.as_ref()))
            .into_any_element()
    } else if !may_open_terminals(&view.key, cx) {
        note_line(
            "This plugin may not run terminals: it needs the terminal:open capability.",
            style::danger(),
        )
    } else if node.bool("openInDock") == Some(true) {
        dock_terminal(view, node, path, cx)
    } else {
        match command_of(node) {
            Some(command) => view_terminal(view, node, path, command, cx),
            None => note_line("The terminal has no command to run.", content(0.45)),
        }
    };
    style::apply_size(frame.child(body), node).into_any_element()
}

/// The command in a PTY inside the view, started once per command, folder
/// and environment; it ends when the view closes (or the command changes).
fn view_terminal(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    command: Vec<String>,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let cwd = cwd_of(node, cx);
    let env = env_of(node);
    let title = node
        .str("title")
        .map(str::to_owned)
        .unwrap_or_else(|| command[0].clone());
    let spec = json!({ "command": command, "cwd": cwd, "env": env }).to_string();
    let current = state_mut::<TermState>(view, path)
        .filter(|state| state.spec == spec)
        .map(|state| state.terminal.clone());
    let terminal = match current {
        Some(terminal) => terminal,
        None => {
            let program = Program {
                label: title,
                program: command[0].clone(),
                args: command[1..].to_vec(),
                env,
            };
            let terminal = cx.new(|cx| Terminal::for_run(cwd, program, None, cx));
            let run = terminal.read(cx).run_handle();
            let exit_path = path.to_owned();
            let exit = run.map(|run| {
                cx.subscribe(&run, move |view, _, event: &RunEvent, cx| {
                    if let RunEvent::Exited(exit) = event {
                        fire_at(view, &exit_path, "onExit", json!({ "code": exit.code }), cx);
                    }
                })
            });
            // Replacing the state drops the old terminal, which hangs its
            // process up.
            view.state.insert(
                path.to_owned(),
                Box::new(TermState {
                    spec,
                    terminal: terminal.clone(),
                    _exit: exit,
                }),
            );
            terminal
        }
    };
    div()
        .flex_1()
        .min_h_0()
        .size_full()
        .child(terminal)
        .into_any_element()
}

/// The command in a dock terminal: opened once per command, with a button
/// to open it again.
fn dock_terminal(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let command = command_of(node);
    let cwd = cwd_of(node, cx);
    let env = env_of(node);
    let title = node.str("title").map(str::to_owned);
    let spec = json!({ "command": command, "cwd": cwd, "env": env }).to_string();
    let fresh = state_mut::<DockState>(view, path).is_none_or(|state| state.spec != spec);
    if fresh {
        view.state.insert(
            path.to_owned(),
            Box::new(DockState {
                spec: spec.clone(),
                outcome: None,
            }),
        );
        open_in_dock(
            path,
            command.clone(),
            cwd.clone(),
            env.clone(),
            title.clone(),
            cx,
        );
    }
    let outcome = state_mut::<DockState>(view, path).and_then(|state| state.outcome.clone());
    let (text, color) = match &outcome {
        None => ("Opening a terminal in the dock…".to_owned(), content(0.45)),
        Some(Ok(title)) => (format!("Opened in the dock: {title}"), content(0.6)),
        Some(Err(error)) => (error.clone(), style::danger()),
    };
    let again_path = path.to_owned();
    div()
        .p(px(10.))
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .text_color(color)
                .child(text),
        )
        .child(
            div()
                .id(style::eid(path, "again"))
                .flex_shrink_0()
                .px(px(8.))
                .py(px(3.))
                .rounded(px(5.))
                .border_1()
                .border_color(content(0.15))
                .text_size(px(12.))
                .text_color(content(0.8))
                .cursor_pointer()
                .hover(|s| s.bg(content(0.06)))
                .child("Open again")
                .on_click(cx.listener(move |_, _, _, cx| {
                    open_in_dock(
                        &again_path,
                        command.clone(),
                        cwd.clone(),
                        env.clone(),
                        title.clone(),
                        cx,
                    );
                })),
        )
        .into_any_element()
}

/// Opens a dock terminal the way `terminal.open` does, once the current
/// update is over, and notes the outcome in the node's state.
fn open_in_dock(
    path: &str,
    command: Option<Vec<String>>,
    cwd: String,
    env: Vec<(String, String)>,
    title: Option<String>,
    cx: &mut Context<PluginView>,
) {
    let weak = cx.weak_entity();
    let path = path.to_owned();
    cx.defer(move |cx| {
        let line = command.as_deref().map(shell_line);
        let label = title
            .clone()
            .or_else(|| command.as_ref().map(|c| c[0].clone()))
            .unwrap_or_else(|| "Terminal".to_owned());
        let project = crate::code_shell::context::checkout_for_path(&cwd, cx)
            .or_else(|| crate::code_shell::context::focused_checkout(cx))
            .map(|checkout| checkout.project);
        let outcome = match project {
            None => Err("No project is open in SOCode.".to_owned()),
            Some(project) => crate::code_shell::in_window(cx, |window, cx| {
                crate::code_shell::with_shell(window, cx, |shell, window, cx| {
                    shell.plugin_open_terminal(&project, cwd, env, line, title, true, window, cx)
                })
            })
            .flatten()
            .unwrap_or_else(|| Err("The window is not ready yet.".into()))
            .map(|_| label),
        };
        if outcome.is_ok() {
            crate::code_shell::refresh(cx);
        }
        let _ = weak.update(cx, |view, cx| {
            if let Some(state) = state_mut::<DockState>(view, &path) {
                state.outcome = Some(outcome);
                cx.notify();
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_colours_become_runs() {
        let (text, runs) = ansi("a\u{1b}[31mred\u{1b}[0m b\u{1b}[2Kc");
        assert_eq!(text, "ared bc");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].0, 1..4);
    }

    #[test]
    fn auto_finds_timestamps_levels_numbers_urls_and_strings() {
        let line = "2026-11-28T10:00:00Z ERROR took 34ms at https://x.dev/a \"quoted\"";
        let runs: Vec<&str> = auto_runs(line)
            .iter()
            .map(|(r, _)| &line[r.clone()])
            .collect();
        assert_eq!(
            runs,
            [
                "2026-11-28T10:00:00Z",
                "ERROR",
                "https://x.dev/a",
                "\"quoted\""
            ]
        );
        let runs: Vec<&str> = auto_runs("count 42 and 10:00:01.5")
            .iter()
            .map(|(r, _)| &"count 42 and 10:00:01.5"[r.clone()])
            .collect();
        assert_eq!(runs, ["42", "10:00:01.5"]);
    }

    #[test]
    fn search_matches_split_runs() {
        let runs = with_matches("abc timeout", Vec::new(), "time");
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].0, 4..8);
    }

    #[test]
    fn patches_split_into_files() {
        let patch = "diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,2 +1,2 @@\n a\n-b\n+c\n\
                     diff --git a/y.rs b/y.rs\n--- /dev/null\n+++ b/y.rs\n@@ -0,0 +1 @@\n+new\n";
        let files = patch_files(patch, "");
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].0, "x.rs");
        assert_eq!(counts(&files[0].1), (1, 1));
        assert_eq!(files[1].0, "y.rs");
        assert_eq!(counts(&files[1].1), (1, 0));
    }

    #[test]
    fn shell_lines_quote_what_needs_it() {
        let words = ["kubectl", "exec", "-it", "it's here"].map(String::from);
        assert_eq!(shell_line(&words), "kubectl exec -it 'it'\\''s here'");
    }

    #[test]
    fn splicing_follows_a_ring() {
        let mut lines = Lines {
            stream: "s-1".into(),
            list: ListState::new(0, ListAlignment::Top, px(100.)),
            len: 0,
            pushed: 0,
            follow_prop: None,
            following: false,
        };
        splice(&mut lines, 3, 3);
        assert_eq!(lines.list.item_count(), 3);
        // Two more pushed into a ring of 4: one dropped from the front.
        splice(&mut lines, 4, 5);
        assert_eq!(lines.list.item_count(), 4);
    }
}
