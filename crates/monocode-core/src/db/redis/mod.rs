//! Redis data sources: one standalone server, its numbered databases, keys
//! found with `SCAN` (never `KEYS`), and a console that speaks redis-cli.
//!
//! A [`RedisConnection`] keeps one multiplexed connection per database it
//! has used, so `SELECT` in a console only changes which one its commands go
//! to, and the tree can scan `db3` while a console works in `db0`. Redis has
//! no read-only session: a read-only source refuses commands
//! [`commands::assess`] does not know to be reads.

pub mod analysis;
pub mod browse;
pub mod bulk;
pub mod commands;
pub mod decode;
pub mod info;
pub mod live;
pub mod msgpack;
pub mod parse;
pub mod pickle;
pub mod reply;
#[cfg(test)]
mod tests;
pub mod tree;

pub use ::redis::Value as RedisValue;
pub use commands::{assess, Assessment};
pub use reply::Format;

use super::conn::{DbError, QueryResult};
use super::source::DataSource;
use ::redis::aio::MultiplexedConnection;
use ::redis::{
    AsyncConnectionConfig, ConnectionAddr, IntoConnectionInfo, RedisConnectionInfo, Value,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::{Duration, Instant};

/// A key found by a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInfo {
    /// The key's bytes, for commands.
    pub raw: Vec<u8>,
    /// How it reads: UTF-8 as it is, other bytes escaped.
    pub name: String,
    /// `TYPE`: string, hash, list, set, zset, stream, or a module type.
    pub kind: String,
    /// `PTTL`: milliseconds left, -1 without expiry.
    pub ttl_ms: i64,
}

/// One round of scanning.
#[derive(Debug, Clone, Default)]
pub struct ScanPage {
    /// Where the next round starts; 0 when the scan is complete.
    pub cursor: u64,
    pub keys: Vec<KeyInfo>,
}

/// What the key header shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyMeta {
    pub kind: String,
    pub ttl_ms: i64,
    /// Characters (bytes) of a string, entries of anything else.
    pub length: Option<u64>,
    /// `MEMORY USAGE`, in bytes.
    pub memory: Option<u64>,
    /// `OBJECT ENCODING`.
    pub encoding: Option<String>,
    /// For strings: how the value is stored.
    pub format: Option<Format>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Database {
    pub index: i64,
    pub keys: u64,
    pub expires: u64,
}

/// `db3` → 3. The source's `database` field also takes a bare number.
pub fn db_index(name: &str) -> Option<i64> {
    let name = name.trim();
    name.strip_prefix("db").unwrap_or(name).parse().ok()
}

pub fn db_name(index: i64) -> String {
    format!("db{index}")
}

/// The database a source opens in.
pub fn default_db(source: &DataSource) -> i64 {
    db_index(&source.database).unwrap_or(0)
}

/// The separator keys are grouped by in the tree.
pub fn separator(source: &DataSource) -> String {
    if source.key_separator.is_empty() {
        ":".into()
    } else {
        source.key_separator.clone()
    }
}

/// A key as it reads in the tree and grid.
pub fn key_text(raw: &[u8]) -> String {
    match std::str::from_utf8(raw) {
        Ok(text) => text.to_owned(),
        Err(_) => parse::escape(raw),
    }
}

/// A key's bytes from text a user edited, read the way [`key_text`] wrote
/// the key: a key that was not UTF-8 is shown escaped (`\xff`), so its new
/// name is unescaped too; any other key's name is the text itself.
pub fn key_from_text(text: &str, original: &[u8]) -> Vec<u8> {
    if std::str::from_utf8(original).is_ok() {
        text.as_bytes().to_vec()
    } else {
        parse::unescape(text)
    }
}

/// Above this many entries a hash or set is scanned instead of read whole.
pub const WHOLE_LIMIT: u64 = 10_000;

/// The console line that shows a key's value: `GET`, `HGETALL`, a page of
/// `LRANGE` / `ZRANGE`, … `length` decides between reading a hash or set
/// whole and scanning its first entries.
pub fn key_statement(
    kind: &str,
    key: &[u8],
    length: Option<u64>,
    offset: usize,
    limit: usize,
) -> String {
    let k = parse::quote(key);
    let big = length.is_some_and(|n| n > WHOLE_LIMIT);
    let last = offset + limit.max(1) - 1;
    match kind {
        "string" => format!("GET {k}"),
        "hash" if big => format!("HSCAN {k} 0 COUNT 1000"),
        "hash" => format!("HGETALL {k}"),
        "list" => format!("LRANGE {k} {offset} {last}"),
        "set" if big => format!("SSCAN {k} 0 COUNT 1000"),
        "set" => format!("SMEMBERS {k}"),
        "zset" => format!("ZRANGE {k} {offset} {last} WITHSCORES"),
        "stream" => format!("XRANGE {k} - + COUNT {limit}"),
        "ReJSON-RL" => format!("JSON.GET {k}"),
        _ => format!("TYPE {k}"),
    }
}

/// The console line that reads a key's whole value, for exporting it.
pub fn key_statement_all(kind: &str, key: &[u8], length: Option<u64>) -> String {
    let k = parse::quote(key);
    match kind {
        "list" => format!("LRANGE {k} 0 -1"),
        "zset" => format!("ZRANGE {k} 0 -1 WITHSCORES"),
        "stream" => format!("XRANGE {k} - +"),
        // Whole, however big: an export asks for every entry.
        "hash" => format!("HGETALL {k}"),
        "set" => format!("SMEMBERS {k}"),
        _ => key_statement(kind, key, length, 0, 1),
    }
}

/// Whether a key's value is read page by page (by offset).
pub fn pages(kind: &str) -> bool {
    matches!(kind, "list" | "zset")
}

pub struct RedisConnection {
    base: ::redis::ConnectionInfo,
    settings: RedisConnectionInfo,
    response_timeout: Duration,
    default_db: i64,
    /// The database a console's commands go to (`SELECT` changes it).
    current: AtomicI64,
    read_only: bool,
    conns: tokio::sync::Mutex<HashMap<i64, MultiplexedConnection>>,
    cancel: tokio::sync::Notify,
    closed: AtomicBool,
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Without the source's statement timeout: long enough for big replies,
/// short enough that a blocking command does not hang a console forever.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(60);
/// One scan round stops after this long, so the tree stays responsive.
const SCAN_BUDGET: Duration = Duration::from_secs(3);

impl RedisConnection {
    pub async fn connect(source: &DataSource, password: Option<&str>) -> Result<Self, DbError> {
        let base = ConnectionAddr::Tcp(source.host.trim().to_owned(), source.port)
            .into_connection_info()
            .map_err(|e| DbError::plain(e.to_string()))?;
        let mut settings =
            RedisConnectionInfo::default().set_lib_name("Monocode", env!("CARGO_PKG_VERSION"));
        let user = source.user.trim();
        if !user.is_empty() {
            settings = settings.set_username(user);
        }
        if let Some(password) = password.filter(|p| !p.is_empty()) {
            settings = settings.set_password(password);
        }
        let default_db = default_db(source);
        let conn = Self {
            base,
            settings,
            response_timeout: source
                .statement_timeout_ms
                .map(|ms| Duration::from_millis(u64::from(ms)))
                .unwrap_or(RESPONSE_TIMEOUT),
            default_db,
            current: AtomicI64::new(default_db),
            read_only: source.read_only,
            conns: tokio::sync::Mutex::new(HashMap::new()),
            cancel: tokio::sync::Notify::new(),
            closed: AtomicBool::new(false),
        };
        let mut first = conn.conn_for(default_db).await?;
        ::redis::cmd("PING")
            .query_async::<Value>(&mut first)
            .await
            .map_err(|e| conn.error(&e, default_db))?;
        Ok(conn)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    pub fn default_db(&self) -> i64 {
        self.default_db
    }

    pub fn current_db(&self) -> i64 {
        self.current.load(Ordering::Acquire)
    }

    /// Stops the running command. Its connection is dropped (a blocking
    /// command would otherwise hold it); the next command reconnects.
    pub fn cancel(&self) {
        self.cancel.notify_waiters();
    }

    async fn conn_for(&self, db: i64) -> Result<MultiplexedConnection, DbError> {
        let mut conns = self.conns.lock().await;
        if let Some(conn) = conns.get(&db) {
            return Ok(conn.clone());
        }
        let info = self
            .base
            .clone()
            .set_redis_settings(self.settings.clone().set_db(db));
        let client = ::redis::Client::open(info).map_err(|e| DbError::plain(e.to_string()))?;
        let config = AsyncConnectionConfig::new()
            .set_connection_timeout(Some(CONNECT_TIMEOUT))
            .set_response_timeout(Some(self.response_timeout));
        let conn = client
            .get_multiplexed_async_connection_with_config(&config)
            .await
            .map_err(|e| connect_error(&e))?;
        self.closed.store(false, Ordering::Release);
        conns.insert(db, conn.clone());
        Ok(conn)
    }

    async fn forget(&self, db: i64) {
        self.conns.lock().await.remove(&db);
    }

    fn error(&self, error: &::redis::RedisError, _db: i64) -> DbError {
        if error.is_connection_dropped() || error.is_io_error() || error.is_unrecoverable_error() {
            self.closed.store(true, Ordering::Release);
        }
        server_error(error)
    }

    /// Runs `args` on `db` and returns the raw reply, dropping the
    /// connection when it broke so the next call reconnects.
    async fn query(&self, db: i64, args: &[Vec<u8>]) -> Result<Value, DbError> {
        let mut conn = self.conn_for(db).await?;
        let mut cmd = ::redis::Cmd::new();
        for arg in args {
            cmd.arg(arg.as_slice());
        }
        let notified = self.cancel.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        tokio::select! {
            reply = cmd.query_async::<Value>(&mut conn) => match reply {
                Ok(value) => Ok(value),
                Err(e) => {
                    let error = self.error(&e, db);
                    if self.is_closed() || e.is_timeout() {
                        self.forget(db).await;
                    }
                    Err(error)
                }
            },
            _ = &mut notified => {
                self.forget(db).await;
                Err(DbError {
                    message: "The command was cancelled".into(),
                    cancelled: true,
                    ..DbError::default()
                })
            }
        }
    }

    /// Runs the console lines of `statement` (normally one; a key page may
    /// start with `SELECT n`) and returns the last one's result.
    /// A `SELECT` on a line of its own changes where this connection's later
    /// commands go, as in redis-cli; one inside a longer statement (the
    /// `SELECT n` a key page starts with) lasts only for that statement.
    pub async fn execute(&self, statement: &str, max_rows: usize) -> Result<QueryResult, DbError> {
        let started = Instant::now();
        let lines: Vec<&str> = statement
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        let before = self.current_db();
        let mut last = None;
        let mut failure = None;
        for line in &lines {
            match self.run_line(line, max_rows, started).await {
                Ok(result) => last = Some(result),
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        if lines.len() > 1 {
            self.current.store(before, Ordering::Release);
        }
        if let Some(error) = failure {
            return Err(error);
        }
        let mut result = last.ok_or_else(|| DbError::plain("There is no command to run"))?;
        result.statement = statement.to_owned();
        Ok(result)
    }

    async fn run_line(
        &self,
        line: &str,
        max_rows: usize,
        started: Instant,
    ) -> Result<QueryResult, DbError> {
        let args = parse::tokenize(line).map_err(DbError::plain)?;
        let name = commands::command_name(&args);
        if let Some(why) = commands::refused(&args) {
            return Err(DbError::plain(why));
        }
        let single = |columns: &[&str], value: Option<String>| QueryResult {
            statement: line.to_owned(),
            columns: columns
                .iter()
                .map(|c| super::conn::ResultColumn {
                    name: (*c).to_owned(),
                })
                .collect(),
            rows: vec![vec![value]],
            affected: None,
            has_more: false,
            execution_ms: started.elapsed().as_secs_f64() * 1000.,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.,
        };
        if name == "select" {
            let index = args
                .get(1)
                .and_then(|a| std::str::from_utf8(a).ok())
                .and_then(db_index)
                .filter(|i| *i >= 0)
                .ok_or_else(|| DbError::plain("SELECT takes a database number"))?;
            // Connecting checks the number (and the user's access to it).
            let mut conn = self.conn_for(index).await?;
            ::redis::cmd("PING")
                .query_async::<Value>(&mut conn)
                .await
                .map_err(|e| self.error(&e, index))?;
            self.current.store(index, Ordering::Release);
            return Ok(single(
                &["value"],
                Some(format!("OK (now in {})", db_name(index))),
            ));
        }
        if self.read_only && commands::assess(line).impact.writes {
            return Err(read_only_error(&name));
        }
        let db = self.current_db();
        let first = Instant::now();
        let value = self.query(db, &args).await?;
        let execution = first.elapsed();
        let table = reply::table(&name, &args, &value, max_rows);
        Ok(QueryResult {
            statement: line.to_owned(),
            columns: table
                .columns
                .into_iter()
                .map(|name| super::conn::ResultColumn { name })
                .collect(),
            rows: table.rows,
            affected: None,
            has_more: table.has_more,
            execution_ms: execution.as_secs_f64() * 1000.,
            elapsed_ms: started.elapsed().as_secs_f64() * 1000.,
        })
    }

    /// One command on `db` (the tree's edits), refused on a read-only source
    /// when it writes.
    pub async fn command(&self, db: i64, args: &[Vec<u8>]) -> Result<Value, DbError> {
        let name = commands::command_name(args);
        let line: Vec<String> = args.iter().map(|a| parse::quote(a)).collect();
        if self.read_only && commands::assess(&line.join(" ")).impact.writes {
            return Err(read_only_error(&name));
        }
        self.query(db, args).await
    }

    pub async fn export(
        &self,
        statement: &str,
        path: &std::path::Path,
        format: super::export::ExportFormat,
        options: super::export::ExportOptions,
    ) -> Result<u64, DbError> {
        use super::export::RowWriter;
        if statement
            .lines()
            .any(|l| !l.trim().is_empty() && commands::assess(l).impact.writes)
        {
            return Err(DbError::plain(
                "That command writes; only commands that read are exported again",
            ));
        }
        let result = self.execute(statement, usize::MAX).await?;
        let io_error = |e: std::io::Error| DbError::plain(format!("Could not write the file: {e}"));
        let file = std::io::BufWriter::new(std::fs::File::create(path).map_err(io_error)?);
        let columns: Vec<String> = result.columns.iter().map(|c| c.name.clone()).collect();
        let mut writer = RowWriter::new(file, format, columns, options).map_err(io_error)?;
        for row in &result.rows {
            let cells: Vec<Option<&str>> = row.iter().map(|c| c.as_deref()).collect();
            writer.row(&cells).map_err(io_error)?;
        }
        writer.finish().map_err(io_error)
    }

    async fn info_text(&self, section: &str) -> Result<String, DbError> {
        let value = self
            .query(
                self.default_db,
                &[b"INFO".to_vec(), section.as_bytes().to_vec()],
            )
            .await?;
        Ok(match value {
            Value::BulkString(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Value::VerbatimString { text, .. } => text,
            other => reply::cell(&other).unwrap_or_default(),
        })
    }

    /// "Redis 7.2.7 (standalone)", for Test Connection.
    pub async fn version(&self) -> Result<String, DbError> {
        let info = info::parse(&self.info_text("server").await?);
        let get = |k: &str| {
            info.iter()
                .find(|(_, key, _)| key == k)
                .map(|(_, _, v)| v.clone())
        };
        Ok(format!(
            "Redis {} ({})",
            get("redis_version").unwrap_or_else(|| "?".into()),
            get("redis_mode").unwrap_or_else(|| "standalone".into())
        ))
    }

    /// `INFO everything` parsed, for the server view.
    pub async fn info(&self) -> Result<Vec<(String, String, String)>, DbError> {
        Ok(info::parse(&self.info_text("everything").await?))
    }

    /// Every database the server has, with its key counts.
    pub async fn databases(&self) -> Result<Vec<Database>, DbError> {
        let keyspace = info::keyspace(&info::parse(&self.info_text("keyspace").await?));
        let count = self
            .query(
                self.default_db,
                &[b"CONFIG".to_vec(), b"GET".to_vec(), b"databases".to_vec()],
            )
            .await
            .ok()
            .and_then(|v| match v {
                Value::Array(items) => items.get(1).and_then(reply::cell),
                Value::Map(pairs) => pairs.first().and_then(|(_, v)| reply::cell(v)),
                _ => None,
            })
            .and_then(|n| n.parse::<i64>().ok())
            // CONFIG can be denied to the user: the keyspace still lists the used ones.
            .unwrap_or_else(|| {
                keyspace
                    .iter()
                    .map(|(i, ..)| i + 1)
                    .max()
                    .unwrap_or(16)
                    .max(16)
            });
        Ok((0..count)
            .map(|index| {
                let (keys, expires) = keyspace
                    .iter()
                    .find(|(i, ..)| *i == index)
                    .map_or((0, 0), |(_, k, e)| (*k, *e));
                Database {
                    index,
                    keys,
                    expires,
                }
            })
            .collect())
    }

    /// Databases for the tree: those with keys and the default one, or all.
    pub async fn database_names(&self, all: bool) -> Result<Vec<String>, DbError> {
        Ok(self
            .databases()
            .await?
            .into_iter()
            .filter(|d| all || d.keys > 0 || d.index == self.default_db)
            .map(|d| db_name(d.index))
            .collect())
    }

    /// Scans `db` from `cursor` until about `want` keys matching `pattern`
    /// are found, the scan ends, or the time budget runs out; then reads
    /// each key's type and TTL in one pipeline.
    pub async fn scan(
        &self,
        db: i64,
        pattern: &str,
        cursor: u64,
        want: usize,
    ) -> Result<ScanPage, DbError> {
        let mut conn = self.conn_for(db).await?;
        let started = Instant::now();
        let mut cursor = cursor;
        let mut found: Vec<Vec<u8>> = Vec::new();
        loop {
            let mut cmd = ::redis::cmd("SCAN");
            cmd.arg(cursor);
            if !pattern.is_empty() && pattern != "*" {
                cmd.arg("MATCH").arg(parse::pattern_bytes(pattern));
            }
            cmd.arg("COUNT").arg(1000);
            let (next, keys): (u64, Vec<Vec<u8>>) = cmd
                .query_async(&mut conn)
                .await
                .map_err(|e| self.error(&e, db))?;
            found.extend(keys);
            cursor = next;
            if cursor == 0 || found.len() >= want || started.elapsed() > SCAN_BUDGET {
                break;
            }
        }
        // SCAN may return a key twice across rounds.
        let mut seen = std::collections::HashSet::new();
        found.retain(|k| seen.insert(k.clone()));
        let mut keys = Vec::with_capacity(found.len());
        for chunk in found.chunks(500) {
            let mut pipe = ::redis::pipe();
            for key in chunk {
                pipe.cmd("TYPE").arg(key.as_slice());
                pipe.cmd("PTTL").arg(key.as_slice());
            }
            let values: Vec<Value> = pipe
                .query_async(&mut conn)
                .await
                .map_err(|e| self.error(&e, db))?;
            for (key, pair) in chunk.iter().zip(values.chunks(2)) {
                let kind = reply::cell(&pair[0]).unwrap_or_default();
                // Expired or deleted since the scan saw it.
                if kind == "none" {
                    continue;
                }
                let ttl_ms = match pair.get(1) {
                    Some(Value::Int(n)) => *n,
                    _ => -1,
                };
                keys.push(KeyInfo {
                    raw: key.clone(),
                    name: key_text(key),
                    kind,
                    ttl_ms,
                });
            }
        }
        Ok(ScanPage { cursor, keys })
    }

    /// Type, TTL, length, memory and encoding of one key; `None` when it is gone.
    pub async fn key_meta(&self, db: i64, key: &[u8]) -> Result<Option<KeyMeta>, DbError> {
        let one = |args: &[&[u8]]| args.iter().map(|a| a.to_vec()).collect::<Vec<_>>();
        let kind = reply::cell(&self.query(db, &one(&[b"TYPE", key])).await?).unwrap_or_default();
        if kind == "none" {
            return Ok(None);
        }
        let ttl_ms = match self.query(db, &one(&[b"PTTL", key])).await? {
            Value::Int(n) => n,
            _ => -1,
        };
        let length_command: Option<&[u8]> = match kind.as_str() {
            "string" => Some(b"STRLEN"),
            "hash" => Some(b"HLEN"),
            "list" => Some(b"LLEN"),
            "set" => Some(b"SCARD"),
            "zset" => Some(b"ZCARD"),
            "stream" => Some(b"XLEN"),
            _ => None,
        };
        let length = match length_command {
            Some(command) => match self.query(db, &one(&[command, key])).await {
                Ok(Value::Int(n)) => u64::try_from(n).ok(),
                _ => None,
            },
            None => None,
        };
        // Both can be denied by ACLs or missing on old servers: shown when there.
        let memory = match self.query(db, &one(&[b"MEMORY", b"USAGE", key])).await {
            Ok(Value::Int(n)) => u64::try_from(n).ok(),
            _ => None,
        };
        let encoding = self
            .query(db, &one(&[b"OBJECT", b"ENCODING", key]))
            .await
            .ok()
            .and_then(|v| reply::cell(&v));
        let format = if kind == "string" {
            match self
                .query(db, &one(&[b"GETRANGE", key, b"0", b"4095"]))
                .await
            {
                Ok(Value::BulkString(head)) => Some(prefix_format(&head)),
                _ => None,
            }
        } else {
            None
        };
        Ok(Some(KeyMeta {
            kind,
            ttl_ms,
            length,
            memory,
            encoding,
            format,
        }))
    }

    /// How many keys of `db` match `pattern` (a full scan).
    pub async fn count_matching(&self, db: i64, pattern: &str) -> Result<u64, DbError> {
        let mut conn = self.conn_for(db).await?;
        let mut cursor = 0u64;
        let mut count = 0u64;
        loop {
            let (next, keys): (u64, Vec<Vec<u8>>) = ::redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg(parse::pattern_bytes(pattern))
                .arg("COUNT")
                .arg(1000)
                .query_async(&mut conn)
                .await
                .map_err(|e| self.error(&e, db))?;
            count += keys.len() as u64;
            cursor = next;
            if cursor == 0 {
                return Ok(count);
            }
        }
    }

    /// Unlinks every key of `db` matching `pattern`, in batches; returns how
    /// many went.
    pub async fn delete_matching(&self, db: i64, pattern: &str) -> Result<u64, DbError> {
        if self.read_only {
            return Err(read_only_error("unlink"));
        }
        let mut conn = self.conn_for(db).await?;
        let mut cursor = 0u64;
        let mut deleted = 0u64;
        loop {
            let (next, keys): (u64, Vec<Vec<u8>>) = ::redis::cmd("SCAN")
                .arg(cursor)
                .arg("MATCH")
                .arg(parse::pattern_bytes(pattern))
                .arg("COUNT")
                .arg(1000)
                .query_async(&mut conn)
                .await
                .map_err(|e| self.error(&e, db))?;
            if !keys.is_empty() {
                let mut cmd = ::redis::cmd("UNLINK");
                for key in &keys {
                    cmd.arg(key.as_slice());
                }
                let n: u64 = cmd
                    .query_async(&mut conn)
                    .await
                    .map_err(|e| self.error(&e, db))?;
                deleted += n;
            }
            cursor = next;
            if cursor == 0 {
                return Ok(deleted);
            }
        }
    }
}

/// The storage format from the first bytes of a string.
fn prefix_format(head: &[u8]) -> Format {
    if pickle::payload(head).is_some() {
        return Format::Pickle;
    }
    let text = match std::str::from_utf8(head) {
        Ok(text) => text,
        // Cut inside a character at the end: still text.
        Err(e) if e.error_len().is_none() => {
            std::str::from_utf8(&head[..e.valid_up_to()]).unwrap_or("")
        }
        Err(_) => return Format::Binary,
    };
    let t = text.trim_start();
    if t.starts_with('{') || t.starts_with('[') {
        Format::Json
    } else {
        Format::Text
    }
}

fn read_only_error(name: &str) -> DbError {
    DbError {
        message: format!(
            "This data source is read-only, and {} writes. Turn off Read-only in the data source's settings to run it.",
            name.replace('|', " ").to_ascii_uppercase()
        ),
        code: Some("READONLY".into()),
        ..DbError::default()
    }
}

fn server_error(error: &::redis::RedisError) -> DbError {
    let code = error.code().map(str::to_owned);
    let message = match (error.code(), error.detail()) {
        (Some(code), Some(detail)) => format!("{code} {detail}"),
        _ => error.to_string(),
    };
    DbError {
        message,
        code,
        ..DbError::default()
    }
}

fn connect_error(error: &::redis::RedisError) -> DbError {
    let mut out = server_error(error);
    match error.code() {
        Some("NOAUTH") => {
            out.message = "The server asked for a password and none was supplied. \
                           Edit the data source and enter it."
                .into();
        }
        Some("WRONGPASS") => {
            out.message = "The user name or password was not accepted.".into();
            out.hint =
                Some("Redis 6+ users come from ACL; leave User empty for the default user.".into());
        }
        _ => {
            if error.is_connection_refusal() {
                out.message = format!("{} (is the server or its tunnel running?)", out.message);
            }
        }
    }
    out
}
