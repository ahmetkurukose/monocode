//! Acting on a group of keys at once: every key matching a pattern (and,
//! optionally, of one type), or a chosen list of keys. Keys are found with
//! `SCAN … TYPE` and changed in pipelines of a few hundred, so neither the
//! server nor the app holds the whole group at once.

use super::{read_only_error, DbError, RedisConnection};
use ::redis::Value;
use std::time::Instant;

/// Which keys a bulk action covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// `SCAN MATCH pattern [TYPE kind]`.
    Pattern {
        pattern: String,
        kind: Option<String>,
    },
    Keys(Vec<Vec<u8>>),
}

impl Target {
    pub fn pattern(pattern: &str, kind: Option<&str>) -> Self {
        Self::Pattern {
            pattern: if pattern.trim().is_empty() {
                "*".into()
            } else {
                pattern.trim().to_owned()
            },
            kind: kind.filter(|k| !k.is_empty()).map(str::to_owned),
        }
    }

    /// How the target reads in a confirmation: `user:* (hash)`, `3 keys`.
    pub fn describe(&self) -> String {
        match self {
            Self::Pattern {
                pattern,
                kind: Some(kind),
            } => format!("{pattern} ({kind})"),
            Self::Pattern {
                pattern,
                kind: None,
            } => pattern.clone(),
            Self::Keys(keys) if keys.len() == 1 => super::key_text(&keys[0]),
            Self::Keys(keys) => format!("{} chosen keys", keys.len()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// `UNLINK`.
    Delete,
    /// `EXPIRE key seconds`.
    Expire(u64),
    /// `PERSIST`: no expiry.
    Persist,
}

impl Action {
    pub fn verb(self) -> &'static str {
        match self {
            Self::Delete => "deleted",
            Self::Expire(_) => "given a TTL",
            Self::Persist => "made permanent",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Report {
    /// Keys the target covered.
    pub matched: u64,
    /// Keys the action changed (a key that expired meanwhile is not).
    pub changed: u64,
    pub elapsed_ms: f64,
}

const BATCH: usize = 500;

impl RedisConnection {
    /// One `SCAN` round of a pattern target.
    async fn scan_round(
        &self,
        db: i64,
        pattern: &str,
        kind: Option<&str>,
        cursor: u64,
    ) -> Result<(u64, Vec<Vec<u8>>), DbError> {
        let mut conn = self.conn_for(db).await?;
        let mut cmd = ::redis::cmd("SCAN");
        cmd.arg(cursor)
            .arg("MATCH")
            .arg(super::parse::pattern_bytes(pattern))
            .arg("COUNT")
            .arg(1000);
        if let Some(kind) = kind {
            cmd.arg("TYPE").arg(kind);
        }
        cmd.query_async(&mut conn)
            .await
            .map_err(|e| self.error(&e, db))
    }

    /// How many keys `target` covers now (a full scan for a pattern).
    pub async fn count_target(&self, db: i64, target: &Target) -> Result<u64, DbError> {
        match target {
            Target::Keys(keys) => Ok(keys.len() as u64),
            Target::Pattern { pattern, kind } => {
                let mut cursor = 0;
                let mut count = 0u64;
                loop {
                    let (next, keys) = self
                        .scan_round(db, pattern, kind.as_deref(), cursor)
                        .await?;
                    count += keys.len() as u64;
                    cursor = next;
                    if cursor == 0 {
                        return Ok(count);
                    }
                }
            }
        }
    }

    /// The names of up to `limit` keys of `target`.
    pub async fn target_keys(
        &self,
        db: i64,
        target: &Target,
        limit: usize,
    ) -> Result<Vec<Vec<u8>>, DbError> {
        match target {
            Target::Keys(keys) => Ok(keys.iter().take(limit).cloned().collect()),
            Target::Pattern { pattern, kind } => {
                let mut cursor = 0;
                let mut out = Vec::new();
                loop {
                    let (next, keys) = self
                        .scan_round(db, pattern, kind.as_deref(), cursor)
                        .await?;
                    out.extend(keys);
                    cursor = next;
                    if cursor == 0 || out.len() >= limit {
                        out.truncate(limit);
                        out.sort();
                        out.dedup();
                        return Ok(out);
                    }
                }
            }
        }
    }

    /// Applies `action` to every key of `target`; `progress` hears how many
    /// keys have been handled so far.
    pub async fn bulk(
        &self,
        db: i64,
        target: &Target,
        action: Action,
        progress: impl Fn(u64),
    ) -> Result<Report, DbError> {
        if self.read_only {
            return Err(read_only_error(match action {
                Action::Delete => "unlink",
                Action::Expire(_) => "expire",
                Action::Persist => "persist",
            }));
        }
        let started = Instant::now();
        let mut report = Report::default();
        match target {
            Target::Keys(keys) => {
                for chunk in keys.chunks(BATCH) {
                    report.changed += self.apply(db, chunk, action).await?;
                    report.matched += chunk.len() as u64;
                    progress(report.matched);
                }
            }
            Target::Pattern { pattern, kind } => {
                let mut cursor = 0;
                loop {
                    let (next, keys) = self
                        .scan_round(db, pattern, kind.as_deref(), cursor)
                        .await?;
                    for chunk in keys.chunks(BATCH) {
                        report.changed += self.apply(db, chunk, action).await?;
                    }
                    report.matched += keys.len() as u64;
                    progress(report.matched);
                    cursor = next;
                    if cursor == 0 {
                        break;
                    }
                }
            }
        }
        report.elapsed_ms = started.elapsed().as_secs_f64() * 1000.;
        Ok(report)
    }

    /// One batch; returns how many keys changed.
    async fn apply(&self, db: i64, keys: &[Vec<u8>], action: Action) -> Result<u64, DbError> {
        if keys.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn_for(db).await?;
        if action == Action::Delete {
            let mut cmd = ::redis::cmd("UNLINK");
            for key in keys {
                cmd.arg(key.as_slice());
            }
            return cmd
                .query_async::<u64>(&mut conn)
                .await
                .map_err(|e| self.error(&e, db));
        }
        let mut pipe = ::redis::pipe();
        for key in keys {
            match action {
                Action::Expire(seconds) => {
                    pipe.cmd("EXPIRE").arg(key.as_slice()).arg(seconds);
                }
                _ => {
                    pipe.cmd("PERSIST").arg(key.as_slice());
                }
            }
        }
        let replies: Vec<Value> = pipe
            .query_async(&mut conn)
            .await
            .map_err(|e| self.error(&e, db))?;
        Ok(replies
            .iter()
            .filter(|v| matches!(v, Value::Int(1)))
            .count() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_describe_themselves() {
        assert_eq!(
            Target::pattern("", None),
            Target::Pattern {
                pattern: "*".into(),
                kind: None
            }
        );
        assert_eq!(
            Target::pattern("user:*", Some("hash")).describe(),
            "user:* (hash)"
        );
        assert_eq!(Target::pattern("user:*", Some("")).describe(), "user:*");
        assert_eq!(Target::Keys(vec![b"a".to_vec()]).describe(), "a");
        assert_eq!(
            Target::Keys(vec![b"a".to_vec(), b"b".to_vec()]).describe(),
            "2 chosen keys"
        );
    }
}
