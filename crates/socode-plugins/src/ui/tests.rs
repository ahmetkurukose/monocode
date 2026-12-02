//! Tests of the plugin UI model: catalog, parser, patches, revisions and
//! host-owned data.

use serde_json::{Map, Value, json};

use super::catalog::{self, Children, PropKind};
use super::data::{LogRing, TableSource, TreeSource};
use super::limits;
use super::patch;
use super::tree::{self, Child, Node, parse};
use super::view::{Ack, ViewModel};

// ---------------------------------------------------------------- helpers

/// Wraps `child` in a node of `kind` without `json!` (which would copy the
/// child recursively).
fn wrap(kind: &str, child: Value) -> Value {
    let mut map = Map::new();
    map.insert("type".to_owned(), Value::String(kind.to_owned()));
    map.insert("children".to_owned(), Value::Array(vec![child]));
    Value::Object(map)
}

/// Drops a deeply nested value without recursion.
fn drop_deep(value: Value) {
    let mut stack = vec![value];
    while let Some(mut v) = stack.pop() {
        match &mut v {
            Value::Array(items) => stack.extend(items.drain(..)),
            Value::Object(map) => {
                for (_, child) in std::mem::take(map) {
                    stack.push(child);
                }
            }
            _ => {}
        }
    }
}

fn ok(tree: Value) -> tree::Parsed {
    match parse(&tree) {
        Ok(parsed) => parsed,
        Err(e) => panic!("refused: {e}"),
    }
}

fn refused(tree: Value) -> String {
    match parse(&tree) {
        Ok(parsed) => panic!("accepted: {:?}", parsed.root),
        Err(e) => e,
    }
}

fn child_keys(node: &Node) -> Vec<&str> {
    node.nodes().map(|n| n.key.as_str()).collect()
}

// ---------------------------------------------------------------- catalog

#[test]
fn catalog_has_every_component_once() {
    let names = [
        "Stack",
        "Row",
        "Grid",
        "Split",
        "Tabs",
        "Tab",
        "Toolbar",
        "Card",
        "Separator",
        "Scroll",
        "Collapsible",
        "Field",
        "Text",
        "Heading",
        "Badge",
        "Icon",
        "Code",
        "Link",
        "Markdown",
        "KeyValue",
        "Callout",
        "EmptyState",
        "RelativeTime",
        "Progress",
        "Steps",
        "Spinner",
        "Image",
        "Button",
        "IconButton",
        "Input",
        "Textarea",
        "Switch",
        "Checkbox",
        "Select",
        "Radio",
        "Slider",
        "Menu",
        "List",
        "ListItem",
        "Table",
        "Tree",
        "LogView",
        "DiffView",
        "Terminal",
        "CodeView",
    ];
    for name in names {
        assert!(catalog::find(name).is_some(), "{name} missing");
    }
    assert_eq!(catalog::all().len(), names.len());
    assert!(catalog::find("Unsupported").is_none());
}

#[test]
fn catalog_policies() {
    let policy = |name| catalog::find(name).unwrap().children;
    assert_eq!(policy("Tabs"), Children::Only("Tab"));
    assert_eq!(policy("List"), Children::Only("ListItem"));
    assert_eq!(policy("Split"), Children::Count(2, 4));
    assert_eq!(policy("Field"), Children::Count(1, 1));
    assert_eq!(policy("Menu"), Children::Count(1, 1));
    for name in ["Text", "Heading", "Badge", "Code", "Link"] {
        assert_eq!(policy(name), Children::Text, "{name}");
    }
    for name in ["Callout", "EmptyState"] {
        assert_eq!(policy(name), Children::Inline, "{name}");
    }
    for name in [
        "Icon",
        "Markdown",
        "Table",
        "Tree",
        "Button",
        "Input",
        "Separator",
    ] {
        assert_eq!(policy(name), Children::None, "{name}");
    }
    assert_eq!(policy("Toolbar"), Children::Any);
}

#[test]
fn catalog_required_props_are_known() {
    let required = |name| catalog::find(name).unwrap().required;
    assert_eq!(required("IconButton"), &["label", "icon"]);
    assert_eq!(required("Icon"), &["name"]);
    assert_eq!(required("Image"), &["src"]);
    assert_eq!(required("Table"), &["source", "columns"]);
    assert_eq!(required("Tree"), &["source"]);
    assert_eq!(required("LogView"), &["stream"]);
    assert_eq!(required("Tab"), &["id", "title"]);
    assert_eq!(required("Markdown"), &["source"]);
    for component in catalog::all() {
        for prop in component.required {
            assert!(component.prop(prop).is_some(), "{}.{prop}", component.name);
        }
        let mut seen = std::collections::HashSet::new();
        for (prop, _) in component.props {
            assert!(seen.insert(*prop), "{}.{prop} twice", component.name);
        }
    }
}

#[test]
fn catalog_value_controls_and_pressables() {
    let mut values: Vec<&str> = catalog::all()
        .iter()
        .filter(|c| c.value_control)
        .map(|c| c.name)
        .collect();
    values.sort();
    let mut expected = vec![
        "Input",
        "Textarea",
        "Switch",
        "Checkbox",
        "Select",
        "Radio",
        "Slider",
        "Tabs",
        "Collapsible",
        "Table",
        "Tree",
        "List",
    ];
    expected.sort();
    assert_eq!(values, expected);

    let mut pressable: Vec<&str> = catalog::all()
        .iter()
        .filter(|c| c.pressable)
        .map(|c| c.name)
        .collect();
    pressable.sort();
    assert_eq!(
        pressable,
        ["Button", "Card", "IconButton", "Link", "ListItem"]
    );
}

#[test]
fn catalog_callbacks_exist() {
    let callbacks = [
        "onPress",
        "onChange",
        "onSubmit",
        "onSelect",
        "onToggle",
        "onResize",
        "onSortChange",
        "onSelectionChange",
        "onActivate",
        "onContextMenu",
        "onExpand",
        "onLoadMore",
        "onFollowChange",
        "onFileChange",
        "onLineComment",
        "onExit",
        "onLineClick",
        "onLink",
    ];
    for cb in callbacks {
        assert!(
            catalog::all()
                .iter()
                .any(|c| c.prop(cb) == Some(PropKind::Callback)),
            "{cb}"
        );
    }
    let button = catalog::find("Button").unwrap();
    assert_eq!(button.prop("testId"), Some(PropKind::String));
    assert_eq!(button.prop("tone"), Some(PropKind::Tone));
    assert_eq!(button.prop("colour"), None);
}

// ---------------------------------------------------------------- parser

#[test]
fn parses_keys_paths_and_counts() {
    let parsed = ok(json!({
        "type": "Stack", "key": "root",
        "children": [
            { "type": "Heading", "props": { "level": 1 }, "children": ["Pods"] },
            { "type": "Button", "key": "merge", "props": { "label": "Merge", "tone": "accent", "onPress": { "$cb": "c4f2" } } },
            { "type": "Text", "children": ["a", "b"] }
        ]
    }));
    assert_eq!(parsed.nodes, 4);
    assert!(parsed.warnings.is_empty(), "{:?}", parsed.warnings);
    assert_eq!(parsed.root.key, "root");
    assert_eq!(child_keys(&parsed.root), ["#0", "merge", "#2"]);
    let merge = tree::find(&parsed.root, "root/merge").unwrap();
    assert_eq!(merge.callback("onPress"), Some("c4f2"));
    assert_eq!(merge.str("tone"), Some("accent"));
    assert_eq!(tree::find(&parsed.root, "root/#2").unwrap().text(), "ab");
    assert_eq!(
        tree::find(&parsed.root, "root/#0").unwrap().f64("level"),
        Some(1.0)
    );
}

#[test]
fn root_defaults_and_array_root() {
    let parsed = ok(json!({ "type": "Spinner" }));
    assert_eq!(parsed.root.key, "root");

    let parsed = ok(json!([
        { "type": "Spinner", "key": "a" },
        { "type": "Text", "children": ["x"] }
    ]));
    assert_eq!(parsed.root.kind, "Stack");
    assert_eq!(parsed.root.key, "root");
    assert_eq!(parsed.nodes, 3);
    assert_eq!(child_keys(&parsed.root), ["a", "#1"]);

    // A number key is taken as its text.
    let parsed = ok(json!({ "type": "Stack", "children": [{ "type": "Spinner", "key": 7 }] }));
    assert_eq!(child_keys(&parsed.root), ["7"]);

    assert!(refused(json!("text")).contains("node"));
    assert!(refused(json!({ "props": {} })).contains("type"));
}

#[test]
fn duplicate_keys_refuse() {
    let e = refused(json!({ "type": "Stack", "children": [
        { "type": "Spinner", "key": "a" },
        { "type": "Spinner", "key": "a" }
    ]}));
    assert!(e.contains("duplicate key"), "{e}");
    // An author key that equals an index key collides too.
    let e = refused(json!({ "type": "Stack", "children": [
        { "type": "Spinner", "key": "#1" },
        { "type": "Spinner" }
    ]}));
    assert!(e.contains("duplicate key"), "{e}");
    // The same key under different parents is fine.
    ok(json!({ "type": "Stack", "children": [
        { "type": "Stack", "key": "a", "children": [{ "type": "Spinner", "key": "x" }] },
        { "type": "Stack", "key": "b", "children": [{ "type": "Spinner", "key": "x" }] }
    ]}));
}

#[test]
fn bad_keys_refuse() {
    assert!(
        refused(json!({ "type": "Stack", "children": [{ "type": "Spinner", "key": "a/b" }] }))
            .contains("/")
    );
    assert!(
        refused(json!({ "type": "Stack", "children": [{ "type": "Spinner", "key": true }] }))
            .contains("key")
    );
}

#[test]
fn child_policies_refuse() {
    // Tab outside Tabs, ListItem outside List.
    assert!(
        refused(json!({ "type": "Stack", "children": [
            { "type": "Tab", "props": { "id": "a", "title": "A" } }
        ]}))
        .contains("Tab")
    );
    assert!(
        refused(json!({ "type": "Stack", "children": [
            { "type": "ListItem", "props": { "title": "A" } }
        ]}))
        .contains("ListItem")
    );
    assert!(
        refused(json!({ "type": "Tab", "props": { "id": "a", "title": "A" } })).contains("root")
    );
    // Only Tab in Tabs.
    assert!(
        refused(json!({ "type": "Tabs", "children": [{ "type": "Spinner" }] })).contains("Tab")
    );
    ok(
        json!({ "type": "Tabs", "props": { "value": "a" }, "children": [
            { "type": "Tab", "key": "a", "props": { "id": "a", "title": "A" }, "children": [{ "type": "Spinner" }] },
            { "type": "Tab", "key": "b", "props": { "id": "b", "title": "B" } }
        ]}),
    );
    ok(json!({ "type": "List", "children": [{ "type": "ListItem", "props": { "title": "A" } }] }));

    // Split takes 2 to 4.
    let split = |n: usize| json!({ "type": "Split", "children": (0..n).map(|_| json!({ "type": "Spinner" })).collect::<Vec<_>>() });
    assert!(parse(&split(1)).is_err());
    assert!(parse(&split(2)).is_ok());
    assert!(parse(&split(4)).is_ok());
    assert!(parse(&split(5)).is_err());
    // Field and Menu take exactly one.
    assert!(
        refused(json!({ "type": "Field", "props": { "label": "Name" } })).contains("at least 1")
    );
    ok(json!({ "type": "Field", "props": { "label": "Name" }, "children": [{ "type": "Input" }] }));
    assert!(
        parse(&json!({ "type": "Menu", "children": [
            { "type": "Button" }, { "type": "Button" }
        ]}))
        .is_err()
    );
    ok(json!({ "type": "Menu", "props": { "items": [] }, "children": [{ "type": "Button" }] }));

    // No children.
    assert!(
        refused(json!({ "type": "Button", "children": [{ "type": "Spinner" }] }))
            .contains("no children")
    );
    assert!(parse(&json!({ "type": "Spinner", "children": ["x"] })).is_err());
    // Children must be a list of nodes or strings.
    assert!(parse(&json!({ "type": "Stack", "children": { "type": "Spinner" } })).is_err());
    assert!(parse(&json!({ "type": "Stack", "children": [5] })).is_err());
}

#[test]
fn text_children_only_where_allowed() {
    assert!(refused(json!({ "type": "Stack", "children": ["loose"] })).contains("text"));
    assert!(parse(&json!({ "type": "Field", "children": ["loose"] })).is_err());
    ok(json!({ "type": "Text", "children": ["fine"] }));
    // Text takes only strings.
    assert!(
        parse(&json!({ "type": "Text", "children": [{ "type": "Code", "children": ["x"] }] }))
            .is_err()
    );
    // Inline: strings and inline nodes.
    ok(
        json!({ "type": "Callout", "props": { "tone": "warning" }, "children": [
            "Read ", { "type": "Link", "props": { "href": "https://example.com" }, "children": ["this"] }
        ]}),
    );
    assert!(parse(&json!({ "type": "Callout", "children": [{ "type": "Stack" }] })).is_err());
    // A row of actions under a Callout's text is fine.
    ok(json!({ "type": "Callout", "props": { "tone": "danger" }, "children": [
        "It failed.",
        { "type": "Row", "children": [{ "type": "Button", "props": { "label": "Retry" } }] }
    ]}));
    ok(
        json!({ "type": "EmptyState", "props": { "title": "Nothing" }, "children": [
            { "type": "Button", "props": { "label": "Add" } }
        ]}),
    );
    // Toolbar: inline controls only, no text.
    ok(json!({ "type": "Toolbar", "children": [
        { "type": "Button", "props": { "label": "Run" } },
        { "type": "Separator" },
        { "type": "Input", "props": { "kind": "search" } }
    ]}));
    assert!(parse(&json!({ "type": "Toolbar", "children": [{ "type": "Stack" }] })).is_err());
    assert!(parse(&json!({ "type": "Toolbar", "children": ["text"] })).is_err());
    // An unknown component may sit in an inline parent (as a placeholder).
    ok(json!({ "type": "Callout", "children": [{ "type": "Sparkline" }] }));
}

#[test]
fn interactive_inside_pressable_refuses() {
    for control in limits_controls() {
        let e = refused(json!({ "type": "List", "children": [
            { "type": "ListItem", "props": { "title": "A", "onPress": { "$cb": "p" } }, "children": [control.clone()] }
        ]}));
        assert!(e.contains("pressable"), "{e}");
        let e = refused(
            json!({ "type": "Card", "props": { "onPress": { "$cb": "p" } }, "children": [
                { "type": "Stack", "children": [control.clone()] }
            ]}),
        );
        assert!(e.contains("pressable"), "{e}");
    }
    // Without onPress the Card and ListItem are not pressable.
    ok(
        json!({ "type": "Card", "props": { "title": "T" }, "children": [{ "type": "Button", "props": { "label": "B" } }] }),
    );
    ok(json!({ "type": "List", "children": [
        { "type": "ListItem", "props": { "title": "A" }, "children": [{ "type": "Button" }] }
    ]}));
    // Non-interactive content is fine inside a pressable.
    ok(json!({ "type": "List", "children": [
        { "type": "ListItem", "props": { "title": "A", "onPress": { "$cb": "p" } }, "children": [
            { "type": "Text", "children": ["fine"] }, { "type": "Badge", "children": ["3"] }
        ]}
    ]}));
}

fn limits_controls() -> Vec<Value> {
    vec![
        json!({ "type": "Button" }),
        json!({ "type": "IconButton", "props": { "icon": "plug", "label": "Plug" } }),
        json!({ "type": "Input" }),
        json!({ "type": "Switch" }),
        json!({ "type": "Checkbox" }),
        json!({ "type": "Select" }),
        json!({ "type": "Radio" }),
        json!({ "type": "Slider" }),
        json!({ "type": "Link", "children": ["x"] }),
        json!({ "type": "Menu", "children": [{ "type": "Spinner" }] }),
        json!({ "type": "Textarea" }),
    ]
}

#[test]
fn callback_must_be_a_string() {
    let e = refused(json!({ "type": "Button", "props": { "onPress": { "$cb": 5 } } }));
    assert!(e.contains("$cb"), "{e}");
    // Nested in a JSON prop, and in an unknown prop.
    assert!(parse(&json!({ "type": "Menu", "props": { "items": [{ "id": "a", "run": { "$cb": [] } }] }, "children": [{ "type": "Button" }] })).is_err());
    assert!(parse(&json!({ "type": "Button", "props": { "onHover": { "$cb": null } } })).is_err());
    // A callback prop that is not a callback is dropped.
    let parsed = ok(json!({ "type": "Button", "props": { "onPress": "go" } }));
    assert!(parsed.root.props.is_empty());
    assert_eq!(parsed.warnings.len(), 1);
}

#[test]
fn unknown_props_and_values_degrade() {
    let parsed = ok(json!({ "type": "Button", "props": {
        "label": "Merge",
        "colour": "red",
        "tone": "pink",
        "variant": "outline",
        "disabled": "yes",
        "loading": null,
        "testId": "merge-button"
    }}));
    let props = &parsed.root.props;
    assert_eq!(props.get("label"), Some(&json!("Merge")));
    assert_eq!(props.get("variant"), Some(&json!("outline")));
    assert_eq!(props.get("testId"), Some(&json!("merge-button")));
    assert!(!props.contains_key("colour"));
    assert!(!props.contains_key("tone"));
    assert!(!props.contains_key("disabled"));
    assert!(!props.contains_key("loading"));
    assert_eq!(parsed.warnings.len(), 3, "{:?}", parsed.warnings);
    assert!(
        parsed
            .warnings
            .iter()
            .any(|w| w.contains("unknown prop \"colour\""))
    );
    assert!(
        parsed
            .warnings
            .iter()
            .any(|w| w.contains("\"tone\"") && w.contains("not allowed"))
    );

    // Lengths.
    let parsed = ok(json!({ "type": "Stack", "props": { "width": "40%", "height": "wide" } }));
    assert_eq!(parsed.root.str("width"), Some("40%"));
    assert!(!parsed.root.props.contains_key("height"));
    let parsed = ok(json!({ "type": "Stack", "props": { "width": 120, "height": "fill" } }));
    assert_eq!(parsed.root.props.len(), 2);
    // Common props and $edit.
    let parsed = ok(
        json!({ "type": "Input", "props": { "value": "a", "$edit": 3, "hidden": false, "tooltip": "t" } }),
    );
    assert_eq!(parsed.root.edit_stamp(), Some(3));
    assert!(parsed.warnings.is_empty());
}

#[test]
fn unknown_component_becomes_placeholder() {
    let parsed = ok(json!({ "type": "Stack", "children": [
        { "type": "Sparkline", "key": "s", "props": { "points": [1, 2] }, "children": [{ "type": "Spinner" }] }
    ]}));
    let node = tree::find(&parsed.root, "root/s").unwrap();
    assert_eq!(node.kind, "Unsupported");
    assert_eq!(node.str("name"), Some("Sparkline"));
    assert!(node.str("reason").is_some());
    assert!(node.children.is_empty());
    assert_eq!(parsed.nodes, 2);
    assert_eq!(parsed.warnings.len(), 1);
    assert!(parsed.warnings[0].contains("Sparkline"));
}

#[test]
fn missing_required_prop_becomes_placeholder() {
    let parsed = ok(json!({ "type": "Stack", "children": [
        { "type": "IconButton", "key": "b", "props": { "icon": "plug" } },
        { "type": "Tabs", "key": "t", "children": [{ "type": "Tab", "key": "x", "props": { "id": "x" } }] }
    ]}));
    let b = tree::find(&parsed.root, "root/b").unwrap();
    assert_eq!(b.kind, "Unsupported");
    assert_eq!(b.str("name"), Some("IconButton"));
    assert!(b.str("reason").unwrap().contains("label"));
    // A Tab placeholder still counts as a Tab inside Tabs.
    let x = tree::find(&parsed.root, "root/t/x").unwrap();
    assert_eq!(x.str("name"), Some("Tab"));
    assert_eq!(parsed.warnings.len(), 2);
    // A required prop dropped for its type is missing too.
    let parsed = ok(json!({ "type": "Icon", "props": { "name": 5 } }));
    assert_eq!(parsed.root.kind, "Unsupported");
}

#[test]
fn placeholder_shape() {
    let node = Node::placeholder("k", "Gauge", "unknown component");
    assert_eq!(node.kind, "Unsupported");
    assert_eq!(node.key, "k");
    assert_eq!(node.str("name"), Some("Gauge"));
    assert_eq!(node.str("reason"), Some("unknown component"));
    assert!(node.children.is_empty());
}

#[test]
fn depth_limit() {
    let mut v = json!({ "type": "Spinner" });
    for _ in 1..limits::MAX_DEPTH {
        v = wrap("Stack", v);
    }
    assert!(parse(&v).is_ok());
    let v = wrap("Stack", v);
    let e = refused(v);
    assert!(e.contains("deeper"), "{e}");
}

#[test]
fn hostile_depth_is_refused_without_overflow() {
    let mut v = json!({ "type": "Spinner" });
    for _ in 0..100_000 {
        v = wrap("Stack", v);
    }
    assert!(parse(&v).is_err());
    drop_deep(v);

    // Deep JSON inside a prop, small in bytes.
    let mut deep = json!(1);
    for _ in 0..100_000 {
        deep = Value::Array(vec![deep]);
    }
    let mut props = Map::new();
    props.insert("columns".to_owned(), deep);
    let mut node = Map::new();
    node.insert("type".to_owned(), json!("Grid"));
    node.insert("props".to_owned(), Value::Object(props));
    let v = Value::Object(node);
    let e = parse(&v).unwrap_err();
    assert!(e.contains("nests"), "{e}");

    // And through a patch.
    let root = ok(json!({ "type": "Stack" })).root;
    let mut deep_node = json!({ "type": "Spinner" });
    for _ in 0..100_000 {
        deep_node = wrap("Stack", deep_node);
    }
    let mut op = Map::new();
    op.insert("op".to_owned(), json!("insert"));
    op.insert("parent".to_owned(), json!("root"));
    op.insert("index".to_owned(), json!(0));
    op.insert("node".to_owned(), deep_node);
    let ops = Value::Array(vec![Value::Object(op)]);
    assert!(patch::apply(&root, &ops).is_err());
    drop_deep(ops);
    drop_deep(v);
}

#[test]
fn node_limit() {
    let children = |n: usize| {
        (0..n)
            .map(|_| json!({ "type": "Spinner" }))
            .collect::<Vec<_>>()
    };
    let parsed = ok(json!({ "type": "Stack", "children": children(limits::MAX_NODES - 1) }));
    assert_eq!(parsed.nodes, limits::MAX_NODES);
    let e = refused(json!({ "type": "Stack", "children": children(limits::MAX_NODES) }));
    assert!(e.contains("nodes"), "{e}");
}

#[test]
fn size_and_string_limits() {
    let big = "x".repeat(15 * 1024);
    let children: Vec<Value> = (0..40)
        .map(|_| json!({ "type": "Text", "children": [big.clone()] }))
        .collect();
    let e = refused(json!({ "type": "Stack", "children": children }));
    assert!(e.contains("KiB"), "{e}");

    let too_long = "x".repeat(limits::MAX_TEXT_BYTES + 1);
    assert!(parse(&json!({ "type": "Text", "children": [too_long.clone()] })).is_err());
    assert!(parse(&json!({ "type": "Input", "props": { "value": too_long.clone() } })).is_err());
    let long_label = "x".repeat(limits::MAX_LABEL_BYTES + 1);
    assert!(parse(&json!({ "type": "Button", "props": { "label": long_label.clone() } })).is_err());
    assert!(parse(&json!({ "type": "Card", "props": { "title": long_label } })).is_err());
    // Markdown takes up to 64 KiB.
    ok(json!({ "type": "Markdown", "props": { "source": too_long } }));
    // Strings inside JSON props are bounded too.
    let huge = "x".repeat(limits::MAX_TEXT_BYTES + 1);
    assert!(
        parse(
            &json!({ "type": "KeyValue", "props": { "items": [{ "key": "a", "value": huge }] } })
        )
        .is_err()
    );
}

#[test]
fn props_limit() {
    let mut props = Map::new();
    for i in 0..=limits::MAX_PROPS {
        props.insert(format!("p{i}"), json!(1));
    }
    let e = refused(json!({ "type": "Stack", "props": props }));
    assert!(e.contains("props"), "{e}");
    assert!(parse(&json!({ "type": "Stack", "props": [] })).is_err());
}

#[test]
fn warnings_are_capped() {
    let children: Vec<Value> = (0..300)
        .map(|_| json!({ "type": "Spinner", "props": { "bogus": 1 } }))
        .collect();
    let parsed = ok(json!({ "type": "Stack", "children": children }));
    assert_eq!(parsed.warnings.len(), 101);
    assert!(parsed.warnings.last().unwrap().contains("200 more"));
}

#[test]
fn to_value_round_trips() {
    let parsed = ok(json!({ "type": "Stack", "key": "main", "children": [
        { "type": "Text", "children": ["a"] },
        { "type": "Gauge" },
        { "type": "Button", "key": "b", "props": { "label": "B", "onPress": { "$cb": "x" } } }
    ]}));
    let again = parse(&tree::to_value(&parsed.root)).unwrap();
    assert_eq!(again.root, parsed.root);
    assert!(again.warnings.is_empty());
    assert_eq!(tree::to_value(&parsed.root)["children"][0].get("key"), None);
}

// ---------------------------------------------------------------- patches

fn base() -> Node {
    ok(json!({ "type": "Stack", "key": "root", "children": [
        { "type": "Row", "key": "header", "children": [
            { "type": "Text", "key": "count", "children": ["11 pods"] }
        ]},
        { "type": "List", "key": "problems", "children": [
            { "type": "ListItem", "key": "pod-7", "props": { "title": "pod-7" } },
            { "type": "ListItem", "key": "pod-8", "props": { "title": "pod-8" } }
        ]},
        { "type": "Stack", "key": "free" }
    ]}))
    .root
}

#[test]
fn patch_example_from_the_spec() {
    let root = base();
    let parsed = patch::apply(
        &root,
        &json!([
            { "op": "props", "path": "root/header/count", "set": { "tone": "muted" } },
            { "op": "remove", "path": "root/problems/pod-7" },
            { "op": "insert", "parent": "root/problems", "index": 0,
              "node": { "type": "ListItem", "key": "pod-9", "props": { "title": "worker-5c9", "tone": "danger" } } }
        ]),
    )
    .unwrap();
    let problems = tree::find(&parsed.root, "root/problems").unwrap();
    assert_eq!(child_keys(problems), ["pod-9", "pod-8"]);
    assert_eq!(
        tree::find(&parsed.root, "root/header/count")
            .unwrap()
            .str("tone"),
        Some("muted")
    );
    assert_eq!(parsed.nodes, 7);
    // The input tree is untouched.
    assert_eq!(root, base());
}

#[test]
fn patch_props_set_and_unset() {
    let root =
        ok(json!({ "type": "Button", "key": "b", "props": { "label": "A", "tone": "accent" } }))
            .root;
    let parsed = patch::apply(
        &root,
        &json!([{ "op": "props", "path": "b", "set": { "label": "B", "disabled": true, "colour": "x" }, "unset": ["tone"] }]),
    )
    .unwrap();
    assert_eq!(parsed.root.str("label"), Some("B"));
    assert_eq!(parsed.root.bool("disabled"), Some(true));
    assert!(!parsed.root.props.contains_key("tone"));
    assert!(!parsed.root.props.contains_key("colour"));
    assert_eq!(parsed.warnings.len(), 1);
    // null in `set` removes.
    let parsed = patch::apply(
        &parsed.root,
        &json!([{ "op": "props", "path": "b", "set": { "label": null } }]),
    )
    .unwrap();
    assert!(parsed.root.str("label").is_none());
}

#[test]
fn patch_replace() {
    let parsed = patch::apply(
        &base(),
        &json!([{ "op": "replace", "path": "root/header", "node": { "type": "Heading", "key": "header", "children": ["Pods"] } }]),
    )
    .unwrap();
    let header = tree::find(&parsed.root, "root/header").unwrap();
    assert_eq!(header.kind, "Heading");
    assert_eq!(header.text(), "Pods");
    // Replacing the root.
    let parsed = patch::apply(
        &base(),
        &json!([{ "op": "replace", "path": "root", "node": { "type": "Spinner" } }]),
    )
    .unwrap();
    assert_eq!(parsed.root.kind, "Spinner");
    assert_eq!(parsed.nodes, 1);
}

#[test]
fn patch_insert_and_index_keys() {
    let root = ok(json!({ "type": "Stack", "children": [
        { "type": "Text", "children": ["a"] },
        { "type": "Text", "children": ["b"] }
    ]}))
    .root;
    let parsed = patch::apply(
        &root,
        &json!([
            { "op": "insert", "parent": "root", "index": 0, "node": { "type": "Text", "children": ["z"] } },
            // Index keys follow positions: "#2" is now "b".
            { "op": "props", "path": "root/#2", "set": { "tone": "danger" } }
        ]),
    )
    .unwrap();
    let texts: Vec<String> = parsed.root.nodes().map(Node::text).collect();
    assert_eq!(texts, ["z", "a", "b"]);
    assert_eq!(child_keys(&parsed.root), ["#0", "#1", "#2"]);
    assert_eq!(
        tree::find(&parsed.root, "root/#2").unwrap().str("tone"),
        Some("danger")
    );
    // Appending at the end, and into a node with no children yet.
    let parsed = patch::apply(
        &base(),
        &json!([
            { "op": "insert", "parent": "root", "index": 3, "node": { "type": "Spinner", "key": "end" } },
            { "op": "insert", "parent": "root/free", "index": 0, "node": { "type": "Spinner", "key": "in" } }
        ]),
    )
    .unwrap();
    assert!(tree::find(&parsed.root, "root/end").is_some());
    assert!(tree::find(&parsed.root, "root/free/in").is_some());
    // Past the end.
    assert!(patch::apply(&base(), &json!([{ "op": "insert", "parent": "root", "index": 9, "node": { "type": "Spinner" } }])).is_err());
}

#[test]
fn patch_remove() {
    let parsed =
        patch::apply(&base(), &json!([{ "op": "remove", "path": "root/header" }])).unwrap();
    assert_eq!(child_keys(&parsed.root), ["problems", "free"]);
    assert_eq!(parsed.nodes, 5);
    assert!(patch::apply(&base(), &json!([{ "op": "remove", "path": "root" }])).is_err());
    assert!(patch::apply(&base(), &json!([{ "op": "remove", "path": "root/nope" }])).is_err());
    assert!(
        patch::apply(
            &base(),
            &json!([{ "op": "remove", "path": "other/header" }])
        )
        .is_err()
    );
}

#[test]
fn patch_move() {
    // Within the same parent: index is counted after the node is taken out.
    let parsed = patch::apply(
        &base(),
        &json!([{ "op": "move", "path": "root/header", "parent": "root", "index": 2 }]),
    )
    .unwrap();
    assert_eq!(child_keys(&parsed.root), ["problems", "free", "header"]);
    // Across parents, keeping the subtree.
    let parsed = patch::apply(
        &base(),
        &json!([{ "op": "move", "path": "root/header", "parent": "root/free", "index": 0 }]),
    )
    .unwrap();
    assert_eq!(child_keys(&parsed.root), ["problems", "free"]);
    assert_eq!(
        tree::find(&parsed.root, "root/free/header/count")
            .unwrap()
            .text(),
        "11 pods"
    );
    // Into a later unkeyed sibling whose index shifts.
    let root = ok(json!({ "type": "Stack", "children": [
        { "type": "Spinner", "key": "s" },
        { "type": "Stack" },
        { "type": "Stack" }
    ]}))
    .root;
    let parsed = patch::apply(
        &root,
        &json!([{ "op": "move", "path": "root/s", "parent": "root/#2", "index": 0 }]),
    )
    .unwrap();
    let last = parsed.root.nodes().last().unwrap();
    assert_eq!(child_keys(last), ["s"]);
    // Into itself.
    assert!(patch::apply(&base(), &json!([{ "op": "move", "path": "root/header", "parent": "root/header/count", "index": 0 }])).is_err());
    assert!(
        patch::apply(
            &base(),
            &json!([{ "op": "move", "path": "root", "parent": "root/free", "index": 0 }])
        )
        .is_err()
    );
}

#[test]
fn patch_refuses_whole_on_invalid_result() {
    // Duplicate key.
    let e = patch::apply(
        &base(),
        &json!([{ "op": "insert", "parent": "root", "index": 0, "node": { "type": "Spinner", "key": "free" } }]),
    )
    .unwrap_err();
    assert!(e.contains("duplicate"), "{e}");
    // A component where the parent forbids it.
    assert!(patch::apply(
        &base(),
        &json!([{ "op": "insert", "parent": "root/problems", "index": 0, "node": { "type": "Spinner" } }]),
    )
    .is_err());
    // An interactive control into a pressable ListItem.
    let e = patch::apply(
        &base(),
        &json!([
            { "op": "props", "path": "root/problems/pod-7", "set": { "onPress": { "$cb": "p" } } },
            { "op": "insert", "parent": "root/problems/pod-7", "index": 0, "node": { "type": "Button" } }
        ]),
    )
    .unwrap_err();
    assert!(e.contains("pressable"), "{e}");
    // A bad op anywhere refuses everything.
    assert!(
        patch::apply(
            &base(),
            &json!([
                { "op": "remove", "path": "root/header" },
                { "op": "frobnicate" }
            ]),
        )
        .is_err()
    );
    assert!(patch::apply(&base(), &json!({ "op": "remove", "path": "root/header" })).is_err());
    assert!(
        patch::apply(
            &base(),
            &json!([{ "op": "props", "path": "root", "set": [] }])
        )
        .is_err()
    );
    assert!(
        patch::apply(
            &base(),
            &json!([{ "op": "replace", "path": "root/header", "node": "x" }])
        )
        .is_err()
    );
}

#[test]
fn patch_keeps_placeholders_quietly() {
    let parsed = ok(json!({ "type": "Stack", "children": [
        { "type": "Gauge", "key": "g" },
        { "type": "Tabs", "key": "t", "children": [{ "type": "Tab", "key": "x", "props": { "id": "x" } }] }
    ]}));
    assert_eq!(parsed.warnings.len(), 2);
    let patched = patch::apply(
        &parsed.root,
        &json!([{ "op": "props", "path": "root/t", "set": { "value": "x" } }]),
    )
    .unwrap();
    assert!(patched.warnings.is_empty(), "{:?}", patched.warnings);
    let g = tree::find(&patched.root, "root/g").unwrap();
    assert_eq!(g.kind, "Unsupported");
    assert_eq!(g.str("name"), Some("Gauge"));
    assert_eq!(
        tree::find(&patched.root, "root/t/x").unwrap().str("name"),
        Some("Tab")
    );
}

#[test]
fn patch_changes_string_children_by_replace() {
    let parsed = patch::apply(
        &base(),
        &json!([{ "op": "replace", "path": "root/header/count", "node": { "type": "Text", "key": "count", "children": ["12 pods"] } }]),
    )
    .unwrap();
    let count = tree::find(&parsed.root, "root/header/count").unwrap();
    assert_eq!(count.children, vec![Child::Text("12 pods".to_owned())]);
}

// ---------------------------------------------------------------- view

#[test]
fn render_revisions() {
    let mut view = ViewModel::new("v1");
    assert!(matches!(
        view.render(0, &json!({ "type": "Spinner" })),
        Ack::Refused { rev: 0, .. }
    ));
    assert_eq!(
        view.render(1, &json!({ "type": "Button", "props": { "colour": "x" } })),
        Ack::Accepted {
            rev: 1,
            warnings: vec!["root: Button: unknown prop \"colour\" dropped".to_owned()]
        }
    );
    assert_eq!(view.rev, 1);
    // Same or older revision.
    assert!(matches!(
        view.render(1, &json!({ "type": "Spinner" })),
        Ack::Refused { rev: 1, .. }
    ));
    assert_eq!(view.root.as_ref().unwrap().kind, "Button");
    // A bad tree keeps the last good one and its revision.
    let ack = view.render(2, &json!({ "type": "Stack", "children": ["x"] }));
    assert!(matches!(ack, Ack::Refused { rev: 2, .. }));
    assert_eq!(view.rev, 1);
    assert_eq!(view.root.as_ref().unwrap().kind, "Button");
    // Revisions may skip.
    assert!(matches!(
        view.render(5, &json!({ "type": "Spinner" })),
        Ack::Accepted { rev: 5, .. }
    ));
    assert_eq!(view.rev, 5);
}

#[test]
fn patch_revisions_and_resync() {
    let mut view = ViewModel::new("v1");
    // No tree yet.
    assert!(matches!(view.patch(1, 0, &json!([])), Ack::Refused { .. }));
    view.render(
        3,
        &json!({ "type": "Stack", "children": [{ "type": "Spinner", "key": "s" }] }),
    );
    // Base is not the revision on screen.
    assert_eq!(view.patch(4, 2, &json!([])), Ack::Resync);
    assert_eq!(view.rev, 3);
    // Not above the current revision.
    assert!(matches!(
        view.patch(3, 3, &json!([])),
        Ack::Refused { rev: 3, .. }
    ));
    // Applies.
    let ack = view.patch(4, 3, &json!([{ "op": "remove", "path": "root/s" }]));
    assert_eq!(
        ack,
        Ack::Accepted {
            rev: 4,
            warnings: vec![]
        }
    );
    assert_eq!(view.rev, 4);
    assert_eq!(view.root.as_ref().unwrap().children.len(), 0);
    // A failing patch keeps the tree and revision.
    assert!(matches!(
        view.patch(5, 4, &json!([{ "op": "remove", "path": "root/s" }])),
        Ack::Refused { rev: 5, .. }
    ));
    assert_eq!(view.rev, 4);
    assert_eq!(view.patch(6, 5, &json!([])), Ack::Resync);
}

#[test]
fn edit_rule() {
    let mut view = ViewModel::new("v1");
    view.render(
        1,
        &json!({ "type": "Input", "key": "q", "props": { "value": "a" } }),
    );
    let input = view.root.clone().unwrap();
    // No edit sent yet: the plugin's value is taken.
    assert!(view.takes_value("q", &input));
    assert_eq!(view.next_edit("q"), 1);
    assert_eq!(view.next_edit("q"), 2);
    // A render without a stamp, or with an older one, is from before the
    // user's keys.
    assert!(!view.takes_value("q", &input));
    view.render(
        2,
        &json!({ "type": "Input", "key": "q", "props": { "value": "ab", "$edit": 1 } }),
    );
    assert!(!view.takes_value("q", view.root.as_ref().unwrap()));
    view.render(
        3,
        &json!({ "type": "Input", "key": "q", "props": { "value": "abc", "$edit": 2 } }),
    );
    assert!(view.takes_value("q", view.root.as_ref().unwrap()));
    // Edits are counted per control.
    assert_eq!(view.next_edit("other"), 1);
}

// ---------------------------------------------------------------- table

fn table() -> TableSource {
    let mut t = TableSource::default();
    t.apply(&json!([{ "op": "upsert", "rows": [
        { "key": "a", "cells": { "name": "worker-b", "restarts": 10, "status": { "text": "Running", "tone": "success" } } },
        { "key": "b", "cells": { "name": "Worker-a", "restarts": 2, "status": { "text": "crashloop", "tone": "danger" } } },
        { "key": "c", "cells": { "name": "api", "restarts": 2.5 } },
        { "key": "d", "cells": { "name": "db" , "restarts": 2, "status": "Pending" } }
    ]}]))
    .unwrap();
    t
}

fn keys(t: &TableSource, idx: &[usize]) -> Vec<String> {
    idx.iter().map(|&i| t.row(i).unwrap().key.clone()).collect()
}

#[test]
fn table_upsert_keeps_position() {
    let mut t = table();
    t.apply(&json!({ "source": "pods", "ops": [
        { "op": "upsert", "rows": [
            { "key": "b", "cells": { "name": "renamed" } },
            { "key": "e", "cells": { "name": "new" } }
        ]}
    ]}))
    .unwrap();
    let all: Vec<&str> = t.rows.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(all, ["a", "b", "c", "d", "e"]);
    assert_eq!(t.rows[1].cells.get("name"), Some(&json!("renamed")));
    assert!(!t.rows[1].cells.contains_key("restarts"));
}

#[test]
fn table_remove_clear_and_stream_form() {
    let mut t = table();
    t.apply(&json!([{ "op": "remove", "keys": ["b", "zzz"] }]))
        .unwrap();
    assert_eq!(t.rows.len(), 3);
    // Stream form: one row per op.
    t.apply(&json!({ "op": "upsert", "key": "x", "cells": { "name": "x" } }))
        .unwrap();
    t.apply(&json!([{ "op": "upsert", "key": "a", "cells": { "name": "a2" } }]))
        .unwrap();
    assert_eq!(t.rows[0].cells.get("name"), Some(&json!("a2")));
    t.apply(&json!({ "op": "remove", "key": "c" })).unwrap();
    let all: Vec<&str> = t.rows.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(all, ["a", "d", "x"]);
    // Remove then upsert in one patch.
    t.apply(
        &json!([{ "op": "remove", "keys": ["a"] }, { "op": "upsert", "key": "a", "cells": {} }]),
    )
    .unwrap();
    let all: Vec<&str> = t.rows.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(all, ["d", "x", "a"]);
    t.apply(&json!([{ "op": "clear" }])).unwrap();
    assert!(t.rows.is_empty());
}

#[test]
fn table_refuses_bad_rows_whole() {
    let mut t = table();
    let big = "x".repeat(limits::MAX_CELL_BYTES + 1);
    assert!(
        t.apply(&json!([
            { "op": "remove", "keys": ["a"] },
            { "op": "upsert", "rows": [{ "key": "z", "cells": { "name": big } }] }
        ]))
        .is_err()
    );
    // Nothing applied.
    assert_eq!(t.rows.len(), 4);
    assert!(
        t.apply(&json!([{ "op": "upsert", "rows": [{ "key": "z", "cells": { "name": [1] } }] }]))
            .is_err()
    );
    assert!(t.apply(&json!([{ "op": "upsert", "rows": [{ "key": "z", "cells": { "name": { "tone": "danger" } } }] }])).is_err());
    assert!(
        t.apply(&json!([{ "op": "upsert", "rows": [{ "cells": {} }] }]))
            .is_err()
    );
    assert!(t.apply(&json!([{ "op": "sort" }])).is_err());
    let mut cells = Map::new();
    for i in 0..=limits::MAX_TABLE_COLUMNS {
        cells.insert(format!("c{i}"), json!(i));
    }
    assert!(
        t.apply(&json!([{ "op": "upsert", "rows": [{ "key": "z", "cells": cells }] }]))
            .is_err()
    );
    assert_eq!(t.rows.len(), 4);
}

#[test]
fn table_filter() {
    let t = table();
    assert_eq!(
        keys(&t, &t.visible("", &["name"], None)),
        ["a", "b", "c", "d"]
    );
    assert_eq!(keys(&t, &t.visible("WORKER", &["name"], None)), ["a", "b"]);
    // Every term must match, across the given columns.
    assert_eq!(
        keys(&t, &t.visible("worker crash", &["name", "status"], None)),
        ["b"]
    );
    assert_eq!(
        keys(&t, &t.visible("worker crash", &["name"], None)),
        Vec::<String>::new()
    );
    // Numbers match as text; no columns means every cell.
    assert_eq!(keys(&t, &t.visible("2.5", &[], None)), ["c"]);
    assert_eq!(keys(&t, &t.visible("  pending  ", &[], None)), ["d"]);
}

#[test]
fn table_sort() {
    let t = table();
    // Strings without case.
    assert_eq!(
        keys(&t, &t.visible("", &[], Some(("name", true)))),
        ["c", "d", "b", "a"]
    );
    assert_eq!(
        keys(&t, &t.visible("", &[], Some(("name", false)))),
        ["a", "b", "d", "c"]
    );
    // Numbers as numbers (2 < 2.5 < 10), ties keep arrival order.
    assert_eq!(
        keys(&t, &t.visible("", &[], Some(("restarts", true)))),
        ["b", "d", "c", "a"]
    );
    assert_eq!(
        keys(&t, &t.visible("", &[], Some(("restarts", false)))),
        ["a", "c", "b", "d"]
    );
    // Cell objects by their text; missing last both ways.
    assert_eq!(
        keys(&t, &t.visible("", &[], Some(("status", true)))),
        ["b", "d", "a", "c"]
    );
    assert_eq!(
        keys(&t, &t.visible("", &[], Some(("status", false)))),
        ["a", "d", "b", "c"]
    );
    // Filter and sort together.
    assert_eq!(
        keys(&t, &t.visible("worker", &["name"], Some(("name", true)))),
        ["b", "a"]
    );
}

// ---------------------------------------------------------------- tree

fn workloads() -> TreeSource {
    let mut t = TreeSource::default();
    t.apply(&json!({ "source": "workloads", "ops": [{ "op": "upsert", "items": [
        { "key": "deploy/cloud", "parent": null, "label": "socradar-cloud", "icon": "box",
          "badge": { "text": "3/3", "tone": "success" }, "hasChildren": true, "expanded": true },
        { "key": "pod/cloud-1", "parent": "deploy/cloud", "label": "cloud-7d9f", "trailing": "2m" },
        { "key": "pod/cloud-2", "parent": "deploy/cloud", "label": "cloud-1a2b", "hasChildren": true },
        { "key": "c/x", "parent": "pod/cloud-2", "label": "container-x" },
        { "key": "deploy/api", "label": "api", "hasChildren": true },
        { "key": "pod/api-1", "parent": "deploy/api", "label": "api-55f" },
        { "key": "orphan", "parent": "missing", "label": "lost" }
    ]}]}))
    .unwrap();
    t
}

fn shown(t: &TreeSource, v: &[(usize, usize)]) -> Vec<(String, usize)> {
    v.iter()
        .map(|&(i, d)| (t.items[i].key.clone(), d))
        .collect()
}

fn pairs(list: &[(&str, usize)]) -> Vec<(String, usize)> {
    list.iter().map(|&(k, d)| (k.to_owned(), d)).collect()
}

#[test]
fn tree_items_parse() {
    let t = workloads();
    let root = &t.items[0];
    assert_eq!(root.parent, None);
    assert_eq!(root.icon.as_deref(), Some("box"));
    assert_eq!(
        root.badge,
        Some(json!({ "text": "3/3", "tone": "success" }))
    );
    assert!(root.has_children && root.expanded);
    assert_eq!(t.items[1].trailing.as_deref(), Some("2m"));
    assert!(!t.items[1].expanded);
}

#[test]
fn tree_visible_follows_expansion() {
    let t = workloads();
    let v = t.visible("", &|item| item.expanded);
    assert_eq!(
        shown(&t, &v),
        pairs(&[
            ("deploy/cloud", 0),
            ("pod/cloud-1", 1),
            ("pod/cloud-2", 1),
            ("deploy/api", 0)
        ])
    );
    let v = t.visible("", &|_| true);
    assert_eq!(
        shown(&t, &v),
        pairs(&[
            ("deploy/cloud", 0),
            ("pod/cloud-1", 1),
            ("pod/cloud-2", 1),
            ("c/x", 2),
            ("deploy/api", 0),
            ("pod/api-1", 1)
        ])
    );
    assert_eq!(
        shown(&t, &t.visible("", &|_| false)),
        pairs(&[("deploy/cloud", 0), ("deploy/api", 0)])
    );
}

#[test]
fn tree_filter_keeps_ancestors_open() {
    let t = workloads();
    // Collapsed everywhere, yet matches show with their ancestors.
    let v = t.visible("CONTAINER", &|_| false);
    assert_eq!(
        shown(&t, &v),
        pairs(&[("deploy/cloud", 0), ("pod/cloud-2", 1), ("c/x", 2)])
    );
    let v = t.visible("api", &|_| false);
    assert_eq!(shown(&t, &v), pairs(&[("deploy/api", 0), ("pod/api-1", 1)]));
    assert!(t.visible("nothing-matches", &|_| true).is_empty());
}

#[test]
fn tree_upsert_and_remove_descendants() {
    let mut t = workloads();
    t.apply(&json!([{ "op": "upsert", "items": [{ "key": "pod/cloud-1", "parent": "deploy/cloud", "label": "renamed" }] }])).unwrap();
    assert_eq!(t.items[1].label, "renamed");
    assert_eq!(t.items.len(), 7);
    t.apply(&json!([{ "op": "remove", "keys": ["deploy/cloud"] }]))
        .unwrap();
    let left: Vec<&str> = t.items.iter().map(|i| i.key.as_str()).collect();
    assert_eq!(left, ["deploy/api", "pod/api-1", "orphan"]);
    // A label defaults to the key.
    t.apply(&json!([{ "op": "upsert", "items": [{ "key": "plain" }] }]))
        .unwrap();
    assert_eq!(t.items.last().unwrap().label, "plain");
    assert!(
        t.apply(&json!([{ "op": "upsert", "items": [{ "label": "no key" }] }]))
            .is_err()
    );
    t.apply(&json!([{ "op": "clear" }])).unwrap();
    assert!(t.items.is_empty());
}

// ---------------------------------------------------------------- log ring

#[test]
fn log_ring_lines() {
    let mut ring = LogRing::new(limits::DEFAULT_LOG_LINES);
    ring.push(&json!(["plain", { "text": "warned", "level": "warn", "ts": "2026-12-01T10:00:00Z" }, { "text": "n", "ts": 17 }])).unwrap();
    assert_eq!(ring.len(), 3);
    assert_eq!(ring.get(0).unwrap().text, "plain");
    let warned = ring.get(1).unwrap();
    assert_eq!(warned.level.as_deref(), Some("warn"));
    assert_eq!(warned.ts.as_deref(), Some("2026-12-01T10:00:00Z"));
    assert_eq!(ring.get(2).unwrap().ts.as_deref(), Some("17"));
    // A bad line refuses the whole batch.
    assert!(ring.push(&json!(["ok", 5])).is_err());
    assert!(ring.push(&json!([{ "level": "warn" }])).is_err());
    assert_eq!(ring.len(), 3);
    assert_eq!(ring.pushed(), 3);
}

#[test]
fn log_ring_cuts_long_lines_at_a_char_boundary() {
    let mut ring = LogRing::new(10);
    // "ş" is two bytes: cutting at 16 KiB falls inside it.
    let line = format!("x{}", "ş".repeat(limits::MAX_LOG_LINE_BYTES));
    ring.push(&json!([line])).unwrap();
    let text = &ring.get(0).unwrap().text;
    assert!(text.len() <= limits::MAX_LOG_LINE_BYTES);
    assert_eq!(text.len(), limits::MAX_LOG_LINE_BYTES - 1);
    assert!(text.starts_with("xş"));
}

#[test]
fn log_ring_capacity() {
    assert_eq!(LogRing::new(0).capacity(), 1);
    assert_eq!(LogRing::new(usize::MAX).capacity(), limits::MAX_LOG_LINES);
    let mut ring = LogRing::new(3);
    ring.push(&json!(["1", "2"])).unwrap();
    ring.push(&json!(["3", "4"])).unwrap();
    assert_eq!(ring.len(), 3);
    assert_eq!(ring.get(0).unwrap().text, "2");
    assert_eq!(ring.get(2).unwrap().text, "4");
    assert_eq!(ring.pushed(), 4);
    // A batch larger than the ring keeps its newest lines.
    ring.push(&json!(["5", "6", "7", "8", "9"])).unwrap();
    let texts: Vec<&str> = (0..ring.len())
        .map(|i| ring.get(i).unwrap().text.as_str())
        .collect();
    assert_eq!(texts, ["7", "8", "9"]);
    assert_eq!(ring.pushed(), 9);
    assert!(!ring.is_empty());
}
