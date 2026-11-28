# Redis — data sources in the Database view

**Redis** joins PostgreSQL and MongoDB as a third kind of data source in the Database view.
The goal is to see a cache from the app: browse keys, read values, run commands, watch the
server and, when needed, change things.

Status: implemented. Redis also has an app of its own, built on the same core and described in
[redis-view.md](redis-view.md).

## 1. Decisions

| Decision | Choice | Why |
|---|---|---|
| Place | `DbKind::Redis` in the Database view | The dialog, tunnels, footer, project assignment, consoles, grid, history and export already exist. |
| Driver | `redis` 1.x (`tokio-comp`), `MultiplexedConnection` | The stable release (2.0 is still a release candidate); runs on the shared tokio runtime. |
| Topology | Standalone servers only | Cluster, Sentinel and TLS are out of scope; remote servers are reached through a tunnel. |
| Credentials | Optional ACL user and password (kept in the keychain), `AUTH`; the default database comes from the `Database` field (0 when empty) | The same fields as the other kinds. |
| Read-only | Commands are classified on the client | Redis has no read-only session. A fixed list of read commands lives in `commands.rs`; anything else counts as a write and a read-only source refuses it. |
| Dangerous commands | Run after a confirmation | `FLUSHDB`, `FLUSHALL`, `KEYS`, `CONFIG SET`, `SHUTDOWN`, `DEBUG`, `SCRIPT FLUSH`, … go through the existing "sweeping write" confirmation (`vet`). |
| Listing keys | Always `SCAN` (`COUNT 1000`), never `KEYS` | It does not block a large cache. |
| Values | Text, JSON (pretty), Python pickle as JSON, other bytes as `\xHH` | Caches such as Flask-Caching (`!` + pickle) and Django keep pickled values. Pickles are read without running them: globals and calls stay data (`{"__class__": …}`); `datetime`, `date`, `time`, `timedelta`, `Decimal`, `UUID`, `OrderedDict`, `set` and `bytes` are shown as values. |
| Limits | The existing row limit (500, adjustable) | Collections are read page by page with `HSCAN` / `SSCAN` / `LRANGE` / `ZRANGE` / `XRANGE`. |
| Agents | Redis sources are not offered to agents yet | `monocode_db` support is left for later. |

## 2. Scope

**Connection.** New data source → Redis: Name, Host, Port (6379), User (optional), Password,
Database (0), Read-only, Production, Color, Comment, a tunnel and the **key separator**
(default `:`). Test Connection runs `PING` and shows the server's version.

**Tree.**
```
▾ cache
  ▸ Consoles
  ▸ Server
  ▾ db0 · 12,000 keys
    ▾ user · 1,204
        42             hash · 3h
        43             string
    ▸ session · 9,850
      config           string
      Load more keys   5,000 of 12,000
  ▸ db3 · 12 keys
```
- Only databases that hold keys, and the default one, are listed; "Show empty databases" in the
  context menu lists the rest.
- Keys are folded into folders at the separator; a folder shows its key count, a key its type
  and TTL.
- `SCAN` loads the first 5,000 keys, then **Load more keys**. "Filter keys…" on a database
  restarts the scan with a `MATCH` pattern (`user:*`).

**Opening a key** shows a header (type, TTL, `MEMORY USAGE`, encoding, length) above its value:

| Type | Shown as |
|---|---|
| string | the whole value (pretty JSON, text or hex) |
| hash | `field` · `value` (`HGETALL`, or `HSCAN` above 10,000 fields) |
| list | `index` · `value` (`LRANGE`, by page) |
| set | `member` (`SMEMBERS`, or `SSCAN` above 10,000 members) |
| zset | `member` · `score` (`ZRANGE … WITHSCORES`, by page) |
| stream | `id` · `field` · `value` (`XRANGE … COUNT`) |
| module types (RedisJSON, …) | `JSON.GET`, or the type's name |

**Console.** redis-cli syntax: one command per line, `"…"` (with escapes) and `'…'` quotes, a line
starting with `#` is a comment. `Cmd+Enter` runs the line at the cursor, `Cmd+Shift+Enter` runs
them all. Replies become grids: a string → `value`; an integer → `integer`; an array → `#` ·
`value`; pairs such as `HGETALL` or `CONFIG GET` and RESP3 maps → `field` · `value`; nil → `NULL`;
an error → the error panel. Colours for command names, strings and numbers; completion of
command names and scanned key names. `Esc` stops a blocking command (`BLPOP`, …) by dropping its
connection.

**Server.** A **Server** node lists Overview (`INFO`, with a summary of version, uptime, memory,
eviction policy, clients, operations per second, hit rate and keys), Slow log, Clients,
Configuration and Memory.

**Edits** (on sources that are not read-only):
- Key menu: Delete, Rename, Set TTL / Persist, Copy key, Command to console; Edit value for
  text and JSON strings (`SET … KEEPTTL`).
- Folder menu: "Delete keys in folder…" counts the keys with `SCAN`, asks, then `UNLINK`s them.
- On a **Production** source, deleting a key or a folder, and sweeping console commands, ask for
  the key, pattern or command to be typed.
- Every edit is written to the history.

### Later
- Agent access through `monocode_db` (read-only commands, key scans).
- Cluster, Sentinel, TLS.
- Finding Redis servers with "Find existing connections".

## 3. Architecture

```
crates/monocode-core/src/db/redis/
  mod.rs        RedisConnection: connect (AUTH, SELECT), execute, cancel, version,
                databases, scan, key_meta, key statements
  parse.rs      redis-cli tokenizer, splitting into lines, at_cursor
  commands.rs   reads, writes and commands that ask first; commands a console refuses
  reply.rs      redis::Value → QueryResult; bytes → text / hex; JSON detection
  pickle.rs     a small stack machine that reads a pickle into JSON without running it
  info.rs       INFO parsing and its summary
  tree.rs       folding keys at a separator, and listing the folded rows
  tests.rs

crates/monocode-core/src/db/conn.rs    Connection::Redis(RedisConnection)
crates/monocode-core/src/db/source.rs  DbKind::Redis (6379, ".redis", "#"), key_separator,
                                        production, key_groups
crates/monocode-core/src/db_bridge.rs  Redis sources are hidden from agents

crates/monocode-gpui/src/database/redis.rs  tree rows, menus, the key header and string view,
                                             edits, console colours and completion
crates/monocode-gpui/src/database.rs        TreeRow: RedisServer, RedisDb, RedisFolder,
                                             RedisKey, RedisMore
crates/monocode-gpui/src/database/dialog.rs the Redis fields
```

All Redis work runs on the tokio runtime; the GPUI thread only receives results (the same
pattern as the other kinds). The key tree is kept in memory; scans are lazy and run only for
databases that are opened.

## 4. Implementation notes

- **A connection per database.** `RedisConnection` keeps one multiplexed connection for each
  database it uses. `SELECT n` on a line of its own changes where that console's later commands
  go, as in redis-cli; the `SELECT n` a key page starts with lasts only for that page, so the
  console's database does not change. The tree can scan while a console works in another
  database.
- **Cancelling.** `Esc` drops the running command and its database's connection (so a blocking
  `BLPOP` does not hold it); the next command reconnects.
- **Refused in a console.** The `SUBSCRIBE` family, `MONITOR`, `SYNC`, `MULTI`/`EXEC`, `AUTH`,
  `HELLO`, `QUIT`, `RESET`: they hold or change the connection.
- **Stale answers.** A database's scan carries an id; an answer for an older scan (another
  filter, a rescan) is dropped. Key menus keep the key itself, not its place in the list.
- **Values.** A string's text (pretty JSON when it is JSON) is made once per result, off the UI
  thread.
- **Agents.** `db_bridge` does not list Redis sources, and the dialog hides the Agents row.

## 5. Testing

- Unit (`monocode-core`): the tokenizer (quotes, escapes, comments), replies → `QueryResult`,
  classification, `INFO` parsing, folding and listing keys, pickles (including shared and
  self-referencing objects).
- Integration: with `MONOCODE_TEST_REDIS=host:port`, the tests connect to a real server and
  check commands, `SCAN`, key details, cancelling, `SELECT`, read-only refusals and bulk
  actions. Use a throwaway `redis-server` (its own port and directory): the tests write to and
  flush databases 12–15 of it.
- `monocode-gpui`: Redis tree rows, menus, key pages, and the typed confirmation on a production
  source.
