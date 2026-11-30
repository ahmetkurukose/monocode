//! `INFO`: its `# Section` / `key:value` text, and the few numbers worth
//! seeing first (memory, hit rate, keys, clients, load).

/// Every `key:value` line with the section it is under.
pub fn parse(text: &str) -> Vec<(String, String, String)> {
    let mut section = String::new();
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(name) = line.strip_prefix('#') {
            section = name.trim().to_owned();
        } else if let Some((key, value)) = line.split_once(':') {
            out.push((section.clone(), key.to_owned(), value.to_owned()));
        }
    }
    out
}

fn get<'a>(info: &'a [(String, String, String)], key: &str) -> Option<&'a str> {
    info.iter()
        .find(|(_, k, _)| k == key)
        .map(|(_, _, v)| v.as_str())
}

fn number(info: &[(String, String, String)], key: &str) -> Option<f64> {
    get(info, key)?.parse().ok()
}

/// `db0:keys=15,expires=3,avg_ttl=0` → (index, keys, expires).
pub fn keyspace(info: &[(String, String, String)]) -> Vec<(i64, u64, u64)> {
    let mut out: Vec<(i64, u64, u64)> = info
        .iter()
        .filter_map(|(_, key, value)| {
            let index = key.strip_prefix("db")?.parse().ok()?;
            let field = |name: &str| {
                value
                    .split(',')
                    .find_map(|kv| kv.strip_prefix(name)?.strip_prefix('='))
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(0)
            };
            Some((index, field("keys"), field("expires")))
        })
        .collect();
    out.sort_by_key(|(index, ..)| *index);
    out
}

pub fn human_bytes(n: f64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = n;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub fn uptime(seconds: f64) -> String {
    let s = seconds as u64;
    let (d, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m {}s", s % 60)
    }
}

/// The headline numbers, labelled.
pub fn summary(info: &[(String, String, String)]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(version) = get(info, "redis_version") {
        let mode = get(info, "redis_mode").unwrap_or("standalone");
        out.push(("Version".into(), format!("{version} ({mode})")));
    }
    if let Some(up) = number(info, "uptime_in_seconds") {
        out.push(("Uptime".into(), uptime(up)));
    }
    if let Some(used) = number(info, "used_memory") {
        let max = number(info, "maxmemory").unwrap_or(0.);
        let text = if max > 0. {
            format!(
                "{} of {} ({:.0}%)",
                human_bytes(used),
                human_bytes(max),
                used / max * 100.
            )
        } else {
            format!("{} (no maxmemory)", human_bytes(used))
        };
        out.push(("Memory".into(), text));
    }
    if let Some(peak) = number(info, "used_memory_peak") {
        out.push(("Peak memory".into(), human_bytes(peak)));
    }
    if let Some(policy) = get(info, "maxmemory_policy") {
        out.push(("Eviction policy".into(), policy.to_owned()));
    }
    if let (Some(hits), Some(misses)) = (
        number(info, "keyspace_hits"),
        number(info, "keyspace_misses"),
    ) {
        let total = hits + misses;
        let text = if total > 0. {
            format!("{:.1}% ({hits} hits, {misses} misses)", hits / total * 100.)
        } else {
            "no lookups yet".into()
        };
        out.push(("Hit rate".into(), text));
    }
    let keyspace = keyspace(info);
    if !keyspace.is_empty() {
        let keys: u64 = keyspace.iter().map(|(_, k, _)| k).sum();
        let expires: u64 = keyspace.iter().map(|(_, _, e)| e).sum();
        out.push((
            "Keys".into(),
            format!(
                "{keys} in {} databases, {expires} with a TTL",
                keyspace.len()
            ),
        ));
    }
    if let Some(evicted) = get(info, "evicted_keys") {
        out.push(("Evicted keys".into(), evicted.to_owned()));
    }
    if let Some(expired) = get(info, "expired_keys") {
        out.push(("Expired keys".into(), expired.to_owned()));
    }
    if let Some(clients) = get(info, "connected_clients") {
        out.push(("Clients".into(), clients.to_owned()));
    }
    if let Some(ops) = get(info, "instantaneous_ops_per_sec") {
        out.push(("Operations / s".into(), ops.to_owned()));
    }
    if let Some(ratio) = get(info, "mem_fragmentation_ratio") {
        out.push(("Fragmentation".into(), ratio.to_owned()));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = "# Server\r\nredis_version:7.2.7\r\nredis_mode:standalone\r\nuptime_in_seconds:90061\r\n\r\n\
                        # Memory\r\nused_memory:1048576\r\nmaxmemory:0\r\nmaxmemory_policy:noeviction\r\n\r\n\
                        # Stats\r\nkeyspace_hits:75\r\nkeyspace_misses:25\r\n\r\n\
                        # Keyspace\r\ndb0:keys=15,expires=3,avg_ttl=0\r\ndb3:keys=2,expires=0,avg_ttl=0\r\n";

    #[test]
    fn parses_sections_keyspace_and_summary() {
        let info = parse(INFO);
        assert_eq!(
            info[0],
            ("Server".into(), "redis_version".into(), "7.2.7".into())
        );
        assert_eq!(keyspace(&info), [(0, 15, 3), (3, 2, 0)]);
        let summary = summary(&info);
        let get = |k: &str| summary.iter().find(|(l, _)| l == k).map(|(_, v)| v.clone());
        assert_eq!(get("Version").as_deref(), Some("7.2.7 (standalone)"));
        assert_eq!(get("Uptime").as_deref(), Some("1d 1h"));
        assert_eq!(get("Memory").as_deref(), Some("1.0 MB (no maxmemory)"));
        assert_eq!(
            get("Hit rate").as_deref(),
            Some("75.0% (75 hits, 25 misses)")
        );
        assert_eq!(
            get("Keys").as_deref(),
            Some("17 in 2 databases, 3 with a TTL")
        );
    }
}
