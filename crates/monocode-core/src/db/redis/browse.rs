//! Reading keys for the Redis view: raw values, pages of hashes, sets,
//! sorted sets and lists (scans for the ones Redis cannot slice), stream
//! entries, and the server's slow log, clients and statistics.

use super::{reply, DbError, RedisConnection};
use ::redis::Value;
use std::time::{Duration, Instant};

/// One entry of a collection: a hash field, a list item (`field` is its
/// index), a set member, a sorted set member with its score.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub field: Vec<u8>,
    pub value: Vec<u8>,
    pub score: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Page {
    pub entries: Vec<Entry>,
    /// Scans: where the next page starts; 0 when there is no more.
    pub cursor: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamEntry {
    pub id: String,
    pub fields: Vec<(Vec<u8>, Vec<u8>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlowEntry {
    pub id: i64,
    /// Unix seconds.
    pub at: i64,
    pub micros: i64,
    pub command: String,
    pub client: String,
    pub name: String,
}

/// The numbers the dashboard plots and shows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stats {
    pub version: String,
    pub mode: String,
    pub uptime_s: u64,
    pub used_memory: u64,
    pub peak_memory: u64,
    pub max_memory: u64,
    pub policy: String,
    pub fragmentation: f64,
    pub clients: u64,
    pub blocked: u64,
    pub ops_per_sec: u64,
    pub hits: u64,
    pub misses: u64,
    pub input_kbps: f64,
    pub output_kbps: f64,
    pub evicted: u64,
    pub expired: u64,
    pub keys: u64,
    pub expires: u64,
    /// (db, keys, expires)
    pub keyspace: Vec<(i64, u64, u64)>,
}

impl Stats {
    pub fn from_info(info: &[(String, String, String)]) -> Self {
        let get = |k: &str| {
            info.iter()
                .find(|(_, key, _)| key == k)
                .map(|(_, _, v)| v.as_str())
                .unwrap_or("")
        };
        let n = |k: &str| get(k).parse::<u64>().unwrap_or(0);
        let f = |k: &str| get(k).parse::<f64>().unwrap_or(0.);
        let keyspace = super::info::keyspace(info);
        Self {
            version: get("redis_version").to_owned(),
            mode: get("redis_mode").to_owned(),
            uptime_s: n("uptime_in_seconds"),
            used_memory: n("used_memory"),
            peak_memory: n("used_memory_peak"),
            max_memory: n("maxmemory"),
            policy: get("maxmemory_policy").to_owned(),
            fragmentation: f("mem_fragmentation_ratio"),
            clients: n("connected_clients"),
            blocked: n("blocked_clients"),
            ops_per_sec: n("instantaneous_ops_per_sec"),
            hits: n("keyspace_hits"),
            misses: n("keyspace_misses"),
            input_kbps: f("instantaneous_input_kbps"),
            output_kbps: f("instantaneous_output_kbps"),
            evicted: n("evicted_keys"),
            expired: n("expired_keys"),
            keys: keyspace.iter().map(|(_, k, _)| k).sum(),
            expires: keyspace.iter().map(|(_, _, e)| e).sum(),
            keyspace,
        }
    }

    /// Hits over lookups, 0–100; `None` before any lookup.
    pub fn hit_rate(&self) -> Option<f64> {
        let total = self.hits + self.misses;
        (total > 0).then(|| self.hits as f64 / total as f64 * 100.)
    }
}

/// A scan page stops after this long even when it has fewer entries.
const PAGE_BUDGET: Duration = Duration::from_secs(2);

fn bytes(value: &Value) -> Vec<u8> {
    match value {
        Value::BulkString(b) => b.clone(),
        Value::SimpleString(s) => s.clone().into_bytes(),
        Value::Int(n) => n.to_string().into_bytes(),
        Value::Double(f) => f.to_string().into_bytes(),
        Value::Okay => b"OK".to_vec(),
        other => reply::cell(other).unwrap_or_default().into_bytes(),
    }
}

fn items(value: Value) -> Vec<Value> {
    match value {
        Value::Array(items) | Value::Set(items) => items,
        Value::Map(pairs) => pairs.into_iter().flat_map(|(k, v)| [k, v]).collect(),
        Value::Nil => Vec::new(),
        other => vec![other],
    }
}

fn score(value: &Value) -> Option<f64> {
    match value {
        Value::Double(f) => Some(*f),
        other => String::from_utf8_lossy(&bytes(other)).parse().ok(),
    }
}

fn arg(text: &str) -> Vec<u8> {
    text.as_bytes().to_vec()
}

impl RedisConnection {
    /// A string's bytes; `None` when the key is gone.
    pub async fn value(&self, db: i64, key: &[u8]) -> Result<Option<Vec<u8>>, DbError> {
        Ok(match self.query(db, &[arg("GET"), key.to_vec()]).await? {
            Value::Nil => None,
            other => Some(bytes(&other)),
        })
    }

    /// Scans a hash, set or sorted set (`HSCAN`, `SSCAN`, `ZSCAN`) from
    /// `cursor` until about `count` entries matching `pattern` are found.
    pub async fn scan_entries(
        &self,
        db: i64,
        kind: &str,
        key: &[u8],
        cursor: u64,
        pattern: &str,
        count: usize,
    ) -> Result<Page, DbError> {
        let command = match kind {
            "hash" => "HSCAN",
            "set" => "SSCAN",
            "zset" => "ZSCAN",
            _ => return Err(DbError::plain(format!("A {kind} is not scanned"))),
        };
        let started = Instant::now();
        let mut page = Page {
            entries: Vec::new(),
            cursor,
        };
        loop {
            let mut args = vec![arg(command), key.to_vec(), arg(&page.cursor.to_string())];
            if !pattern.is_empty() && pattern != "*" {
                args.extend([arg("MATCH"), arg(pattern)]);
            }
            args.extend([arg("COUNT"), arg("500")]);
            let mut parts = items(self.query(db, &args).await?).into_iter();
            let next = parts
                .next()
                .map(|c| String::from_utf8_lossy(&bytes(&c)).parse().unwrap_or(0))
                .unwrap_or(0);
            let found = parts.next().map(items).unwrap_or_default();
            if kind == "set" {
                page.entries.extend(found.iter().map(|m| Entry {
                    field: bytes(m),
                    value: Vec::new(),
                    score: None,
                }));
            } else {
                for pair in found.chunks(2) {
                    let (field, value) = (bytes(&pair[0]), pair.get(1));
                    page.entries.push(if kind == "zset" {
                        Entry {
                            field,
                            value: Vec::new(),
                            score: value.and_then(score),
                        }
                    } else {
                        Entry {
                            field,
                            value: value.map(bytes).unwrap_or_default(),
                            score: None,
                        }
                    });
                }
            }
            page.cursor = next;
            if next == 0 || page.entries.len() >= count || started.elapsed() > PAGE_BUDGET {
                return Ok(page);
            }
        }
    }

    /// Items `start..=stop` of a list; each entry's field is its index.
    pub async fn list_range(
        &self,
        db: i64,
        key: &[u8],
        start: i64,
        stop: i64,
    ) -> Result<Vec<Entry>, DbError> {
        let args = [
            arg("LRANGE"),
            key.to_vec(),
            arg(&start.to_string()),
            arg(&stop.to_string()),
        ];
        Ok(items(self.query(db, &args).await?)
            .iter()
            .enumerate()
            .map(|(i, v)| Entry {
                field: (start + i as i64).to_string().into_bytes(),
                value: bytes(v),
                score: None,
            })
            .collect())
    }

    /// Members `start..=stop` of a sorted set by rank, with scores.
    pub async fn zset_range(
        &self,
        db: i64,
        key: &[u8],
        start: i64,
        stop: i64,
    ) -> Result<Vec<Entry>, DbError> {
        let args = [
            arg("ZRANGE"),
            key.to_vec(),
            arg(&start.to_string()),
            arg(&stop.to_string()),
            arg("WITHSCORES"),
        ];
        Ok(items(self.query(db, &args).await?)
            .chunks(2)
            .map(|pair| Entry {
                field: bytes(&pair[0]),
                value: Vec::new(),
                score: pair.get(1).and_then(score),
            })
            .collect())
    }

    /// The newest `count` entries of a stream, newest first, before `before`
    /// (an id; `+` for the newest).
    pub async fn stream_entries(
        &self,
        db: i64,
        key: &[u8],
        before: &str,
        count: usize,
    ) -> Result<Vec<StreamEntry>, DbError> {
        let args = [
            arg("XREVRANGE"),
            key.to_vec(),
            arg(before),
            arg("-"),
            arg("COUNT"),
            arg(&count.to_string()),
        ];
        Ok(items(self.query(db, &args).await?)
            .into_iter()
            .filter_map(|entry| {
                let mut parts = items(entry).into_iter();
                let id = String::from_utf8_lossy(&bytes(&parts.next()?)).into_owned();
                let fields = parts
                    .next()
                    .map(items)
                    .unwrap_or_default()
                    .chunks(2)
                    .map(|p| (bytes(&p[0]), p.get(1).map(bytes).unwrap_or_default()))
                    .collect();
                Some(StreamEntry { id, fields })
            })
            .collect())
    }

    /// A RedisJSON document as JSON text.
    pub async fn json_document(&self, db: i64, key: &[u8]) -> Result<Option<String>, DbError> {
        Ok(
            match self.query(db, &[arg("JSON.GET"), key.to_vec()]).await? {
                Value::Nil => None,
                other => Some(String::from_utf8_lossy(&bytes(&other)).into_owned()),
            },
        )
    }

    /// `INFO everything` as the dashboard's numbers.
    pub async fn stats(&self) -> Result<Stats, DbError> {
        Ok(Stats::from_info(&self.info().await?))
    }

    /// The newest `count` slow log entries.
    pub async fn slowlog(&self, count: usize) -> Result<Vec<SlowEntry>, DbError> {
        let value = self
            .query(
                self.default_db,
                &[arg("SLOWLOG"), arg("GET"), arg(&count.to_string())],
            )
            .await?;
        Ok(items(value)
            .into_iter()
            .map(|entry| {
                let parts = items(entry);
                let num = |i: usize| {
                    parts
                        .get(i)
                        .map(|v| String::from_utf8_lossy(&bytes(v)).parse().unwrap_or(0))
                        .unwrap_or(0)
                };
                let text = |i: usize| {
                    parts
                        .get(i)
                        .map(|v| String::from_utf8_lossy(&bytes(v)).into_owned())
                        .unwrap_or_default()
                };
                let command = parts
                    .get(3)
                    .map(|v| {
                        items(v.clone())
                            .iter()
                            .map(|a| super::parse::quote(&bytes(a)))
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .unwrap_or_default();
                SlowEntry {
                    id: num(0),
                    at: num(1),
                    micros: num(2),
                    command,
                    client: text(4),
                    name: text(5),
                }
            })
            .collect())
    }

    /// `CLIENT LIST`: one map of fields per client.
    pub async fn clients(&self) -> Result<Vec<Vec<(String, String)>>, DbError> {
        let value = self
            .query(self.default_db, &[arg("CLIENT"), arg("LIST")])
            .await?;
        let text = String::from_utf8_lossy(&bytes(&value)).into_owned();
        Ok(text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|line| {
                line.split(' ')
                    .filter_map(|f| f.split_once('='))
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect()
            })
            .collect())
    }

    /// One configuration value (`CONFIG GET`), when the user may read it.
    pub async fn config_value(&self, name: &str) -> Option<String> {
        let value = self
            .query(self.default_db, &[arg("CONFIG"), arg("GET"), arg(name)])
            .await
            .ok()?;
        items(value)
            .get(1)
            .map(|v| String::from_utf8_lossy(&bytes(v)).into_owned())
    }

    /// Active channels (`PUBSUB CHANNELS`) with their subscriber counts.
    pub async fn channels(&self, pattern: &str) -> Result<Vec<(String, u64)>, DbError> {
        let mut args = vec![arg("PUBSUB"), arg("CHANNELS")];
        if !pattern.is_empty() {
            args.push(arg(pattern));
        }
        let names: Vec<Vec<u8>> = items(self.query(self.default_db, &args).await?)
            .iter()
            .map(bytes)
            .collect();
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mut args = vec![arg("PUBSUB"), arg("NUMSUB")];
        args.extend(names.iter().cloned());
        let counts = items(self.query(self.default_db, &args).await?);
        let mut out: Vec<(String, u64)> = counts
            .chunks(2)
            .map(|p| {
                (
                    super::key_text(&bytes(&p[0])),
                    p.get(1)
                        .map(|v| String::from_utf8_lossy(&bytes(v)).parse().unwrap_or(0))
                        .unwrap_or(0),
                )
            })
            .collect();
        out.sort();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_come_from_info() {
        let info = super::super::info::parse(
            "# Server\r\nredis_version:7.2.7\r\n# Stats\r\nkeyspace_hits:3\r\nkeyspace_misses:1\r\n\
             instantaneous_ops_per_sec:42\r\n# Keyspace\r\ndb0:keys=10,expires=2,avg_ttl=0\r\n",
        );
        let stats = Stats::from_info(&info);
        assert_eq!(stats.version, "7.2.7");
        assert_eq!(stats.ops_per_sec, 42);
        assert_eq!(stats.keys, 10);
        assert_eq!(stats.hit_rate(), Some(75.));
        assert_eq!(Stats::default().hit_rate(), None);
    }
}
