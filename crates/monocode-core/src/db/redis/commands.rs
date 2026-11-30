//! What a Redis command does, decided from its name (and subcommand) alone:
//! whether it reads, writes, needs a confirmation, or cannot run in a
//! console at all. Unknown commands count as writes, so a read-only source
//! never runs something it cannot vouch for.

use crate::db::analysis::Impact;

/// Commands (lowercase; `container|sub` for subcommands) that only read.
const READS: &[&str] = &[
    // keys
    "exists",
    "type",
    "ttl",
    "pttl",
    "expiretime",
    "pexpiretime",
    "keys",
    "scan",
    "randomkey",
    "dump",
    "touch",
    "sort_ro",
    "dbsize",
    "object|encoding",
    "object|freq",
    "object|idletime",
    "object|refcount",
    "object|help",
    "memory|usage",
    "memory|stats",
    "memory|doctor",
    "memory|malloc-stats",
    "memory|help",
    // strings and bitmaps
    "get",
    "getrange",
    "substr",
    "mget",
    "strlen",
    "lcs",
    "getbit",
    "bitcount",
    "bitpos",
    "bitfield_ro",
    // hashes
    "hget",
    "hgetall",
    "hkeys",
    "hvals",
    "hlen",
    "hmget",
    "hexists",
    "hstrlen",
    "hscan",
    "hrandfield",
    "httl",
    "hpttl",
    "hexpiretime",
    "hpexpiretime",
    // lists
    "lindex",
    "llen",
    "lrange",
    "lpos",
    // sets
    "scard",
    "sismember",
    "smismember",
    "smembers",
    "srandmember",
    "sscan",
    "sdiff",
    "sinter",
    "sintercard",
    "sunion",
    // sorted sets
    "zcard",
    "zcount",
    "zlexcount",
    "zrange",
    "zrangebylex",
    "zrangebyscore",
    "zrevrange",
    "zrevrangebylex",
    "zrevrangebyscore",
    "zrank",
    "zrevrank",
    "zscore",
    "zmscore",
    "zscan",
    "zrandmember",
    "zdiff",
    "zinter",
    "zintercard",
    "zunion",
    // streams
    "xlen",
    "xrange",
    "xrevrange",
    "xread",
    "xpending",
    "xinfo|stream",
    "xinfo|groups",
    "xinfo|consumers",
    "xinfo|help",
    // hyperloglog, geo
    "pfcount",
    "geopos",
    "geodist",
    "geohash",
    "georadius_ro",
    "georadiusbymember_ro",
    "geosearch",
    // scripting
    "eval_ro",
    "evalsha_ro",
    "fcall_ro",
    "script|exists",
    "function|list",
    "function|dump",
    "function|stats",
    "function|help",
    // server and connection
    "ping",
    "echo",
    "info",
    "time",
    "lastsave",
    "role",
    "lolwut",
    "command",
    "command|count",
    "command|docs",
    "command|getkeys",
    "command|getkeysandflags",
    "command|info",
    "command|list",
    "command|help",
    "config|get",
    "config|help",
    "slowlog|get",
    "slowlog|len",
    "slowlog|help",
    "client|list",
    "client|info",
    "client|getname",
    "client|id",
    "client|help",
    "client|trackinginfo",
    "client|getredir",
    "latency|latest",
    "latency|history",
    "latency|doctor",
    "latency|graph",
    "latency|histogram",
    "latency|help",
    "acl|whoami",
    "acl|list",
    "acl|users",
    "acl|cat",
    "acl|getuser",
    "acl|log",
    "acl|help",
    "module|list",
    "module|help",
    "pubsub|channels",
    "pubsub|numsub",
    "pubsub|numpat",
    "pubsub|shardchannels",
    "pubsub|shardnumsub",
    "pubsub|help",
    "select",
    // RedisJSON
    "json.get",
    "json.mget",
    "json.type",
    "json.strlen",
    "json.arrlen",
    "json.arrindex",
    "json.objkeys",
    "json.objlen",
    "json.resp",
    "json.debug",
];

/// Commands that have subcommands: their second word decides.
const CONTAINERS: &[&str] = &[
    "object", "memory", "xinfo", "script", "function", "command", "config", "slowlog", "client",
    "latency", "acl", "module", "pubsub", "cluster", "debug", "xgroup",
];

/// Commands that cannot run in a console: they hold the connection
/// (subscriptions, MONITOR, replication) or change the protocol.
const REFUSED: &[&str] = &[
    "subscribe",
    "psubscribe",
    "ssubscribe",
    "unsubscribe",
    "punsubscribe",
    "sunsubscribe",
    "monitor",
    "sync",
    "psync",
    "quit",
    "reset",
    "hello",
    "multi",
    "exec",
    "discard",
    "watch",
    "unwatch",
    "auth",
    "readonly",
    "readwrite",
    "client|reply",
    "client|tracking",
];

/// Commands that block until something arrives. The connection is shared
/// with the tree, browser and dashboard, so they would stall all of them.
const BLOCKING: &[&str] = &[
    "blpop",
    "brpop",
    "brpoplpush",
    "blmove",
    "blmpop",
    "bzpopmin",
    "bzpopmax",
    "bzmpop",
    "wait",
    "waitaof",
];

/// Writes that are worth a second look, with what the confirmation says.
fn sweeping(name: &str) -> Option<&'static str> {
    Some(match name {
        "flushall" => "FLUSHALL deletes every key in every database of the server.",
        "flushdb" => "FLUSHDB deletes every key in the database.",
        "keys" => "KEYS walks every key at once and blocks the server meanwhile; SCAN does not.",
        "shutdown" => "SHUTDOWN stops the Redis server.",
        "swapdb" => "SWAPDB exchanges the contents of two databases.",
        "config|set" | "config|rewrite" | "config|resetstat" => {
            "This changes the server's configuration."
        }
        "script|flush" | "function|flush" | "function|delete" | "function|restore" => {
            "This removes scripts or functions from the server."
        }
        "client|kill" | "client|pause" => "This affects other clients of the server.",
        "acl|setuser" | "acl|deluser" | "acl|load" | "acl|save" => {
            "This changes the server's users."
        }
        "replicaof" | "slaveof" | "failover" | "migrate" => {
            "This changes how the server replicates."
        }
        "debug" => "DEBUG commands can crash or stall the server.",
        _ => return None,
    })
}

/// The name a command is classified by: `get`, or `config|get`.
pub fn command_name(args: &[Vec<u8>]) -> String {
    let Some(first) = args.first() else {
        return String::new();
    };
    let name = String::from_utf8_lossy(first).to_ascii_lowercase();
    match args.get(1) {
        Some(sub) if CONTAINERS.contains(&name.as_str()) => {
            format!(
                "{name}|{}",
                String::from_utf8_lossy(sub).to_ascii_lowercase()
            )
        }
        _ => name,
    }
}

pub fn reads(name: &str) -> bool {
    READS.contains(&name)
}

/// Why a command cannot run in a console, when it cannot: it holds or
/// changes the shared connection, or blocks it.
pub fn refused(args: &[Vec<u8>]) -> Option<String> {
    let name = command_name(args);
    let base = name.split('|').next().unwrap_or(&name);
    let shown = name.replace('|', " ").to_ascii_uppercase();
    if REFUSED.contains(&base) || REFUSED.contains(&name.as_str()) {
        return Some(format!(
            "{shown} cannot run in a console: it holds or changes the connection"
        ));
    }
    let blocks_stream = matches!(base, "xread" | "xreadgroup")
        && args
            .iter()
            .skip(1)
            .any(|a| a.eq_ignore_ascii_case(b"block"));
    if BLOCKING.contains(&base) || blocks_stream {
        return Some(format!(
            "{shown} cannot run in a console: it blocks the connection the view shares"
        ));
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Assessment {
    pub impact: Impact,
    /// When `impact.sweeping`, what the confirmation says.
    pub reason: Option<&'static str>,
}

/// Whether one command line writes, and whether it needs confirming. A line
/// that does not parse is left to fail when it runs.
pub fn assess(line: &str) -> Assessment {
    let args = super::parse::tokenize(line).unwrap_or_default();
    let name = command_name(&args);
    if name.is_empty() {
        return Assessment {
            impact: Impact {
                writes: false,
                sweeping: false,
            },
            reason: None,
        };
    }
    let base = name.split('|').next().unwrap_or(&name);
    let reason = sweeping(&name).or_else(|| sweeping(base));
    // ACL LOG reads, ACL LOG RESET clears the server's log.
    let resets_log = name == "acl|log"
        && args
            .get(2)
            .is_some_and(|a| a.eq_ignore_ascii_case(b"reset"));
    Assessment {
        impact: Impact {
            writes: (!reads(&name) && name != "keys") || resets_log,
            sweeping: reason.is_some(),
        },
        reason,
    }
}

/// Command names for completion, uppercase, subcommands as `CONFIG GET`.
pub fn completion_names() -> Vec<String> {
    let mut names: Vec<String> = READS
        .iter()
        .chain(WRITES)
        .map(|n| n.replace('|', " ").to_ascii_uppercase())
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Common writes, for completion only (anything not in READS writes).
const WRITES: &[&str] = &[
    "set",
    "setex",
    "psetex",
    "setnx",
    "getset",
    "getdel",
    "getex",
    "append",
    "incr",
    "incrby",
    "incrbyfloat",
    "decr",
    "decrby",
    "mset",
    "msetnx",
    "setrange",
    "setbit",
    "bitop",
    "bitfield",
    "del",
    "unlink",
    "expire",
    "pexpire",
    "expireat",
    "pexpireat",
    "persist",
    "rename",
    "renamenx",
    "copy",
    "move",
    "restore",
    "sort",
    "hset",
    "hsetnx",
    "hmset",
    "hdel",
    "hincrby",
    "hincrbyfloat",
    "hexpire",
    "hpersist",
    "lpush",
    "rpush",
    "lpushx",
    "rpushx",
    "lpop",
    "rpop",
    "lset",
    "lrem",
    "ltrim",
    "linsert",
    "lmove",
    "rpoplpush",
    "sadd",
    "srem",
    "spop",
    "smove",
    "sdiffstore",
    "sinterstore",
    "sunionstore",
    "zadd",
    "zrem",
    "zincrby",
    "zpopmin",
    "zpopmax",
    "zremrangebyrank",
    "zremrangebyscore",
    "zremrangebylex",
    "zrangestore",
    "zunionstore",
    "zinterstore",
    "zdiffstore",
    "xadd",
    "xdel",
    "xtrim",
    "xack",
    "xclaim",
    "xautoclaim",
    "xgroup|create",
    "xgroup|destroy",
    "xgroup|setid",
    "pfadd",
    "pfmerge",
    "geoadd",
    "eval",
    "evalsha",
    "fcall",
    "flushdb",
    "flushall",
    "swapdb",
    "save",
    "bgsave",
    "bgrewriteaof",
    "config|set",
    "config|rewrite",
    "config|resetstat",
    "slowlog|reset",
    "client|kill",
    "client|setname",
    "script|flush",
    "script|load",
    "function|load",
    "function|delete",
    "memory|purge",
    "json.set",
    "json.del",
    "json.arrappend",
    "json.numincrby",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_writes_and_sweeping_commands() {
        let a = assess("get user:1");
        assert!(!a.impact.writes && !a.impact.sweeping);
        assert!(assess("HSET h f v").impact.writes);
        assert!(!assess("config get maxmemory").impact.writes);
        let set = assess("CONFIG SET maxmemory 1gb");
        assert!(set.impact.writes && set.impact.sweeping);
        let flush = assess("flushdb");
        assert!(flush.impact.writes && flush.impact.sweeping);
        // KEYS only reads, but blocks the server: it is confirmed.
        let keys = assess("KEYS *");
        assert!(!keys.impact.writes && keys.impact.sweeping);
        // Unknown commands count as writes.
        assert!(assess("MYMODULE.DOTHING x").impact.writes);
        assert!(!assess("").impact.writes);
        assert!(!assess("ACL LOG 10").impact.writes);
        assert!(assess("acl log reset").impact.writes);
    }

    #[test]
    fn connection_holding_commands_are_refused() {
        let refused = |line: &str| refused(&crate::db::redis::parse::tokenize(line).unwrap());
        assert!(refused("subscribe ch").is_some());
        assert!(refused("monitor").is_some());
        assert!(refused("get k").is_none());
        assert!(refused("CLIENT REPLY OFF").is_some());
        assert!(refused("client tracking on").is_some());
        assert!(refused("READONLY").is_some());
        assert!(refused("client list").is_none());
        assert!(refused("BLPOP q 0").is_some());
        assert!(refused("wait 1 0").is_some());
        assert!(refused("XREAD BLOCK 0 STREAMS s $").is_some());
        assert!(refused("XREAD COUNT 5 STREAMS s 0").is_none());
        assert_eq!(
            command_name(&[b"CLIENT".to_vec(), b"LIST".to_vec()]),
            "client|list"
        );
        assert_eq!(command_name(&[b"HGET".to_vec(), b"k".to_vec()]), "hget");
    }
}
