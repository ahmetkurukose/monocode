//! The node tree (ui.md §3) and its parser. Parsing is iterative, applies
//! the limits of §11, degrades what is safe to degrade (unknown props or
//! enum values are dropped with a warning, an unknown component or a node
//! missing a required prop becomes [`Node::placeholder`]) and refuses the
//! whole tree when its structure is wrong (duplicate sibling keys, a child
//! its parent's policy forbids, a limit exceeded, a `$cb` that is not a
//! string).

use serde_json::{Map, Value};

/// One node. `key` is the author's key or `#<index>` among its siblings.
#[derive(Debug, Clone, PartialEq)]
pub struct Node {
    /// The component name (`Button`), or `Unsupported` for a placeholder.
    pub kind: String,
    pub key: String,
    pub props: Map<String, Value>,
    pub children: Vec<Child>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Child {
    Node(Node),
    Text(String),
}

/// What parsing kept back: the tree, and warnings for the plugin's log.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    pub root: Node,
    pub nodes: usize,
    pub warnings: Vec<String>,
}

/// Parses a `ui.render` tree. Several roots (a JSON array) are wrapped in a
/// `Stack` keyed `root`.
pub fn parse(tree: &Value) -> Result<Parsed, String> {
    let _ = tree;
    todo!("ui::tree::parse")
}

impl Node {
    /// The placeholder drawn for an unknown component or a node missing a
    /// required prop: kind `Unsupported`, prop `name` = the original kind,
    /// prop `reason`.
    pub fn placeholder(key: &str, name: &str, reason: &str) -> Node {
        let _ = (key, name, reason);
        todo!("ui::tree::Node::placeholder")
    }

    pub fn str(&self, prop: &str) -> Option<&str> {
        self.props.get(prop).and_then(Value::as_str)
    }

    pub fn bool(&self, prop: &str) -> Option<bool> {
        self.props.get(prop).and_then(Value::as_bool)
    }

    pub fn f64(&self, prop: &str) -> Option<f64> {
        self.props.get(prop).and_then(Value::as_f64)
    }

    /// The callback id of a function prop (`{ "$cb": "c4f2" }`).
    pub fn callback(&self, prop: &str) -> Option<&str> {
        self.props.get(prop)?.get("$cb")?.as_str()
    }

    /// The `$edit` stamp of a value control (ui.md §6).
    pub fn edit_stamp(&self) -> Option<u64> {
        self.props.get("$edit").and_then(Value::as_u64)
    }

    /// The text of string children, joined.
    pub fn text(&self) -> String {
        self.children
            .iter()
            .filter_map(|c| match c {
                Child::Text(t) => Some(t.as_str()),
                Child::Node(_) => None,
            })
            .collect()
    }

    /// Child nodes, skipping text.
    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.children.iter().filter_map(|c| match c {
            Child::Node(n) => Some(n),
            Child::Text(_) => None,
        })
    }
}

/// A node's path: its ancestors' keys and its own, joined with `/`.
pub fn join(parent: &str, key: &str) -> String {
    if parent.is_empty() {
        key.to_owned()
    } else {
        format!("{parent}/{key}")
    }
}

/// The node at `path` under `root` (whose own key is the path's first
/// part).
pub fn find<'a>(root: &'a Node, path: &str) -> Option<&'a Node> {
    let mut parts = path.split('/');
    if parts.next()? != root.key {
        return None;
    }
    let mut node = root;
    for part in parts {
        node = node.nodes().find(|n| n.key == part)?;
    }
    Some(node)
}
