//! The key browser: a `MATCH` filter, a type filter, the keys found by
//! `SCAN` (five thousand at a time) as a tree folded at the source's
//! separator or as a flat list, and the selected key's details beside it.

use super::*;
use monocode_core::db::redis::KeyMeta;
use monocode_core::db::redis::browse::{Entry, StreamEntry};
use monocode_core::db::redis::decode::{Decoded, Decoder};
use monocode_core::db::redis::tree::{KeyFolder, build_tree, thousands, ttl_text};
use std::collections::HashSet;

pub(super) const SCAN_BATCH: usize = 5_000;
/// Entries of a collection read per page.
pub(super) const PAGE: usize = 200;
const ROW: f32 = 24.;

#[derive(Clone)]
pub(super) enum Row {
    Folder {
        path: String,
        label: String,
        depth: usize,
        count: usize,
    },
    Key {
        ix: usize,
        depth: usize,
        start: usize,
    },
}

pub(super) struct KeyDetail {
    pub raw: Vec<u8>,
    pub name: String,
    pub meta: Option<KeyMeta>,
    pub loading: bool,
    pub error: Option<String>,
    /// A string's (or JSON document's) bytes.
    pub bytes: Option<Vec<u8>>,
    pub decoder: Decoder,
    pub decoded: Option<Decoded>,
    /// The string as it is drawn (cut for very long values), made once.
    pub drawn: Option<(SharedString, bool)>,
    pub entries: Vec<Entry>,
    /// `entries` decoded for their rows, made when they are read.
    pub shown: Vec<super::value::Shown>,
    /// Scans: the next cursor (0: done). Lists and sorted sets: the next offset.
    pub next: u64,
    pub more: bool,
    pub stream: Vec<StreamEntry>,
    pub stream_shown: Vec<super::value::ShownStream>,
    /// The entry filter the shown pages were read with.
    pub entry_pattern: String,
    /// The read the shown value comes from; answers for another are dropped.
    pub load_id: u64,
}

impl KeyDetail {
    fn new(info: &KeyInfo) -> Self {
        Self {
            raw: info.raw.clone(),
            name: info.name.clone(),
            meta: None,
            loading: true,
            error: None,
            bytes: None,
            decoder: Decoder::Auto,
            decoded: None,
            drawn: None,
            entries: Vec::new(),
            shown: Vec::new(),
            next: 0,
            more: false,
            stream: Vec::new(),
            stream_shown: Vec::new(),
            entry_pattern: String::new(),
            load_id: super::value::next_load(),
        }
    }

    pub fn kind(&self) -> &str {
        self.meta.as_ref().map_or("", |m| m.kind.as_str())
    }
}

pub(super) struct Browser {
    pub filter: Entity<Input>,
    pub entry_filter: Entity<Input>,
    pub kind: &'static str,
    pub tree_mode: bool,
    pub keys: Vec<KeyInfo>,
    /// The folded keys that pass the type filter, and which key each of
    /// its leaves is (`shown[i]` is an index into `keys`).
    tree: KeyFolder,
    shown: Vec<usize>,
    separator: String,
    pub rows: Vec<Row>,
    /// The scan the list is filled from: answers for an older one are dropped.
    scan_id: u64,
    /// The pattern that scan matches (what "Scan more" goes on with).
    pattern: String,
    pub cursor: u64,
    pub scanned: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub expanded: HashSet<String>,
    pub detail: Option<KeyDetail>,
    /// Keys chosen with ⌘/ctrl-click or shift-click, for acting on together.
    pub selection: HashSet<Vec<u8>>,
    /// The row a shift-click extends from.
    pub anchor: Option<usize>,
    /// The saved group being shown (an index into the source's groups).
    pub group: Option<usize>,
    pub running: Option<super::groups::Running>,
    _subscriptions: Vec<Subscription>,
}

impl Browser {
    pub(super) fn new(cx: &mut Context<RedisView>) -> Self {
        let filter = cx.new(|cx| {
            let mut input =
                Input::field("Filter keys", "Filter: user:* (Enter)", content(0.35), cx);
            input.set_font_size(12.5);
            input
        });
        let entry_filter = cx.new(|cx| {
            let mut input = Input::field(
                "Filter entries",
                "Filter entries (Enter)",
                content(0.35),
                cx,
            );
            input.set_font_size(12.);
            input
        });
        let subscriptions = vec![
            cx.subscribe(&filter, |this, _, _: &input::Submitted, cx| {
                this.scan(false, cx)
            }),
            cx.subscribe(&entry_filter, |this, _, _: &input::Submitted, cx| {
                this.load_entries(false, cx)
            }),
        ];
        Self {
            filter,
            entry_filter,
            kind: "",
            tree_mode: true,
            keys: Vec::new(),
            tree: KeyFolder::default(),
            shown: Vec::new(),
            separator: ":".into(),
            rows: Vec::new(),
            scan_id: 0,
            pattern: String::new(),
            cursor: 0,
            scanned: false,
            loading: false,
            error: None,
            expanded: HashSet::new(),
            detail: None,
            selection: HashSet::new(),
            anchor: None,
            group: None,
            running: None,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn clear(&mut self, _cx: &mut Context<RedisView>) {
        // Whatever scan is still running fills a list that is gone.
        self.scan_id += 1;
        self.keys.clear();
        self.tree = KeyFolder::default();
        self.shown.clear();
        self.rows.clear();
        self.cursor = 0;
        self.scanned = false;
        self.loading = false;
        self.error = None;
        self.detail = None;
        self.selection.clear();
        self.anchor = None;
    }

    /// The keys the type filter lets through, by index.
    pub(super) fn visible(&self) -> Vec<usize> {
        (0..self.keys.len())
            .filter(|i| self.kind.is_empty() || self.keys[*i].kind == self.kind)
            .collect()
    }

    /// Folds the keys again (they, the type filter or the separator changed)
    /// and lists the rows.
    pub(super) fn rebuild(&mut self, separator: &str) {
        self.separator = separator.to_owned();
        self.shown = self.visible();
        if self.tree_mode {
            let keys: Vec<KeyInfo> = self.shown.iter().map(|i| self.keys[*i].clone()).collect();
            self.tree = build_tree(&keys, separator);
        } else {
            let keys = &self.keys;
            self.shown.sort_by(|a, b| keys[*a].name.cmp(&keys[*b].name));
            self.tree = KeyFolder::default();
        }
        self.flatten();
    }

    /// Lists the rows of the folded keys as the open folders say; a folder
    /// opening or closing needs only this.
    pub(super) fn flatten(&mut self) {
        if !self.tree_mode {
            self.rows = self
                .shown
                .iter()
                .map(|&ix| Row::Key {
                    ix,
                    depth: 0,
                    start: 0,
                })
                .collect();
            return;
        }
        let expanded = &self.expanded;
        let shown = &self.shown;
        self.rows = core::tree::flatten(&self.tree, &self.separator, 0, &|p| expanded.contains(p))
            .into_iter()
            .map(|flat| match flat {
                core::tree::Flat::Folder {
                    path,
                    label,
                    depth,
                    count,
                } => Row::Folder {
                    path,
                    label,
                    depth,
                    count,
                },
                core::tree::Flat::Key {
                    index,
                    depth,
                    start,
                } => Row::Key {
                    ix: shown[index],
                    depth,
                    start,
                },
            })
            .collect();
    }
}

impl RedisView {
    /// Scans the selected database from the start, or on from where it stopped.
    pub(super) fn scan(&mut self, more: bool, cx: &mut Context<Self>) {
        let Some(conn) = self.redis() else {
            return;
        };
        // A new scan replaces one still running; "Scan more" waits for it.
        if more && (self.browser.loading || (self.browser.scanned && self.browser.cursor == 0)) {
            return;
        }
        if !more {
            let keep = self.browser.detail.take();
            self.browser.clear(cx);
            self.browser.detail = keep;
            self.browser.pattern = self.browser.filter.read(cx).content.trim().to_owned();
        }
        // A filter typed over a group's pattern leaves the group.
        let typed = self.browser.filter.read(cx).content.trim().to_owned();
        if let Some(i) = self.browser.group
            && self
                .source()
                .and_then(|s| s.key_groups.get(i))
                .is_none_or(|g| g.pattern != typed)
        {
            self.browser.group = None;
        }
        self.browser.loading = true;
        let pattern = self.browser.pattern.clone();
        let (db, cursor, id) = (self.db, self.browser.cursor, self.browser.scan_id);
        let work = async move {
            conn.redis()
                .expect("a Redis connection")
                .scan(db, &pattern, cursor, SCAN_BATCH)
                .await
        };
        self.spawn(cx, work, move |this, out, cx| {
            // Another database, pattern or a rescan since: not this list's keys.
            if this.browser.scan_id != id {
                return;
            }
            this.browser.loading = false;
            match out {
                Ok(page) => {
                    let seen: HashSet<Vec<u8>> =
                        this.browser.keys.iter().map(|k| k.raw.clone()).collect();
                    this.browser
                        .keys
                        .extend(page.keys.into_iter().filter(|k| !seen.contains(&k.raw)));
                    this.browser.cursor = page.cursor;
                    this.browser.scanned = true;
                    let separator = this.separator();
                    this.browser.rebuild(&separator);
                    this.refresh_dbs(cx);
                }
                Err(error) => this.browser.error = Some(error.message),
            }
        })
        .detach();
        cx.notify();
    }

    /// Shows only keys matching `pattern` and opens the browser.
    pub(super) fn filter_to(&mut self, pattern: String, cx: &mut Context<Self>) {
        self.browser
            .filter
            .update(cx, |input, cx| input.set_text(pattern, cx));
        self.section = Section::Browser;
        self.scan(false, cx);
    }

    fn set_kind_filter(&mut self, kind: &'static str, cx: &mut Context<Self>) {
        self.browser.kind = kind;
        let separator = self.separator();
        self.browser.rebuild(&separator);
        cx.notify();
    }

    fn toggle_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        if !self.browser.expanded.remove(path) {
            self.browser.expanded.insert(path.to_owned());
        }
        self.browser.flatten();
        cx.notify();
    }

    /// Opens the key at `ix`: its details, then its value.
    pub(super) fn open_key(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(info) = self.browser.keys.get(ix).cloned() else {
            return;
        };
        self.open_key_info(&info, cx);
    }

    pub(super) fn open_key_info(&mut self, info: &KeyInfo, cx: &mut Context<Self>) {
        let Some(conn) = self.redis() else {
            return;
        };
        let keep_decoder = self
            .browser
            .detail
            .as_ref()
            .filter(|d| d.raw == info.raw)
            .map(|d| d.decoder);
        let mut detail = KeyDetail::new(info);
        if let Some(decoder) = keep_decoder {
            detail.decoder = decoder;
        }
        let opened = detail.load_id;
        self.browser.detail = Some(detail);
        self.browser
            .entry_filter
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        let (db, raw) = (self.db, info.raw.clone());
        let work = async move {
            conn.redis()
                .expect("a Redis connection")
                .key_meta(db, &raw)
                .await
        };
        let raw = info.raw.clone();
        self.spawn(cx, work, move |this, out, cx| {
            // Opened again (or another key) meanwhile: that read wins.
            let Some(detail) = this.browser.detail.as_mut().filter(|d| d.load_id == opened) else {
                return;
            };
            match out {
                Ok(Some(meta)) => {
                    if let Some(k) = this.browser.keys.iter_mut().find(|k| k.raw == raw) {
                        k.kind = meta.kind.clone();
                        k.ttl_ms = meta.ttl_ms;
                    }
                    detail.meta = Some(meta);
                    this.load_value(cx);
                }
                Ok(None) => {
                    detail.loading = false;
                    detail.error = Some("This key no longer exists.".into());
                    this.forget_key(&raw);
                }
                Err(error) => {
                    detail.loading = false;
                    detail.error = Some(error.message);
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Reads the open key again (after an edit).
    pub(super) fn reload_key(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = &self.browser.detail else {
            return;
        };
        let info = KeyInfo {
            raw: detail.raw.clone(),
            name: detail.name.clone(),
            kind: detail.kind().to_owned(),
            ttl_ms: -1,
        };
        self.open_key_info(&info, cx);
    }

    pub(super) fn forget_key(&mut self, raw: &[u8]) {
        let before = self.browser.keys.len();
        self.browser.keys.retain(|k| k.raw != raw);
        if before != self.browser.keys.len() {
            let separator = self.separator();
            self.browser.rebuild(&separator);
        }
    }

    // ---- drawing ----

    pub(super) fn browser_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let list = self.key_list(cx);
        let detail = self.detail_panel(window, cx);
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(list)
            .child(
                div()
                    .id("redis-list-resize")
                    .role(Role::Splitter)
                    .aria_label("Resize the key list")
                    .w(px(5.))
                    .h_full()
                    .flex_shrink_0()
                    .cursor(gpui::CursorStyle::ResizeLeftRight)
                    .border_l_1()
                    .border_color(content(0.07))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e: &gpui::MouseDownEvent, _, cx| {
                            this.resizing = Some((f32::from(e.position.x), this.list_width));
                            cx.stop_propagation();
                        }),
                    ),
            )
            .child(detail)
            .into_any_element()
    }

    fn key_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let total = self
            .dbs
            .iter()
            .find(|d| d.index == self.db)
            .map_or(0, |d| d.keys);
        let loaded = self.browser.keys.len() as u64;
        let complete = self.browser.scanned && self.browser.cursor == 0;
        let filtered = !self.browser.filter.read(cx).content.trim().is_empty();
        let count_text = if !self.browser.scanned {
            "Scanning…".to_owned()
        } else if complete && filtered {
            format!("{} matching keys", thousands(loaded))
        } else if complete {
            format!("{} keys", thousands(loaded))
        } else {
            format!("{} of {} keys scanned", thousands(loaded), thousands(total))
        };
        let rows = self.browser.rows.len();
        let entity = cx.entity();
        let tree_mode = self.browser.tree_mode;
        let groups = self.groups_section(cx);
        let bulk = self.bulk_bar(cx);
        div()
            .w(px(self.list_width))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(content(0.12))
                                    .bg(content(0.04))
                                    .px_2()
                                    .py(px(4.))
                                    .child(self.browser.filter.clone()),
                            )
                            .child(
                                icon_button(
                                    "redis-tree-mode",
                                    if tree_mode {
                                        "Show as a list"
                                    } else {
                                        "Show as a tree"
                                    },
                                    if tree_mode {
                                        "list-bullet"
                                    } else {
                                        "folder-tree"
                                    },
                                )
                                .size(px(26.))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.browser.tree_mode = !this.browser.tree_mode;
                                        let separator = this.separator();
                                        this.browser.rebuild(&separator);
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                icon_button("redis-rescan", "Scan again", "refresh-cw")
                                    .size(px(26.))
                                    .on_click(cx.listener(|this, _, _, cx| this.scan(false, cx))),
                            )
                            .when(self.writable(), |d| {
                                d.child(
                                    icon_button("redis-new-key", "New key", "plus")
                                        .size(px(26.))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                |this, e: &gpui::MouseDownEvent, window, cx| {
                                                    this.open_menu(
                                                        MenuTarget::NewKey,
                                                        e.position,
                                                        window,
                                                        cx,
                                                    );
                                                    cx.stop_propagation();
                                                },
                                            ),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div().flex().flex_wrap().gap(px(4.)).children(
                            std::iter::once(("", "All"))
                                .chain(KINDS.iter().map(|k| (k.name, k.label)))
                                .map(|(kind, label)| {
                                    let on = self.browser.kind == kind;
                                    div()
                                        .id(SharedString::from(format!("redis-type-{label}")))
                                        .role(Role::RadioButton)
                                        .aria_label(label)
                                        .aria_selected(on)
                                        .h(px(20.))
                                        .px(px(7.))
                                        .rounded(px(10.))
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .text_size(px(11.))
                                        .text_color(content(if on { 1. } else { 0.55 }))
                                        .bg(content(if on { 0.12 } else { 0.04 }))
                                        .hover(|s| s.bg(content(0.1)))
                                        .child(label)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_kind_filter(kind, cx)
                                        }))
                                }),
                        ),
                    ),
            )
            .child(groups)
            .children(bulk)
            .when_some(self.browser.error.clone(), |d, error| {
                d.child(
                    div()
                        .px(px(10.))
                        .pb(px(6.))
                        .text_size(px(12.))
                        .text_color(rgb(0xf87171))
                        .child(error),
                )
            })
            .child(
                gpui::uniform_list("redis-keys", rows, move |range, _, cx| {
                    entity.update(cx, |this, cx| {
                        let rows: Vec<(usize, Row)> = range
                            .filter_map(|ix| this.browser.rows.get(ix).cloned().map(|r| (ix, r)))
                            .collect();
                        rows.into_iter()
                            .map(|(ix, row)| this.key_row(ix, row, cx))
                            .collect::<Vec<_>>()
                    })
                })
                .flex_1()
                .min_h_0(),
            )
            .child(
                div()
                    .h(px(30.))
                    .flex_shrink_0()
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(content(0.07))
                    .text_size(px(11.))
                    .text_color(content(0.5))
                    .child(div().flex_1().truncate().child(count_text))
                    .when(self.browser.loading, |d| d.child("loading…"))
                    .when(
                        self.browser.scanned && !complete && !self.browser.loading,
                        |d| {
                            d.child(
                                small_button("redis-scan-more", "Scan more")
                                    .on_click(cx.listener(|this, _, _, cx| this.scan(true, cx))),
                            )
                        },
                    ),
            )
            .into_any_element()
    }

    fn key_row(&mut self, ix: usize, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let base = div()
            .id(("redis-key-row", ix))
            .h(px(ROW))
            .pr(px(8.))
            .flex()
            .items_center()
            .gap(px(5.))
            .cursor_pointer()
            .text_size(px(12.5))
            .hover(|s| s.bg(content(0.07)));
        match row {
            Row::Folder {
                path,
                label,
                depth,
                count,
            } => {
                let open = self.browser.expanded.contains(&path);
                let (toggle, menu) = (path.clone(), path);
                base.role(Role::TreeItem)
                    .aria_label(label.clone())
                    .pl(px(8. + depth as f32 * 14.))
                    .child(
                        icon(
                            if open {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            },
                            12.,
                        )
                        .text_color(content(0.4)),
                    )
                    .child(icon("folder", 13.).text_color(content(0.5)))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.4))
                            .child(thousands(count as u64)),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_folder(&toggle, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &gpui::MouseDownEvent, window, cx| {
                            this.open_menu(
                                MenuTarget::Folder(menu.clone()),
                                e.position,
                                window,
                                cx,
                            );
                            cx.stop_propagation();
                        }),
                    )
                    .into_any_element()
            }
            Row::Key {
                ix: key,
                depth,
                start,
            } => {
                let Some(info) = self.browser.keys.get(key) else {
                    return base.into_any_element();
                };
                let (hex, short) = type_style(&info.kind);
                let selected = self
                    .browser
                    .detail
                    .as_ref()
                    .is_some_and(|d| d.raw == info.raw);
                let ttl = ttl_text(info.ttl_ms);
                let chosen = self.browser.selection.contains(&info.raw);
                base.role(Role::TreeItem)
                    .aria_label(info.name.clone())
                    .pl(px(8.
                        + depth as f32 * 14.
                        + if self.browser.tree_mode { 16. } else { 0. }))
                    .when(selected, |d| d.bg(content(0.12)))
                    .when(chosen, |d| {
                        d.bg(gpui::Hsla::from(rgb(0x60a5fa)).opacity(0.18))
                    })
                    .when(chosen, |d| {
                        d.child(icon("check", 11.).text_color(rgb(0x60a5fa)))
                    })
                    .child(div().w(px(38.)).flex_shrink_0().child(badge(short, hex)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("monospace")
                            .text_size(px(12.))
                            .child(key_label(info, start)),
                    )
                    .when_some(ttl, |d, ttl| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(10.5))
                                .text_color(content(0.4))
                                .child(ttl),
                        )
                    })
                    .on_click(cx.listener(move |this, e: &gpui::ClickEvent, _, cx| {
                        this.click_key(ix, key, e.modifiers(), cx)
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &gpui::MouseDownEvent, window, cx| {
                            // The menu keeps the key itself: the list may change while it is open.
                            if let Some(info) = this.browser.keys.get(key).cloned() {
                                this.open_menu(MenuTarget::Key(info), e.position, window, cx);
                            }
                            cx.stop_propagation();
                        }),
                    )
                    .into_any_element()
            }
        }
    }

    fn detail_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(detail) = &self.browser.detail else {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(content(0.4))
                .child("Choose a key to see its value.")
                .into_any_element();
        };
        let name = detail.name.clone();
        let kind = detail.kind().to_owned();
        let (hex, short) = type_style(&kind);
        let mut facts: Vec<String> = Vec::new();
        if let Some(meta) = &detail.meta {
            facts.push(match ttl_text(meta.ttl_ms) {
                Some(ttl) => format!("TTL {ttl}"),
                None => "no expiry".into(),
            });
            if let Some(n) = meta.length {
                facts.push(if meta.kind == "string" {
                    format!("{} bytes", thousands(n))
                } else {
                    format!("{} entries", thousands(n))
                });
            }
            if let Some(bytes) = meta.memory {
                facts.push(format!(
                    "{} in memory",
                    core::info::human_bytes(bytes as f64)
                ));
            }
            if let Some(encoding) = &meta.encoding {
                facts.push(encoding.clone());
            }
        }
        let error = detail.error.clone();
        let loading_meta = detail.loading && detail.meta.is_none();
        let writable = self.writable();
        let info = KeyInfo {
            raw: detail.raw.clone(),
            name: name.clone(),
            kind: kind.clone(),
            ttl_ms: detail.meta.as_ref().map_or(-1, |m| m.ttl_ms),
        };
        let value = if error.is_none() {
            Some(self.value_view(window, cx))
        } else {
            None
        };
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(14.))
                    .pt(px(12.))
                    .pb(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(content(0.07))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .when(!kind.is_empty(), |d| d.child(badge(short, hex)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family("monospace")
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(name.clone()),
                            )
                            .child(
                                small_button("redis-key-reload", "Reload")
                                    .on_click(cx.listener(|this, _, _, cx| this.reload_key(cx))),
                            )
                            .child(small_button("redis-key-copy", "Copy name").on_click(
                                cx.listener({
                                    let name = name.clone();
                                    move |_, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            name.clone(),
                                        ))
                                    }
                                }),
                            ))
                            .when(writable, |d| {
                                d.child(small_button("redis-key-rename", "Rename").on_click(
                                    cx.listener({
                                        let info = info.clone();
                                        move |this, _, window, cx| {
                                            this.ask_rename(&info, window, cx)
                                        }
                                    }),
                                ))
                                .child(small_button("redis-key-ttl", "TTL").on_click(cx.listener(
                                    {
                                        let info = info.clone();
                                        move |this, _, window, cx| this.ask_ttl(&info, window, cx)
                                    },
                                )))
                                .child(
                                    small_button("redis-key-delete", "Delete").on_click(
                                        cx.listener({
                                            let info = info.clone();
                                            move |this, _, window, cx| {
                                                this.ask_delete_key(&info, window, cx)
                                            }
                                        }),
                                    ),
                                )
                            }),
                    )
                    .child(div().text_size(px(11.5)).text_color(content(0.5)).child(
                        if loading_meta {
                            "Loading…".to_owned()
                        } else {
                            format!("{} · {}", core::db_name(self.db), facts.join(" · "))
                        },
                    )),
            )
            .when_some(error, |d, error| {
                d.child(
                    div()
                        .p(px(14.))
                        .text_size(px(12.5))
                        .text_color(rgb(0xf87171))
                        .child(error),
                )
            })
            .children(value)
            .into_any_element()
    }
}
