# Database (PostgreSQL) — implementation plan

A **Database** view for SOCode, following the same pattern as Inbox / Notes /
Automations in the left menu. PostgreSQL only. The interface layout comes from
IntelliJ's Database tool (where openidea took it from too): the data source tree
on the left, the SQL console at the top right, the result grid at the bottom right.

Status: implemented (PostgreSQL, MongoDB, tunnels, footer, `monocode_db` MCP). Branch `AK/monocode_enhancements`.

## 1. Decisions and their reasons

| Decision | Choice | Why |
|---|---|---|
| Driver | `tokio-postgres` (start with `NoTls`) | `simple_query` returns every value as text, no type-based decoding; server-side cancel with `CancelToken`; a much lighter build than sqlx. |
| Connection source | SOCode's own list; it opens the tunnel itself too (§14) | The work of dbports and SOCket was brought in with Rust: the tunnel definition is part of the data source, no dependency on an external tool. Existing dbports / SOCket / shell definitions are imported. |
| Taken from openidea | model (`source.rs`), `split.rs`, introspection SQL, the `QueryResult` shape, the interface layout | The UI (React) and the driver layer (`conn.rs`, multi-driver sqlx) are not taken. Reference commit: openidea `f665beb1`. |
| Password | the operating system keychain (`keyring`, already a dependency) | Same as openidea; no plain text in files. |
| Storage | global (application data directory) | Databases are used independently of projects. A project tag comes later. |
| Console | N consoles per data source, **each console with its own connection** | The IntelliJ model: a long query does not block another console; `SET`, temporary tables and transactions are isolated per console. |
| Read-only | a data source flag, enforced in the session with `default_transaction_read_only=on` | Same discipline as in the dbports MCP; the default for a new source is **on**. |
| Row limit | 500 (configurable: 100 / 500 / 1000 / 5000) | For the grid and for memory. "There is more" is shown with `has_more`. |

## 2. Scope

### MVP (this plan)
- Database in the left menu; `AppView::Database`.
- Add / edit / delete a data source / **Test Connection**; the password goes in the keychain.
- Connect; tree: data source → schema → table/view/materialized view → column.
  Lazy loading, refresh per node.
- Multiple consoles per data source (tabs), console texts persisted on disk.
- Run: the statement under the cursor or the selection (`Cmd+Enter`), the whole script in order
  (`Cmd+Shift+Enter`); cancel (`Esc` / Stop button); row limit.
- Result grid: virtual scrolling (vertical), horizontal scrolling, column width, NULL,
  select cell + copy, copy row, double-click → preview (JSON pretty-print).
  Drag a column header's right edge to size the column; double-click the edge to fit
  the column to its loaded values. The same columns shown again (next page, a sort,
  the statement run again) keep their widths.
- Status line: time (first response / total), row count, "there is more",
  affected rows, error (message + detail + hint + position; the position is marked in the editor).
- Read-only flag.

### Round 2
- Double-click a table → paged data view (`SELECT * ... LIMIT/OFFSET`, sorting).
- DDL view (table, view, function).
- Query history (per data source, date + text).
- A "Writes" switch per console (reconnects if the source allows it).
- Multiple result tabs per console.
- `EXPLAIN (FORMAT JSON)` tree view (openidea `plan.rs`).
- Export as CSV / JSON / INSERT.
- TLS (`rustls`), SSH tunnel, SQL completion (with schema information), row editing inside a table.
- Project tag: show a source only in certain projects.

### Out of scope
MySQL / SQLite / SQL Server / ClickHouse; schema editing (generating DDL); SOCket's pod / deploy / frontend side.

## 3. Architecture

```
crates/monocode-core/src/db/
  mod.rs          pub API: DataSource, Console*, QueryResult, DbError, Introspection
  source.rs       DataSource model, reading/writing datasources.json, keyring
  split.rs        statement splitter (from openidea; byte offset)
  conn.rs         tokio-postgres wrapper: Connection, execute, cancel, timing
  introspect.rs   pg_catalog queries → Schema / Table / Column
  consoles.rs     storing console texts on disk
  runtime.rs      shared tokio runtime (the OnceLock pattern in mobile/host.rs, generalized)

crates/monocode-gpui/src/database.rs        AppView body: layout, dividers, events
crates/monocode-gpui/src/database/
  tree.rs         left tree (uniform_list), context menu
  console.rs      tab strip + Input::editor + toolbar (Run, Stop, limit, read-only badge)
  grid.rs         result grid
  status.rs       status line and error panel
  preview.rs      cell preview (JSON / long text)
  source_dialog.rs  data source dialog
  state.rs        UI state (widths, open consoles, selected node) → db/state.json
```

### Threading model
- All DB work runs on the tokio runtime (`monocode_core::db::runtime()`) and never touches the GPUI thread.
- The GPUI side receives the result with `cx.background_executor().spawn` + `async_channel` and
  writes it to the model with `this.update(cx, …)`; the pattern from Inbox (`inbox.rs:272`).
- Each console's `Connection` object lives on the tokio side; GPUI only holds
  `ConsoleHandle { id, cancel: CancelToken, tx }`.

## 4. Data model

```rust
pub struct DataSource {
    pub id: String,            // uuid
    pub name: String,          // "socradar@prod"
    pub host: String,          // 127.0.0.1
    pub port: u16,             // 5400
    pub database: String,
    pub user: String,
    pub save_password: bool,   // keep in the keyring
    pub read_only: bool,       // default_transaction_read_only=on
    pub color: Option<DbColor>,// tab/badge color (e.g. red for prod)
    pub comment: String,
    pub application_name: String, // default "SOCode"
    pub statement_timeout_ms: Option<u32>,
    pub search_path: Option<String>,
}

pub struct Console { pub id: u32, pub source: String, pub title: String, pub text: String }

pub struct ResultColumn { pub name: String } // simple protocol sends no type info; the grid infers JSON / numbers from the text
pub struct QueryResult {
    pub statement: String,
    pub columns: Vec<ResultColumn>,
    pub rows: Vec<Vec<Option<String>>>, // None = NULL
    pub affected: Option<u64>,
    pub has_more: bool,
    pub execution_ms: f64,  // until the first response
    pub elapsed_ms: f64,    // total
}

pub struct DbError {
    pub message: String, pub detail: Option<String>, pub hint: Option<String>,
    pub position: Option<usize>, // byte offset within the statement
    pub code: Option<String>,    // SQLSTATE
    pub cancelled: bool,
}
```

Tree nodes: `Source → Consoles / Schemas → Schema → Tables | Views | MatViews → Table → Columns → Column`.
Column: name, type, nullable, default, PK marker.

## 5. Storage

Root: `~/Library/Application Support/com.monocode.desktop/db/`

| File | Contents |
|---|---|
| `datasources.json` | `Vec<DataSource>` (no passwords) |
| `consoles/<source-id>/<n>.sql` | console text; the title comes from the file name or the first comment line |
| `state.json` | open consoles, active tab, tree width, editor/grid divider ratio, selected node, last row limit |

Keyring: service `com.monocode.db`, account = `source-id`. If `save_password=false`, the password
is kept only in memory and is asked for again after the app is closed.

Write rule: files are written atomically (tmp + rename), the same way as `preferences.rs`.

## 6. Driver layer (`db/conn.rs`)

- Connection: `tokio_postgres::Config` ← host, port, user, password, dbname,
  `application_name`, `options = -c default_transaction_read_only=on [-c statement_timeout=…] [-c search_path=…]`.
  `NoTls`. The connection task (`connection.await`) is spawned on the runtime; when it drops, the console becomes "disconnected",
  and the next run reconnects.
- Running: `client.simple_query(sql)` → `SimpleQueryMessage::{Row, CommandComplete, RowDescription}`.
  Rows are text; NULL is `None`. Reading stops once `max_rows` is reached (`has_more=true`); the remaining
  messages are discarded or the query is cancelled (cancelling is cheaper for large results).
- The simple protocol carries no column types (`SimpleColumn` carries only the name); the grid infers alignment and the JSON preview from the cell text. The types of table columns are known from introspection.
- Cancel: `client.cancel_token()` is stored per console; `Esc` → `cancel_query(NoTls)`.
  The server returns `57014 query_canceled`; it is marked with `cancelled=true`.
- Timing: `execution_ms` when the first message arrives, `elapsed_ms` at the last message.
- Error: `tokio_postgres::Error::as_db_error()` → message, detail, hint, position (character → byte),
  SQLSTATE. The position is added to the start of the executed statement in the editor and marked.
- Multiple statements: `split.rs` splits them; `Cmd+Shift+Enter` runs them in order and stops at the first error.
  Each statement produces its own `QueryResult`; in the MVP only the last one is in the grid, the earlier ones are
  summarized in the status line (round 2: result tabs).

`split.rs` changes: byte offsets instead of UTF-16; Postgres rules only
(`$$ … $$`, `$tag$`, `--`, `/* */`, `'…'`, `"…"`, `E'…'`).

## 7. Introspection (`db/introspect.rs`)

All through `pg_catalog`, faster than `information_schema`:

- Schemas: `pg_namespace` (`pg_catalog`, `information_schema`, `pg_toast*` hidden; shown with "Show system schemas").
- Tables: `pg_class` + `relkind in ('r','p','v','m','f')`, comments via `pg_description`.
- Columns: `pg_attribute` + `format_type` + `pg_attrdef` + `pg_index` for the PK.
- Row count estimate: `reltuples` (dimmed next to the table in the tree).

Loading happens when a node is expanded; the result stays in memory, with "Refresh" in the node's context menu.
Introspection does not use the console connection; a separate "meta" connection is opened per data source
(so as not to affect the transactions in the consoles).

## 8. Interface

### Layout
```
┌──────────────┬─────────────────────────────────────────┐
│ Data sources │ [socradar@prod · 1] [· 2] [+]            │
│ ▸ socradar@… │ ▶ Run  ■ Stop   limit [500 ▾]  ● read-only│
│   ▸ Consoles │ SELECT …                                  │
│   ▸ public   │                                           │
│     ▸ tables ├──────────────────────────── (divider) ────┤
│ ▸ jarvis@…   │ id │ name   │ payload (jsonb)   │ created │
│              │ 1  │ …      │ {"a":1,"b":[…     │ 2026-…  │
│   [+ Add]    ├─────────────────────────────────────────┤
│              │ 500 rows (more) · 12 ms / 180 ms          │
└──────────────┴─────────────────────────────────────────┘
```
- The left width and the editor/grid ratio are draggable; the `diff_tree_width` pattern from Inbox
  (`inbox/ui.rs:2379`) and `shell.rs` `ResizeTarget`.
- Console tabs belong to the selected data source. When the data source changes, the tab strip changes;
  each console keeps its last result.

### Tree (`tree.rs`)
`uniform_list`; per node an icon, the name, and a dimmed type/count. Context menu: Connect / Disconnect,
New console, Refresh, Edit, Remove. The data source color is shown as a dot before the name.

### Console (`console.rs`)
- Editor `Input::editor` + `set_editor_path("<n>.sql")`; there is no tree-sitter for SQL, the `syntax.rs`
  syntect fallback (`.sql`) highlights it. To verify: whether the fallback is triggered this way.
- `Cmd+Enter`: the selection if there is one; otherwise, via `split`, the statement the cursor is in.
  The running statement is marked in the editor with a dimmed background.
- Toolbar: Run, Stop (only while running), limit selector, read-only badge, connection status.
- Console text is written to disk with a 500 ms debounce; when a tab is closed the file is deleted (with confirmation).

### Grid (`grid.rs`)
- Rows are a `uniform_list`; fixed row height of 22 px. Horizontal scrolling is an outer `overflow_x_scroll`.
- Column width: measured from the first 100 rows and the header, min 60 / max 400 px; draggable from the header edge.
- Cell text is **a single line, ≤ 200 characters**, `\n` → `⏎`; shaping is applied only to this short text.
  The full value stays in `rows`.
- NULL as a dimmed italic `NULL`; numeric types (`int*`, `numeric`, `float*`) right-aligned; `bool` as is.
- Click: select cell; `Cmd+C`: cell (full value); `Shift+Cmd+C`: row as TSV; click a header: select column.
- Double-click / `Space`: preview panel. For `json`/`jsonb`, pretty-printed with `serde_json` and highlighted
  with syntect; everything else as plain, monospace, scrollable text.
- The type name as a tooltip on the column header.

### Status line and error (`status.rs`)
Left: result summary. Right: timings. Error: a red panel, message + detail + hint; if there is a `position`,
the corresponding location in the editor is underlined and clicking moves the cursor there.

### Data source dialog (`source_dialog.rs`)
Fields: Name, Host, Port, Database, User, Password (save in keychain ☐), Read-only ☑,
Color, Comment; Advanced: application_name, statement_timeout, search_path.
**Test Connection**: connects, runs `SELECT version()`, and shows the result or the error in the dialog.
With `modal::overlay`; the Commit dialog pattern.

### Keyboard
| Shortcut | Action |
|---|---|
| `Cmd+Enter` | run the statement / selection |
| `Cmd+Shift+Enter` | the whole script |
| `Esc` | cancel the running query (while the editor has focus) |
| `Cmd+T` | new console (while the Database view is active) |
| `Cmd+W` | close the console |
| `Cmd+C` / `Shift+Cmd+C` | copy cell / row |
| `Cmd+R` | refresh the selected tree node |

## 9. Performance rules
- No DB calls on the GPUI thread; everything runs on the runtime, results come through a channel.
- The text given to the grid is always truncated; even 500 rows × 50 columns do not exceed the shaping budget.
- The result is an `Arc<QueryResult>`; switching tabs makes no copy.
- Tree nodes are lazy; no query is sent for a collapsed schema.
- Hang watchdog (`STALL = 2s`) violations are tracked with `frames.log`; a measurement is taken when the grid first opens.

## 10. Security
- The password is never logged and is masked in `Debug` output; `datasources.json` contains no passwords.
- Read-only is on by default for a new source; turning it off is a deliberate choice in the dialog.
- Console files are 0600.
- `Test Connection` and connection errors show the raw server message; it does not contain the password.

## 11. Work packages

Each package is a separate commit; the next one does not start until the build + clippy + related tests pass.
Push only when asked.

| # | Package | Output | Estimate |
|---|---|---|---|
| 1 | `db/runtime.rs`, `db/source.rs`, `datasources.json`, keyring | model + storage, unit tests | ½ session |
| 2 | port `db/split.rs` (byte offset, Postgres rules) | tests adapted from openidea | ¼ |
| 3 | `db/conn.rs`: connect, `simple_query`, limit, cancel, timing, error | integration tests (if `MONOCODE_TEST_PG_URL` is set) | ¾ |
| 4 | `db/introspect.rs` | schema/table/column; integration test | ½ |
| 5 | `AppView::Database`, sidebar item, empty body, `state.json` | the view opens; gpui test | ½ |
| 6 | Data source dialog + Test Connection | a source can be added | ¾ |
| 7 | Tree + connect/disconnect + lazy loading | the tree can be browsed | ¾ |
| 8 | Console tabs + editor + Run/Stop + writing to disk | queries run, results still raw | 1 |
| 9 | Grid + status line + error panel | MVP visible | 1–1½ |
| 10 | Preview panel, copying, shortcuts, polish | MVP done | ½ |

Total ≈ 6–7 sessions. Packages 1–4 are independent of the interface, 5–10 go in order.

## 12. Tests
- `monocode-core`: split (dollar quoting, comments, `;` inside strings), config generation
  (the read-only option line), error mapping (position byte conversion), `datasources.json` round trip,
  keyring (macOS only; not `#[ignore]`, but skipped if there is no keychain).
- Integration: if `MONOCODE_TEST_PG_URL` is set, execute / limit / cancel / introspection against a real
  Postgres; otherwise the test is skipped (not in CI).
- `monocode-gpui`: the Database item in the sidebar, opening/closing the view, adding/closing consoles,
  the grid rendering 500 rows virtually (`uniform_list` item count), the truncation rule.

## 13. Open questions
1. Postgres for local testing: can I use `postgres:16` with Docker, or a temporary cluster with `pg_ctl`?
   (This decides how the integration tests will run.)
2. Do you want a default `statement_timeout` on prod sources (e.g. 60 s)? It prevents running a heavy
   query by accident; cancel already exists.
3. Console tab titles: `socradar@prod · 1`, or the `-- title` comment on the first line?
   My suggestion: the comment if there is one, otherwise the number.

## 14. Tunnels, footer and agents (`monocode_db`)

The database side of LocalDBPortManager (dbports) and SOCket was brought in with Rust.

### Tunnel (`monocode-core/src/db/tunnel.rs`)
- `DataSource.tunnel: Option<Tunnel>` — `alloydb` | `cloudsql` | `kubectl` (port-forward) | `custom` (`sh -c`).
  The local port is the source's `port`, the host is loopback. Sources that share the same port use the same tunnel; state is kept per port.
- The proxy starts in an independent session (setsid) and stays open even if SOCode quits. Status comes from a single `lsof` call:
  running / opening / failed (the last line of the log, with gcloud sign-in hints) / port taken by something else.
- `Connection::connect` opens the tunnel first if the port is not listening (`conn::set_tunnel_dir`): the console, the tree, Test Connection
  and the agents all go through the same path. A lock file per port prevents opening the same tunnel twice.
- Files: `<data>/db/tunnels/{logs,pids,locks}`.

### Footer (`shell/database_footer.rs`)
- **Databases** to the left of the branch button: the project's sources, a colored dot for the best status
  (green connected, blue tunnel open, yellow opening, red error, orange port taken by something else), a bot icon while an agent is running.
- Menu: per source the status + port + agent call count + MCP badge (`off` / `ro` / `rw`); in the submenu
  Connect/Disconnect, Open in Database, Open/Stop tunnel, tunnel log, copy command, Agents: Off/Read/Read & write, Edit.
- **Find existing connections…** (`db/discover.rs`): dbports (`connections.yaml` + `databases.yaml`, with users and
  passwords), SOCket (`~/.config/socradar-socket/connections.json`), aliases / functions in `~/.zshrc` and other startup files
  (with SOCket's rules: `source` is followed one level deep, lines containing passwords/tokens are skipped) and
  the proxies / port-forwards running at that moment. Those already registered are filtered out; the found ones are checked and added in one go,
  and the passwords go to the keychain.
- Status is polled: every 1 s while something is opening, every 3 s while there is a tunnel, otherwise every 10 s; the footer is redrawn only when what it shows changes.

### Agents (`monocode-core/src/db_bridge.rs`)
- A built-in MCP added to the session automatically, like `monocode_code`: the `db-mcp` stdio subcommand, a token per session.
  Calls run inside the app, with the existing `Connection` layer.
- Tools: `db_list_sources`, `db_list_databases`, `db_list_schemas`, `db_list_tables`, `db_describe_table`,
  `db_search`, `db_query`, `db_explain`, `db_execute`. PostgreSQL and MongoDB (the Mongo console's shell syntax).
- Reads always run in a read-only session (Postgres `default_transaction_read_only`, Mongo rejects write methods),
  a single statement, limited in rows / time / size. `db_execute` works only on **Read & write** sources and is not in the allow list:
  the provider asks the user every time.
- The agent sees only the sources in the session's project with `mcp != off`. Passwords: from the keychain or entered during this run.
- Every agent statement lands in the source's **Agent** console with its result; the user's own console stays in front.
  Audit log: `<data>/db/mcp-audit.jsonl`.
