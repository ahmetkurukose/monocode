//! Redis in the Database view: the tree (the server's views, databases, key
//! folders split at the source's separator, keys found by `SCAN`), opening a
//! key (its header above the grid, a string shown whole), the console's
//! colours and completion, and the edits (TTL, rename, string value, delete a
//! key or every key under a folder).

use super::*;
use crate::editor_analysis::{Analysis, Completion, Token};
pub(super) use monocode_core::db::redis::tree::build_tree;
use monocode_core::db::redis::tree::{
    KeyFolder, folder_pattern, folder_pattern_in, thousands, ttl_text,
};
use monocode_core::db::redis::{self as core, KeyInfo, KeyMeta};

/// Keys one scan round looks for.
pub(super) const SCAN_BATCH: usize = 5_000;

const KEYWORD: &str = "var(--syntax-keyword)";
const STRING: &str = "var(--syntax-string)";
const NUMBER: &str = "var(--syntax-number)";
const COMMENT: &str = "var(--syntax-comment)";

pub(super) struct RedisDb {
    pub index: i64,
    /// Keys the server counts (`INFO keyspace`).
    pub total: u64,
    pub keys: Vec<KeyInfo>,
    pub tree: KeyFolder,
    /// Where the next round starts; 0 with `scanned` is the end.
    pub cursor: u64,
    pub scanned: bool,
    pub loading: bool,
    /// The `MATCH` pattern; empty is every key.
    pub pattern: String,
    pub error: Option<String>,
    /// The scan the keys come from: answers for an older one are dropped.
    pub scan_id: u64,
}

impl RedisDb {
    fn new(index: i64, total: u64) -> Self {
        Self {
            index,
            total,
            keys: Vec::new(),
            tree: KeyFolder::default(),
            cursor: 0,
            scanned: false,
            loading: false,
            pattern: String::new(),
            error: None,
            scan_id: 0,
        }
    }

    fn complete(&self) -> bool {
        self.scanned && self.cursor == 0
    }
}

#[derive(Default)]
pub(super) struct RedisTree {
    pub dbs: Vec<RedisDb>,
    pub show_empty: bool,
}

/// The server's views under the source's "Server" node.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ServerView {
    Overview,
    SlowLog,
    Clients,
    Config,
    Memory,
}

impl ServerView {
    pub const ALL: [Self; 5] = [
        Self::Overview,
        Self::SlowLog,
        Self::Clients,
        Self::Config,
        Self::Memory,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview (INFO)",
            Self::SlowLog => "Slow log",
            Self::Clients => "Clients",
            Self::Config => "Configuration",
            Self::Memory => "Memory",
        }
    }

    pub fn command(self) -> &'static str {
        match self {
            Self::Overview => "INFO everything",
            Self::SlowLog => "SLOWLOG GET 128",
            Self::Clients => "CLIENT LIST",
            Self::Config => "CONFIG GET *",
            Self::Memory => "MEMORY STATS",
        }
    }
}

/// The key a console shows, for its header.
#[derive(Clone)]
pub(super) struct KeyView {
    pub db: i64,
    pub raw: Vec<u8>,
    pub name: String,
    /// `None` while it loads.
    pub meta: Option<KeyMeta>,
    /// A string's value as it is drawn, made once per result off the UI
    /// thread: the result it is for, the drawn part, whether it was cut, and
    /// the whole text for Copy.
    pub text: Option<(usize, SharedString, bool, Arc<str>)>,
}

/// The key a console pages through.
#[derive(Clone, PartialEq, Debug)]
pub(super) struct KeyPage {
    pub db: i64,
    pub raw: Vec<u8>,
    pub kind: String,
    pub length: Option<u64>,
}

pub(super) fn page_statement(paging: &Paging, limit: usize) -> String {
    match &paging.redis {
        Some(key) => format!(
            "SELECT {}\n{}",
            key.db,
            core::key_statement(&key.kind, &key.raw, key.length, paging.page * limit, limit)
        ),
        None => String::new(),
    }
}

pub(super) fn all_statement(paging: &Paging) -> String {
    match &paging.redis {
        Some(key) => format!(
            "SELECT {}\n{}",
            key.db,
            core::key_statement_all(&key.kind, &key.raw, key.length)
        ),
        None => String::new(),
    }
}

/// What the small input dialog does with its text.
pub(super) enum PromptAction {
    Filter {
        source: String,
        db: i64,
    },
    Ttl {
        source: String,
        db: i64,
        raw: Vec<u8>,
    },
    Rename {
        source: String,
        db: i64,
        raw: Vec<u8>,
    },
    EditString {
        source: String,
        db: i64,
        raw: Vec<u8>,
    },
}

pub(super) struct Prompt {
    pub title: String,
    pub hint: String,
    pub input: Entity<Input>,
    pub action: PromptAction,
    pub _submit: Option<Subscription>,
}

/// What a confirmation does.
pub(super) enum ConfirmAction {
    DeleteKey {
        source: String,
        db: i64,
        raw: Vec<u8>,
    },
    DeleteMatching {
        source: String,
        db: i64,
        pattern: String,
    },
}

pub(super) struct Confirm {
    pub title: String,
    pub body: String,
    pub action: ConfirmAction,
    /// On a production source: what has to be typed to go ahead.
    pub expect: Option<String>,
}

fn server_key(source: &str) -> String {
    format!("rs:{source}")
}

fn db_key(source: &str, db: i64) -> String {
    format!("rd:{source}/{db}")
}

fn folder_key(source: &str, db: i64, path: &str) -> String {
    format!("rf:{source}/{db}/{path}")
}

impl DatabaseView {
    fn redis_separator(&self, source: &str) -> String {
        self.source(source)
            .map(core::separator)
            .unwrap_or_else(|| ":".into())
    }

    fn redis_db(&self, source: &str, db: i64) -> Option<&RedisDb> {
        self.redis.get(source)?.dbs.iter().find(|d| d.index == db)
    }

    /// The pattern of a folder of `db`'s tree, from its keys' bytes.
    fn redis_folder_pattern(&self, source: &str, db: i64, path: &str) -> String {
        let separator = self.redis_separator(source);
        match self.redis_db(source, db) {
            Some(state) => folder_pattern_in(&state.keys, path, &separator),
            None => folder_pattern(path),
        }
    }

    fn redis_db_mut(&mut self, source: &str, db: i64) -> Option<&mut RedisDb> {
        self.redis
            .get_mut(source)?
            .dbs
            .iter_mut()
            .find(|d| d.index == db)
    }

    fn redis_conn(&self, source: &str) -> Option<Arc<Connection>> {
        self.nodes
            .get(source)
            .and_then(|n| n.conn.clone())
            .filter(|c| c.redis().is_some() && !c.is_closed())
    }

    /// Connected: the databases the server has, keeping what was scanned.
    pub(super) fn set_redis_dbs(&mut self, source: &str, dbs: Vec<core::Database>) {
        let tree = self.redis.entry(source.to_owned()).or_default();
        let mut old: HashMap<i64, RedisDb> = tree.dbs.drain(..).map(|d| (d.index, d)).collect();
        tree.dbs = dbs
            .into_iter()
            .map(|d| {
                let mut db = old
                    .remove(&d.index)
                    .unwrap_or_else(|| RedisDb::new(d.index, d.keys));
                db.total = d.keys;
                db
            })
            .collect();
    }

    /// After connecting, scans the databases that were left open.
    pub(super) fn rescan_open(&mut self, source: &str, cx: &mut Context<Self>) {
        let open: Vec<i64> = self
            .redis
            .get(source)
            .map(|t| {
                t.dbs
                    .iter()
                    .filter(|d| self.expanded.contains(&db_key(source, d.index)))
                    .map(|d| d.index)
                    .collect()
            })
            .unwrap_or_default();
        for db in open {
            self.scan_redis(source, db, false, cx);
        }
    }

    /// Scans `db`: from the start (`more` false) or on from where it stopped.
    pub(super) fn scan_redis(&mut self, source: &str, db: i64, more: bool, cx: &mut Context<Self>) {
        let Some(conn) = self.redis_conn(source) else {
            return;
        };
        let Some(state) = self.redis_db_mut(source, db) else {
            return;
        };
        // A new scan (another filter, a rescan) replaces one still running;
        // "Load more" waits for it.
        if more && (state.loading || state.complete()) {
            return;
        }
        if !more {
            state.keys.clear();
            state.tree = KeyFolder::default();
            state.cursor = 0;
            state.scanned = false;
            state.scan_id += 1;
        }
        state.loading = true;
        state.error = None;
        let (cursor, pattern, id) = (state.cursor, state.pattern.clone(), state.scan_id);
        let key = source.to_owned();
        let work = async move {
            let redis = conn.redis().expect("a Redis connection");
            let page = redis.scan(db, &pattern, cursor, SCAN_BATCH).await?;
            // The count may have moved since connecting.
            let total = redis
                .databases()
                .await
                .ok()
                .and_then(|dbs| dbs.into_iter().find(|d| d.index == db))
                .map(|d| d.keys);
            Ok::<_, DbError>((page, total))
        };
        self.spawn_db(cx, work, move |this, out, cx| {
            let separator = this.redis_separator(&key);
            let Some(state) = this.redis_db_mut(&key, db).filter(|s| s.scan_id == id) else {
                return;
            };
            state.loading = false;
            let mut added = Vec::new();
            match out {
                Some(Ok((page, total))) => {
                    let seen: HashSet<Vec<u8>> = state.keys.iter().map(|k| k.raw.clone()).collect();
                    added = page
                        .keys
                        .into_iter()
                        .filter(|k| !seen.contains(&k.raw))
                        .collect::<Vec<_>>();
                    state.keys.extend(added.iter().cloned());
                    state.cursor = page.cursor;
                    state.scanned = true;
                    if let Some(total) = total {
                        state.total = total;
                    }
                    state.tree = build_tree(&state.keys, &separator);
                }
                Some(Err(error)) => state.error = Some(error.message),
                None => state.error = Some("The scan stopped".into()),
            }
            this.add_to_catalog(&key, db, &added, !more);
            cx.notify();
        })
        .detach();
        cx.notify();
    }

    /// Completion learns the keys a scan found: a fresh scan replaces the
    /// database's keys, "Load more" adds to them (up to 50,000).
    fn add_to_catalog(&mut self, source: &str, db: i64, keys: &[KeyInfo], fresh: bool) {
        const MOST: usize = 50_000;
        let catalog = self.catalog_for(source);
        let Ok(mut catalog) = catalog.write() else {
            return;
        };
        let known = catalog.schemas.entry(core::db_name(db)).or_default();
        if fresh {
            known.clear();
        }
        for key in keys {
            if known.len() >= MOST {
                break;
            }
            known.insert(
                key.name.clone(),
                (TableKind::Table, vec![("type".into(), key.kind.clone())]),
            );
        }
    }

    // ---- tree ----

    pub(super) fn redis_rows(&self, source: &DataSource, rows: &mut Vec<TreeRow>) {
        let id = &source.id;
        rows.push(TreeRow::RedisServer(id.clone()));
        if self.expanded.contains(&server_key(id)) {
            for view in ServerView::ALL {
                rows.push(TreeRow::RedisServerView(id.clone(), view));
            }
        }
        let Some(tree) = self.redis.get(id) else {
            return;
        };
        let default = core::default_db(source);
        let separator = core::separator(source);
        for db in tree
            .dbs
            .iter()
            .filter(|d| tree.show_empty || d.total > 0 || d.index == default || d.scanned)
        {
            rows.push(TreeRow::RedisDb(id.clone(), db.index));
            if !self.expanded.contains(&db_key(id, db.index)) {
                continue;
            }
            if let Some(error) = &db.error {
                rows.push(TreeRow::Note(2, error.clone()));
            }
            if !db.scanned {
                if db.loading {
                    rows.push(TreeRow::Note(2, "Scanning…".into()));
                }
                continue;
            }
            if db.keys.is_empty() && db.complete() {
                rows.push(TreeRow::Note(
                    2,
                    if db.pattern.is_empty() {
                        "No keys".into()
                    } else {
                        format!("No keys match {}", db.pattern)
                    },
                ));
            }
            self.redis_folder_rows(id, db, &separator, rows);
            if !db.complete() {
                rows.push(TreeRow::RedisMore(id.clone(), db.index));
            }
        }
    }

    fn redis_folder_rows(
        &self,
        source: &str,
        db: &RedisDb,
        separator: &str,
        rows: &mut Vec<TreeRow>,
    ) {
        let open = |path: &str| self.expanded.contains(&folder_key(source, db.index, path));
        for flat in core::tree::flatten(&db.tree, separator, 2, &open) {
            rows.push(match flat {
                core::tree::Flat::Folder {
                    path,
                    label,
                    depth,
                    count,
                } => TreeRow::RedisFolder {
                    source: source.to_owned(),
                    db: db.index,
                    path,
                    label,
                    depth,
                    count,
                },
                core::tree::Flat::Key {
                    index,
                    depth,
                    start,
                } => TreeRow::RedisKey {
                    source: source.to_owned(),
                    db: db.index,
                    key: index,
                    depth,
                    start,
                },
            });
        }
    }

    /// The key a key row stands for, taken when its menu opens.
    pub(super) fn redis_key_of(&self, row: &TreeRow) -> Option<KeyInfo> {
        match row {
            TreeRow::RedisKey {
                source, db, key, ..
            } => self.redis_db(source, *db)?.keys.get(*key).cloned(),
            _ => None,
        }
    }

    /// Depth, chevron, glyph, label, detail and selection of a Redis row.
    pub(super) fn redis_row_parts(
        &self,
        row: &TreeRow,
    ) -> (
        usize,
        Option<bool>,
        &'static str,
        String,
        Option<String>,
        bool,
    ) {
        match row {
            TreeRow::RedisServer(source) => (
                1,
                Some(self.expanded.contains(&server_key(source))),
                "sliders",
                "Server".into(),
                None,
                false,
            ),
            TreeRow::RedisServerView(_, view) => {
                (2, None, "chart-square", view.label().into(), None, false)
            }
            TreeRow::RedisDb(source, db) => {
                let state = self.redis_db(source, *db);
                let detail = state.map(|d| {
                    let filter = if d.pattern.is_empty() {
                        String::new()
                    } else {
                        format!("{} · ", d.pattern)
                    };
                    if d.scanned && !d.complete() {
                        format!(
                            "{filter}{} of {}",
                            thousands(d.keys.len() as u64),
                            thousands(d.total)
                        )
                    } else if d.scanned && !d.pattern.is_empty() {
                        format!("{filter}{} keys", thousands(d.keys.len() as u64))
                    } else {
                        format!("{filter}{} keys", thousands(d.total))
                    }
                });
                (
                    1,
                    Some(self.expanded.contains(&db_key(source, *db))),
                    "database",
                    core::db_name(*db),
                    detail,
                    false,
                )
            }
            TreeRow::RedisFolder {
                source,
                db,
                path,
                label,
                depth,
                count,
            } => (
                *depth,
                Some(self.expanded.contains(&folder_key(source, *db, path))),
                "folder",
                label.clone(),
                Some(thousands(*count as u64)),
                false,
            ),
            TreeRow::RedisKey {
                source,
                db,
                key,
                depth,
                start,
            } => {
                let info = self.redis_db(source, *db).and_then(|d| d.keys.get(*key));
                let label = info
                    .map(|k| {
                        let tail = k.name.get(*start..).unwrap_or(&k.name);
                        if tail.is_empty() {
                            k.name.clone()
                        } else {
                            tail.to_owned()
                        }
                    })
                    .unwrap_or_default();
                let detail = info.map(|k| match ttl_text(k.ttl_ms) {
                    Some(ttl) => format!("{} · {ttl}", k.kind),
                    None => k.kind.clone(),
                });
                let selected = info.is_some_and(|k| {
                    self.active_console().is_some_and(|c| {
                        &c.source == source
                            && c.redis_key
                                .as_ref()
                                .is_some_and(|v| v.db == *db && v.raw == k.raw)
                    })
                });
                (*depth + 1, None, "db-key", label, detail, selected)
            }
            TreeRow::RedisMore(source, db) => {
                let state = self.redis_db(source, *db);
                let loading = state.is_some_and(|d| d.loading);
                (
                    2,
                    None,
                    "add-01",
                    if loading {
                        "Loading…".into()
                    } else {
                        "Load more keys".into()
                    },
                    state.map(|d| {
                        format!(
                            "{} of {}",
                            thousands(d.keys.len() as u64),
                            thousands(d.total)
                        )
                    }),
                    false,
                )
            }
            _ => (0, None, "", String::new(), None, false),
        }
    }

    pub(super) fn click_redis(
        &mut self,
        row: &TreeRow,
        clicks: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match row {
            TreeRow::RedisServer(source) => {
                self.toggle(server_key(source));
            }
            TreeRow::RedisServerView(source, view) => {
                self.open_server_view(source, *view, window, cx);
            }
            TreeRow::RedisDb(source, db) => {
                if self.toggle(db_key(source, *db))
                    && self.redis_db(source, *db).is_some_and(|d| !d.scanned)
                {
                    self.scan_redis(source, *db, false, cx);
                }
            }
            TreeRow::RedisFolder {
                source, db, path, ..
            } => {
                self.toggle(folder_key(source, *db, path));
            }
            TreeRow::RedisKey {
                source, db, key, ..
            } => {
                let _ = clicks;
                self.open_redis_key(source, *db, *key, window, cx);
            }
            TreeRow::RedisMore(source, db) => self.scan_redis(source, *db, true, cx),
            _ => {}
        }
    }

    /// One of the server's views in the active console.
    fn open_server_view(
        &mut self,
        source: &str,
        view: ServerView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_source(source, cx);
        let Some(ix) = self.active_index() else {
            return;
        };
        self.consoles[ix].redis_key = None;
        let id = self.consoles[ix].id;
        let stmt = Stmt {
            text: view.command().to_owned(),
            start: 0,
            end: 0,
            mark: false,
        };
        self.execute(source, id, vec![stmt], None, cx);
        window.focus(&self.consoles[ix].editor.focus_handle(cx), cx);
    }

    /// A key's header and its value (a page of it), in the active console.
    /// The editor's text is left alone.
    fn open_redis_key(
        &mut self,
        source: &str,
        db: i64,
        key: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(info) = self
            .redis_db(source, db)
            .and_then(|d| d.keys.get(key))
            .cloned()
        else {
            return;
        };
        let Some(conn) = self.redis_conn(source) else {
            return;
        };
        self.select_source(source, cx);
        let Some(ix) = self.active_index() else {
            return;
        };
        let id = self.consoles[ix].id;
        self.consoles[ix].redis_key = Some(KeyView {
            db,
            raw: info.raw.clone(),
            name: info.name.clone(),
            meta: None,
            text: None,
        });
        window.focus(&self.consoles[ix].editor.focus_handle(cx), cx);
        cx.notify();
        // The length decides between reading a hash or set whole and scanning it.
        let raw = info.raw.clone();
        let work = async move {
            conn.redis()
                .expect("a Redis connection")
                .key_meta(db, &raw)
                .await
        };
        let key_source = source.to_owned();
        self.spawn_db(cx, work, move |this, out, cx| {
            let Some(ix) = this.console_index(&key_source, id) else {
                return;
            };
            // Another key was opened meanwhile.
            if this.consoles[ix]
                .redis_key
                .as_ref()
                .is_none_or(|v| v.db != db || v.raw != info.raw)
            {
                return;
            }
            match out {
                Some(Ok(Some(meta))) => {
                    let paging = Paging {
                        schema: core::db_name(db),
                        table: info.name.clone(),
                        page: 0,
                        sort: None,
                        redis: Some(KeyPage {
                            db,
                            raw: info.raw.clone(),
                            kind: meta.kind.clone(),
                            length: meta.length,
                        }),
                    };
                    if let Some(view) = this.consoles[ix].redis_key.as_mut() {
                        view.meta = Some(meta.clone());
                    }
                    // The tree learns the key's current type and TTL.
                    if let Some(state) = this.redis_db_mut(&key_source, db)
                        && let Some(k) = state.keys.iter_mut().find(|k| k.raw == info.raw)
                    {
                        k.kind = meta.kind.clone();
                        k.ttl_ms = meta.ttl_ms;
                    }
                    this.show_page(ix, paging, cx);
                }
                Some(Ok(None)) => {
                    this.consoles[ix].redis_key = None;
                    this.forget_redis_key(&key_source, db, &info.raw);
                    this.notice = Some(format!("{} no longer exists", info.name));
                }
                Some(Err(error)) => {
                    this.consoles[ix].redis_key = None;
                    this.notice = Some(error.message);
                }
                None => {}
            }
            cx.notify();
        })
        .detach();
    }

    /// Drops a key from the tree (deleted, renamed or expired).
    fn forget_redis_key(&mut self, source: &str, db: i64, raw: &[u8]) {
        let separator = self.redis_separator(source);
        if let Some(state) = self.redis_db_mut(source, db) {
            let before = state.keys.len();
            state.keys.retain(|k| k.raw != raw);
            if state.keys.len() != before {
                state.total = state.total.saturating_sub(1);
                state.tree = build_tree(&state.keys, &separator);
            }
        }
    }

    /// Re-reads the header and page of the key console `ix` shows.
    fn reload_key(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.consoles[ix].redis_key.clone() else {
            return;
        };
        let source = self.consoles[ix].source.clone();
        let index = self
            .redis_db(&source, view.db)
            .and_then(|d| d.keys.iter().position(|k| k.raw == view.raw));
        match index {
            Some(key) => self.open_redis_key(&source, view.db, key, window, cx),
            None => {
                // Not in the tree (filtered out): add it so it can be opened.
                let separator = self.redis_separator(&source);
                if let Some(state) = self.redis_db_mut(&source, view.db) {
                    state.keys.push(KeyInfo {
                        raw: view.raw.clone(),
                        name: view.name.clone(),
                        kind: String::new(),
                        ttl_ms: -1,
                    });
                    state.tree = build_tree(&state.keys, &separator);
                    let key = state.keys.len() - 1;
                    self.open_redis_key(&source, view.db, key, window, cx);
                }
            }
        }
    }

    // ---- menus ----

    pub(super) fn redis_menu(&self, row: &TreeRow) -> Vec<MenuItem> {
        let writable = |source: &str| self.source(source).is_some_and(|s| !s.read_only);
        let mut items: Vec<MenuItem> = Vec::new();
        match row {
            TreeRow::RedisServer(_) | TreeRow::RedisServerView(..) => {
                for view in ServerView::ALL {
                    items.push(
                        MenuAction::new(
                            match view {
                                ServerView::Overview => "redis-view-overview",
                                ServerView::SlowLog => "redis-view-slowlog",
                                ServerView::Clients => "redis-view-clients",
                                ServerView::Config => "redis-view-config",
                                ServerView::Memory => "redis-view-memory",
                            },
                            view.label(),
                        )
                        .into(),
                    );
                }
            }
            TreeRow::RedisDb(source, db) => {
                let filtered = self
                    .redis_db(source, *db)
                    .is_some_and(|d| !d.pattern.is_empty());
                items.push(MenuAction::new("redis-rescan", "Rescan keys").into());
                items.push(MenuAction::new("redis-filter", "Filter keys…").into());
                if filtered {
                    items.push(MenuAction::new("redis-clear-filter", "Show all keys").into());
                }
                items.push(MenuItem::Separator);
                items.push(MenuAction::new("console", "New console").into());
                let showing = self.redis.get(source).is_some_and(|t| t.show_empty);
                items.push(
                    MenuAction::new(
                        "redis-empty",
                        if showing {
                            "Hide empty databases"
                        } else {
                            "Show empty databases"
                        },
                    )
                    .into(),
                );
            }
            TreeRow::RedisFolder { source, .. } => {
                items.push(MenuAction::new("redis-filter-folder", "Filter to this folder").into());
                items.push(MenuAction::new("redis-copy-pattern", "Copy pattern").into());
                if writable(source) {
                    items.push(MenuItem::Separator);
                    items.push(
                        MenuAction::new("redis-delete-folder", "Delete keys in folder…")
                            .danger()
                            .into(),
                    );
                }
            }
            TreeRow::RedisKey {
                source, db, key, ..
            } => {
                let kind = self
                    .redis_db(source, *db)
                    .and_then(|d| d.keys.get(*key))
                    .map(|k| k.kind.clone())
                    .unwrap_or_default();
                items.push(MenuAction::new("redis-open", "Open").into());
                items.push(MenuAction::new("redis-console", "Command to console").into());
                items.push(MenuAction::new("redis-copy-key", "Copy key").into());
                if writable(source) {
                    items.push(MenuItem::Separator);
                    if kind == "string" {
                        items.push(MenuAction::new("redis-edit", "Edit value…").into());
                    }
                    items.push(MenuAction::new("redis-ttl", "Set TTL…").into());
                    items.push(MenuAction::new("redis-rename", "Rename…").into());
                    items.push(
                        MenuAction::new("redis-delete", "Delete key…")
                            .danger()
                            .into(),
                    );
                }
            }
            TreeRow::RedisMore(..) => {
                items.push(MenuAction::new("redis-more", "Load more keys").into());
            }
            _ => {}
        }
        items
    }

    pub(super) fn run_redis_action(
        &mut self,
        id: &str,
        row: &TreeRow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = match id {
            "redis-view-overview" => Some(ServerView::Overview),
            "redis-view-slowlog" => Some(ServerView::SlowLog),
            "redis-view-clients" => Some(ServerView::Clients),
            "redis-view-config" => Some(ServerView::Config),
            "redis-view-memory" => Some(ServerView::Memory),
            _ => None,
        };
        if let (Some(view), TreeRow::RedisServer(source) | TreeRow::RedisServerView(source, _)) =
            (view, row)
        {
            let source = source.clone();
            self.open_server_view(&source, view, window, cx);
            return;
        }
        match (id, row) {
            ("redis-rescan", TreeRow::RedisDb(source, db)) => {
                self.expanded.insert(db_key(source, *db));
                self.scan_redis(source, *db, false, cx);
            }
            ("redis-filter", TreeRow::RedisDb(source, db)) => {
                let current = self
                    .redis_db(source, *db)
                    .map(|d| d.pattern.clone())
                    .unwrap_or_default();
                self.open_prompt(
                    format!("Filter keys of {}", core::db_name(*db)),
                    "A MATCH pattern: user:*, *session*, cache:[0-9]*. Empty shows every key."
                        .into(),
                    current,
                    false,
                    PromptAction::Filter {
                        source: source.clone(),
                        db: *db,
                    },
                    window,
                    cx,
                );
            }
            ("redis-clear-filter", TreeRow::RedisDb(source, db)) => {
                self.set_redis_filter(source, *db, String::new(), cx);
            }
            ("redis-empty", TreeRow::RedisDb(source, _)) => {
                let tree = self.redis.entry(source.clone()).or_default();
                tree.show_empty = !tree.show_empty;
            }
            (
                "redis-filter-folder",
                TreeRow::RedisFolder {
                    source, db, path, ..
                },
            ) => {
                let pattern = self.redis_folder_pattern(source, *db, path);
                self.set_redis_filter(source, *db, pattern, cx);
            }
            (
                "redis-copy-pattern",
                TreeRow::RedisFolder {
                    source, db, path, ..
                },
            ) => {
                let pattern = self.redis_folder_pattern(source, *db, path);
                cx.write_to_clipboard(ClipboardItem::new_string(pattern));
            }
            (
                "redis-delete-folder",
                TreeRow::RedisFolder {
                    source, db, path, ..
                },
            ) => {
                let pattern = self.redis_folder_pattern(source, *db, path);
                self.ask_delete_matching(source, *db, pattern, cx);
            }
            ("redis-more", TreeRow::RedisMore(source, db)) => {
                self.scan_redis(source, *db, true, cx)
            }
            (
                _,
                TreeRow::RedisKey {
                    source, db, key, ..
                },
            ) => {
                // The key the menu was opened for: the list may have changed since.
                let _ = key;
                let Some(info) = self.redis_menu_key.take() else {
                    return;
                };
                let (source, db) = (source.clone(), *db);
                match id {
                    "redis-open" => {
                        if let Some(at) = self
                            .redis_db(&source, db)
                            .and_then(|d| d.keys.iter().position(|k| k.raw == info.raw))
                        {
                            self.open_redis_key(&source, db, at, window, cx);
                        }
                    }
                    "redis-copy-key" => {
                        cx.write_to_clipboard(ClipboardItem::new_string(info.name.clone()));
                    }
                    "redis-console" => {
                        let line = core::key_statement(&info.kind, &info.raw, None, 0, 100);
                        self.select_source(&source, cx);
                        if let Some(ix) = self.active_index() {
                            self.append_to_console(ix, &format!("SELECT {db}\n{line}"), cx);
                        }
                    }
                    "redis-edit" => self.ask_edit_string(&source, db, info, cx),
                    "redis-ttl" => self.ask_ttl(&source, db, &info, window, cx),
                    "redis-rename" => self.ask_rename(&source, db, &info, window, cx),
                    "redis-delete" => self.ask_delete_key(&source, db, &info, cx),
                    _ => {}
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn set_redis_filter(&mut self, source: &str, db: i64, pattern: String, cx: &mut Context<Self>) {
        if let Some(state) = self.redis_db_mut(source, db) {
            state.pattern = pattern;
        }
        self.expanded.insert(db_key(source, db));
        self.scan_redis(source, db, false, cx);
    }

    // ---- edits ----

    #[allow(clippy::too_many_arguments)]
    fn open_prompt(
        &mut self,
        title: String,
        hint: String,
        text: String,
        multiline: bool,
        action: PromptAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = if multiline {
            cx.new(Input::editor)
        } else {
            cx.new(|cx| {
                let mut input = Input::field("Value", "", content(0.35), cx);
                input.set_font_size(13.);
                input
            })
        };
        input.update(cx, |input, cx| input.set_text(text, cx));
        let submit = (!multiline).then(|| {
            cx.subscribe(&input, |this, _, _: &input::Submitted, cx| {
                this.submit_prompt(cx)
            })
        });
        window.focus(&input.focus_handle(cx), cx);
        self.redis_prompt = Some(Prompt {
            title,
            hint,
            input,
            action,
            _submit: submit,
        });
        cx.notify();
    }

    fn ask_ttl(
        &mut self,
        source: &str,
        db: i64,
        info: &KeyInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = if info.ttl_ms >= 0 {
            ((info.ttl_ms + 999) / 1000).to_string()
        } else {
            String::new()
        };
        self.open_prompt(
            format!("TTL of {}", info.name),
            "Seconds until the key expires. Empty keeps it forever (PERSIST).".into(),
            current,
            false,
            PromptAction::Ttl {
                source: source.to_owned(),
                db,
                raw: info.raw.clone(),
            },
            window,
            cx,
        );
    }

    fn ask_rename(
        &mut self,
        source: &str,
        db: i64,
        info: &KeyInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_prompt(
            format!("Rename {}", info.name),
            "The new name. An existing key of that name is not overwritten (RENAMENX).".into(),
            info.name.clone(),
            false,
            PromptAction::Rename {
                source: source.to_owned(),
                db,
                raw: info.raw.clone(),
            },
            window,
            cx,
        );
    }

    /// Edits a string in a text editor; pickles and binary values are not
    /// offered, since their text is not what is stored.
    fn ask_edit_string(&mut self, source: &str, db: i64, info: KeyInfo, cx: &mut Context<Self>) {
        let Some(conn) = self.redis_conn(source) else {
            return;
        };
        let raw = info.raw.clone();
        let work = async move {
            conn.redis()
                .expect("a Redis connection")
                .command(db, &[b"GET".to_vec(), raw])
                .await
        };
        let source = source.to_owned();
        self.spawn_db(cx, work, move |this, out, cx| {
            let bytes = match out {
                Some(Ok(::monocode_core::db::redis::RedisValue::BulkString(bytes))) => bytes,
                Some(Ok(_)) => {
                    this.notice = Some(format!("{} is not a string", info.name));
                    cx.notify();
                    return;
                }
                Some(Err(error)) => {
                    this.notice = Some(error.message);
                    cx.notify();
                    return;
                }
                None => return,
            };
            let text = match core::reply::format_of(&bytes) {
                core::Format::Text | core::Format::Json => {
                    String::from_utf8_lossy(&bytes).into_owned()
                }
                format => {
                    this.notice = Some(format!(
                        "{} holds a {} value; it is not edited as text here",
                        info.name,
                        format.label()
                    ));
                    cx.notify();
                    return;
                }
            };
            // The editor opens on the next draw, which has the window to focus it.
            this.pending_edit = Some((source.clone(), db, info.clone(), text));
            cx.notify();
        })
        .detach();
    }

    /// What a production source wants typed before `name` is destroyed.
    fn expect_for(&mut self, source: &str, name: &str, cx: &mut Context<Self>) -> Option<String> {
        let production = self.source(source).is_some_and(|s| s.production);
        self.confirm_input
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        production.then(|| name.to_owned())
    }

    fn ask_delete_key(&mut self, source: &str, db: i64, info: &KeyInfo, cx: &mut Context<Self>) {
        let expect = self.expect_for(source, &info.name, cx);
        self.redis_confirm = Some(Confirm {
            expect,
            title: format!("Delete {}?", info.name),
            body: format!(
                "The {} key is removed from {} for good.",
                info.kind,
                core::db_name(db)
            ),
            action: ConfirmAction::DeleteKey {
                source: source.to_owned(),
                db,
                raw: info.raw.clone(),
            },
        });
    }

    /// Counts what a folder holds before asking to delete it.
    fn ask_delete_matching(
        &mut self,
        source: &str,
        db: i64,
        pattern: String,
        cx: &mut Context<Self>,
    ) {
        let Some(conn) = self.redis_conn(source) else {
            return;
        };
        let p = pattern.clone();
        let work = async move {
            conn.redis()
                .expect("a Redis connection")
                .count_matching(db, &p)
                .await
        };
        let source = source.to_owned();
        self.spawn_db(cx, work, move |this, out, cx| {
            match out {
                Some(Ok(count)) => {
                    let expect = this.expect_for(&source, &pattern, cx);
                    this.redis_confirm = Some(Confirm {
                        expect,
                        title: format!("Delete {} keys?", thousands(count)),
                        body: format!(
                            "Every key of {} matching {pattern} is removed for good (UNLINK).",
                            core::db_name(db)
                        ),
                        action: ConfirmAction::DeleteMatching {
                            source: source.clone(),
                            db,
                            pattern: pattern.clone(),
                        },
                    });
                }
                Some(Err(error)) => this.notice = Some(error.message),
                None => {}
            }
            cx.notify();
        })
        .detach();
    }

    /// What async work left for a draw with a window: an edit dialog to
    /// open, or a key to read again.
    pub(super) fn redis_deferred(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((source, db, info, text)) = self.pending_edit.take() {
            self.open_prompt(
                format!("Edit {}", info.name),
                "Saved with SET … KEEPTTL: the key keeps its TTL.".into(),
                text,
                true,
                PromptAction::EditString {
                    source,
                    db,
                    raw: info.raw,
                },
                window,
                cx,
            );
        }
        if let Some((source, db, key)) = self.pending_reopen.take() {
            self.open_redis_key(&source, db, key, window, cx);
        }
    }

    pub(super) fn cancel_redis_dialogs(&mut self) {
        self.redis_prompt = None;
        self.redis_confirm = None;
        self.pending_edit = None;
    }

    pub(super) fn submit_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.redis_prompt.take() else {
            return;
        };
        let text = prompt.input.read(cx).content.to_string();
        match prompt.action {
            PromptAction::Filter { source, db } => {
                self.set_redis_filter(&source, db, text.trim().to_owned(), cx);
            }
            PromptAction::Ttl { source, db, raw } => {
                let text = text.trim();
                let args = if text.is_empty() {
                    vec![b"PERSIST".to_vec(), raw.clone()]
                } else {
                    match text.parse::<u64>() {
                        Ok(seconds) if seconds > 0 => {
                            vec![
                                b"EXPIRE".to_vec(),
                                raw.clone(),
                                seconds.to_string().into_bytes(),
                            ]
                        }
                        _ => {
                            self.notice = Some("The TTL is a number of seconds above 0".into());
                            cx.notify();
                            return;
                        }
                    }
                };
                self.redis_edit(&source, db, args, Edited::Key(raw), cx);
            }
            PromptAction::Rename { source, db, raw } => {
                // Text left as it was names the key itself, spaces and all.
                if core::key_from_text(&text, &raw) == raw {
                    return;
                }
                let name = core::key_from_text(text.trim(), &raw);
                if name.is_empty() || name == raw {
                    return;
                }
                let args = vec![b"RENAMENX".to_vec(), raw.clone(), name.clone()];
                self.redis_edit(&source, db, args, Edited::Renamed(raw, name), cx);
            }
            PromptAction::EditString { source, db, raw } => {
                let args = vec![
                    b"SET".to_vec(),
                    raw.clone(),
                    text.into_bytes(),
                    b"KEEPTTL".to_vec(),
                ];
                self.redis_edit(&source, db, args, Edited::Key(raw), cx);
            }
        }
        cx.notify();
    }

    pub(super) fn confirm_redis(&mut self, cx: &mut Context<Self>) {
        let expect = self.redis_confirm.as_ref().and_then(|c| c.expect.clone());
        if !self.typed_confirmation(expect.as_deref(), cx) {
            return;
        }
        let Some(confirm) = self.redis_confirm.take() else {
            return;
        };
        match confirm.action {
            ConfirmAction::DeleteKey { source, db, raw } => {
                let args = vec![b"UNLINK".to_vec(), raw.clone()];
                self.redis_edit(&source, db, args, Edited::Deleted(raw), cx);
            }
            ConfirmAction::DeleteMatching {
                source,
                db,
                pattern,
            } => {
                let Some(conn) = self.redis_conn(&source) else {
                    return;
                };
                let p = pattern.clone();
                let work = async move {
                    conn.redis()
                        .expect("a Redis connection")
                        .delete_matching(db, &p)
                        .await
                };
                self.spawn_db(cx, work, move |this, out, cx| {
                    match out {
                        Some(Ok(n)) => {
                            this.notice =
                                Some(format!("Deleted {} keys matching {pattern}", thousands(n)));
                            this.scan_redis(&source, db, false, cx);
                        }
                        Some(Err(error)) => this.notice = Some(error.message),
                        None => {}
                    }
                    cx.notify();
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Runs one edit on the tree's connection and updates the tree and the
    /// console showing the key.
    fn redis_edit(
        &mut self,
        source: &str,
        db: i64,
        args: Vec<Vec<u8>>,
        edited: Edited,
        cx: &mut Context<Self>,
    ) {
        let Some(conn) = self.redis_conn(source) else {
            self.notice = Some("Connect the data source first".into());
            return;
        };
        let line: Vec<String> = args.iter().map(|a| core::parse::quote(a)).collect();
        let line = line.join(" ");
        let history = self.history.clone();
        let history_key = source.to_owned();
        let work = async move {
            let started = std::time::Instant::now();
            let out = conn
                .redis()
                .expect("a Redis connection")
                .command(db, &args)
                .await;
            history.record(
                &history_key,
                &HistoryEntry {
                    at: HistoryEntry::now(),
                    statement: format!("SELECT {db}\n{line}"),
                    elapsed_ms: started.elapsed().as_secs_f64() * 1000.,
                    rows: None,
                    error: out.as_ref().err().map(|e| e.message.clone()),
                },
            );
            out
        };
        let source = source.to_owned();
        self.spawn_db(cx, work, move |this, out, cx| {
            match out {
                Some(Ok(value)) => {
                    let separator = this.redis_separator(&source);
                    match &edited {
                        Edited::Deleted(raw) => {
                            this.forget_redis_key(&source, db, raw);
                            for console in this.consoles.iter_mut().filter(|c| c.source == source) {
                                if console
                                    .redis_key
                                    .as_ref()
                                    .is_some_and(|v| v.db == db && &v.raw == raw)
                                {
                                    console.redis_key = None;
                                    console.result = None;
                                    console.all.clear();
                                    console.paging = None;
                                }
                            }
                            this.notice = Some("Key deleted".into());
                        }
                        Edited::Renamed(from, to) => {
                            if matches!(value, ::monocode_core::db::redis::RedisValue::Int(0)) {
                                this.notice = Some(
                                    "A key of that name already exists; nothing was renamed".into(),
                                );
                            } else if let Some(state) = this.redis_db_mut(&source, db) {
                                if let Some(k) = state.keys.iter_mut().find(|k| &k.raw == from) {
                                    k.raw = to.clone();
                                    k.name = core::key_text(to);
                                }
                                state.tree = build_tree(&state.keys, &separator);
                                for console in
                                    this.consoles.iter_mut().filter(|c| c.source == source)
                                {
                                    if let Some(view) = console.redis_key.as_mut()
                                        && view.db == db
                                        && &view.raw == from
                                    {
                                        view.raw = to.clone();
                                        view.name = core::key_text(to);
                                    }
                                    if let Some(page) =
                                        console.paging.as_mut().and_then(|p| p.redis.as_mut())
                                        && page.db == db
                                        && &page.raw == from
                                    {
                                        page.raw = to.clone();
                                    }
                                }
                                this.notice = Some("Key renamed".into());
                            }
                        }
                        Edited::Key(_) => this.notice = Some("Saved".into()),
                    }
                    // A console showing the key reads it again.
                    let shown = match &edited {
                        Edited::Key(raw) => Some(raw.clone()),
                        Edited::Renamed(_, to) => Some(to.clone()),
                        Edited::Deleted(_) => None,
                    };
                    if let Some(raw) = shown
                        && let Some(ix) = this.active_index()
                        && this.consoles[ix]
                            .redis_key
                            .as_ref()
                            .is_some_and(|v| v.db == db && v.raw == raw)
                        && let Some(key) = this
                            .redis_db(&source, db)
                            .and_then(|d| d.keys.iter().position(|k| k.raw == raw))
                    {
                        this.pending_reopen = Some((source.clone(), db, key));
                    }
                }
                Some(Err(error)) => this.notice = Some(error.message),
                None => {}
            }
            cx.notify();
        })
        .detach();
    }

    // ---- drawing ----

    /// The header above a key's value: type, TTL, size, encoding, format,
    /// and the edits.
    pub(super) fn redis_key_strip(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let console = &self.consoles[ix];
        let view = console.redis_key.clone()?;
        let writable = self.source(&console.source).is_some_and(|s| !s.read_only);
        let mut parts: Vec<String> = Vec::new();
        let kind = view.meta.as_ref().map(|m| m.kind.clone());
        if let Some(meta) = &view.meta {
            parts.push(match ttl_text(meta.ttl_ms) {
                Some(ttl) => format!("TTL {ttl}"),
                None => "no TTL".into(),
            });
            if let Some(n) = meta.length {
                parts.push(if meta.kind == "string" {
                    format!("{} bytes", thousands(n))
                } else {
                    format!("{} entries", thousands(n))
                });
            }
            if let Some(bytes) = meta.memory {
                parts.push(format!(
                    "{} in memory",
                    core::info::human_bytes(bytes as f64)
                ));
            }
            if let Some(encoding) = &meta.encoding {
                parts.push(encoding.clone());
            }
            if let Some(format) = meta.format {
                parts.push(format.label().into());
            }
        } else {
            parts.push("Loading…".into());
        }
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .h(px(20.))
                .px(px(8.))
                .rounded(px(4.))
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(11.))
                .text_color(content(0.75))
                .bg(content(0.06))
                .hover(|s| s.bg(content(0.12)))
                .child(label)
        };
        let is_string = kind.as_deref() == Some("string");
        let editable = is_string
            && view
                .meta
                .as_ref()
                .and_then(|m| m.format)
                .is_some_and(|f| matches!(f, core::Format::Text | core::Format::Json));
        let info = KeyInfo {
            raw: view.raw.clone(),
            name: view.name.clone(),
            kind: kind.clone().unwrap_or_default(),
            ttl_ms: view.meta.as_ref().map_or(-1, |m| m.ttl_ms),
        };
        let source = console.source.clone();
        let db = view.db;
        Some(
            div()
                .h(px(30.))
                .flex_shrink_0()
                .px(px(10.))
                .flex()
                .items_center()
                .gap(px(8.))
                .border_b_1()
                .border_color(content(0.07))
                .text_size(px(11.5))
                .when_some(kind, |d, kind| {
                    d.child(
                        div()
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .text_size(px(10.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(0xf87171))
                            .bg(gpui::Hsla::from(rgb(0xf87171)).opacity(0.15))
                            .child(kind),
                    )
                })
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family("monospace")
                        .text_color(content(0.9))
                        .child(view.name.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(content(0.45))
                        .child(format!("{} · {}", core::db_name(db), parts.join(" · "))),
                )
                .child(div().flex_1())
                .child(button("redis-key-reload", "Reload").on_click(cx.listener(
                    move |this, _, window, cx| {
                        if let Some(ix) = this.active_index() {
                            this.reload_key(ix, window, cx);
                        }
                    },
                )))
                .child(button("redis-key-copy", "Copy name").on_click(cx.listener({
                    let name = view.name.clone();
                    move |_, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(name.clone()))
                    }
                })))
                .when(writable && editable, |d| {
                    d.child(button("redis-key-edit", "Edit").on_click(cx.listener({
                        let (source, info) = (source.clone(), info.clone());
                        move |this, _, _, cx| this.ask_edit_string(&source, db, info.clone(), cx)
                    })))
                })
                .when(writable, |d| {
                    d.child(button("redis-key-ttl", "TTL").on_click(cx.listener({
                        let (source, info) = (source.clone(), info.clone());
                        move |this, _, window, cx| this.ask_ttl(&source, db, &info, window, cx)
                    })))
                    .child(button("redis-key-delete", "Delete").on_click(cx.listener({
                        let (source, info) = (source.clone(), info.clone());
                        move |this, _, _, cx| {
                            this.ask_delete_key(&source, db, &info, cx);
                            cx.notify();
                        }
                    })))
                })
                .into_any_element(),
        )
    }

    /// A string key's value, whole and pretty-printed when it is JSON
    /// (a pickle is shown as the JSON it decodes to).
    pub(super) fn redis_value_view(&self, ix: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let console = &self.consoles[ix];
        let view = console.redis_key.as_ref()?;
        let meta = view.meta.as_ref()?;
        if meta.kind != "string" || console.error.is_some() {
            return None;
        }
        let result = console.result.as_ref()?;
        if result.columns.len() != 1 || result.rows.len() != 1 {
            return None;
        }
        // Drawn once the text is ready for this very result.
        let (for_result, text, cut, shown) = view.text.clone()?;
        if for_result != Arc::as_ptr(result) as usize {
            return None;
        }
        Some(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("redis-string-value")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .p(px(12.))
                        .font_family("monospace")
                        .text_size(px(12.))
                        .text_color(content(0.9))
                        .child(text),
                )
                .when(cut, |d| {
                    d.child(
                        div()
                            .px(px(12.))
                            .py(px(4.))
                            .text_size(px(11.))
                            .text_color(content(0.45))
                            .child("Showing the first 200,000 characters."),
                    )
                })
                .child(div().px(px(12.)).pb(px(6.)).flex().child(
                    crate::project_settings::button("redis-string-copy", "Copy value").on_click(
                        cx.listener(move |_, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(shown.to_string()));
                        }),
                    ),
                ))
                .into_any_element(),
        )
    }

    /// Makes the drawn text of a string key's value (pretty JSON when it is
    /// JSON) once its result arrives, off the UI thread.
    pub(super) fn prepare_redis_text(&mut self, ix: usize, cx: &mut Context<Self>) {
        const CAP: usize = 200_000;
        let console = &self.consoles[ix];
        let Some(view) = console.redis_key.as_ref() else {
            return;
        };
        let string = view.meta.as_ref().is_some_and(|m| m.kind == "string");
        let Some(result) = console.result.clone().filter(|r| {
            string && r.columns.len() == 1 && r.rows.len() == 1 && console.error.is_none()
        }) else {
            return;
        };
        let Some(value) = result.rows[0][0].clone() else {
            return;
        };
        let for_result = Arc::as_ptr(&result) as usize;
        let (source, id) = (console.source.clone(), console.id);
        let work = async move {
            let shown = serde_json::from_str::<serde_json::Value>(&value)
                .ok()
                .filter(|v| v.is_object() || v.is_array())
                .and_then(|v| serde_json::to_string_pretty(&v).ok())
                .unwrap_or(value);
            let (drawn, cut) = match shown.char_indices().nth(CAP) {
                Some((at, _)) => (shown[..at].to_owned(), true),
                None => (shown.clone(), false),
            };
            (SharedString::from(drawn), cut, Arc::<str>::from(shown))
        };
        self.spawn_db(cx, work, move |this, out, cx| {
            let Some((drawn, cut, shown)) = out else {
                return;
            };
            if let Some(ix) = this.console_index(&source, id)
                && let Some(view) = this.consoles[ix].redis_key.as_mut()
            {
                view.text = Some((for_result, drawn, cut, shown));
                cx.notify();
            }
        })
        .detach();
    }

    pub(super) fn redis_overlays(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(prompt) = &self.redis_prompt {
            let card = modal::card().w(px(560.)).child(
                modal::card_body()
                    .gap(px(10.))
                    .child(modal::title(prompt.title.clone()))
                    .child(
                        div()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(content(0.12))
                            .bg(content(0.04))
                            .px_2()
                            .py(px(6.))
                            .when(
                                matches!(prompt.action, PromptAction::EditString { .. }),
                                |d| d.h(px(320.)),
                            )
                            .child(prompt.input.clone()),
                    )
                    .child(modal::body(prompt.hint.clone()))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                crate::project_settings::button("redis-prompt-cancel", "Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.cancel_redis_dialogs();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                modal::primary_button("redis-prompt-ok", "Apply")
                                    .on_click(cx.listener(|this, _, _, cx| this.submit_prompt(cx))),
                            ),
                    ),
            );
            return Some(
                modal::overlay("redis-prompt", card, {
                    let weak = cx.weak_entity();
                    move |_, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.cancel_redis_dialogs();
                            cx.notify();
                        });
                    }
                })
                .into_any_element(),
            );
        }
        let confirm = self.redis_confirm.as_ref()?;
        let card = modal::card().child(
            modal::card_body()
                .gap(px(10.))
                .child(modal::title(confirm.title.clone()))
                .child(modal::body(confirm.body.clone()))
                .when_some(confirm.expect.clone(), |d, expect| {
                    d.child(modal::body(format!(
                        "This is a production server. Type {expect} to confirm."
                    )))
                    .child(
                        div()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(0xf87171))
                            .bg(content(0.04))
                            .px_2()
                            .py(px(6.))
                            .child(self.confirm_input.clone()),
                    )
                })
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            crate::project_settings::button("redis-confirm-cancel", "Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.cancel_redis_dialogs();
                                    cx.notify();
                                })),
                        )
                        .child(
                            modal::danger_button("redis-confirm-ok", "Delete")
                                .on_click(cx.listener(|this, _, _, cx| this.confirm_redis(cx))),
                        ),
                ),
        );
        Some(
            modal::overlay("redis-confirm", card, {
                let weak = cx.weak_entity();
                move |_, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.cancel_redis_dialogs();
                        cx.notify();
                    });
                }
            })
            .into_any_element(),
        )
    }
}

/// What an edit changed, to update the tree after it.
enum Edited {
    Key(Vec<u8>),
    Renamed(Vec<u8>, Vec<u8>),
    Deleted(Vec<u8>),
}

// ---- console language ----

/// Colours: comments, the command name, quoted strings and numbers.
pub(super) fn analyse(text: &str) -> Analysis {
    let mut tokens = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let lead = body.len() - body.trim_start().len();
        if body.trim_start().starts_with('#') {
            tokens.push(Token {
                from: offset + lead,
                to: offset + body.len(),
                kind: COMMENT.into(),
            });
            offset += line.len();
            continue;
        }
        let bytes = body.as_bytes();
        let mut i = 0;
        let mut first = true;
        while i < bytes.len() {
            if bytes[i].is_ascii_whitespace() {
                i += 1;
                continue;
            }
            let start = i;
            let quote = matches!(bytes[i], b'"' | b'\'').then_some(bytes[i]);
            if let Some(q) = quote {
                i += 1;
                while i < bytes.len() && bytes[i] != q {
                    if bytes[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i = (i + 1).min(bytes.len());
            } else {
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
            }
            let word = &body[start..i];
            let kind = if quote.is_some() {
                Some(STRING)
            } else if first {
                Some(KEYWORD)
            } else if word.parse::<f64>().is_ok() || matches!(word, "-" | "+") {
                Some(NUMBER)
            } else {
                None
            };
            if let Some(kind) = kind {
                tokens.push(Token {
                    from: offset + start,
                    to: offset + i,
                    kind: kind.into(),
                });
            }
            first = false;
        }
        offset += line.len();
    }
    Analysis {
        tokens,
        ..Analysis::default()
    }
}

/// Command names at the start of a line; afterwards, keys the tree has
/// scanned in the database the console is in (`SELECT n` above, else the
/// source's).
pub(super) fn complete(
    catalog: &sql::Catalog,
    default_db: i64,
    text: &str,
    at: usize,
    explicit: bool,
) -> Vec<Completion> {
    let at = at.min(text.len());
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let before = &text[line_start..at];
    if before.trim_start().starts_with('#') {
        return Vec::new();
    }
    let start = before
        .rfind(|c: char| c.is_whitespace() || c == '"' || c == '\'')
        .map_or(0, |i| i + 1);
    let prefix = &before[start..];
    let from = line_start + start;
    let first_word = before[..start].trim().is_empty();
    if prefix.is_empty() && !explicit {
        return Vec::new();
    }
    let mut out = Vec::new();
    if first_word {
        let upper = prefix.to_ascii_uppercase();
        for name in core::commands::completion_names() {
            if name.starts_with(&upper) && name != upper {
                out.push(Completion {
                    label: name.clone(),
                    detail: String::new(),
                    kind: "keyword".into(),
                    from,
                    to: at,
                    cursor: name.len(),
                    insert: name,
                });
            }
        }
        return out;
    }
    let db = text[..line_start]
        .lines()
        .rev()
        .find_map(|line| {
            let mut words = line.split_whitespace();
            words
                .next()
                .filter(|w| w.eq_ignore_ascii_case("select"))
                .and(words.next())
                .and_then(core::db_index)
        })
        .unwrap_or(default_db);
    if let Some(keys) = catalog.schemas.get(&core::db_name(db)) {
        for (name, (_, details)) in keys
            .range(prefix.to_owned()..)
            .take_while(|(name, _)| name.starts_with(prefix))
            .take(200)
        {
            let insert = core::parse::quote(name.as_bytes());
            out.push(Completion {
                label: name.clone(),
                detail: details.first().map(|(_, t)| t.clone()).unwrap_or_default(),
                kind: "property".into(),
                from,
                to: at,
                cursor: insert.len(),
                insert,
            });
        }
    }
    out
}

#[cfg(test)]
mod redis_tests {
    use super::*;

    fn key(name: &str) -> KeyInfo {
        KeyInfo {
            raw: name.as_bytes().to_vec(),
            name: name.into(),
            kind: "string".into(),
            ttl_ms: -1,
        }
    }

    #[test]
    fn keys_fold_into_folders_at_the_separator() {
        let keys: Vec<KeyInfo> = [
            "user:2:name",
            "user:1",
            "session:x",
            "plain",
            "user:2:age",
            "odd:",
        ]
        .into_iter()
        .map(key)
        .collect();
        let tree = build_tree(&keys, ":");
        assert_eq!(tree.count, 6);
        assert_eq!(tree.folders.keys().collect::<Vec<_>>(), ["session", "user"]);
        let user = &tree.folders["user"];
        assert_eq!(user.count, 3);
        assert_eq!(user.folders["2"].count, 2);
        // Root keys sorted by name; `odd:` stays a key.
        let root: Vec<&str> = tree.keys.iter().map(|i| keys[*i].name.as_str()).collect();
        assert_eq!(root, ["odd:", "plain"]);
        assert!(build_tree(&keys, "").folders.is_empty());
    }

    #[test]
    fn folder_patterns_escape_globs_and_ttls_read_short() {
        assert_eq!(folder_pattern("user:"), "user:?*");
        assert_eq!(folder_pattern("a*b:"), "a\\*b:?*");
        assert_eq!(ttl_text(-1), None);
        assert_eq!(ttl_text(59_000).as_deref(), Some("59s"));
        assert_eq!(ttl_text(7_200_000).as_deref(), Some("2h"));
        assert_eq!(thousands(12345), "12,345");
    }

    #[test]
    fn colours_and_completion() {
        let a = analyse("# note\nHGETALL \"user:1\" 10\n");
        let kinds: Vec<&str> = a.tokens.iter().map(|t| t.kind.as_ref()).collect();
        assert_eq!(kinds, [COMMENT, KEYWORD, STRING, NUMBER]);
        let mut catalog = sql::Catalog::default();
        catalog.schemas.entry("db0".into()).or_default().insert(
            "user:1".into(),
            (TableKind::Table, vec![("type".into(), "hash".into())]),
        );
        let c = complete(&catalog, 0, "HGE", 3, false);
        assert!(c.iter().any(|c| c.label == "HGETALL"));
        let c = complete(&catalog, 0, "HGETALL us", 10, false);
        assert_eq!(c[0].insert, "user:1");
        assert_eq!(c[0].detail, "hash");
        assert!(complete(&catalog, 0, "SELECT 3\nGET us", 15, false).is_empty());
    }
}
