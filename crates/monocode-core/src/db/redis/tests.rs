//! Tests against a real server: `MONOCODE_TEST_REDIS=host:port` of a
//! throwaway Redis (they write and flush db 15). Skipped without it.

use super::live::LiveEvent;
use super::*;
use crate::db::runtime::runtime;
use crate::db::source::{DataSource, DbKind};

fn test_source() -> Option<DataSource> {
    let spec = std::env::var("MONOCODE_TEST_REDIS").ok()?;
    let (host, port) = spec.rsplit_once(':')?;
    let mut source = DataSource::new_of(DbKind::Redis, "test");
    source.host = host.to_owned();
    source.port = port.parse().ok()?;
    source.database = "15".into();
    source.read_only = false;
    Some(source)
}

#[test]
fn console_commands_scans_and_key_details_work_on_a_server() {
    let Some(source) = test_source() else {
        return;
    };
    runtime().block_on(async {
        let conn = RedisConnection::connect(&source, None).await.unwrap();
        assert!(conn.version().await.unwrap().starts_with("Redis "));
        conn.execute("FLUSHDB", 10).await.unwrap();
        conn.execute(r#"SET "user:1" "{\"name\": \"Ada\"}""#, 10)
            .await
            .unwrap();
        conn.execute("HSET user:2 name Bob age 40", 10)
            .await
            .unwrap();
        conn.execute("RPUSH queue a b c d e", 10).await.unwrap();
        conn.execute("ZADD board 1 x 2 y", 10).await.unwrap();
        conn.execute("EXPIRE queue 100", 10).await.unwrap();

        let r = conn.execute("GET user:1", 10).await.unwrap();
        assert_eq!(r.rows[0][0].as_deref(), Some(r#"{"name": "Ada"}"#));
        let r = conn.execute("HGETALL user:2", 10).await.unwrap();
        assert_eq!(r.columns[0].name, "field");
        assert_eq!(r.rows.len(), 2);
        let r = conn.execute("LRANGE queue 0 -1", 3).await.unwrap();
        assert_eq!(r.rows.len(), 3);
        assert!(r.has_more);
        let e = conn.execute("GETT x", 10).await.unwrap_err();
        assert_eq!(e.code.as_deref(), Some("ERR"), "{e:?}");
        let e = conn.execute("LPUSH user:1 x", 10).await.unwrap_err();
        assert_eq!(e.code.as_deref(), Some("WRONGTYPE"), "{e:?}");
        assert!(conn.execute("SUBSCRIBE news", 10).await.is_err());

        let page = conn.scan(15, "user:*", 0, 100).await.unwrap();
        assert_eq!(page.cursor, 0);
        let mut names: Vec<_> = page
            .keys
            .iter()
            .map(|k| (k.name.as_str(), k.kind.as_str()))
            .collect();
        names.sort();
        assert_eq!(names, [("user:1", "string"), ("user:2", "hash")]);
        let all = conn.scan(15, "", 0, 100).await.unwrap();
        assert_eq!(all.keys.len(), 4);
        assert!(all.keys.iter().find(|k| k.name == "queue").unwrap().ttl_ms > 0);

        let meta = conn.key_meta(15, b"user:1").await.unwrap().unwrap();
        assert_eq!(meta.kind, "string");
        assert_eq!(meta.format, Some(Format::Json));
        assert_eq!(meta.length, Some(15));
        let meta = conn.key_meta(15, b"queue").await.unwrap().unwrap();
        assert_eq!(meta.length, Some(5));
        assert!(meta.ttl_ms > 0);
        assert!(conn.key_meta(15, b"missing").await.unwrap().is_none());

        let dbs = conn.databases().await.unwrap();
        assert_eq!(dbs.iter().find(|d| d.index == 15).unwrap().keys, 4);
        assert!(conn
            .database_names(false)
            .await
            .unwrap()
            .contains(&"db15".to_owned()));

        // A SELECT inside a longer statement lasts only for it.
        let r = conn.execute("SELECT 14\nDBSIZE", 10).await.unwrap();
        assert_eq!(r.rows[0][0].as_deref(), Some("0"));
        assert_eq!(conn.current_db(), 15);
        // SELECT changes only where this connection's commands go.
        let r = conn.execute("SELECT 14", 10).await.unwrap();
        assert!(r.rows[0][0].as_deref().unwrap().contains("db14"));
        assert_eq!(conn.current_db(), 14);
        conn.execute("FLUSHDB", 10).await.unwrap();
        assert_eq!(
            conn.execute("EXISTS user:1", 10).await.unwrap().rows[0][0].as_deref(),
            Some("0")
        );
        conn.execute("SELECT 15", 10).await.unwrap();

        assert_eq!(conn.count_matching(15, "user:*").await.unwrap(), 2);
        assert_eq!(conn.delete_matching(15, "user:*").await.unwrap(), 2);
        assert_eq!(conn.count_matching(15, "*").await.unwrap(), 2);

        // A blocking command is cancelled and the console keeps working.
        let conn = std::sync::Arc::new(conn);
        let running = {
            let conn = conn.clone();
            runtime().spawn(async move { conn.execute("BLPOP nothing 30", 10).await })
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        conn.cancel();
        let e = running.await.unwrap().unwrap_err();
        assert!(e.cancelled, "{e:?}");
        assert_eq!(
            conn.execute("PING", 10).await.unwrap().rows[0][0].as_deref(),
            Some("PONG")
        );
        conn.execute("FLUSHDB", 10).await.unwrap();
    });

    let mut read_only = source.clone();
    read_only.read_only = true;
    runtime().block_on(async {
        let conn = RedisConnection::connect(&read_only, None).await.unwrap();
        let e = conn.execute("SET a 1", 10).await.unwrap_err();
        assert_eq!(e.code.as_deref(), Some("READONLY"));
        assert!(conn.execute("GET a", 10).await.is_ok());
        assert!(conn.delete_matching(15, "*").await.is_err());
        assert!(conn
            .command(15, &[b"DEL".to_vec(), b"a".to_vec()])
            .await
            .is_err());
    });
}

#[test]
fn key_statements_read_each_type() {
    assert_eq!(
        key_statement("string", b"a b", None, 0, 500),
        r#"GET "a b""#
    );
    assert_eq!(
        key_statement("list", b"q", Some(9), 500, 500),
        "LRANGE q 500 999"
    );
    assert_eq!(
        key_statement("zset", b"z", None, 0, 100),
        "ZRANGE z 0 99 WITHSCORES"
    );
    assert_eq!(key_statement("hash", b"h", Some(3), 0, 500), "HGETALL h");
    assert_eq!(
        key_statement("hash", b"h", Some(WHOLE_LIMIT + 1), 0, 500),
        "HSCAN h 0 COUNT 1000"
    );
    assert_eq!(db_index("db3"), Some(3));
    assert_eq!(db_index(" 7 "), Some(7));
    assert_eq!(db_index(""), None);
    assert_eq!(prefix_format(b"!\x80\x05\x95"), Format::Pickle);
    assert_eq!(
        prefix_format("{\"a\": \"ç".as_bytes().split_last().unwrap().1),
        Format::Json
    );
}

#[test]
fn collections_analysis_and_live_streams_work_on_a_server() {
    let Some(mut source) = test_source() else {
        return;
    };
    source.database = "13".into();
    runtime().block_on(async {
        let conn = RedisConnection::connect(&source, None).await.unwrap();
        conn.execute("FLUSHDB", 10).await.unwrap();
        for i in 0..30 {
            conn.execute(&format!("HSET h f{i} v{i}"), 10)
                .await
                .unwrap();
            conn.execute(&format!("ZADD z {i} m{i}"), 10).await.unwrap();
            conn.execute(&format!("SADD s m{i}"), 10).await.unwrap();
            conn.execute(&format!("RPUSH l item{i}"), 10).await.unwrap();
            conn.execute(&format!("SET user:{i} x EX 100"), 10)
                .await
                .unwrap();
        }
        conn.execute("XADD st * a 1 b 2", 10).await.unwrap();
        conn.execute("XADD st * a 3", 10).await.unwrap();

        let page = conn
            .scan_entries(13, "hash", b"h", 0, "f1*", 100)
            .await
            .unwrap();
        assert_eq!(page.cursor, 0);
        assert_eq!(page.entries.len(), 11, "f1 and f10..f19");
        assert!(page.entries.iter().all(|e| e.value.starts_with(b"v1")));
        let page = conn
            .scan_entries(13, "zset", b"z", 0, "", 100)
            .await
            .unwrap();
        assert_eq!(page.entries.len(), 30);
        assert!(page.entries.iter().all(|e| e.score.is_some()));
        let page = conn
            .scan_entries(13, "set", b"s", 0, "m2*", 100)
            .await
            .unwrap();
        assert_eq!(page.entries.len(), 11);
        let items = conn.list_range(13, b"l", 10, 12).await.unwrap();
        assert_eq!(items[0].field, b"10");
        assert_eq!(items[2].value, b"item12");
        let ranked = conn.zset_range(13, b"z", 0, 2).await.unwrap();
        assert_eq!(ranked[2].score, Some(2.));
        let entries = conn.stream_entries(13, b"st", "+", 10).await.unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].fields, [(b"a".to_vec(), b"3".to_vec())]);
        assert_eq!(
            conn.value(13, b"user:3").await.unwrap(),
            Some(b"x".to_vec())
        );
        assert_eq!(conn.value(13, b"missing").await.unwrap(), None);

        let stats = conn.stats().await.unwrap();
        assert!(!stats.version.is_empty());
        assert!(stats
            .keyspace
            .iter()
            .any(|(db, keys, _)| *db == 13 && *keys == 35));
        assert!(conn.slowlog(10).await.is_ok());
        assert!(!conn.clients().await.unwrap().is_empty());

        let seen = std::sync::atomic::AtomicU64::new(0);
        let a = conn
            .analyze(13, 0, ":", |n| {
                seen.store(n, std::sync::atomic::Ordering::Relaxed)
            })
            .await
            .unwrap();
        assert_eq!((a.total, a.sampled), (35, 35));
        assert_eq!(seen.load(std::sync::atomic::Ordering::Relaxed), 35);
        let users = a.namespaces.iter().find(|n| n.name == "user:").unwrap();
        assert_eq!(users.keys, 30);
        assert_eq!(a.ttl.hour, 30);
        assert_eq!(a.ttl.none, 5);
        assert!(a.memory > 0 && !a.memory_unknown);
        assert_eq!(a.types.iter().map(|t| t.keys).sum::<u64>(), 35);
        let small = conn.analyze(13, 10, ":", |_| {}).await.unwrap();
        assert_eq!(small.sampled, 10);
        assert!(small.estimated_memory() > small.memory);

        // Pub/Sub and MONITOR on connections of their own.
        let (tx, rx) = async_channel::unbounded();
        let live = conn.subscribe(vec!["news.*".into()], tx).unwrap();
        assert_eq!(rx.recv().await.unwrap(), LiveEvent::Started);
        conn.execute("PUBLISH news.tech hello", 10).await.unwrap();
        match rx.recv().await.unwrap() {
            LiveEvent::Message {
                channel,
                pattern,
                payload,
            } => {
                assert_eq!(channel, "news.tech");
                assert_eq!(pattern.as_deref(), Some("news.*"));
                assert_eq!(payload, b"hello");
            }
            other => panic!("{other:?}"),
        }
        let channels = conn.channels("").await.unwrap();
        assert!(
            channels.is_empty(),
            "pattern subscriptions are not channels: {channels:?}"
        );
        drop(live);
        let (tx, rx) = async_channel::unbounded();
        let monitor = conn.monitor(tx).unwrap();
        assert_eq!(rx.recv().await.unwrap(), LiveEvent::Started);
        conn.execute("GET monitored", 10).await.unwrap();
        loop {
            match rx.recv().await.unwrap() {
                LiveEvent::Command(line) if line.contains("monitored") => break,
                LiveEvent::Command(_) => {}
                other => panic!("{other:?}"),
            }
        }
        drop(monitor);
        conn.execute("FLUSHDB", 10).await.unwrap();
    });
}

#[test]
fn bulk_actions_cover_patterns_types_and_chosen_keys_on_a_server() {
    use super::bulk::{Action, Target};
    let Some(mut source) = test_source() else {
        return;
    };
    source.database = "12".into();
    runtime().block_on(async {
        let conn = RedisConnection::connect(&source, None).await.unwrap();
        conn.execute("FLUSHDB", 10).await.unwrap();
        for i in 0..1200 {
            conn.execute(&format!("SET cache:{i} v"), 10).await.unwrap();
        }
        conn.execute("HSET cache:h f v", 10).await.unwrap();
        conn.execute("SET other x", 10).await.unwrap();

        let strings = Target::pattern("cache:*", Some("string"));
        assert_eq!(conn.count_target(12, &strings).await.unwrap(), 1200);
        assert_eq!(
            conn.count_target(12, &Target::pattern("cache:*", None))
                .await
                .unwrap(),
            1201
        );

        let seen = std::sync::atomic::AtomicU64::new(0);
        let r = conn
            .bulk(12, &strings, Action::Expire(500), |n| {
                seen.store(n, std::sync::atomic::Ordering::Relaxed)
            })
            .await
            .unwrap();
        assert_eq!((r.matched, r.changed), (1200, 1200));
        assert_eq!(seen.load(std::sync::atomic::Ordering::Relaxed), 1200);
        let ttl = conn.execute("TTL cache:7", 10).await.unwrap();
        assert!(ttl.rows[0][0].as_deref().unwrap().parse::<i64>().unwrap() > 0);
        assert_eq!(
            conn.execute("TTL cache:h", 10).await.unwrap().rows[0][0].as_deref(),
            Some("-1")
        );

        let r = conn
            .bulk(12, &strings, Action::Persist, |_| {})
            .await
            .unwrap();
        assert_eq!(r.changed, 1200);
        assert_eq!(
            conn.execute("TTL cache:7", 10).await.unwrap().rows[0][0].as_deref(),
            Some("-1")
        );

        let chosen = Target::Keys(vec![
            b"cache:1".to_vec(),
            b"other".to_vec(),
            b"missing".to_vec(),
        ]);
        let names = conn.target_keys(12, &chosen, 10).await.unwrap();
        assert_eq!(names.len(), 3);
        let r = conn
            .bulk(12, &chosen, Action::Delete, |_| {})
            .await
            .unwrap();
        assert_eq!((r.matched, r.changed), (3, 2));

        let r = conn
            .bulk(
                12,
                &Target::pattern("cache:*", None),
                Action::Delete,
                |_| {},
            )
            .await
            .unwrap();
        assert_eq!(r.changed, 1200);
        assert_eq!(
            conn.execute("DBSIZE", 10).await.unwrap().rows[0][0].as_deref(),
            Some("0")
        );
    });
    let mut read_only = source.clone();
    read_only.read_only = true;
    runtime().block_on(async {
        let conn = RedisConnection::connect(&read_only, None).await.unwrap();
        let e = conn
            .bulk(12, &Target::pattern("*", None), Action::Delete, |_| {})
            .await
            .unwrap_err();
        assert_eq!(e.code.as_deref(), Some("READONLY"));
    });
}

#[test]
fn editing_groups_keeps_the_connection() {
    let mut a = DataSource::new_of(DbKind::Redis, "cache");
    let mut b = a.clone();
    b.key_groups.push(crate::db::KeyGroup {
        name: "Sessions".into(),
        pattern: "session:*".into(),
        kind: String::new(),
    });
    assert!(a.same_connection(&b));
    a.port = 6380;
    assert!(!a.same_connection(&b));
}
