//! Data components (ui.md §7 "Data", §8.1, §8.2): `List` / `ListItem`,
//! `Table` and `Tree`.
//!
//! - Selection is host-owned (§6): clicks and keys change it at once, the
//!   plugin hears `onSelectionChange { keys }` with an edit id, and its own
//!   value (`List.selection`, `Table`/`Tree` `selected`, or `selection`
//!   when it is a list of keys) is taken only when its `$edit` stamp has
//!   caught up. A list of keys with no `onSelectionChange` is read-only.
//! - Table rows and tree items come from the plugin's `source`
//!   ([`streams`]); rows are drawn with `uniform_list`, so only what is on
//!   screen costs anything. Filtering and sorting are cached on the
//!   source's generation, the filters and the sort.
//! - `onContextMenu` fires its callback with `{ key }` on a right click;
//!   the host draws no menu of its own (the callback's answer is not read).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    AnyElement, Context, FocusHandle, FontWeight, Hsla, KeyDownEvent, MouseButton, MouseDownEvent,
    ScrollStrategy, Task, UniformListScrollHandle, Window, div, prelude::*, px, uniform_list,
};
use serde_json::{Value, json};
use socode_plugins::ui::data::TreeItem;
use socode_plugins::ui::tree::{Node, find, join};

use super::style::{self, Length};
use crate::plugin_views::{PluginView, streams};
use crate::theme::{accent_color, content};

const ROW: f32 = 24.;
const HEADER: f32 = 26.;
const INDENT: f32 = 14.;
/// Rows a Page Up / Page Down moves.
const PAGE: usize = 20;
/// Rows from the end that ask for more (`onLoadMore`).
const LOAD_MORE_WITHIN: usize = 20;

pub(crate) fn render(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) -> Option<AnyElement> {
    match node.kind.as_str() {
        "List" => Some(list(view, node, path, cx)),
        // A ListItem outside a List: drawn alone, never selected.
        "ListItem" => Some(list_item(node, path, None, false, cx)),
        "Table" => Some(table(view, node, path, window, cx)),
        "Tree" => Some(tree(view, node, path, cx)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Shared: selection, callbacks, keys

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    None,
    Single,
    Multi,
}

fn mode(value: Option<&str>, default: Mode) -> Mode {
    match value {
        Some("none") => Mode::None,
        Some("single") => Mode::Single,
        Some("multi") => Mode::Multi,
        _ => default,
    }
}

/// The selection a component keeps: the keys, where a Shift range starts,
/// and the row the keyboard is on.
#[derive(Default)]
struct Selection {
    keys: Vec<String>,
    anchor: Option<String>,
    cursor: Option<String>,
}

trait HasSelection: 'static {
    fn selection(&mut self) -> &mut Selection;
}

/// The plugin's selection value: the first of `props` that is a list of
/// keys (or, with `single_string`, a string).
fn keys_prop(node: &Node, props: &[&str], single_string: bool) -> Option<Vec<String>> {
    for prop in props {
        match node.props.get(*prop) {
            Some(Value::Array(items)) => {
                return Some(
                    items
                        .iter()
                        .filter_map(|v| match v {
                            Value::String(s) => Some(s.clone()),
                            Value::Number(n) => Some(n.to_string()),
                            _ => None,
                        })
                        .collect(),
                );
            }
            Some(Value::String(key)) if single_string => return Some(vec![key.clone()]),
            Some(Value::Null) if single_string => return Some(Vec::new()),
            _ => {}
        }
    }
    None
}

fn state_mut<'a, T: 'static>(view: &'a mut PluginView, path: &str) -> Option<&'a mut T> {
    view.state.get_mut(path)?.downcast_mut::<T>()
}

/// The callback `prop` of the node at `path` in the tree on screen.
fn callback_at(view: &PluginView, path: &str, prop: &str) -> Option<String> {
    let root = view.root.as_ref()?;
    find(root, path)?.callback(prop).map(str::to_owned)
}

/// Fires the callback `prop` of the node at `path`, if it has one.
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

/// Stores a new selection and tells the plugin (`onSelectionChange`).
fn commit<S: HasSelection>(
    view: &mut PluginView,
    path: &str,
    keys: Vec<String>,
    cx: &mut Context<PluginView>,
) {
    let Some(state) = state_mut::<S>(view, path) else {
        return;
    };
    let selection = state.selection();
    if selection.keys == keys {
        return;
    }
    selection.keys = keys.clone();
    cx.notify();
    if let Some(cb) = callback_at(view, path, "onSelectionChange") {
        let edit = view.model.next_edit(path);
        view.fire(&cb, json!({ "keys": keys }), Some(edit), cx);
    }
}

/// A click on `key`: the new keys when they change. `between` lists the
/// keys from one key to another in screen order (for Shift).
fn click_selection(
    selection: &mut Selection,
    mode: Mode,
    key: &str,
    toggle: bool,
    range: bool,
    between: impl FnOnce(&str, &str) -> Vec<String>,
) -> Option<Vec<String>> {
    selection.cursor = Some(key.to_owned());
    let keys = match mode {
        Mode::None => return None,
        Mode::Single => {
            selection.anchor = Some(key.to_owned());
            vec![key.to_owned()]
        }
        Mode::Multi if range => {
            let anchor = selection.anchor.clone().unwrap_or_else(|| key.to_owned());
            between(&anchor, key)
        }
        Mode::Multi if toggle => {
            selection.anchor = Some(key.to_owned());
            let mut keys = selection.keys.clone();
            match keys.iter().position(|k| k == key) {
                Some(at) => {
                    keys.remove(at);
                }
                None => keys.push(key.to_owned()),
            }
            keys
        }
        Mode::Multi => {
            selection.anchor = Some(key.to_owned());
            vec![key.to_owned()]
        }
    };
    (keys != selection.keys).then_some(keys)
}

/// Where a navigation key moves the cursor in `len` rows.
fn step(current: Option<usize>, len: usize, key: &str) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    Some(match (key, current) {
        ("down", None) | ("home", _) => 0,
        ("up", None) | ("end", _) => last,
        ("down", Some(at)) => (at + 1).min(last),
        ("up", Some(at)) => at.saturating_sub(1),
        ("pagedown", at) => at.map_or(0, |at| (at + PAGE).min(last)),
        ("pageup", at) => at.map_or(0, |at| at.saturating_sub(PAGE)),
        _ => return None,
    })
}

/// The keys from `from` to `to` (either order) in `order`.
fn keys_between(order: &[String], from: &str, to: &str) -> Vec<String> {
    let a = order.iter().position(|k| k == from);
    let b = order.iter().position(|k| k == to);
    match (a, b) {
        (Some(a), Some(b)) => order[a.min(b)..=a.max(b)].to_vec(),
        (_, Some(b)) => vec![order[b].clone()],
        _ => vec![to.to_owned()],
    }
}

/// After the cursor moved to `key` with the keyboard: the new keys.
fn keyboard_selection(
    selection: &mut Selection,
    mode: Mode,
    key: &str,
    extend: bool,
    order: impl FnOnce() -> Vec<String>,
) -> Option<Vec<String>> {
    selection.cursor = Some(key.to_owned());
    let keys = match mode {
        Mode::None => return None,
        Mode::Multi if extend => {
            let anchor = selection.anchor.clone().unwrap_or_else(|| key.to_owned());
            keys_between(&order(), &anchor, key)
        }
        _ => {
            selection.anchor = Some(key.to_owned());
            vec![key.to_owned()]
        }
    };
    (keys != selection.keys).then_some(keys)
}

fn selected_fill() -> Hsla {
    accent_color().opacity(0.18)
}

fn empty_text(text: String) -> AnyElement {
    div()
        .px(px(10.))
        .py(px(8.))
        .text_size(px(12.))
        .text_color(content(0.45))
        .child(text)
        .into_any_element()
}

/// A badge: a cell or item badge as `"text"` or `{ text, tone? }`.
fn badge(value: &Value) -> Option<AnyElement> {
    let (text, tone) = match value {
        Value::String(text) => (text.clone(), None),
        Value::Number(n) => (n.to_string(), None),
        Value::Object(map) => (
            map.get("text")?.as_str()?.to_owned(),
            map.get("tone").and_then(Value::as_str).map(str::to_owned),
        ),
        _ => return None,
    };
    Some(badge_of(text, tone.as_deref()))
}

fn badge_of(text: String, tone: Option<&str>) -> AnyElement {
    div()
        .flex_shrink_0()
        .px(px(6.))
        .h(px(17.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .bg(style::tone_fill(tone, 0.16))
        .text_size(px(11.))
        .text_color(style::tone_color(tone))
        .whitespace_nowrap()
        .child(text)
        .into_any_element()
}

/// `at` (ISO 8601 or epoch milliseconds) as a short age: `12s`, `5m`,
/// `3h`, `2d`, `4mo`, `1y` (or `in 5m` ahead). Text that is neither stays
/// as it is.
fn relative_time(at: &str) -> String {
    let at = at.trim();
    let millis = match at.parse::<f64>() {
        Ok(ms) if ms.is_finite() => ms as i64,
        _ => match chrono::DateTime::parse_from_rfc3339(at) {
            Ok(time) => time.timestamp_millis(),
            Err(_) => return at.to_owned(),
        },
    };
    let delta = (chrono::Utc::now().timestamp_millis() - millis) / 1000;
    let secs = delta.unsigned_abs();
    let short = match secs {
        0..60 => format!("{secs}s"),
        60..3_600 => format!("{}m", secs / 60),
        3_600..86_400 => format!("{}h", secs / 3_600),
        86_400..2_592_000 => format!("{}d", secs / 86_400),
        2_592_000..31_536_000 => format!("{}mo", secs / 2_592_000),
        _ => format!("{}y", secs / 31_536_000),
    };
    if delta < -1 {
        format!("in {short}")
    } else {
        short
    }
}

fn nav_key(key: &str) -> bool {
    matches!(key, "up" | "down" | "home" | "end" | "pageup" | "pagedown")
}

// ---------------------------------------------------------------------------
// List

struct ListState {
    selection: Selection,
    focus: FocusHandle,
}

impl HasSelection for ListState {
    fn selection(&mut self) -> &mut Selection {
        &mut self.selection
    }
}

fn list_items(node: &Node) -> impl Iterator<Item = &Node> {
    node.nodes()
        .filter(|n| n.kind == "ListItem" && n.bool("hidden") != Some(true))
}

fn list(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let mode = mode(node.str("selectable"), Mode::None);
    let plugin_keys = keys_prop(node, &["selection"], true);
    let takes = view.model.takes_value(path, node);
    let (focus, selected, cursor) = {
        let state = view.node_state(path, || ListState {
            selection: Selection::default(),
            focus: cx.focus_handle(),
        });
        if let Some(keys) = plugin_keys
            && takes
        {
            state.selection.keys = keys;
        }
        let selected: HashSet<String> = state.selection.keys.iter().cloned().collect();
        (
            state.focus.clone(),
            selected,
            state.selection.cursor.clone(),
        )
    };
    let items: Vec<&Node> = list_items(node).collect();
    let mut column = div()
        .id(style::eid(path, ""))
        .track_focus(&focus)
        .w_full()
        .flex()
        .flex_col()
        .gap(px(1.))
        .on_key_down(cx.listener({
            let path = path.to_owned();
            move |view, event: &KeyDownEvent, _, cx| list_key(view, &path, event, cx)
        }));
    if items.is_empty() {
        let text = node.str("emptyText").unwrap_or("Nothing here").to_owned();
        column = column.child(empty_text(text));
    }
    for item in items {
        let item_path = join(path, &item.key);
        let on = selected.contains(&item.key);
        let at_cursor = mode != Mode::None && cursor.as_deref() == Some(item.key.as_str());
        let mut row = list_item(item, &item_path, Some((path, &focus)), on, cx);
        if at_cursor && !on {
            row = div()
                .rounded(px(5.))
                .border_1()
                .border_color(content(0.12))
                .child(row)
                .into_any_element();
        }
        column = column.child(row);
    }
    style::apply_size(column, node).into_any_element()
}

/// One `ListItem`; `list` is its List's path and focus when it has one.
fn list_item(
    item: &Node,
    path: &str,
    list: Option<(&str, &FocusHandle)>,
    selected: bool,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let title = item
        .str("title")
        .map(str::to_owned)
        .unwrap_or_else(|| item.text());
    let tone = item.str("tone");
    let mut text = div().flex_1().min_w_0().flex().flex_col().child(
        div()
            .truncate()
            .text_size(px(13.))
            .text_color(style::tone_color(tone))
            .child(title),
    );
    if let Some(subtitle) = item.str("subtitle").filter(|s| !s.is_empty()) {
        text = text.child(
            div()
                .truncate()
                .text_size(px(11.))
                .text_color(content(0.5))
                .child(subtitle.to_owned()),
        );
    }
    let mut row = div()
        .id(style::eid(path, ""))
        .w_full()
        .min_h(px(28.))
        .px(px(8.))
        .py(px(4.))
        .flex()
        .items_center()
        .gap(px(8.))
        .rounded(px(5.))
        .cursor_pointer()
        .when(selected, |d| d.bg(selected_fill()))
        .when(!selected, |d| d.hover(|s| s.bg(content(0.05))));
    if let Some(icon) = item.str("icon") {
        row = row.child(style::icon(icon, 14., style::tone_color(tone)));
    }
    row = row.child(text);
    if let Some(badge) = item.props.get("badge").and_then(badge) {
        row = row.child(badge);
    }
    if let Some(trailing) = item.str("trailing").filter(|t| !t.is_empty()) {
        row = row.child(
            div()
                .flex_shrink_0()
                .text_size(px(11.))
                .text_color(content(0.45))
                .whitespace_nowrap()
                .child(trailing.to_owned()),
        );
    }
    let key = item.key.clone();
    let item_path = path.to_owned();
    let list_path = list.map(|(p, _)| p.to_owned());
    let focus = list.map(|(_, f)| f.clone());
    row = row
        .on_mouse_down(
            MouseButton::Left,
            cx.listener({
                let key = key.clone();
                let item_path = item_path.clone();
                move |view, event: &MouseDownEvent, window, cx| {
                    if let Some(focus) = &focus {
                        focus.focus(window, cx);
                    }
                    if let Some(list_path) = &list_path {
                        list_click(view, list_path, &key, event, cx);
                    }
                    if event.click_count == 1 {
                        fire_at(view, &item_path, "onPress", json!({}), cx);
                    }
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                fire_at(view, &item_path, "onContextMenu", json!({ "key": key }), cx);
                cx.stop_propagation();
            }),
        );
    style::with_tooltip(row, item).into_any_element()
}

fn list_click(
    view: &mut PluginView,
    path: &str,
    key: &str,
    event: &MouseDownEvent,
    cx: &mut Context<PluginView>,
) {
    let Some(root) = view.root.clone() else {
        return;
    };
    let Some(node) = find(&root, path) else {
        return;
    };
    let mode = mode(node.str("selectable"), Mode::None);
    let order: Vec<String> = list_items(node).map(|n| n.key.clone()).collect();
    let Some(state) = state_mut::<ListState>(view, path) else {
        return;
    };
    let keys = click_selection(
        &mut state.selection,
        mode,
        key,
        event.modifiers.secondary(),
        event.modifiers.shift,
        |from, to| keys_between(&order, from, to),
    );
    cx.notify();
    if let Some(keys) = keys {
        commit::<ListState>(view, path, keys, cx);
    }
}

fn list_key(view: &mut PluginView, path: &str, event: &KeyDownEvent, cx: &mut Context<PluginView>) {
    let pressed = event.keystroke.key.as_str();
    let Some(root) = view.root.clone() else {
        return;
    };
    let Some(node) = find(&root, path) else {
        return;
    };
    let mode = mode(node.str("selectable"), Mode::None);
    let order: Vec<String> = list_items(node).map(|n| n.key.clone()).collect();
    let Some(state) = state_mut::<ListState>(view, path) else {
        return;
    };
    let cursor = state.selection.cursor.clone();
    if pressed == "enter" {
        if let Some(cursor) = cursor {
            fire_at(view, &join(path, &cursor), "onPress", json!({}), cx);
            cx.stop_propagation();
        }
        return;
    }
    if !nav_key(pressed) {
        return;
    }
    let at = cursor.and_then(|c| order.iter().position(|k| *k == c));
    let Some(next) = step(at, order.len(), pressed) else {
        return;
    };
    let key = order[next].clone();
    let keys = keyboard_selection(
        &mut state.selection,
        mode,
        &key,
        event.keystroke.modifiers.shift,
        || order.clone(),
    );
    cx.stop_propagation();
    cx.notify();
    if let Some(keys) = keys {
        commit::<ListState>(view, path, keys, cx);
    }
}

// ---------------------------------------------------------------------------
// Table

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Start,
    Center,
    End,
}

struct Column {
    id: String,
    title: String,
    width: Option<Length>,
    align: Align,
    kind: Option<String>,
    sortable: bool,
}

fn columns(node: &Node) -> Vec<Column> {
    let Some(items) = node.props.get("columns").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .take(socode_plugins::ui::limits::MAX_TABLE_COLUMNS)
        .filter_map(|c| {
            let id = c.get("id")?.as_str()?.to_owned();
            Some(Column {
                title: c
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_owned(),
                width: c.get("width").and_then(style::parse_length),
                align: match c.get("align").and_then(Value::as_str) {
                    Some("end") | Some("right") => Align::End,
                    Some("center") => Align::Center,
                    _ => Align::Start,
                },
                kind: c.get("kind").and_then(Value::as_str).map(str::to_owned),
                sortable: c.get("sortable").and_then(Value::as_bool).unwrap_or(false),
                id,
            })
        })
        .collect()
}

fn sort_of(value: Option<&Value>) -> Option<(String, bool)> {
    let value = value?;
    let column = value.get("column")?.as_str()?.to_owned();
    let ascending = value.get("direction").and_then(Value::as_str) != Some("desc");
    Some((column, ascending))
}

fn table_mode(node: &Node) -> Mode {
    match node.props.get("selection") {
        Some(Value::String(m)) => mode(Some(m), Mode::Single),
        _ => Mode::Single,
    }
}

/// What the visible rows were computed from.
#[derive(PartialEq)]
struct TableQuery {
    generation: u64,
    filter: String,
    typed: String,
    sort: Option<(String, bool)>,
    columns: Vec<String>,
}

struct TableState {
    selection: Selection,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// The host's sort, and the plugin's `sort` it last took.
    sort: Option<(String, bool)>,
    sort_prop: Option<Value>,
    query: Option<TableQuery>,
    /// Row indices into the source, in screen order.
    visible: Rc<Vec<usize>>,
    /// The row count `onLoadMore` was last fired at.
    loaded_at: Option<usize>,
    /// Redraws relative times now and then.
    tick: Option<Task<()>>,
}

impl HasSelection for TableState {
    fn selection(&mut self) -> &mut Selection {
        &mut self.selection
    }
}

/// What the rows of one frame need.
struct TableFrame {
    key: String,
    source: String,
    path: String,
    columns: Rc<Vec<Column>>,
    visible: Rc<Vec<usize>>,
    selected: HashSet<String>,
    cursor: Option<String>,
    has_more: bool,
}

/// The table's source id: `source`, else `stream`.
fn table_source(node: &Node) -> String {
    node.str("source")
        .or_else(|| node.str("stream"))
        .unwrap_or_default()
        .to_owned()
}

fn table(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    _window: &mut Window,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let key = view.key.clone();
    let source = table_source(node);
    let columns = Rc::new(columns(node));
    let host_sort = node.str("sortMode") != Some("plugin");
    let filter = node.str("filter").unwrap_or_default().to_owned();
    let typed = super::forms::filter_for(view, &source).unwrap_or_default();
    let generation = streams::table_generation(&key, &source, cx).unwrap_or(0);
    let plugin_keys = keys_prop(node, &["selected", "selection"], false);
    let takes = view.model.takes_value(path, node);
    let sort_prop = node.props.get("sort").cloned();
    let relative = columns
        .iter()
        .any(|c| c.kind.as_deref() == Some("relativeTime"));

    let (frame, scroll, focus, sort) = {
        let state = view.node_state(path, || TableState {
            selection: Selection::default(),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            sort: None,
            sort_prop: None,
            query: None,
            visible: Rc::default(),
            loaded_at: None,
            tick: None,
        });
        if let Some(keys) = plugin_keys
            && takes
        {
            state.selection.keys = keys;
        }
        if state.sort_prop != sort_prop {
            state.sort = sort_of(sort_prop.as_ref());
            state.sort_prop = sort_prop;
        }
        let query = TableQuery {
            generation,
            filter: filter.clone(),
            typed: typed.clone(),
            sort: if host_sort { state.sort.clone() } else { None },
            columns: columns.iter().map(|c| c.id.clone()).collect(),
        };
        if state.query.as_ref() != Some(&query) {
            let visible = streams::with_table(&key, &source, cx, |table| {
                let ids: Vec<&str> = query.columns.iter().map(String::as_str).collect();
                let sort = query.sort.as_ref().map(|(c, asc)| (c.as_str(), *asc));
                let mut rows = table.visible(&query.filter, &ids, sort);
                if !query.typed.is_empty() {
                    let matching: HashSet<usize> = table
                        .visible(&query.typed, &ids, None)
                        .into_iter()
                        .collect();
                    rows.retain(|ix| matching.contains(ix));
                }
                rows
            })
            .unwrap_or_default();
            state.visible = Rc::new(visible);
            state.query = Some(query);
        }
        if relative && state.tick.is_none() {
            state.tick = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_secs(30))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }));
        }
        let frame = TableFrame {
            key: key.clone(),
            source: source.clone(),
            path: path.to_owned(),
            columns: columns.clone(),
            visible: state.visible.clone(),
            selected: state.selection.keys.iter().cloned().collect(),
            cursor: state.selection.cursor.clone(),
            has_more: node.bool("hasMore") == Some(true),
        };
        (
            Rc::new(frame),
            state.scroll.clone(),
            state.focus.clone(),
            state.sort.clone(),
        )
    };

    let header = table_header(path, &columns, sort.as_ref(), cx);
    let count = frame.visible.len();
    let body = if count == 0 {
        let text = node.str("emptyText").unwrap_or("No rows").to_owned();
        empty_text(text)
    } else {
        let entity = cx.entity();
        let rows = frame.clone();
        uniform_list(style::eid(path, "rows"), count, move |range, _, cx| {
            entity.update(cx, |view, cx| {
                load_more(view, &rows, range.end, cx);
                range.map(|i| table_row(&rows, i, cx)).collect::<Vec<_>>()
            })
        })
        .track_scroll(&scroll)
        .flex_1()
        .min_h_0()
        .into_any_element()
    };
    let table = div()
        .id(style::eid(path, ""))
        .track_focus(&focus)
        .w_full()
        .h_full()
        .min_h(px(120.))
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_key_down(cx.listener({
            let path = path.to_owned();
            move |view, event: &KeyDownEvent, _, cx| table_key(view, &path, event, cx)
        }))
        .child(header)
        .child(body);
    style::apply_size(table, node).into_any_element()
}

/// A column's cell box: its width and alignment.
fn column_box(column: &Column) -> gpui::Div {
    let cell = div().min_w_0().overflow_hidden().flex().items_center();
    let cell = match column.width {
        Some(Length::Px(n)) => cell.w(px(n)).flex_shrink_0(),
        Some(Length::Fraction(f)) => cell.w(gpui::relative(f)).flex_shrink_0(),
        Some(Length::Fill) | Some(Length::Auto) | None => cell.flex_1(),
    };
    match column.align {
        Align::Start => cell,
        Align::Center => cell.justify_center(),
        Align::End => cell.justify_end(),
    }
}

fn table_header(
    path: &str,
    columns: &Rc<Vec<Column>>,
    sort: Option<&(String, bool)>,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let mut header = div()
        .h(px(HEADER))
        .flex_shrink_0()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(8.))
        .border_b_1()
        .border_color(content(0.08))
        .text_size(px(11.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(content(0.55));
    for (i, column) in columns.iter().enumerate() {
        let arrow = match sort {
            Some((id, ascending)) if *id == column.id => {
                Some(if *ascending { "arrow-up" } else { "arrow-down" })
            }
            _ => None,
        };
        let mut title = div()
            .flex()
            .items_center()
            .gap(px(3.))
            .min_w_0()
            .child(div().truncate().child(column.title.clone()));
        if let Some(arrow) = arrow {
            title = title.child(crate::theme::icon(arrow, 11.).text_color(content(0.6)));
        }
        let mut cell = column_box(column)
            .id(style::eid(path, &format!("h{i}")))
            .child(title);
        if column.sortable {
            let path = path.to_owned();
            let id = column.id.clone();
            cell = cell
                .cursor_pointer()
                .hover(|s| s.text_color(content(0.85)))
                .on_click(cx.listener(move |view, _, _, cx| sort_click(view, &path, &id, cx)));
        }
        header = header.child(cell);
    }
    header.into_any_element()
}

fn sort_click(view: &mut PluginView, path: &str, column: &str, cx: &mut Context<PluginView>) {
    let Some(state) = state_mut::<TableState>(view, path) else {
        return;
    };
    let ascending = match &state.sort {
        Some((id, ascending)) if id == column => !ascending,
        _ => true,
    };
    state.sort = Some((column.to_owned(), ascending));
    cx.notify();
    let direction = if ascending { "asc" } else { "desc" };
    fire_at(
        view,
        path,
        "onSortChange",
        json!({ "column": column, "direction": direction }),
        cx,
    );
}

fn cell_parts(value: Option<&Value>) -> (String, Option<String>, Option<String>, bool) {
    match value {
        Some(Value::String(text)) => (text.clone(), None, None, false),
        Some(Value::Number(n)) => (n.to_string(), None, None, false),
        Some(Value::Bool(b)) => (b.to_string(), None, None, false),
        Some(Value::Object(map)) => (
            match map.get("text") {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => String::new(),
            },
            map.get("tone").and_then(Value::as_str).map(str::to_owned),
            map.get("icon").and_then(Value::as_str).map(str::to_owned),
            map.get("mono").and_then(Value::as_bool).unwrap_or(false),
        ),
        _ => (String::new(), None, None, false),
    }
}

fn cell(column: &Column, value: Option<&Value>) -> gpui::Div {
    let (text, tone, icon, mono) = cell_parts(value);
    let cell = column_box(column);
    if text.is_empty() && icon.is_none() {
        return cell;
    }
    match column.kind.as_deref() {
        Some("badge") => cell.child(badge_of(text, tone.as_deref())),
        Some("relativeTime") => cell.child(
            div()
                .truncate()
                .text_color(content(0.6))
                .child(relative_time(&text)),
        ),
        _ => {
            let color = match tone.as_deref() {
                Some(_) => style::tone_color(tone.as_deref()),
                None => content(0.85),
            };
            let mut inner = div().flex().items_center().gap(px(5.)).min_w_0();
            if let Some(icon) = icon {
                inner = inner.child(style::icon(&icon, 13., color));
            }
            let mut label = div().truncate().text_color(color).child(text);
            if mono {
                label = label.font_family(crate::fonts::mono());
            }
            cell.child(inner.child(label))
        }
    }
}

fn table_row(frame: &TableFrame, i: usize, cx: &mut Context<PluginView>) -> AnyElement {
    let row = frame
        .visible
        .get(i)
        .and_then(|&ix| streams::with_table(&frame.key, &frame.source, cx, |t| t.row(ix).cloned()))
        .flatten();
    let Some(row) = row else {
        return div().h(px(ROW)).into_any_element();
    };
    let selected = frame.selected.contains(&row.key);
    let at_cursor = frame.cursor.as_deref() == Some(row.key.as_str());
    let mut el = div()
        .id(style::eid(&frame.path, &format!("r{i}")))
        .h(px(ROW))
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.))
        .px(px(8.))
        .text_size(px(12.))
        .when(selected, |d| d.bg(selected_fill()))
        .when(!selected, |d| d.hover(|s| s.bg(content(0.04))))
        .when(at_cursor && !selected, |d| d.bg(content(0.06)));
    for column in frame.columns.iter() {
        el = el.child(cell(column, row.cells.get(&column.id)));
    }
    let path = frame.path.clone();
    let key = row.key.clone();
    el.on_mouse_down(
        MouseButton::Left,
        cx.listener({
            let path = path.clone();
            let key = key.clone();
            move |view, event: &MouseDownEvent, window, cx| {
                table_click(view, &path, &key, event, window, cx)
            }
        }),
    )
    .on_mouse_down(
        MouseButton::Right,
        cx.listener(move |view, _: &MouseDownEvent, _, cx| {
            fire_at(view, &path, "onContextMenu", json!({ "key": key }), cx);
            cx.stop_propagation();
        }),
    )
    .into_any_element()
}

/// Near the end of a table with `hasMore`: `onLoadMore`, once per row
/// count.
fn load_more(view: &mut PluginView, frame: &TableFrame, end: usize, cx: &mut Context<PluginView>) {
    let count = frame.visible.len();
    if !frame.has_more || end + LOAD_MORE_WITHIN < count {
        return;
    }
    let Some(cb) = callback_at(view, &frame.path, "onLoadMore") else {
        return;
    };
    let Some(state) = state_mut::<TableState>(view, &frame.path) else {
        return;
    };
    if state.loaded_at == Some(count) {
        return;
    }
    state.loaded_at = Some(count);
    // Not while the rows are being laid out.
    let entity = cx.entity();
    cx.defer(move |cx| {
        entity.update(cx, |view, cx| view.fire(&cb, json!({}), None, cx));
    });
}

/// The keys of the table's visible rows, in screen order.
fn table_order(key: &str, source: &str, visible: &[usize], cx: &gpui::App) -> Vec<String> {
    streams::with_table(key, source, cx, |t| {
        visible
            .iter()
            .filter_map(|&ix| t.row(ix).map(|r| r.key.clone()))
            .collect()
    })
    .unwrap_or_default()
}

fn table_click(
    view: &mut PluginView,
    path: &str,
    key: &str,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) {
    let Some(root) = view.root.clone() else {
        return;
    };
    let Some(node) = find(&root, path) else {
        return;
    };
    let mode = table_mode(node);
    let source = table_source(node);
    let plugin = view.key.clone();
    let Some(state) = state_mut::<TableState>(view, path) else {
        return;
    };
    state.focus.focus(window, cx);
    if event.click_count >= 2 {
        fire_at(view, path, "onActivate", json!({ "key": key }), cx);
        return;
    }
    let visible = state.visible.clone();
    let keys = click_selection(
        &mut state.selection,
        mode,
        key,
        event.modifiers.secondary(),
        event.modifiers.shift,
        |from, to| keys_between(&table_order(&plugin, &source, &visible, cx), from, to),
    );
    cx.notify();
    if let Some(keys) = keys {
        commit::<TableState>(view, path, keys, cx);
    }
}

fn table_key(
    view: &mut PluginView,
    path: &str,
    event: &KeyDownEvent,
    cx: &mut Context<PluginView>,
) {
    let pressed = event.keystroke.key.as_str();
    if pressed != "enter" && !nav_key(pressed) {
        return;
    }
    let Some(root) = view.root.clone() else {
        return;
    };
    let Some(node) = find(&root, path) else {
        return;
    };
    let mode = table_mode(node);
    let source = table_source(node);
    let plugin = view.key.clone();
    let Some(state) = state_mut::<TableState>(view, path) else {
        return;
    };
    let cursor = state.selection.cursor.clone();
    cx.stop_propagation();
    if pressed == "enter" {
        if let Some(key) = cursor {
            fire_at(view, path, "onActivate", json!({ "key": key }), cx);
        }
        return;
    }
    let visible = state.visible.clone();
    let at = cursor.and_then(|cursor| {
        streams::with_table(&plugin, &source, cx, |t| {
            visible
                .iter()
                .position(|&ix| t.row(ix).is_some_and(|r| r.key == cursor))
        })
        .flatten()
    });
    let Some(next) = step(at, visible.len(), pressed) else {
        return;
    };
    let Some(key) = streams::with_table(&plugin, &source, cx, |t| {
        t.row(visible[next]).map(|r| r.key.clone())
    })
    .flatten() else {
        return;
    };
    state.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
    let keys = keyboard_selection(
        &mut state.selection,
        mode,
        &key,
        event.keystroke.modifiers.shift,
        || table_order(&plugin, &source, &visible, cx),
    );
    cx.notify();
    if let Some(keys) = keys {
        commit::<TableState>(view, path, keys, cx);
    }
}

// ---------------------------------------------------------------------------
// Tree

#[derive(PartialEq)]
struct TreeQuery {
    generation: u64,
    filter: String,
    /// Grows when the user expands or collapses an item.
    expansion: u64,
}

struct TreeState {
    selection: Selection,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// The user's expansion, over the plugin's `expanded`.
    expanded: HashMap<String, bool>,
    expansion: u64,
    /// Items `onExpand` was fired for and that have no children yet.
    asked: HashSet<String>,
    query: Option<TreeQuery>,
    /// (item index, depth) in screen order.
    rows: Rc<Vec<(usize, usize)>>,
    /// Keys that have children loaded.
    parents: Rc<HashSet<String>>,
}

impl HasSelection for TreeState {
    fn selection(&mut self) -> &mut Selection {
        &mut self.selection
    }
}

struct TreeFrame {
    key: String,
    source: String,
    path: String,
    rows: Rc<Vec<(usize, usize)>>,
    expanded: Rc<HashMap<String, bool>>,
    selected: HashSet<String>,
    cursor: Option<String>,
}

fn tree_mode(node: &Node) -> Mode {
    match node.props.get("selection") {
        Some(Value::String(m)) => mode(Some(m), Mode::Single),
        _ => Mode::Single,
    }
}

fn tree(
    view: &mut PluginView,
    node: &Node,
    path: &str,
    cx: &mut Context<PluginView>,
) -> AnyElement {
    let key = view.key.clone();
    let source = node.str("source").unwrap_or_default().to_owned();
    // Text typed into a filter Input wins over the plugin's own filter.
    let typed = super::forms::filter_for(view, &source).unwrap_or_default();
    let filter = if typed.is_empty() {
        node.str("filter").unwrap_or_default().to_owned()
    } else {
        typed
    };
    let generation = streams::tree_generation(&key, &source, cx).unwrap_or(0);
    let plugin_keys = keys_prop(node, &["selected", "selection"], false);
    let takes = view.model.takes_value(path, node);

    let (frame, scroll, focus) = {
        let state = view.node_state(path, || TreeState {
            selection: Selection::default(),
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            expanded: HashMap::new(),
            expansion: 0,
            asked: HashSet::new(),
            query: None,
            rows: Rc::default(),
            parents: Rc::default(),
        });
        if let Some(keys) = plugin_keys
            && takes
        {
            state.selection.keys = keys;
        }
        let query = TreeQuery {
            generation,
            filter,
            expansion: state.expansion,
        };
        if state.query.as_ref() != Some(&query) {
            let expanded = &state.expanded;
            let computed = streams::with_tree(&key, &source, cx, |t| {
                let rows = t.visible(&query.filter, &|item: &TreeItem| {
                    expanded.get(&item.key).copied().unwrap_or(item.expanded)
                });
                let parents: HashSet<String> =
                    t.items.iter().filter_map(|i| i.parent.clone()).collect();
                (rows, parents)
            });
            let (rows, parents) = computed.unwrap_or_default();
            // Children arrived: their parent may be asked again later.
            state.asked.retain(|k| !parents.contains(k));
            state.rows = Rc::new(rows);
            state.parents = Rc::new(parents);
            state.query = Some(query);
        }
        let frame = TreeFrame {
            key: key.clone(),
            source: source.clone(),
            path: path.to_owned(),
            rows: state.rows.clone(),
            expanded: Rc::new(state.expanded.clone()),
            selected: state.selection.keys.iter().cloned().collect(),
            cursor: state.selection.cursor.clone(),
        };
        (Rc::new(frame), state.scroll.clone(), state.focus.clone())
    };

    let count = frame.rows.len();
    let body = if count == 0 {
        let text = node.str("emptyText").unwrap_or("Nothing here").to_owned();
        empty_text(text)
    } else {
        let entity = cx.entity();
        let rows = frame.clone();
        uniform_list(style::eid(path, "rows"), count, move |range, _, cx| {
            entity.update(cx, |_, cx| {
                range.map(|i| tree_row(&rows, i, cx)).collect::<Vec<_>>()
            })
        })
        .track_scroll(&scroll)
        .flex_1()
        .min_h_0()
        .into_any_element()
    };
    let tree = div()
        .id(style::eid(path, ""))
        .track_focus(&focus)
        .w_full()
        .h_full()
        .min_h(px(120.))
        .flex()
        .flex_col()
        .overflow_hidden()
        .on_key_down(cx.listener({
            let path = path.to_owned();
            move |view, event: &KeyDownEvent, _, cx| tree_key(view, &path, event, cx)
        }))
        .child(body);
    style::apply_size(tree, node).into_any_element()
}

fn tree_row(frame: &TreeFrame, i: usize, cx: &mut Context<PluginView>) -> AnyElement {
    let Some(&(index, depth)) = frame.rows.get(i) else {
        return div().h(px(ROW)).into_any_element();
    };
    let item = streams::with_tree(&frame.key, &frame.source, cx, |t| {
        t.items.get(index).cloned()
    })
    .flatten();
    let Some(item) = item else {
        return div().h(px(ROW)).into_any_element();
    };
    let selected = frame.selected.contains(&item.key);
    let at_cursor = frame.cursor.as_deref() == Some(item.key.as_str());
    let open = frame
        .expanded
        .get(&item.key)
        .copied()
        .unwrap_or(item.expanded);
    let mut el = div()
        .id(style::eid(&frame.path, &format!("r{i}")))
        .h(px(ROW))
        .w_full()
        .flex()
        .items_center()
        .gap(px(5.))
        .pl(px(6. + depth as f32 * INDENT))
        .pr(px(8.))
        .text_size(px(12.))
        .when(selected, |d| d.bg(selected_fill()))
        .when(!selected, |d| d.hover(|s| s.bg(content(0.04))))
        .when(at_cursor && !selected, |d| d.bg(content(0.06)));
    // The disclosure triangle, or room for one.
    let chevron = div()
        .id(style::eid(&frame.path, &format!("t{i}")))
        .size(px(14.))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center();
    let chevron = if item.has_children {
        let path = frame.path.clone();
        let key = item.key.clone();
        chevron
            .cursor_pointer()
            .child(
                crate::theme::icon(
                    if open {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    12.,
                )
                .text_color(content(0.55)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    toggle(view, &path, &key, !open, cx);
                }),
            )
    } else {
        chevron
    };
    el = el.child(chevron);
    if let Some(icon) = &item.icon {
        el = el.child(style::icon(icon, 13., content(0.6)));
    }
    el = el.child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_color(content(0.88))
            .child(item.label.clone()),
    );
    if let Some(badge) = item.badge.as_ref().and_then(badge) {
        el = el.child(badge);
    }
    if let Some(trailing) = item.trailing.clone().filter(|t| !t.is_empty()) {
        el = el.child(
            div()
                .flex_shrink_0()
                .text_size(px(11.))
                .text_color(content(0.45))
                .whitespace_nowrap()
                .child(trailing),
        );
    }
    let path = frame.path.clone();
    let key = item.key.clone();
    let has_children = item.has_children;
    el.on_mouse_down(
        MouseButton::Left,
        cx.listener({
            let path = path.clone();
            let key = key.clone();
            move |view, event: &MouseDownEvent, window, cx| {
                tree_click(view, &path, &key, has_children, open, event, window, cx)
            }
        }),
    )
    .on_mouse_down(
        MouseButton::Right,
        cx.listener(move |view, _: &MouseDownEvent, _, cx| {
            fire_at(view, &path, "onContextMenu", json!({ "key": key }), cx);
            cx.stop_propagation();
        }),
    )
    .into_any_element()
}

/// Expands or collapses `key`. Expanding an item that has children but
/// none loaded asks the plugin (`onExpand { key }`), once until they come.
fn toggle(view: &mut PluginView, path: &str, key: &str, open: bool, cx: &mut Context<PluginView>) {
    let Some(state) = state_mut::<TreeState>(view, path) else {
        return;
    };
    state.expanded.insert(key.to_owned(), open);
    state.expansion += 1;
    let ask = if open {
        !state.parents.contains(key) && state.asked.insert(key.to_owned())
    } else {
        state.asked.remove(key);
        false
    };
    cx.notify();
    if ask {
        fire_at(view, path, "onExpand", json!({ "key": key }), cx);
    }
}

#[allow(clippy::too_many_arguments)]
fn tree_click(
    view: &mut PluginView,
    path: &str,
    key: &str,
    has_children: bool,
    open: bool,
    event: &MouseDownEvent,
    window: &mut Window,
    cx: &mut Context<PluginView>,
) {
    let Some(root) = view.root.clone() else {
        return;
    };
    let Some(node) = find(&root, path) else {
        return;
    };
    let mode = tree_mode(node);
    let has_activate = node.callback("onActivate").is_some();
    let plugin = view.key.clone();
    let source = node.str("source").unwrap_or_default().to_owned();
    let Some(state) = state_mut::<TreeState>(view, path) else {
        return;
    };
    state.focus.focus(window, cx);
    if event.click_count >= 2 {
        if has_activate {
            fire_at(view, path, "onActivate", json!({ "key": key }), cx);
        } else if has_children {
            toggle(view, path, key, !open, cx);
        }
        return;
    }
    let rows = state.rows.clone();
    let keys = click_selection(
        &mut state.selection,
        mode,
        key,
        event.modifiers.secondary(),
        event.modifiers.shift,
        |from, to| keys_between(&tree_order(&plugin, &source, &rows, cx), from, to),
    );
    cx.notify();
    if let Some(keys) = keys {
        commit::<TreeState>(view, path, keys, cx);
    }
}

/// The keys of the tree's visible rows, in screen order.
fn tree_order(key: &str, source: &str, rows: &[(usize, usize)], cx: &gpui::App) -> Vec<String> {
    streams::with_tree(key, source, cx, |t| {
        rows.iter()
            .filter_map(|&(ix, _)| t.items.get(ix).map(|i| i.key.clone()))
            .collect()
    })
    .unwrap_or_default()
}

fn tree_key(view: &mut PluginView, path: &str, event: &KeyDownEvent, cx: &mut Context<PluginView>) {
    let pressed = event.keystroke.key.as_str();
    if !matches!(pressed, "enter" | "left" | "right") && !nav_key(pressed) {
        return;
    }
    let Some(root) = view.root.clone() else {
        return;
    };
    let Some(node) = find(&root, path) else {
        return;
    };
    let mode = tree_mode(node);
    let plugin = view.key.clone();
    let source = node.str("source").unwrap_or_default().to_owned();
    let Some(state) = state_mut::<TreeState>(view, path) else {
        return;
    };
    cx.stop_propagation();
    let rows = state.rows.clone();
    let order = tree_order(&plugin, &source, &rows, cx);
    let cursor = state.selection.cursor.clone();
    let at = cursor
        .as_ref()
        .and_then(|c| order.iter().position(|k| k == c));
    // The cursor's item: whether it has children, is open, and its parent.
    let item = at.and_then(|at| {
        streams::with_tree(&plugin, &source, cx, |t| {
            t.items.get(rows[at].0).map(|i| {
                let open = state.expanded.get(&i.key).copied().unwrap_or(i.expanded);
                (i.key.clone(), i.has_children, open, i.parent.clone())
            })
        })
        .flatten()
    });
    let next = match pressed {
        "enter" => {
            if let Some((key, ..)) = item {
                fire_at(view, path, "onActivate", json!({ "key": key }), cx);
            }
            return;
        }
        "left" => match item {
            Some((key, true, true, _)) => {
                toggle(view, path, &key, false, cx);
                return;
            }
            Some((_, _, _, Some(parent))) => order.iter().position(|k| *k == parent),
            _ => return,
        },
        "right" => match item {
            Some((key, true, false, _)) => {
                toggle(view, path, &key, true, cx);
                return;
            }
            Some((_, true, true, _)) => at.map(|at| (at + 1).min(order.len().saturating_sub(1))),
            _ => return,
        },
        _ => step(at, order.len(), pressed),
    };
    let Some(next) = next else {
        return;
    };
    let Some(key) = order.get(next).cloned() else {
        return;
    };
    let Some(state) = state_mut::<TreeState>(view, path) else {
        return;
    };
    state.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
    let keys = keyboard_selection(
        &mut state.selection,
        mode,
        &key,
        event.keystroke.modifiers.shift,
        || order.clone(),
    );
    cx.notify();
    if let Some(keys) = keys {
        commit::<TreeState>(view, path, keys, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(list: &[&str]) -> Vec<String> {
        list.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn clicks_select_toggle_and_extend() {
        let order = keys(&["a", "b", "c", "d"]);
        let mut s = Selection::default();
        let between = |f: &str, t: &str| keys_between(&order, f, t);
        assert_eq!(
            click_selection(&mut s, Mode::Multi, "b", false, false, between),
            Some(keys(&["b"]))
        );
        s.keys = keys(&["b"]);
        assert_eq!(
            click_selection(&mut s, Mode::Multi, "d", false, true, |f, t| {
                keys_between(&order, f, t)
            }),
            Some(keys(&["b", "c", "d"]))
        );
        s.keys = keys(&["b", "c", "d"]);
        assert_eq!(
            click_selection(&mut s, Mode::Multi, "c", true, false, |f, t| {
                keys_between(&order, f, t)
            }),
            Some(keys(&["b", "d"]))
        );
        assert_eq!(
            click_selection(&mut s, Mode::None, "a", false, false, |_, _| Vec::new()),
            None
        );
        assert_eq!(s.cursor.as_deref(), Some("a"));
    }

    #[test]
    fn keys_step_within_bounds() {
        assert_eq!(step(None, 3, "down"), Some(0));
        assert_eq!(step(Some(2), 3, "down"), Some(2));
        assert_eq!(step(Some(0), 3, "up"), Some(0));
        assert_eq!(step(Some(1), 3, "end"), Some(2));
        assert_eq!(step(Some(1), 0, "down"), None);
    }

    #[test]
    fn relative_times_are_short() {
        let now = chrono::Utc::now().timestamp_millis();
        assert_eq!(relative_time(&(now - 5 * 60_000).to_string()), "5m");
        assert_eq!(relative_time(&(now - 3 * 3_600_000).to_string()), "3h");
        assert_eq!(relative_time("not a time"), "not a time");
    }
}
