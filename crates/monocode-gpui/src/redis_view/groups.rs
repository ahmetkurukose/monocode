//! Key groups and acting on them at once. A group is a saved pattern (with
//! an optional type) kept with the source, a folder of the tree, the
//! current filter, or keys chosen in the list (⌘/ctrl-click, shift-click).
//! The bar above the list deletes them, gives them a TTL, removes it, or
//! copies their names; each action says how many keys it covers first and,
//! on a production source, wants the pattern typed.

use super::dialogs::{ConfirmAction, FormAction};
use super::*;
use monocode_core::db::KeyGroup;
use monocode_core::db::redis::bulk::{Action, Target};
use monocode_core::db::redis::tree::thousands;
use std::sync::atomic::{AtomicU64, Ordering};

/// A running bulk action: what it does, and how many keys it has handled.
pub(super) struct Running {
    pub label: String,
    pub done: Arc<AtomicU64>,
    _ticker: Task<()>,
}

impl RedisView {
    fn groups(&self) -> Vec<KeyGroup> {
        self.source()
            .map(|s| s.key_groups.clone())
            .unwrap_or_default()
    }

    /// What the bar acts on: chosen keys first, then the open group, then
    /// the filter (pattern or type).
    pub(super) fn bulk_target(&self, cx: &gpui::App) -> Option<(String, Target)> {
        if !self.browser.selection.is_empty() {
            let mut keys: Vec<Vec<u8>> = self.browser.selection.iter().cloned().collect();
            keys.sort();
            return Some((
                format!("{} chosen", thousands(keys.len() as u64)),
                Target::Keys(keys),
            ));
        }
        if let Some(group) = self
            .browser
            .group
            .and_then(|i| self.groups().get(i).cloned())
        {
            let target = Target::pattern(&group.pattern, Some(&group.kind));
            return Some((format!("{} · {}", group.name, target.describe()), target));
        }
        let pattern = self.browser.filter.read(cx).content.trim().to_owned();
        let kind = self.browser.kind;
        if pattern.is_empty() && kind.is_empty() {
            return None;
        }
        let target = Target::pattern(&pattern, Some(kind));
        Some((format!("Filter {}", target.describe()), target))
    }

    // ---- selection ----

    /// A click on the key in row `row`: ⌘/ctrl adds or removes it, shift
    /// takes every key from the last clicked one; a plain click opens it.
    pub(super) fn click_key(
        &mut self,
        row: usize,
        key: usize,
        modifiers: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        let Some(raw) = self.browser.keys.get(key).map(|k| k.raw.clone()) else {
            return;
        };
        if modifiers.platform || modifiers.control {
            if !self.browser.selection.remove(&raw) {
                self.browser.selection.insert(raw);
            }
            self.browser.anchor = Some(row);
        } else if modifiers.shift {
            let from = self.browser.anchor.unwrap_or(row);
            let (lo, hi) = (from.min(row), from.max(row));
            for r in lo..=hi {
                if let Some(browser::Row::Key { ix, .. }) = self.browser.rows.get(r)
                    && let Some(k) = self.browser.keys.get(*ix)
                {
                    self.browser.selection.insert(k.raw.clone());
                }
            }
        } else {
            self.browser.selection.clear();
            self.browser.anchor = Some(row);
            self.open_key(key, cx);
        }
        cx.notify();
    }

    fn select_all_shown(&mut self, cx: &mut Context<Self>) {
        for ix in self.browser.visible() {
            self.browser
                .selection
                .insert(self.browser.keys[ix].raw.clone());
        }
        cx.notify();
    }

    // ---- groups ----

    fn open_group(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.browser.group == Some(index) {
            self.browser.group = None;
            self.browser.kind = "";
            self.browser
                .filter
                .update(cx, |input, cx| input.set_text(String::new(), cx));
            self.scan(false, cx);
            return;
        }
        let Some(group) = self.groups().get(index).cloned() else {
            return;
        };
        self.browser.selection.clear();
        self.browser.kind = kind_named(&group.kind).map_or("", |k| k.name);
        self.browser
            .filter
            .update(cx, |input, cx| input.set_text(group.pattern.clone(), cx));
        self.scan(false, cx);
        // After the scan, which clears a group whose pattern was changed.
        self.browser.group = Some(index);
        cx.notify();
    }

    pub(super) fn ask_save_group(
        &mut self,
        index: Option<usize>,
        pattern: String,
        kind: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = index.and_then(|i| self.groups().get(i).cloned());
        let (name, pattern, kind) = match &existing {
            Some(g) => (g.name.clone(), g.pattern.clone(), g.kind.clone()),
            None => (String::new(), pattern, kind.to_owned()),
        };
        self.open_form(
            if existing.is_some() {
                "Edit group".into()
            } else {
                "New key group".into()
            },
            format!(
                "Type is optional: {}. The group is saved with this source.",
                KINDS.iter().map(|k| k.name).collect::<Vec<_>>().join(", ")
            ),
            vec![
                ("Name", name, false),
                ("Pattern", pattern, false),
                ("Type", kind, false),
            ],
            FormAction::SaveGroup { index },
            window,
            cx,
        );
    }

    /// Writes the source's groups to the data sources file.
    pub(super) fn store_groups(&mut self, groups: Vec<KeyGroup>, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.selected.clone() else {
            return false;
        };
        let mut all = self.store.load();
        let Some(source) = all.iter_mut().find(|s| s.id == id) else {
            return false;
        };
        source.key_groups = groups;
        if let Err(error) = self.store.save(&all) {
            self.say(format!("The groups were not saved: {error}"), true);
            return false;
        }
        cx.emit(Event::SourcesChanged);
        self.reload_sources(cx);
        true
    }

    pub(super) fn save_group(
        &mut self,
        index: Option<usize>,
        group: KeyGroup,
        cx: &mut Context<Self>,
    ) {
        let mut groups = self.groups();
        let at = match index.filter(|i| *i < groups.len()) {
            Some(i) => {
                groups[i] = group;
                i
            }
            None => {
                groups.push(group);
                groups.len() - 1
            }
        };
        if self.store_groups(groups, cx) {
            self.form = None;
            self.browser.group = None;
            self.open_group(at, cx);
        }
    }

    pub(super) fn remove_group(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut groups = self.groups();
        if index >= groups.len() {
            return;
        }
        let gone = groups.remove(index);
        if self.store_groups(groups, cx) {
            if self.browser.group == Some(index) {
                self.browser.group = None;
            } else if let Some(g) = self.browser.group.filter(|g| *g > index) {
                self.browser.group = Some(g - 1);
            }
            self.say(
                format!("Removed the group {}; its keys are untouched", gone.name),
                false,
            );
        }
    }

    // ---- bulk actions ----

    /// Starts `action` on `target`: a TTL first asks for the seconds; every
    /// action then counts its keys and asks to go ahead.
    pub(super) fn ask_bulk(
        &mut self,
        target: Target,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.writable() {
            self.say(
                "This source is read-only; turn it off in the source's settings to change keys.",
                true,
            );
            return;
        }
        if let Action::Expire(0) = action {
            self.open_form(
                format!("TTL for {}", target.describe()),
                "Seconds until every key of the group expires.".into(),
                vec![("Seconds", "3600".into(), false)],
                FormAction::BulkTtl { target },
                window,
                cx,
            );
            return;
        }
        self.confirm_bulk(target, action, cx);
    }

    pub(super) fn confirm_bulk(&mut self, target: Target, action: Action, cx: &mut Context<Self>) {
        let Some(conn) = self.redis() else {
            return;
        };
        let db = self.db;
        let counted = target.clone();
        let work = async move {
            conn.redis()
                .expect("a Redis connection")
                .count_target(db, &counted)
                .await
        };
        self.spawn(cx, work, move |this, out, cx| match out {
            Ok(0) => this.say(format!("No key matches {}", target.describe()), true),
            Ok(count) => {
                let n = thousands(count);
                let title = match action {
                    Action::Delete => format!("Delete {n} keys?"),
                    Action::Expire(s) => format!("Give {n} keys a TTL of {s} s?"),
                    Action::Persist => format!("Remove the TTL of {n} keys?"),
                };
                let body = match action {
                    Action::Delete => format!(
                        "Every key of {} in {} is removed for good (UNLINK).",
                        target.describe(),
                        core::db_name(db)
                    ),
                    Action::Expire(s) => format!(
                        "Every key of {} in {} expires in {s} seconds and is then gone.",
                        target.describe(),
                        core::db_name(db)
                    ),
                    Action::Persist => format!(
                        "Every key of {} in {} is kept until it is deleted.",
                        target.describe(),
                        core::db_name(db)
                    ),
                };
                // On production, the pattern (or the count) has to be typed.
                let expect = this.production().then(|| match &target {
                    Target::Pattern { pattern, .. } => pattern.clone(),
                    Target::Keys(_) => count.to_string(),
                });
                this.open_bulk_confirm(title, body, expect, target.clone(), action, cx);
            }
            Err(error) => this.say(error.message, true),
        })
        .detach();
    }

    pub(super) fn run_bulk(&mut self, target: Target, action: Action, cx: &mut Context<Self>) {
        let Some(conn) = self.redis() else {
            return;
        };
        if self.browser.running.is_some() {
            self.say("Another action on many keys is still running", true);
            return;
        }
        let done = Arc::new(AtomicU64::new(0));
        let progress = done.clone();
        let db = self.db;
        let label = format!("{} keys {}", target.describe(), action.verb());
        let running_target = target.clone();
        let work = async move {
            conn.redis()
                .expect("a Redis connection")
                .bulk(db, &running_target, action, |n| {
                    progress.store(n, Ordering::Relaxed)
                })
                .await
        };
        let ticker = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(300))
                    .await;
                let going = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.browser.running.is_some()
                    })
                    .unwrap_or(false);
                if !going {
                    break;
                }
            }
        });
        self.browser.running = Some(Running {
            label: label.clone(),
            done,
            _ticker: ticker,
        });
        self.spawn(cx, work, move |this, out, cx| {
            this.browser.running = None;
            match out {
                Ok(report) => {
                    this.say(
                        format!(
                            "{} of {} keys {} in {:.1} s",
                            thousands(report.changed),
                            thousands(report.matched),
                            action.verb(),
                            report.elapsed_ms / 1000.
                        ),
                        false,
                    );
                    if action == Action::Delete {
                        this.browser.selection.clear();
                    }
                    let detail_open = this.browser.detail.is_some();
                    this.scan(false, cx);
                    if detail_open {
                        this.reload_key(cx);
                    }
                    this.refresh_dbs(cx);
                }
                Err(error) => this.say(error.message, true),
            }
        })
        .detach();
        cx.notify();
    }

    fn copy_names(&mut self, target: Target, cx: &mut Context<Self>) {
        let Some(conn) = self.redis() else {
            return;
        };
        let db = self.db;
        let work = async move {
            conn.redis()
                .expect("a Redis connection")
                .target_keys(db, &target, 100_000)
                .await
        };
        self.spawn(cx, work, |this, out, cx| match out {
            Ok(keys) => {
                let text = keys
                    .iter()
                    .map(|k| core::key_text(k))
                    .collect::<Vec<_>>()
                    .join("\n");
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                this.say(
                    format!("Copied {} key names", thousands(keys.len() as u64)),
                    false,
                );
            }
            Err(error) => this.say(error.message, true),
        })
        .detach();
    }

    fn open_bulk_confirm(
        &mut self,
        title: String,
        body: String,
        expect: Option<String>,
        target: Target,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        self.open_confirm(
            title,
            body,
            expect,
            match action {
                Action::Delete => "Delete",
                Action::Expire(_) => "Set TTL",
                Action::Persist => "Remove TTL",
            },
            ConfirmAction::Bulk { target, action },
            cx,
        );
    }

    // ---- drawing ----

    /// The saved groups above the key list.
    pub(super) fn groups_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let groups = self.groups();
        let active = self.browser.group;
        let pattern = self.browser.filter.read(cx).content.trim().to_owned();
        let kind = self.browser.kind;
        div()
            .px(px(8.))
            .pb(px(6.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(content(0.45))
                            .child("GROUPS"),
                    )
                    .child(
                        icon_button("redis-group-new", "New key group", "plus")
                            .size(px(20.))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.ask_save_group(None, pattern.clone(), kind, window, cx)
                            })),
                    ),
            )
            .when(groups.is_empty(), |d| {
                d.child(
                    div()
                        .px(px(4.))
                        .text_size(px(11.5))
                        .text_color(content(0.4))
                        .child("Save a pattern (flask_cache_*, session:*) to act on its keys together."),
                )
            })
            .children(groups.into_iter().enumerate().map(|(i, group)| {
                let on = active == Some(i);
                div()
                    .id(("redis-group", i))
                    .role(Role::Button)
                    .aria_label(group.name.clone())
                    .aria_selected(on)
                    .h(px(24.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .text_size(px(12.))
                    .when(on, |d| d.bg(content(0.12)))
                    .hover(|s| s.bg(content(0.08)))
                    .child(icon("folder-tree", 12.).text_color(content(0.5)))
                    .child(div().truncate().child(group.name.clone()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_family("monospace")
                            .text_size(px(11.))
                            .text_color(content(0.4))
                            .child(group.pattern.clone()),
                    )
                    .when(!group.kind.is_empty(), |d| {
                        let (hex, short) = type_style(&group.kind);
                        d.child(badge(short, hex))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.open_group(i, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &gpui::MouseDownEvent, window, cx| {
                            this.open_menu(MenuTarget::Group(i), e.position, window, cx);
                            cx.stop_propagation();
                        }),
                    )
            }))
            .into_any_element()
    }

    /// The bar over the key list: what is targeted and what can be done to it.
    pub(super) fn bulk_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(running) = &self.browser.running {
            return Some(
                div()
                    .mx(px(8.))
                    .mb(px(6.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(content(0.08))
                    .text_size(px(11.5))
                    .child(format!(
                        "{} — {} handled…",
                        running.label,
                        thousands(running.done.load(Ordering::Relaxed))
                    ))
                    .into_any_element(),
            );
        }
        let (label, target) = self.bulk_target(cx)?;
        let writable = self.writable();
        let choosing = !self.browser.selection.is_empty();
        let saving = !choosing && self.browser.group.is_none();
        let pattern = self.browser.filter.read(cx).content.trim().to_owned();
        let kind = self.browser.kind;
        let action = |id: &'static str, label: &'static str, target: Target, action: Action| {
            small_button(id, label).on_click(cx.listener(move |this, _, window, cx| {
                this.ask_bulk(target.clone(), action, window, cx)
            }))
        };
        Some(
            div()
                .mx(px(8.))
                .mb(px(6.))
                .px(px(8.))
                .py(px(6.))
                .rounded(px(6.))
                .bg(content(0.06))
                .border_1()
                .border_color(content(0.08))
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.5))
                                .text_color(content(0.75))
                                .child(label),
                        )
                        .when(choosing, |d| {
                            d.child(small_button("redis-selection-clear", "Clear").on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.browser.selection.clear();
                                    cx.notify();
                                }),
                            ))
                        })
                        .when(!choosing, |d| {
                            d.child(
                                small_button("redis-select-all", "Choose all shown").on_click(
                                    cx.listener(|this, _, _, cx| this.select_all_shown(cx)),
                                ),
                            )
                        })
                        .when(saving, |d| {
                            d.child(small_button("redis-save-group", "Save as group").on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.ask_save_group(None, pattern.clone(), kind, window, cx)
                                }),
                            ))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(4.))
                        .when(writable, |d| {
                            d.child(action(
                                "redis-bulk-delete",
                                "Delete…",
                                target.clone(),
                                Action::Delete,
                            ))
                            .child(action(
                                "redis-bulk-ttl",
                                "Set TTL…",
                                target.clone(),
                                Action::Expire(0),
                            ))
                            .child(action(
                                "redis-bulk-persist",
                                "Remove TTL…",
                                target.clone(),
                                Action::Persist,
                            ))
                        })
                        .child(small_button("redis-bulk-copy", "Copy names").on_click(
                            cx.listener(move |this, _, _, cx| this.copy_names(target.clone(), cx)),
                        )),
                )
                .into_any_element(),
        )
    }

    pub(super) fn group_menu_items(&self, index: usize) -> Vec<MenuItem> {
        let mut items: Vec<MenuItem> = vec![
            MenuAction::new("group-open", "Show its keys").into(),
            MenuAction::new("group-copy", "Copy names").into(),
            MenuAction::new("group-edit", "Edit…").into(),
        ];
        if self.writable() {
            items.push(MenuItem::Separator);
            items.push(MenuAction::new("group-ttl", "Set TTL for every key…").into());
            items.push(MenuAction::new("group-persist", "Remove TTL from every key…").into());
            items.push(
                MenuAction::new("group-delete-keys", "Delete every key…")
                    .danger()
                    .into(),
            );
        }
        items.push(MenuItem::Separator);
        items.push(MenuAction::new(format!("group-remove:{index}"), "Remove group").into());
        items
    }

    pub(super) fn group_menu_picked(
        &mut self,
        id: &str,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(group) = self.groups().get(index).cloned() else {
            return;
        };
        let target = Target::pattern(&group.pattern, Some(&group.kind));
        match id {
            "group-open" => {
                if self.browser.group != Some(index) {
                    self.open_group(index, cx);
                }
            }
            "group-copy" => self.copy_names(target, cx),
            "group-edit" => self.ask_save_group(Some(index), String::new(), "", window, cx),
            "group-ttl" => self.ask_bulk(target, Action::Expire(0), window, cx),
            "group-persist" => self.ask_bulk(target, Action::Persist, window, cx),
            "group-delete-keys" => self.ask_bulk(target, Action::Delete, window, cx),
            id if id.starts_with("group-remove:") => self.remove_group(index, cx),
            _ => {}
        }
    }
}
