//! Memory analysis of one database from a sample of its keys: types,
//! namespaces (the first part of a name, up to the separator), the biggest
//! keys and how long keys live. Keys are found with `SCAN` and measured in
//! pipelines (`TYPE`, `MEMORY USAGE`, `PTTL`); a sample smaller than the
//! database is scaled up for the totals.

use super::{key_text, DbError, RedisConnection};
use ::redis::Value;
use std::collections::HashMap;
use std::time::Instant;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub keys: u64,
    pub memory: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BigKey {
    pub raw: Vec<u8>,
    pub name: String,
    pub kind: String,
    pub memory: u64,
    pub ttl_ms: i64,
}

/// Keys by time left: none, under an hour, a day, a week, longer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TtlSpread {
    pub none: u64,
    pub hour: u64,
    pub day: u64,
    pub week: u64,
    pub longer: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Analysis {
    pub db: i64,
    /// Keys the database has (`DBSIZE`).
    pub total: u64,
    /// Keys measured.
    pub sampled: u64,
    /// Bytes of the measured keys.
    pub memory: u64,
    /// `MEMORY USAGE` was refused (ACL, old server): sizes are unknown.
    pub memory_unknown: bool,
    pub types: Vec<Group>,
    /// Biggest namespaces by memory (by keys when memory is unknown).
    pub namespaces: Vec<Group>,
    pub biggest: Vec<BigKey>,
    pub ttl: TtlSpread,
    pub elapsed_ms: f64,
}

impl Analysis {
    /// The measured memory scaled to the whole database.
    pub fn estimated_memory(&self) -> u64 {
        if self.sampled == 0 || self.sampled >= self.total {
            self.memory
        } else {
            (self.memory as f64 * self.total as f64 / self.sampled as f64) as u64
        }
    }
}

const TOP: usize = 50;
const NO_NAMESPACE: &str = "(no namespace)";

/// The namespace a key counts under: its first part and the separator.
pub fn namespace(name: &str, separator: &str) -> String {
    if separator.is_empty() {
        return NO_NAMESPACE.into();
    }
    match name.split_once(separator) {
        Some((head, tail)) if !tail.is_empty() => format!("{head}{separator}"),
        _ => NO_NAMESPACE.into(),
    }
}

impl RedisConnection {
    /// Measures up to `limit` keys of `db` (0 for every key). `progress` is
    /// told how many have been measured as it goes.
    pub async fn analyze(
        &self,
        db: i64,
        limit: u64,
        separator: &str,
        progress: impl Fn(u64),
    ) -> Result<Analysis, DbError> {
        let started = Instant::now();
        let mut conn = self.conn_for(db).await?;
        let total: u64 = ::redis::cmd("DBSIZE")
            .query_async(&mut conn)
            .await
            .map_err(|e| self.error(&e, db))?;
        let mut out = Analysis {
            db,
            total,
            ..Analysis::default()
        };
        let mut types: HashMap<String, Group> = HashMap::new();
        let mut spaces: HashMap<String, Group> = HashMap::new();
        let mut cursor = 0u64;
        let mut with_memory = true;
        loop {
            let (next, keys): (u64, Vec<Vec<u8>>) = ::redis::cmd("SCAN")
                .arg(cursor)
                .arg("COUNT")
                .arg(1000)
                .query_async(&mut conn)
                .await
                .map_err(|e| self.error(&e, db))?;
            let room = if limit == 0 {
                keys.len()
            } else {
                (limit - out.sampled).min(keys.len() as u64) as usize
            };
            let keys = &keys[..room];
            for chunk in keys.chunks(250) {
                let measured = loop {
                    let mut pipe = ::redis::pipe();
                    for key in chunk {
                        pipe.cmd("TYPE").arg(key.as_slice());
                        pipe.cmd("PTTL").arg(key.as_slice());
                        if with_memory {
                            pipe.cmd("MEMORY").arg("USAGE").arg(key.as_slice());
                        }
                    }
                    match pipe.query_async::<Vec<Value>>(&mut conn).await {
                        Ok(values) => break values,
                        // A refused MEMORY USAGE (ACL, renamed or missing on an
                        // old server) fails the pipeline: measure without it.
                        Err(e) if with_memory && memory_refused(&e) => {
                            with_memory = false;
                            out.memory_unknown = true;
                        }
                        Err(e) => return Err(self.error(&e, db)),
                    }
                };
                let step = if with_memory { 3 } else { 2 };
                for (key, values) in chunk.iter().zip(measured.chunks(step)) {
                    let kind = super::reply::cell(&values[0]).unwrap_or_default();
                    if kind == "none" {
                        continue;
                    }
                    let ttl_ms = match values.get(1) {
                        Some(Value::Int(n)) => *n,
                        _ => -1,
                    };
                    let memory = match values.get(2) {
                        Some(Value::Int(n)) => u64::try_from(*n).unwrap_or(0),
                        _ => 0,
                    };
                    let name = key_text(key);
                    out.sampled += 1;
                    out.memory += memory;
                    let t = types.entry(kind.clone()).or_insert_with(|| Group {
                        name: kind.clone(),
                        ..Group::default()
                    });
                    t.keys += 1;
                    t.memory += memory;
                    let space = namespace(&name, separator);
                    let s = spaces.entry(space.clone()).or_insert_with(|| Group {
                        name: space,
                        ..Group::default()
                    });
                    s.keys += 1;
                    s.memory += memory;
                    match ttl_ms {
                        n if n < 0 => out.ttl.none += 1,
                        n if n < 3_600_000 => out.ttl.hour += 1,
                        n if n < 86_400_000 => out.ttl.day += 1,
                        n if n < 604_800_000 => out.ttl.week += 1,
                        _ => out.ttl.longer += 1,
                    }
                    out.biggest.push(BigKey {
                        raw: key.clone(),
                        name,
                        kind,
                        memory,
                        ttl_ms,
                    });
                    // Keep the list short as it grows.
                    if out.biggest.len() > TOP * 4 {
                        out.biggest.sort_by_key(|k| std::cmp::Reverse(k.memory));
                        out.biggest.truncate(TOP);
                    }
                }
            }
            progress(out.sampled);
            cursor = next;
            if cursor == 0 || (limit > 0 && out.sampled >= limit) {
                break;
            }
        }
        let by_size = |a: &Group, b: &Group| b.memory.cmp(&a.memory).then(b.keys.cmp(&a.keys));
        out.types = types.into_values().collect();
        out.types.sort_by(by_size);
        out.namespaces = spaces.into_values().collect();
        out.namespaces.sort_by(by_size);
        out.namespaces.truncate(TOP);
        out.biggest.sort_by_key(|k| std::cmp::Reverse(k.memory));
        out.biggest.truncate(TOP);
        out.elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
        Ok(out)
    }
}

/// Whether a pipeline failed because `MEMORY USAGE` may not run, rather
/// than for a reason the analysis should report (timeout, lost connection).
fn memory_refused(error: &::redis::RedisError) -> bool {
    let detail = error.detail().unwrap_or("").to_ascii_lowercase();
    error.code() == Some("NOPERM")
        || detail.contains("unknown command")
        || detail.contains("unknown subcommand")
        || detail.contains("memory")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaces_are_the_first_part() {
        assert_eq!(namespace("user:1:name", ":"), "user:");
        assert_eq!(namespace("plain", ":"), NO_NAMESPACE);
        assert_eq!(namespace("odd:", ":"), NO_NAMESPACE);
        assert_eq!(namespace("flask_cache_x", "_"), "flask_");
        let a = Analysis {
            total: 100,
            sampled: 10,
            memory: 1000,
            ..Analysis::default()
        };
        assert_eq!(a.estimated_memory(), 10_000);
    }
}
