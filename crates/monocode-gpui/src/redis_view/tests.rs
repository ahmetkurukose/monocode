use super::*;
use gpui::{TestAppContext, WindowHandle};
use monocode_core::db::ResultColumn;

fn open(cx: &mut TestAppContext, dir: &std::path::Path) -> WindowHandle<RedisView> {
    cx.update(input::bind);
    let dir = dir.to_path_buf();
    let window = cx.update(|cx| {
        cx.open_window(Default::default(), move |_, cx| {
            cx.new(|cx| RedisView::new(dir, cx))
        })
        .unwrap()
    });
    cx.refresh().unwrap();
    window
}

#[gpui::test]
fn the_view_lists_only_redis_sources_of_its_project(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let mut pg = DataSource::new("warehouse");
    pg.projects = vec!["/work/a".into()];
    let mut cache = DataSource::new_of(DbKind::Redis, "cache");
    cache.projects = vec!["/work/a".into()];
    let mut other = DataSource::new_of(DbKind::Redis, "elsewhere");
    other.projects = vec!["/work/b".into()];
    DataSourceStore::new(dir.path())
        .save(&[pg, cache, other])
        .unwrap();
    let window = open(cx, dir.path());
    window
        .update(cx, |view, _, cx| {
            assert_eq!(view.sources.len(), 2, "PostgreSQL is not listed");
            view.set_scope(Some("/work/a".into()), vec!["/work/a".into()], cx);
            let shown: Vec<&str> = view.shown().map(|s| s.name.as_str()).collect();
            assert_eq!(shown, ["cache"]);
            assert_eq!(view.source().map(|s| s.name.as_str()), Some("cache"));
        })
        .unwrap();
    cx.refresh().unwrap();
}

#[gpui::test]
fn keys_fold_into_rows_and_the_type_filter_narrows_them(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let window = open(cx, dir.path());
    window
        .update(cx, |view, _, cx| {
            let key = |name: &str, kind: &str| KeyInfo {
                raw: name.as_bytes().to_vec(),
                name: name.into(),
                kind: kind.into(),
                ttl_ms: -1,
            };
            view.browser.keys = vec![
                key("user:1", "hash"),
                key("user:2", "string"),
                key("session:9", "string"),
                key("plain", "list"),
            ];
            view.browser.rebuild(":");
            let labels = |view: &RedisView| -> Vec<String> {
                view.browser
                    .rows
                    .iter()
                    .map(|r| match r {
                        browser::Row::Folder { label, .. } => format!("{label}/"),
                        browser::Row::Key { ix, start, .. } => {
                            key_label(&view.browser.keys[*ix], *start)
                        }
                    })
                    .collect()
            };
            assert_eq!(labels(view), ["session/", "user/", "plain"]);
            view.browser.expanded.insert("user:".into());
            view.browser.rebuild(":");
            assert_eq!(labels(view), ["session/", "user/", "1", "2", "plain"]);
            view.browser.kind = "string";
            view.browser.rebuild(":");
            assert_eq!(labels(view), ["session/", "user/", "2"]);
            view.browser.tree_mode = false;
            view.browser.rebuild(":");
            assert_eq!(labels(view), ["session:9", "user:2"]);
            cx.notify();
        })
        .unwrap();
    cx.refresh().unwrap();
}

#[test]
fn replies_print_like_redis_cli() {
    let result =
        |columns: &[&str], rows: Vec<Vec<Option<&str>>>| QueryResultFixture::make(columns, rows);
    assert_eq!(
        cli::print(&result(&["value"], vec![vec![Some("PONG")]])),
        "PONG"
    );
    assert_eq!(
        cli::print(&result(&["integer"], vec![vec![Some("3")]])),
        "(integer) 3"
    );
    assert_eq!(cli::print(&result(&["value"], vec![vec![None]])), "(nil)");
    assert_eq!(
        cli::print(&result(
            &["#", "value"],
            vec![vec![Some("1"), Some("a")], vec![Some("2"), Some("b")]]
        )),
        "1) a\n2) b"
    );
    assert_eq!(
        cli::print(&result(
            &["field", "value"],
            vec![vec![Some("f"), Some("v")]]
        )),
        "field | value\nf | v"
    );
    assert_eq!(
        dialogs::stream_fields("a=1\n b = two \n"),
        Some(vec![
            b"a".to_vec(),
            b"1".to_vec(),
            b"b".to_vec(),
            b"two".to_vec()
        ])
    );
    assert_eq!(dialogs::stream_fields("no equals"), None);
}

struct QueryResultFixture;

impl QueryResultFixture {
    fn make(columns: &[&str], rows: Vec<Vec<Option<&str>>>) -> monocode_core::db::QueryResult {
        monocode_core::db::QueryResult {
            statement: String::new(),
            columns: columns
                .iter()
                .map(|c| ResultColumn { name: (*c).into() })
                .collect(),
            rows: rows
                .into_iter()
                .map(|r| r.into_iter().map(|c| c.map(str::to_owned)).collect())
                .collect(),
            affected: None,
            has_more: false,
            execution_ms: 0.,
            elapsed_ms: 0.,
        }
    }
}

#[gpui::test]
fn the_bar_acts_on_chosen_keys_then_the_group_then_the_filter(cx: &mut TestAppContext) {
    use monocode_core::db::KeyGroup;
    use monocode_core::db::redis::bulk::Target;
    let dir = tempfile::tempdir().unwrap();
    let mut cache = DataSource::new_of(DbKind::Redis, "cache");
    cache.key_groups = vec![KeyGroup {
        name: "Sessions".into(),
        pattern: "session:*".into(),
        kind: String::new(),
    }];
    DataSourceStore::new(dir.path()).save(&[cache]).unwrap();
    let window = open(cx, dir.path());
    window
        .update(cx, |view, _, cx| {
            let key = |name: &str| KeyInfo {
                raw: name.as_bytes().to_vec(),
                name: name.into(),
                kind: "string".into(),
                ttl_ms: -1,
            };
            view.browser.tree_mode = false;
            view.browser.keys = vec![key("a"), key("b"), key("c"), key("d")];
            view.browser.rebuild(":");
            assert!(
                view.bulk_target(cx).is_none(),
                "nothing filtered, nothing chosen"
            );

            view.browser
                .filter
                .update(cx, |input, cx| input.set_text("user:*".into(), cx));
            let (_, target) = view.bulk_target(cx).unwrap();
            assert_eq!(target, Target::pattern("user:*", None));

            view.browser.group = Some(0);
            let (label, target) = view.bulk_target(cx).unwrap();
            assert_eq!(target, Target::pattern("session:*", None));
            assert!(label.starts_with("Sessions"));

            let cmd = gpui::Modifiers {
                platform: true,
                ..Default::default()
            };
            let shift = gpui::Modifiers {
                shift: true,
                ..Default::default()
            };
            view.click_key(1, 1, cmd, cx);
            view.click_key(3, 3, shift, cx);
            let (label, target) = view.bulk_target(cx).unwrap();
            assert_eq!(label, "3 chosen");
            assert_eq!(
                target,
                Target::Keys(vec![b"b".to_vec(), b"c".to_vec(), b"d".to_vec()])
            );
            // ⌘-click again drops a key; a plain click starts over.
            view.click_key(2, 2, cmd, cx);
            assert_eq!(view.browser.selection.len(), 2);
            view.click_key(0, 0, gpui::Modifiers::default(), cx);
            assert!(view.browser.selection.is_empty());
        })
        .unwrap();
    cx.refresh().unwrap();
}

#[gpui::test]
fn groups_are_saved_with_the_source_and_removed_without_touching_keys(cx: &mut TestAppContext) {
    use monocode_core::db::KeyGroup;
    let dir = tempfile::tempdir().unwrap();
    let mut pg = DataSource::new("warehouse");
    pg.comment = "kept".into();
    DataSourceStore::new(dir.path())
        .save(&[pg, DataSource::new_of(DbKind::Redis, "cache")])
        .unwrap();
    let window = open(cx, dir.path());
    window
        .update(cx, |view, _, cx| {
            let group = |name: &str, pattern: &str| KeyGroup {
                name: name.into(),
                pattern: pattern.into(),
                kind: String::new(),
            };
            view.save_group(None, group("Flask", "flask_cache_*"), cx);
            view.save_group(None, group("Sessions", "session:*"), cx);
            assert_eq!(view.browser.group, Some(1));
            assert_eq!(view.browser.filter.read(cx).content.as_ref(), "session:*");
            view.save_group(Some(0), group("Flask cache", "flask_cache_*"), cx);
            let saved = DataSourceStore::new(dir.path()).load();
            assert_eq!(saved.len(), 2, "the other sources are kept");
            assert_eq!(saved[0].comment, "kept");
            let names: Vec<&str> = saved[1]
                .key_groups
                .iter()
                .map(|g| g.name.as_str())
                .collect();
            assert_eq!(names, ["Flask cache", "Sessions"]);
            view.remove_group(0, cx);
            let saved = DataSourceStore::new(dir.path()).load();
            assert_eq!(saved[1].key_groups.len(), 1);
            assert_eq!(view.browser.group, None);
        })
        .unwrap();
    cx.refresh().unwrap();
}

#[gpui::test]
fn opening_a_folder_relists_rows_without_folding_again(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let window = open(cx, dir.path());
    window
        .update(cx, |view, _, cx| {
            let key = |name: &str| KeyInfo {
                raw: name.as_bytes().to_vec(),
                name: name.into(),
                kind: "string".into(),
                ttl_ms: -1,
            };
            view.browser.keys = vec![key("a:1"), key("a:2"), key("b")];
            view.browser.rebuild(":");
            assert_eq!(view.browser.rows.len(), 2, "a/ and b");
            view.browser.expanded.insert("a:".into());
            view.browser.flatten();
            assert_eq!(view.browser.rows.len(), 4, "a/, 1, 2, b");
            // Clearing (another database) forgets the rows.
            view.browser.clear(cx);
            assert!(view.browser.rows.is_empty() && view.browser.keys.is_empty());
        })
        .unwrap();
    cx.refresh().unwrap();
}
