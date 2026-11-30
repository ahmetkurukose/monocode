//! The Redis view: a project app for the Redis data sources of the Database
//! view, laid out the way Redis tools are (docs/native/redis-view.md): a key
//! browser with a value editor for each type, a live dashboard, memory
//! analysis, the slow log and clients, Pub/Sub, MONITOR and a command line.
//! All Redis work runs on the database runtime, never on the UI thread.

mod analysis;
mod browser;
mod chart;
mod cli;
mod dashboard;
mod dialogs;
mod groups;
mod live;
mod server;
#[cfg(test)]
mod tests;
mod value;

use crate::{
    database::dialog::{DialogEvent, SourceDialog},
    input::{self, Input},
    modal,
    popover::{Anchor, Menu, MenuAction, MenuEvent, MenuItem, menu_popover},
    theme::*,
};
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    MouseButton, Role, SharedString, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use monocode_core::db::redis::{self as core, KeyInfo};
use monocode_core::db::{
    Connection, DataSource, DataSourceStore, DbError, DbKind, runtime::runtime, source,
};
use std::{collections::HashMap, future::Future, path::PathBuf, sync::Arc};

pub(crate) enum Event {
    /// A data source was added or edited here; the Database view reloads.
    SourcesChanged,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Section {
    Browser,
    Dashboard,
    Analysis,
    SlowLog,
    Clients,
    PubSub,
    Monitor,
}

impl Section {
    const ALL: [Self; 7] = [
        Self::Browser,
        Self::Dashboard,
        Self::Analysis,
        Self::SlowLog,
        Self::Clients,
        Self::PubSub,
        Self::Monitor,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Browser => "Browser",
            Self::Dashboard => "Dashboard",
            Self::Analysis => "Analysis",
            Self::SlowLog => "Slow log",
            Self::Clients => "Clients",
            Self::PubSub => "Pub/Sub",
            Self::Monitor => "Monitor",
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Browser => "redis-section-browser",
            Self::Dashboard => "redis-section-dashboard",
            Self::Analysis => "redis-section-analysis",
            Self::SlowLog => "redis-section-slowlog",
            Self::Clients => "redis-section-clients",
            Self::PubSub => "redis-section-pubsub",
            Self::Monitor => "redis-section-monitor",
        }
    }
}

enum Link {
    Idle,
    Connecting,
    Ready,
    Failed(String),
}

/// What a popup menu was opened for.
#[derive(Clone)]
enum MenuTarget {
    Sources,
    Databases,
    NewKey,
    /// The key itself, not its place in the list, which may change.
    Key(KeyInfo),
    Folder(String),
    Group(usize),
    Decoder,
}

struct OpenMenu {
    target: MenuTarget,
    anchor: gpui::Point<gpui::Pixels>,
    menu: Entity<Menu>,
    _events: Subscription,
}

/// The key types the view knows, one list for every place that names them
/// (new keys, the type filter, groups, badges): the `TYPE` reply, its
/// label, its badge and its colour.
pub(super) struct Kind {
    pub name: &'static str,
    pub label: &'static str,
    pub badge: &'static str,
    pub color: u32,
}

pub(super) const KINDS: [Kind; 7] = [
    Kind {
        name: "string",
        label: "String",
        badge: "STR",
        color: 0x60a5fa,
    },
    Kind {
        name: "hash",
        label: "Hash",
        badge: "HASH",
        color: 0xc084fc,
    },
    Kind {
        name: "list",
        label: "List",
        badge: "LIST",
        color: 0x4ade80,
    },
    Kind {
        name: "set",
        label: "Set",
        badge: "SET",
        color: 0xfb923c,
    },
    Kind {
        name: "zset",
        label: "Sorted set",
        badge: "ZSET",
        color: 0xfacc15,
    },
    Kind {
        name: "stream",
        label: "Stream",
        badge: "STRM",
        color: 0xf87171,
    },
    Kind {
        name: "ReJSON-RL",
        label: "JSON",
        badge: "JSON",
        color: 0x2dd4bf,
    },
];

/// A known type by its `TYPE` name.
pub(super) fn kind_named(name: &str) -> Option<&'static Kind> {
    KINDS.iter().find(|k| k.name == name)
}

/// The colour a type is drawn in, and its short badge.
pub(super) fn type_style(kind: &str) -> (u32, &'static str) {
    kind_named(kind).map_or((0x9ca3af, "?"), |k| (k.color, k.badge))
}

pub(super) fn badge(text: impl Into<SharedString>, hex: u32) -> AnyElement {
    div()
        .flex_shrink_0()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .text_size(px(9.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(hex))
        .bg(gpui::Hsla::from(rgb(hex)).opacity(0.15))
        .child(text.into())
        .into_any_element()
}

/// A small text button.
pub(super) fn small_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
) -> gpui::Stateful<gpui::Div> {
    let label: SharedString = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .h(px(22.))
        .px(px(8.))
        .flex_shrink_0()
        .rounded(px(5.))
        .flex()
        .items_center()
        .cursor_pointer()
        .text_size(px(11.5))
        .text_color(content(0.8))
        .bg(content(0.06))
        .hover(|s| s.bg(content(0.12)))
        .child(label)
}

/// A labelled number on the dashboard and analysis pages.
pub(super) fn card(label: &str, value: String, detail: Option<String>) -> AnyElement {
    div()
        .min_w(px(150.))
        .flex_1()
        .p(px(10.))
        .rounded(px(8.))
        .bg(content(0.04))
        .border_1()
        .border_color(content(0.07))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(content(0.5))
                .child(label.to_owned()),
        )
        .child(
            div()
                .text_size(px(17.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(content(0.95))
                .child(value),
        )
        .when_some(detail, |d, text| {
            d.child(
                div()
                    .text_size(px(11.))
                    .text_color(content(0.45))
                    .truncate()
                    .child(text),
            )
        })
        .into_any_element()
}

pub(crate) struct RedisView {
    store: DataSourceStore,
    /// Every Redis source; `shown` filters by the project scope.
    sources: Vec<DataSource>,
    scope: Option<String>,
    projects: Vec<String>,
    selected: Option<String>,
    db: i64,
    dbs: Vec<core::Database>,
    conn: Option<Arc<Connection>>,
    /// The source as it was when connected, to notice edits.
    connected_as: Option<DataSource>,
    link: Link,
    /// Bumped on every connect: answers for an older connection are dropped.
    generation: u64,
    /// Passwords typed this run and not saved.
    passwords: HashMap<String, String>,
    section: Section,
    browser: browser::Browser,
    dashboard: dashboard::Dashboard,
    analysis: analysis::AnalysisState,
    server: server::ServerState,
    live: live::LiveState,
    cli: cli::Cli,
    dialog: Option<(Entity<SourceDialog>, Subscription)>,
    form: Option<dialogs::Form>,
    confirm: Option<dialogs::Confirm>,
    menu: Option<OpenMenu>,
    preview: Option<(String, String)>,
    notice: Option<(String, bool)>,
    focus: FocusHandle,
    list_width: f32,
    resizing: Option<(f32, f32)>,
}

impl EventEmitter<Event> for RedisView {}

impl Focusable for RedisView {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl RedisView {
    pub(crate) fn new(dir: PathBuf, cx: &mut Context<Self>) -> Self {
        // Connecting may open a tunnel; its files live beside the sources.
        monocode_core::db::conn::set_tunnel_dir(dir.join("tunnels"));
        let store = DataSourceStore::new(&dir);
        let mut this = Self {
            sources: Vec::new(),
            store,
            scope: None,
            projects: Vec::new(),
            selected: None,
            db: 0,
            dbs: Vec::new(),
            conn: None,
            connected_as: None,
            link: Link::Idle,
            generation: 0,
            passwords: HashMap::new(),
            section: Section::Browser,
            browser: browser::Browser::new(cx),
            dashboard: dashboard::Dashboard::default(),
            analysis: analysis::AnalysisState::default(),
            server: server::ServerState::default(),
            live: live::LiveState::new(cx),
            cli: cli::Cli::new(cx),
            dialog: None,
            form: None,
            confirm: None,
            menu: None,
            preview: None,
            notice: None,
            focus: cx.focus_handle(),
            list_width: 340.,
            resizing: None,
        };
        this.reload_sources(cx);
        this
    }

    /// The project the view lists sources for (`None`: every source).
    pub(crate) fn set_scope(
        &mut self,
        scope: Option<String>,
        projects: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.projects = projects;
        self.scope = scope;
        self.reload_sources(cx);
    }

    /// Reads the sources again: the Database view may have changed them.
    pub(crate) fn reload_sources(&mut self, cx: &mut Context<Self>) {
        self.sources = self
            .store
            .load()
            .into_iter()
            .filter(|s| s.kind == DbKind::Redis)
            .collect();
        let still = self
            .selected
            .as_ref()
            .and_then(|id| self.shown().find(|s| &s.id == id).cloned());
        match still {
            Some(source) => {
                // Edited elsewhere: a changed source reconnects.
                if self.conn.is_some()
                    && !self
                        .connected_as
                        .as_ref()
                        .is_some_and(|c| c.same_connection(&source))
                {
                    self.connect(cx);
                }
            }
            None => {
                let first = self.shown().next().map(|s| s.id.clone());
                self.select(first, cx);
            }
        }
        cx.notify();
    }

    fn shown(&self) -> impl Iterator<Item = &DataSource> {
        self.sources.iter().filter(|s| match &self.scope {
            Some(scope) => s.in_project(scope),
            None => true,
        })
    }

    fn source(&self) -> Option<&DataSource> {
        let id = self.selected.as_ref()?;
        self.sources.iter().find(|s| &s.id == id)
    }

    fn writable(&self) -> bool {
        self.source().is_some_and(|s| !s.read_only)
    }

    fn production(&self) -> bool {
        self.source().is_some_and(|s| s.production)
    }

    /// The pattern of a folder of the browser's tree, from its keys' bytes.
    fn folder_pattern(&self, path: &str) -> String {
        core::tree::folder_pattern_in(&self.browser.keys, path, &self.separator())
    }

    fn separator(&self) -> String {
        self.source()
            .map(core::separator)
            .unwrap_or_else(|| ":".into())
    }

    fn redis(&self) -> Option<Arc<Connection>> {
        self.conn.clone().filter(|c| c.redis().is_some())
    }

    pub(super) fn say(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some((text.into(), error));
    }

    /// Runs `work` on the database runtime and applies its result here,
    /// unless the view reconnected meanwhile.
    pub(super) fn spawn<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        work: impl Future<Output = T> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
    ) -> Task<()> {
        let generation = self.generation;
        let handle = runtime().spawn(work);
        cx.spawn(async move |this, cx| {
            let Ok(out) = handle.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                if this.generation == generation {
                    done(this, out, cx);
                    cx.notify();
                }
            });
        })
    }

    fn select(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.selected == id && self.conn.is_some() {
            return;
        }
        self.selected = id;
        self.disconnect(cx);
        if self.selected.is_some() {
            self.connect(cx);
        }
        cx.notify();
    }

    fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.conn = None;
        self.connected_as = None;
        self.link = Link::Idle;
        self.dbs.clear();
        self.browser.clear(cx);
        self.browser.group = None;
        self.dashboard = dashboard::Dashboard::default();
        self.analysis = analysis::AnalysisState::default();
        self.server = server::ServerState::default();
        self.live.stop_all();
    }

    pub(super) fn connect(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.source().cloned() else {
            return;
        };
        self.disconnect(cx);
        // Tests draw the view without a server.
        if cfg!(test) {
            return;
        }
        self.link = Link::Connecting;
        let typed = self.passwords.get(&source.id).cloned();
        let target = source.clone();
        let work = async move {
            let password = match typed {
                Some(p) => Some(p),
                None if target.save_password => source::saved_password_checked(&target.id)
                    .map_err(|e| {
                        DbError::plain(format!(
                            "The saved password could not be read from the keychain ({e})."
                        ))
                    })?,
                None => None,
            };
            let conn = Connection::connect(&target, password.as_deref()).await?;
            let dbs = conn.redis().expect("a Redis source").databases().await?;
            Ok::<_, DbError>((Arc::new(conn), dbs))
        };
        self.spawn(cx, work, move |this, out, cx| match out {
            Ok((conn, dbs)) => {
                let default = core::default_db(&source);
                if !dbs.iter().any(|d| d.index == this.db) {
                    this.db = default;
                }
                this.conn = Some(conn);
                this.connected_as = Some(source);
                this.dbs = dbs;
                this.link = Link::Ready;
                this.section_opened(cx);
            }
            Err(error) => this.link = Link::Failed(error.message),
        })
        .detach();
        cx.notify();
    }

    fn set_db(&mut self, db: i64, cx: &mut Context<Self>) {
        if self.db == db {
            return;
        }
        self.db = db;
        self.browser.clear(cx);
        self.analysis = analysis::AnalysisState::default();
        self.section_opened(cx);
        cx.notify();
    }

    /// Key counts of the databases (after scans and edits).
    pub(super) fn refresh_dbs(&mut self, cx: &mut Context<Self>) {
        let Some(conn) = self.redis() else {
            return;
        };
        let work = async move { conn.redis().expect("a Redis connection").databases().await };
        self.spawn(cx, work, |this, out, _| {
            if let Ok(dbs) = out {
                this.dbs = dbs;
            }
        })
        .detach();
    }

    fn set_section(&mut self, section: Section, cx: &mut Context<Self>) {
        if self.section == section {
            return;
        }
        // MONITOR slows the server: it runs only while its page is shown.
        if self.section == Section::Monitor {
            self.live.stop_monitor();
        }
        self.section = section;
        self.section_opened(cx);
        cx.notify();
    }

    /// Loads what the shown page needs.
    fn section_opened(&mut self, cx: &mut Context<Self>) {
        if self.redis().is_none() {
            return;
        }
        match self.section {
            Section::Browser => {
                if !self.browser.scanned && !self.browser.loading {
                    self.scan(false, cx);
                }
            }
            Section::Dashboard => self.start_dashboard(cx),
            Section::Analysis => {}
            Section::SlowLog => self.load_slowlog(cx),
            Section::Clients => self.load_clients(cx),
            Section::PubSub => self.load_channels(cx),
            Section::Monitor => {}
        }
    }

    // ---- sources ----

    fn open_source_dialog(&mut self, editing: bool, window: &mut Window, cx: &mut Context<Self>) {
        let existing = if editing {
            self.source().cloned()
        } else {
            None
        };
        let is_edit = existing.is_some();
        let has_saved = existing.as_ref().is_some_and(|s| s.save_password);
        let source = existing.unwrap_or_else(|| {
            let mut s = DataSource::new_of(DbKind::Redis, "");
            s.projects = self.scope.iter().cloned().collect();
            s
        });
        let projects = self.projects.clone();
        let dialog = cx.new(|cx| {
            let mut dialog = SourceDialog::new(source, is_edit, has_saved, projects, cx);
            dialog.lock_kind();
            dialog
        });
        let events = cx.subscribe_in(
            &dialog,
            window,
            |this, _, event: &DialogEvent, window, cx| {
                match event {
                    DialogEvent::Close => {}
                    DialogEvent::Save { source, password } => {
                        this.save_source((**source).clone(), password.clone(), cx);
                    }
                }
                this.dialog = None;
                window.focus(&this.focus, cx);
                cx.notify();
            },
        );
        window.focus(&dialog.focus_handle(cx), cx);
        self.dialog = Some((dialog, events));
        cx.notify();
    }

    fn save_source(
        &mut self,
        data_source: DataSource,
        password: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let id = data_source.id.clone();
        // Read what is on disk: the Database view may have saved since.
        let mut all = self.store.load();
        let had_saved = all.iter().any(|s| s.id == id && s.save_password);
        if let Some(password) = password {
            if data_source.save_password {
                if let Err(error) = source::save_password(&id, &password) {
                    self.say(format!("The password was not saved: {error}"), true);
                }
                self.passwords.remove(&id);
            } else {
                self.passwords.insert(id.clone(), password);
            }
        }
        if !data_source.save_password && had_saved {
            source::forget_password(&id);
        }
        match all.iter_mut().find(|s| s.id == id) {
            Some(existing) => *existing = data_source,
            None => all.push(data_source),
        }
        if let Err(error) = self.store.save(&all) {
            self.say(format!("Data sources were not saved: {error}"), true);
        }
        cx.emit(Event::SourcesChanged);
        self.selected = Some(id);
        self.conn = None;
        self.reload_sources(cx);
        self.connect(cx);
    }

    // ---- menus ----

    fn open_menu(
        &mut self,
        target: MenuTarget,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let items = self.menu_items(&target);
        if items.is_empty() {
            return;
        }
        let menu = cx.new(|cx| Menu::new("Redis", items, window, cx));
        let events = cx.subscribe_in(&menu, window, |this, _, event: &MenuEvent, window, cx| {
            let Some(open) = this.menu.take() else {
                return;
            };
            if let MenuEvent::Picked(id, _) = event {
                this.menu_picked(id, open.target, window, cx);
            }
            cx.notify();
        });
        self.menu = Some(OpenMenu {
            target,
            anchor: at,
            menu,
            _events: events,
        });
        cx.notify();
    }

    fn menu_items(&self, target: &MenuTarget) -> Vec<MenuItem> {
        let mut items: Vec<MenuItem> = Vec::new();
        match target {
            MenuTarget::Sources => {
                for (i, s) in self.shown().enumerate() {
                    let mut label = s.name.clone();
                    if s.production {
                        label.push_str("  · prod");
                    }
                    items.push(MenuAction::new(format!("source:{i}"), label).into());
                }
                if !items.is_empty() {
                    items.push(MenuItem::Separator);
                }
                items.push(MenuAction::new("source-new", "New Redis source…").into());
                if self.selected.is_some() {
                    items.push(MenuAction::new("source-edit", "Edit this source…").into());
                    items.push(MenuAction::new("source-reconnect", "Reconnect").into());
                }
            }
            MenuTarget::Databases => {
                for d in &self.dbs {
                    let label = if d.keys > 0 {
                        format!(
                            "{}  · {} keys",
                            core::db_name(d.index),
                            core::tree::thousands(d.keys)
                        )
                    } else {
                        core::db_name(d.index)
                    };
                    items.push(MenuAction::new(format!("db:{}", d.index), label).into());
                }
            }
            MenuTarget::NewKey => {
                for kind in &KINDS {
                    items.push(MenuAction::new(format!("new:{}", kind.name), kind.label).into());
                }
            }
            MenuTarget::Key(_) => {
                items.push(MenuAction::new("key-open", "Open").into());
                items.push(MenuAction::new("key-copy", "Copy name").into());
                if self.writable() {
                    items.push(MenuItem::Separator);
                    items.push(MenuAction::new("key-rename", "Rename…").into());
                    items.push(MenuAction::new("key-ttl", "Set TTL…").into());
                    items.push(MenuAction::new("key-delete", "Delete…").danger().into());
                }
            }
            MenuTarget::Folder(_) => {
                items.push(MenuAction::new("folder-filter", "Show only this folder").into());
                items.push(MenuAction::new("folder-group", "Save as group…").into());
                items.push(MenuAction::new("folder-copy", "Copy pattern").into());
                if self.writable() {
                    items.push(MenuItem::Separator);
                    items.push(MenuAction::new("folder-ttl", "Set TTL for every key…").into());
                    items.push(
                        MenuAction::new("folder-persist", "Remove TTL from every key…").into(),
                    );
                    items.push(
                        MenuAction::new("folder-delete", "Delete every key in it…")
                            .danger()
                            .into(),
                    );
                }
            }
            MenuTarget::Group(i) => return self.group_menu_items(*i),
            MenuTarget::Decoder => {
                for d in core::decode::Decoder::ALL {
                    items.push(MenuAction::new(format!("decoder:{}", d.label()), d.label()).into());
                }
            }
        }
        items
    }

    fn menu_picked(
        &mut self,
        id: &str,
        target: MenuTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(i) = id
            .strip_prefix("source:")
            .and_then(|i| i.parse::<usize>().ok())
        {
            let picked = self.shown().nth(i).map(|s| s.id.clone());
            self.select(picked, cx);
            return;
        }
        if let Some(db) = id.strip_prefix("db:").and_then(|d| d.parse::<i64>().ok()) {
            self.set_db(db, cx);
            return;
        }
        if let Some(kind) = id.strip_prefix("new:") {
            self.ask_new_key(kind, window, cx);
            return;
        }
        if let Some(label) = id.strip_prefix("decoder:") {
            if let Some(d) = core::decode::Decoder::ALL
                .into_iter()
                .find(|d| d.label() == label)
            {
                self.set_decoder(d, cx);
            }
            return;
        }
        match (id, target) {
            ("source-new", _) => self.open_source_dialog(false, window, cx),
            ("source-edit", _) => self.open_source_dialog(true, window, cx),
            ("source-reconnect", _) => self.connect(cx),
            ("key-open", MenuTarget::Key(info)) => self.open_key_info(&info, cx),
            ("key-copy", MenuTarget::Key(info)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(info.name.clone()));
            }
            ("key-rename", MenuTarget::Key(info)) => self.ask_rename(&info, window, cx),
            ("key-ttl", MenuTarget::Key(info)) => self.ask_ttl(&info, window, cx),
            ("key-delete", MenuTarget::Key(info)) => self.ask_delete_key(&info, window, cx),
            ("folder-filter", MenuTarget::Folder(path)) => {
                self.filter_to(self.folder_pattern(&path), cx);
            }
            ("folder-copy", MenuTarget::Folder(path)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(self.folder_pattern(&path)));
            }
            ("folder-delete" | "folder-ttl" | "folder-persist", MenuTarget::Folder(path)) => {
                let target = core::bulk::Target::pattern(&self.folder_pattern(&path), None);
                let action = match id {
                    "folder-delete" => core::bulk::Action::Delete,
                    "folder-ttl" => core::bulk::Action::Expire(0),
                    _ => core::bulk::Action::Persist,
                };
                self.ask_bulk(target, action, window, cx);
            }
            ("folder-group", MenuTarget::Folder(path)) => {
                let pattern = self.folder_pattern(&path);
                self.ask_save_group(None, pattern, "", window, cx);
            }
            (id, MenuTarget::Group(i)) => self.group_menu_picked(id, i, window, cx),
            _ => {}
        }
    }

    // ---- drawing ----

    fn top_bar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let source = self.source().cloned();
        let (status, color) = match &self.link {
            Link::Idle => ("not connected".to_owned(), content(0.4)),
            Link::Connecting => ("connecting…".to_owned(), content(0.5)),
            Link::Ready => ("connected".to_owned(), rgb(0x4ade80).into()),
            Link::Failed(_) => ("failed".to_owned(), rgb(0xf87171).into()),
        };
        let db_label = core::db_name(self.db);
        let db_keys = self
            .dbs
            .iter()
            .find(|d| d.index == self.db)
            .map(|d| core::tree::thousands(d.keys));
        let chip = |id: &'static str, label: String| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label.clone())
                .h(px(26.))
                .px(px(10.))
                .rounded(px(6.))
                .border_1()
                .border_color(content(0.12))
                .flex()
                .items_center()
                .gap(px(6.))
                .cursor_pointer()
                .text_size(px(12.5))
                .hover(|s| s.bg(content(0.07)))
                .child(label)
                .child(icon("chevron-down", 11.))
        };
        div()
            .h(px(44.))
            .flex_shrink_0()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(content(0.07))
            .child(icon("database", 15.).text_color(rgb(0xf87171)))
            .child(
                chip(
                    "redis-source",
                    source
                        .as_ref()
                        .map_or("Choose a Redis source".to_owned(), |s| s.name.clone()),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, e: &gpui::MouseDownEvent, window, cx| {
                        this.reload_sources(cx);
                        this.open_menu(MenuTarget::Sources, e.position, window, cx);
                        cx.stop_propagation();
                    }),
                ),
            )
            .when(source.is_some(), |d| {
                d.child(
                    chip(
                        "redis-db",
                        match db_keys {
                            Some(keys) => format!("{db_label} · {keys}"),
                            None => db_label,
                        },
                    )
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e: &gpui::MouseDownEvent, window, cx| {
                            this.open_menu(MenuTarget::Databases, e.position, window, cx);
                            cx.stop_propagation();
                        }),
                    ),
                )
            })
            .child(div().text_size(px(11.)).text_color(color).child(status))
            .when(source.as_ref().is_some_and(|s| s.production), |d| {
                d.child(badge("PROD", 0xf87171))
            })
            .when_some(source.as_ref(), |d, s| {
                d.child(if s.read_only {
                    badge("read-only", 0x4ade80)
                } else {
                    badge("writes allowed", 0xfb923c)
                })
            })
            .child(div().flex_1())
            .children(Section::ALL.into_iter().map(|section| {
                let on = section == self.section;
                div()
                    .id(section.id())
                    .role(Role::Tab)
                    .aria_label(section.label())
                    .aria_selected(on)
                    .h(px(26.))
                    .px(px(9.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(12.))
                    .text_color(content(if on { 1. } else { 0.55 }))
                    .when(on, |d| d.bg(content(0.1)))
                    .hover(|s| s.bg(content(0.07)))
                    .child(section.label())
                    .on_click(cx.listener(move |this, _, _, cx| this.set_section(section, cx)))
            }))
            .child(
                icon_button("redis-reconnect", "Reconnect", "refresh-cw")
                    .size(px(26.))
                    .on_click(cx.listener(|this, _, _, cx| this.connect(cx))),
            )
            .into_any_element()
    }

    fn body(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.shown().next().is_none() {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .text_size(px(13.))
                .text_color(content(0.55))
                .child("No Redis sources yet.")
                .child(
                    modal::primary_button("redis-first-source", "New Redis source").on_click(
                        cx.listener(|this, _, window, cx| {
                            this.open_source_dialog(false, window, cx)
                        }),
                    ),
                )
                .into_any_element();
        }
        match &self.link {
            Link::Failed(message) => {
                return div()
                    .flex_1()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(0xf87171))
                            .child(message.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                small_button("redis-retry", "Try again")
                                    .on_click(cx.listener(|this, _, _, cx| this.connect(cx))),
                            )
                            .child(
                                small_button("redis-edit-source", "Edit the source").on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.open_source_dialog(true, window, cx)
                                    }),
                                ),
                            ),
                    )
                    .into_any_element();
            }
            Link::Connecting | Link::Idle => {
                return div()
                    .flex_1()
                    .p(px(20.))
                    .text_size(px(13.))
                    .text_color(content(0.5))
                    .child("Connecting…")
                    .into_any_element();
            }
            Link::Ready => {}
        }
        match self.section {
            Section::Browser => self.browser_page(window, cx),
            Section::Dashboard => self.dashboard_page(cx),
            Section::Analysis => self.analysis_page(cx),
            Section::SlowLog => self.slowlog_page(cx),
            Section::Clients => self.clients_page(cx),
            Section::PubSub => self.pubsub_page(cx),
            Section::Monitor => self.monitor_page(cx),
        }
    }
}

impl gpui::Render for RedisView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.dialogs_deferred(window, cx);
        let top = self.top_bar(cx);
        let body = self.body(window, cx);
        let cli = self.cli_drawer(cx);
        div()
            .id("redis-view")
            .role(Role::TabPanel)
            .aria_label("Redis")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .key_context("RedisView")
            .text_color(content(1.))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    if this.preview.take().is_some() || this.close_dialogs() {
                        cx.notify();
                        cx.stop_propagation();
                    }
                } else if event.keystroke.key == "`" && event.keystroke.modifiers.control {
                    this.cli.open = !this.cli.open;
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, cx| {
                if let Some((start, width)) = this.resizing {
                    this.list_width = (width + f32::from(e.position.x) - start).clamp(220., 800.);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resizing.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .child(top)
            .child(div().flex_1().min_h_0().flex().flex_col().child(body))
            .child(cli)
            .when_some(self.notice.clone(), |d, (text, error)| {
                d.child(
                    div()
                        .id("redis-notice")
                        .absolute()
                        .bottom(px(12.))
                        .right(px(12.))
                        .max_w(px(520.))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .bg(content(0.12))
                        .text_size(px(12.))
                        .text_color(if error {
                            rgb(0xf87171).into()
                        } else {
                            content(0.9)
                        })
                        .cursor_pointer()
                        .child(text)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice = None;
                            cx.notify();
                        })),
                )
            })
            .children(self.preview_overlay(cx))
            .children(self.form_overlay(cx))
            .children(self.confirm_overlay(cx))
            .children(
                self.menu
                    .as_ref()
                    .map(|open| menu_popover(&open.menu, Anchor::Point(open.anchor), cx).gap(0.)),
            )
            .children(self.dialog.as_ref().map(|(dialog, _)| dialog.clone()))
    }
}

pub(super) fn key_label(info: &KeyInfo, start: usize) -> String {
    let tail = info.name.get(start..).unwrap_or(&info.name);
    if tail.is_empty() {
        info.name.clone()
    } else {
        tail.to_owned()
    }
}
