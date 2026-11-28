# The Redis app

Redis support in the Database view ([redis.md](redis.md)) puts Redis into the mould of SQL tools:
a console, a result grid, an object tree. Redis is a key–value store; what people who use it look
at is keys, their values, TTLs, memory and the server's live state. This document describes an
app made for Redis, adapting patterns common to Redis GUIs to this app's structure.

Status: implemented.

## 1. Research: common patterns

| Tool | Notable |
|---|---|
| Redis Insight (Redis's own tool) | Browser: list and tree views, grouping by namespace, type and pattern filters, CRUD for each type, value formatters (Unicode, JSON, MessagePack, HEX, ASCII), bulk delete by filter (showing the count first). Database Analysis: type distribution, memory, the biggest keys and namespaces, a TTL summary; samples 10,000 keys and extrapolates. Slow Log, Profiler (live commands), CLI/Workbench. Production and development labels, with type-to-confirm before destructive actions. |
| Tiny RDM | Loading keys with `SCAN` in segments (millions of keys), segmented loading and search inside collections, custom decoders (MessagePack, PHP, …), a command mode, slow log, live monitor, Pub/Sub, the client list. |
| Another Redis Desktop Manager | Tree view, memory analysis per folder, arrow-key navigation, search inside collections, JSON/MessagePack/Protobuf/Pickle/Java viewers, Gzip/Brotli/Deflate decompression, a hex view, read-only mode, slow log, monitor, subscribe, CLI. |

Sources: redis.io/docs/latest/develop/tools/insight, github.com/tiny-craft/tiny-rdm,
github.com/qishibo/AnotherRedisDesktopManager.

## 2. Fitting it into the app

| Decision | Choice | Why |
|---|---|---|
| Place | A new project app, **Redis** (`AppView::Redis`), beside Database and API | The pattern the API app was added with: a sidebar row, an icon on project rows, a view pane. |
| Sources | The Redis sources in the Database view's `datasources.json`; new ones are made with the same dialog | One list of connections, one keychain, the same tunnels and project assignment. The Database view's Redis console stays. |
| Connection | `monocode_core::db::redis::RedisConnection` (a multiplexed connection per database) | The existing core; Pub/Sub and MONITOR open connections of their own. |
| Large keyspaces | Always `SCAN`, 5,000 keys at a time, a virtual list | The server is not blocked and the UI does not stall. |
| Production | A **Production** flag on the source; destructive actions ask for the key or pattern to be typed | Redis Insight's pattern. The Read-only flag applies as well. |
| Agents | Not in this round | The same decision as in [redis.md](redis.md). |

## 3. Layout

```
┌───────────────────────────────────────────────────────────────────────────────┐
│ [● cache ▾] [db0 ▾]  PROD  read-only   Browser Dashboard Analysis …       ⟳  │
├──────────────────────────┬────────────────────────────────────────────────────┤
│ [filter: user:*    ] [⏷] │ HASH  user:42                     TTL 3h  1.2 KB   │
│ All String Hash List …   │ [Rename] [TTL] [Delete] [Copy]     listpack         │
│ GROUPS               [+] ├────────────────────────────────────────────────────┤
│ ▾ user  1,204            │ [filter entries…]                      [Add field] │
│     42           hash 3h │ FIELD          │ VALUE                    │ ✎ 🗑  │
│     43           string  │ name           │ Ada                      │       │
│ ▸ session  9,850         │ prefs          │ {"theme":"dark"}         │       │
│ 5,000 of 12,000 [more]   │                                                    │
├──────────────────────────┴────────────────────────────────────────────────────┤
│ >_ Command line (ctrl+`)                                                      │
└───────────────────────────────────────────────────────────────────────────────┘
```

Pages: **Browser · Dashboard · Analysis · Slow log · Clients · Pub/Sub · Monitor**, with the
command line as a drawer at the bottom.

### Browser
- The filter is a `MATCH` pattern (`user:*`); empty means every key. Type filter: All, String,
  Hash, List, Set, Sorted set, Stream, JSON. Tree or list; the tree folds at the source's
  separator (`:` by default).
- A counter of loaded and total keys; **Scan more** loads the next `SCAN` segment, the refresh
  button starts over.
- **+ Key**: type, name, first value, optional TTL.
- The key header: type, name, TTL (editable), length, memory, encoding; Rename, TTL/Persist,
  Delete, Copy name, Reload.
- The value, by type:
  - **string**: a decoder (Auto, Text, JSON, Pickle, Gzip/Zlib, MessagePack, Base64, Hex); text
    and JSON can be edited and are saved with `SET … KEEPTTL`.
  - **hash**: field · value, filtered with `HSCAN MATCH`; edit or delete a row, add a field.
  - **list**: index · value, by page with `LRANGE`; edit an item, add to the start or the end,
    delete an item.
  - **set**: members, filtered with `SSCAN`; add, delete.
  - **zset**: member · score, by page; add, change a score, delete.
  - **stream**: id and fields, newest first; add an entry (`XADD *`), delete one (`XDEL`).
  - **JSON (RedisJSON)**: `JSON.GET`; edited and saved with `JSON.SET $`.
  - Cells go through the decoder too (pickled hash fields and the like).

### Dashboard
- `INFO` every 2 seconds while the page is shown. Cards: version and mode, uptime, memory (used,
  maximum, peak), fragmentation, eviction policy, keys, clients, operations per second.
- Charts of the last five minutes: operations per second, memory used, clients, hit rate,
  network in and out (KB/s).
- A keyspace table, one row per database.

### Analysis
- **Analyse** samples the selected database (10,000 keys by default; 50,000 or every key): `SCAN`
  plus pipelined `TYPE`, `MEMORY USAGE` and `PTTL`. A sample smaller than the database is scaled
  up for the totals.
- The report: keys sampled and in total, measured and estimated memory, the type distribution
  (keys, memory), the biggest namespaces (by the first part of the name; memory and keys), the
  50 biggest keys, and how long keys live (no expiry, under an hour, a day, a week, longer).
- A namespace or key opens in the Browser.

### Slow log, Clients
- `SLOWLOG GET 128` (time, duration in µs, command, client), the threshold
  (`slowlog-log-slower-than`), Refresh, Clear (asks first).
- `CLIENT LIST` (address, name, database, age, idle time, last command); disconnect a client
  (asks first; on production the address has to be typed).

### Pub/Sub, Monitor
- Pub/Sub: active channels (`PUBSUB CHANNELS`), subscribing to patterns (`PSUBSCRIBE`, on a
  connection of its own), a live message log (time, channel, decoded message), Publish (counts
  as a write).
- Monitor: Start/Stop (`MONITOR`, on a connection of its own); the live command stream with a
  text filter, at most 5,000 lines kept; a warning that it slows the server; it stops when the
  page is left.

### Command line
- A drawer with a command line and its output (printed as redis-cli prints it), classified like
  the Database console (read-only refusals, confirmations for sweeping commands).

## 4. Core additions (`monocode-core/src/db/redis/`)

| File | Contents |
|---|---|
| `decode.rs` | Decoders: Auto, Text, JSON, Pickle, Gzip/Zlib/Deflate, MessagePack, Base64, Hex. Auto tries pickle, then compression, then UTF-8 (JSON pretty-printed), then hex. |
| `msgpack.rs` | MessagePack → JSON (nothing is run; depth and sizes are bounded). |
| `browse.rs` | Raw values, `HSCAN`/`SSCAN`/`ZSCAN` pages (with `MATCH`), `LRANGE`/`ZRANGE` slices, `XREVRANGE`, statistics, slow log, clients, channels. |
| `analysis.rs` | The sampled memory analysis and its groupings. |
| `bulk.rs` | Bulk delete, TTL and persist over a pattern (optionally of one type) or chosen keys. |
| `live.rs` | Pub/Sub and MONITOR streams (connections of their own, stopped by dropping them). |
| `tree.rs` | Folding keys at a separator and listing the rows (shared with the Database view). |
| `source.rs` | `DataSource::production` and `DataSource::key_groups`. |

## 5. UI (`monocode-gpui/src/redis_view/`)

`mod.rs` (the view, source and database pickers, pages, the shared list of key types),
`browser.rs`, `value.rs` (editors for each type), `groups.rs` (key groups and bulk actions),
`dashboard.rs` with `chart.rs`, `analysis.rs`, `server.rs` (slow log, clients), `live.rs`
(Pub/Sub, Monitor), `cli.rs`, `dialogs.rs` (forms, confirmations, type-to-confirm).

## 6. Implementation notes

- **One list of sources.** The Redis app reads `datasources.json`, and when it writes it reads
  the file again and changes only its own entry; the Database view then reloads the list
  (`DatabaseView::reload_sources`), so neither view writes over what the other saved. The dialog
  is the Database view's; opened from the Redis app, its kind is fixed and it has a
  **Production** switch.
- **Connection.** One `Connection` for the selected source; a generation counter grows with every
  connect and late answers for an older one are dropped. Pub/Sub and MONITOR run on connections
  of their own (`live.rs`) and stop when the view closes or the source changes.
- **Forms** stay open until the server accepts what they send (a name that is taken keeps the
  form open).
- **List items.** A list can shift (push/pop), so an item is deleted by its value, not its
  position (`LREM key 1 value`); an edit runs a small Lua script that sets the item only while it
  still holds the value that was read (`LINDEX` equals the old value → `LSET`), and otherwise
  fails with "the item changed".
- **Stale answers.** Every scan and value read carries an id; when the database, filter or key
  has changed meanwhile, the late answer is dropped. Menus keep the key itself, not its place in
  the list.
- **Pickles.** Shared and self-referencing objects are cut with `"<cycle>"` and the output is
  bounded at a million JSON values; big values are decoded once, off the UI thread.
- **Production** confirmations apply in the Database view too: deleting keys and folders, and
  sweeping console commands (`FLUSHDB`, …).
- **The command line** turns `SELECT n` into the view's database choice; other commands run in
  the selected database.

## 7. Key groups and bulk actions

A **group** is one of the following; the bar over the key list acts on the first that applies:

1. **Chosen keys**: ⌘/ctrl-click adds or removes a key, shift-click takes the range from the
   last clicked one, "Choose all shown" takes every loaded key that passes the filter.
2. **A saved group**: a name, a `MATCH` pattern and an optional type, saved with the source in
   `datasources.json` (`DataSource::key_groups`). Listed under "GROUPS" above the keys; a click
   scans its pattern, the context menu edits, removes or acts on it. Editing groups does not
   reconnect (`DataSource::same_connection`).
3. **The filter**: the pattern and type filter in use ("Save as group" keeps it).

Folders in the tree offer the same actions from their menu (pattern `folder:*`, with glob
characters escaped).

**Actions** (`monocode_core::db::redis::bulk`): Delete (`UNLINK`), Set TTL (`EXPIRE`), Remove TTL
(`PERSIST`), Copy names. The flow: (for a TTL, a form for the seconds) → a count with
`SCAN … TYPE` → a confirmation (on production, the pattern, or the count for chosen keys, has to
be typed) → pipelines of 500 keys with progress in the bar → a notice with the result and a new
scan. Pattern targets are scanned on the server, so they also cover keys the list has not
loaded. The core refuses bulk actions on a read-only source.

## 8. Testing

- `monocode-core`: collection pages, analysis, `PSUBSCRIBE` and `MONITOR` streams and bulk
  actions (a 1,200-key pattern with a type filter, chosen keys, read-only refusal) against a
  throwaway `redis-server`.
- `monocode-gpui`: the source list (Redis only, scoped to the project), key rows and the type
  filter, relisting rows when a folder opens, the order of chosen keys / group / filter for the
  bar, saving and removing groups, and command line output.
