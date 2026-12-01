//! The node tree (ui.md §3) and its parser. Parsing is iterative, applies
//! the limits of §11, degrades what is safe to degrade (unknown props or
//! enum values are dropped with a warning, an unknown component or a node
//! missing a required prop becomes [`Node::placeholder`]) and refuses the
//! whole tree when its structure is wrong (duplicate sibling keys, a child
//! its parent's policy forbids, a limit exceeded, a `$cb` that is not a
//! string).

use std::borrow::Cow;
use std::collections::HashSet;

use serde_json::{Map, Value};

use super::catalog::{self, Children, Component, PropKind};
use super::limits::{
    MAX_DEPTH, MAX_LABEL_BYTES, MAX_NODES, MAX_PROPS, MAX_TEXT_BYTES, MAX_TREE_BYTES,
};

/// The kind of the placeholder node.
pub const PLACEHOLDER: &str = "Unsupported";

/// How deep raw JSON may nest (nodes, their `children` lists and nested
/// prop values together). Checked before anything is copied, so a hostile
/// depth never reaches recursive code.
pub const MAX_JSON_DEPTH: usize = 2 * MAX_DEPTH + 64;

/// The most warnings one parse reports; the rest are counted.
const MAX_WARNINGS: usize = 100;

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
///
/// A single root without a key is keyed `root`. Keys are strings (a number
/// is taken as its text) and may not contain `/`, the path separator.
pub fn parse(tree: &Value) -> Result<Parsed, String> {
    measure(tree, MAX_TREE_BYTES)?;
    Parser::default().run(tree)
}
impl Node {
    /// The placeholder drawn for an unknown component or a node missing a
    /// required prop: kind `Unsupported`, prop `name` = the original kind,
    /// prop `reason`.
    pub fn placeholder(key: &str, name: &str, reason: &str) -> Node {
        let mut props = Map::new();
        props.insert("name".to_owned(), Value::String(name.to_owned()));
        props.insert("reason".to_owned(), Value::String(reason.to_owned()));
        Node {
            kind: PLACEHOLDER.to_owned(),
            key: key.to_owned(),
            props,
            children: Vec::new(),
        }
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

/// The key `parse` gives a node without one: its index among its siblings.
pub fn index_key(index: usize) -> String {
    format!("#{index}")
}

/// The key of raw child `child` at `index`: its `key` (a string, or a
/// number as text), else `#<index>`. `None` when `key` has another type.
pub(crate) fn raw_key(child: &Value, index: usize) -> Option<Cow<'_, str>> {
    match child.get("key") {
        None | Some(Value::Null) => Some(Cow::Owned(index_key(index))),
        Some(Value::String(s)) => Some(Cow::Borrowed(s)),
        Some(Value::Number(n)) => Some(Cow::Owned(n.to_string())),
        Some(_) => None,
    }
}

/// The key of a raw root node: its `key`, else `root`.
pub(crate) fn raw_root_key(root: &Value) -> Option<Cow<'_, str>> {
    match root.get("key") {
        None | Some(Value::Null) => Some(Cow::Borrowed("root")),
        Some(Value::String(s)) => Some(Cow::Borrowed(s)),
        Some(Value::Number(n)) => Some(Cow::Owned(n.to_string())),
        Some(_) => None,
    }
}

/// The node as the JSON a plugin would send, so a patched tree can be
/// parsed again. An index key (`#<i>` at index `i`) is left out so it
/// follows the node's position; a placeholder stays a placeholder.
/// Recursive, which is safe on a parsed tree (at most `MAX_DEPTH` deep).
pub fn to_value(node: &Node) -> Value {
    node_value(node, None)
}

fn node_value(node: &Node, index: Option<usize>) -> Value {
    let mut out = Map::new();
    out.insert("type".to_owned(), Value::String(node.kind.clone()));
    if index.is_none_or(|i| node.key != index_key(i)) {
        out.insert("key".to_owned(), Value::String(node.key.clone()));
    }
    if !node.props.is_empty() {
        out.insert("props".to_owned(), Value::Object(node.props.clone()));
    }
    if !node.children.is_empty() {
        let children = node
            .children
            .iter()
            .enumerate()
            .map(|(i, child)| match child {
                Child::Node(n) => node_value(n, Some(i)),
                Child::Text(t) => Value::String(t.clone()),
            })
            .collect();
        out.insert("children".to_owned(), Value::Array(children));
    }
    Value::Object(out)
}

/// The size of `value` serialized as compact JSON, measured without
/// recursion; refuses a value over `max_bytes` or nested deeper than
/// [`MAX_JSON_DEPTH`] as soon as it sees it.
pub fn measure(value: &Value, max_bytes: usize) -> Result<usize, String> {
    let mut bytes = 0usize;
    let mut stack: Vec<(&Value, usize)> = vec![(value, 1)];
    while let Some((v, depth)) = stack.pop() {
        match v {
            Value::Null => bytes += 4,
            Value::Bool(b) => bytes += if *b { 4 } else { 5 },
            Value::Number(n) => bytes += n.to_string().len(),
            Value::String(s) => bytes += quoted_len(s),
            Value::Array(items) => {
                if depth > MAX_JSON_DEPTH {
                    return Err(format!(
                        "the tree nests deeper than {MAX_JSON_DEPTH} levels"
                    ));
                }
                bytes += 2 + items.len().saturating_sub(1);
                stack.extend(items.iter().map(|item| (item, depth + 1)));
            }
            Value::Object(map) => {
                if depth > MAX_JSON_DEPTH {
                    return Err(format!(
                        "the tree nests deeper than {MAX_JSON_DEPTH} levels"
                    ));
                }
                bytes += 2 + map.len().saturating_sub(1);
                for (k, item) in map {
                    bytes += quoted_len(k) + 1;
                    stack.push((item, depth + 1));
                }
            }
        }
        if bytes > max_bytes {
            return Err(format!(
                "the tree is larger than {} KiB serialized",
                max_bytes / 1024
            ));
        }
    }
    Ok(bytes)
}

/// The length of `s` as a JSON string literal (serde_json's escaping).
fn quoted_len(s: &str) -> usize {
    2 + s
        .chars()
        .map(|c| match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            c if (c as u32) < 0x20 => 6,
            c => c.len_utf8(),
        })
        .sum::<usize>()
}

/// The byte limit for a string in prop `prop` of component `component`.
fn string_limit(component: &str, prop: &str, kind: PropKind) -> usize {
    match (component, prop) {
        ("Markdown", "source") => 64 * 1024,
        ("CodeView", "text") => 1024 * 1024,
        ("DiffView", "files" | "patch") => 256 * 1024,
        _ => match kind {
            PropKind::Label | PropKind::Icon => MAX_LABEL_BYTES,
            _ => MAX_TEXT_BYTES,
        },
    }
}

/// Whether `s` is a length: a percentage (`40%`), `fill` or `auto`.
fn is_length_text(s: &str) -> bool {
    if s == "fill" || s == "auto" {
        return true;
    }
    let Some(number) = s.strip_suffix('%') else {
        return false;
    };
    !number.is_empty()
        && number
            .parse::<f64>()
            .is_ok_and(|n| n.is_finite() && n >= 0.0)
        && number.chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// Walks a prop value without recursion: refuses a `$cb` that is not a
/// string and any string over `limit` bytes.
fn scan_prop(path: &str, prop: &str, value: &Value, limit: usize) -> Result<(), String> {
    let mut stack = vec![value];
    while let Some(v) = stack.pop() {
        match v {
            Value::String(s) if s.len() > limit => {
                return Err(format!(
                    "{path}: prop \"{prop}\" has a string longer than {limit} bytes"
                ));
            }
            Value::Array(items) => stack.extend(items.iter()),
            Value::Object(map) => {
                if let Some(cb) = map.get("$cb")
                    && !cb.is_string()
                {
                    return Err(format!(
                        "{path}: prop \"{prop}\" has a $cb that is not a string"
                    ));
                }
                stack.extend(map.values());
            }
            _ => {}
        }
    }
    Ok(())
}

/// What a node may hold, as the parser checks it.
#[derive(Clone, Copy)]
enum Policy {
    /// The node is a placeholder: its children are dropped unchecked.
    Dropped,
    Catalog(Children),
}

struct Frame<'a> {
    node: Node,
    /// The component the node stands for (a placeholder's `name`).
    kind: String,
    path: String,
    depth: usize,
    policy: Policy,
    source: &'a [Value],
    next: usize,
    keys: HashSet<String>,
    child_nodes: usize,
    /// The node, or one of its ancestors, is pressable.
    in_pressable: bool,
}

#[derive(Default)]
struct Parser {
    nodes: usize,
    warnings: Vec<String>,
    dropped_warnings: usize,
}

/// A node's header, read before its children.
struct Header {
    node: Node,
    kind: String,
    policy: Policy,
    pressable: bool,
}

impl Parser {
    fn warn(&mut self, warning: String) {
        if self.warnings.len() < MAX_WARNINGS {
            self.warnings.push(warning);
        } else {
            self.dropped_warnings += 1;
        }
    }

    fn run<'a>(mut self, tree: &'a Value) -> Result<Parsed, String> {
        let root_frame = match tree {
            Value::Array(items) => {
                self.nodes = 1;
                Frame {
                    node: Node {
                        kind: "Stack".to_owned(),
                        key: "root".to_owned(),
                        props: Map::new(),
                        children: Vec::new(),
                    },
                    kind: "Stack".to_owned(),
                    path: "root".to_owned(),
                    depth: 1,
                    policy: Policy::Catalog(Children::Any),
                    source: items,
                    next: 0,
                    keys: HashSet::new(),
                    child_nodes: 0,
                    in_pressable: false,
                }
            }
            Value::Object(_) => {
                let key = raw_root_key(tree).ok_or("the root's key must be a string")?;
                self.open(tree, key.into_owned(), "", 1, None, false)?
            }
            _ => return Err("the tree must be a node or a list of nodes".to_owned()),
        };
        let mut stack: Vec<Frame<'a>> = vec![root_frame];
        loop {
            let top = stack
                .last_mut()
                .expect("the stack holds the frame being built");
            if top.next < top.source.len() {
                let index = top.next;
                top.next += 1;
                let source: &'a [Value] = top.source;
                let child: &'a Value = &source[index];
                match child {
                    Value::String(text) => {
                        let Policy::Catalog(policy) = top.policy else {
                            continue;
                        };
                        if !matches!(policy, Children::Text | Children::Inline) {
                            return Err(format!("{}: {} does not take text", top.path, top.kind));
                        }
                        if text.len() > MAX_TEXT_BYTES {
                            return Err(format!(
                                "{}: a text child is longer than {MAX_TEXT_BYTES} bytes",
                                top.path
                            ));
                        }
                        top.node.children.push(Child::Text(text.clone()));
                    }
                    Value::Object(_) => {
                        if matches!(top.policy, Policy::Dropped) {
                            continue;
                        }
                        let key = raw_key(child, index).ok_or_else(|| {
                            format!("{}: child {index} has a key that is not a string", top.path)
                        })?;
                        if !top.keys.insert(key.clone().into_owned()) {
                            return Err(format!("{}: duplicate key \"{key}\"", top.path));
                        }
                        let depth = top.depth + 1;
                        if depth > MAX_DEPTH {
                            return Err(format!(
                                "{}: the tree is deeper than {MAX_DEPTH} nodes",
                                top.path
                            ));
                        }
                        let parent_path = top.path.clone();
                        let parent_kind = top.kind.clone();
                        let policy = top.policy;
                        let in_pressable = top.in_pressable;
                        top.child_nodes += 1;
                        let child_nodes = top.child_nodes;
                        let frame = self.open(
                            child,
                            key.into_owned(),
                            &parent_path,
                            depth,
                            Some((parent_kind.as_str(), policy, child_nodes)),
                            in_pressable,
                        )?;
                        stack.push(frame);
                    }
                    _ => {
                        if matches!(top.policy, Policy::Dropped) {
                            continue;
                        }
                        return Err(format!(
                            "{}: child {index} must be a node or a string",
                            top.path
                        ));
                    }
                }
                continue;
            }
            // Every child is read: close the node.
            let frame = stack.pop().expect("the stack holds the frame being built");
            if let Policy::Catalog(Children::Count(min, _)) = frame.policy
                && frame.child_nodes < min
            {
                return Err(format!(
                    "{}: {} needs at least {min} child node{}",
                    frame.path,
                    frame.kind,
                    if min == 1 { "" } else { "s" }
                ));
            }
            match stack.last_mut() {
                Some(parent) => parent.node.children.push(Child::Node(frame.node)),
                None => {
                    let mut warnings = self.warnings;
                    if self.dropped_warnings > 0 {
                        warnings.push(format!("and {} more warnings", self.dropped_warnings));
                    }
                    return Ok(Parsed {
                        root: frame.node,
                        nodes: self.nodes,
                        warnings,
                    });
                }
            }
        }
    }

    /// Reads node `value` (an object) at `key` under `parent_path` and checks
    /// it may sit in its parent (`parent` = the parent's kind, policy and
    /// the child's position among the parent's child nodes, counted from 1).
    fn open<'a>(
        &mut self,
        value: &'a Value,
        key: String,
        parent_path: &str,
        depth: usize,
        parent: Option<(&str, Policy, usize)>,
        in_pressable: bool,
    ) -> Result<Frame<'a>, String> {
        self.nodes += 1;
        if self.nodes > MAX_NODES {
            return Err(format!("the tree has more than {MAX_NODES} nodes"));
        }
        if key.contains('/') {
            return Err(format!("{parent_path}: key \"{key}\" contains \"/\""));
        }
        if key.len() > MAX_LABEL_BYTES {
            return Err(format!(
                "{parent_path}: a key is longer than {MAX_LABEL_BYTES} bytes"
            ));
        }
        let path = join(parent_path, &key);
        let header = self.header(value, key, &path)?;
        let kind = header.kind.as_str();

        // Where the node may sit.
        match parent {
            None => {
                if kind == "Tab" || kind == "ListItem" {
                    return Err(format!("{path}: {kind} cannot be the root"));
                }
            }
            Some((parent_kind, Policy::Catalog(policy), position)) => {
                let allowed = match policy {
                    Children::None => false,
                    Children::Text => false,
                    Children::Any if parent_kind == "Toolbar" => inline_ok(kind),
                    Children::Any => true,
                    Children::Inline => inline_ok(kind),
                    Children::Only(only) => kind == only,
                    Children::Count(_, max) => position <= max,
                };
                if !allowed {
                    return Err(format!(
                        "{path}: {kind} is not allowed in {parent_kind}{}",
                        match policy {
                            Children::None => " (it takes no children)".to_owned(),
                            Children::Text => " (it takes only text)".to_owned(),
                            Children::Inline => " (it takes only inline content)".to_owned(),
                            Children::Any => " (it takes only inline controls)".to_owned(),
                            Children::Only(only) => format!(" (it takes only {only})"),
                            Children::Count(min, max) if min == max => format!(
                                " (it takes {max} child node{})",
                                if max == 1 { "" } else { "s" }
                            ),
                            Children::Count(min, max) =>
                                format!(" (it takes {min} to {max} child nodes)"),
                        }
                    ));
                }
                if kind == "Tab" && parent_kind != "Tabs" {
                    return Err(format!("{path}: Tab outside Tabs"));
                }
                if kind == "ListItem" && parent_kind != "List" {
                    return Err(format!("{path}: ListItem outside List"));
                }
            }
            Some((_, Policy::Dropped, _)) => {}
        }
        if in_pressable && catalog::is_interactive(kind) {
            return Err(format!(
                "{path}: {kind} inside a pressable Card or ListItem"
            ));
        }

        let source: &'a [Value] = match (&header.policy, value.get("children")) {
            (Policy::Dropped, _) | (_, None | Some(Value::Null)) => &[],
            (_, Some(Value::Array(items))) => items.as_slice(),
            (_, Some(_)) => return Err(format!("{path}: children must be a list")),
        };
        Ok(Frame {
            in_pressable: in_pressable || header.pressable,
            kind: header.kind,
            node: header.node,
            path,
            depth,
            policy: header.policy,
            source,
            next: 0,
            keys: HashSet::new(),
            child_nodes: 0,
        })
    }

    /// Reads a node's type and props.
    fn header(&mut self, value: &Value, key: String, path: &str) -> Result<Header, String> {
        let kind = match value.get("type") {
            Some(Value::String(t)) => t.as_str(),
            _ => return Err(format!("{path}: a node needs a string \"type\"")),
        };
        if kind.len() > MAX_LABEL_BYTES {
            return Err(format!(
                "{path}: a type is longer than {MAX_LABEL_BYTES} bytes"
            ));
        }
        let props = match value.get("props") {
            None | Some(Value::Null) => None,
            Some(Value::Object(map)) => Some(map),
            Some(_) => return Err(format!("{path}: props must be an object")),
        };
        if props.is_some_and(|p| p.len() > MAX_PROPS) {
            return Err(format!("{path}: more than {MAX_PROPS} props"));
        }

        if kind == PLACEHOLDER {
            // A placeholder sent back (a patched tree parsed again): keep it.
            let text = |name: &str, limit: usize| -> Result<String, String> {
                match props.and_then(|p| p.get(name)) {
                    Some(Value::String(s)) if s.len() > limit => Err(format!(
                        "{path}: prop \"{name}\" is longer than {limit} bytes"
                    )),
                    Some(Value::String(s)) => Ok(s.clone()),
                    _ => Ok(String::new()),
                }
            };
            let mut name = text("name", MAX_LABEL_BYTES)?;
            if name.is_empty() {
                name = PLACEHOLDER.to_owned();
            }
            let reason = text("reason", MAX_TEXT_BYTES)?;
            return Ok(Header {
                node: Node::placeholder(&key, &name, &reason),
                kind: name,
                policy: Policy::Dropped,
                pressable: false,
            });
        }

        let Some(component) = catalog::find(kind) else {
            if let Some(props) = props {
                for (name, v) in props {
                    scan_prop(path, name, v, usize::MAX)?;
                }
            }
            self.warn(format!(
                "{path}: unknown component \"{kind}\" drawn as a placeholder"
            ));
            return Ok(Header {
                node: Node::placeholder(&key, kind, "unknown component"),
                kind: kind.to_owned(),
                policy: Policy::Dropped,
                pressable: false,
            });
        };

        let mut kept = Map::new();
        if let Some(props) = props {
            for (name, v) in props {
                if let Some(v) = self.prop(component, path, name, v)? {
                    kept.insert(name.clone(), v);
                }
            }
        }
        if let Some(missing) = component.required.iter().find(|r| !kept.contains_key(**r)) {
            self.warn(format!(
                "{path}: {kind} is missing required prop \"{missing}\", drawn as a placeholder"
            ));
            return Ok(Header {
                node: Node::placeholder(
                    &key,
                    kind,
                    &format!("missing required prop \"{missing}\""),
                ),
                kind: kind.to_owned(),
                policy: Policy::Dropped,
                pressable: false,
            });
        }
        let pressable = component.pressable
            && kept
                .get("onPress")
                .is_some_and(|v| v.get("$cb").is_some_and(Value::is_string));
        Ok(Header {
            node: Node {
                kind: kind.to_owned(),
                key,
                props: kept,
                children: Vec::new(),
            },
            kind: kind.to_owned(),
            policy: Policy::Catalog(component.children),
            pressable,
        })
    }

    /// Checks one prop: `Some` keeps it, `None` drops it (with a warning
    /// unless it is `null`), `Err` refuses the tree.
    fn prop(
        &mut self,
        component: &Component,
        path: &str,
        name: &str,
        value: &Value,
    ) -> Result<Option<Value>, String> {
        let Some(kind) = component.prop(name) else {
            scan_prop(path, name, value, usize::MAX)?;
            self.warn(format!(
                "{path}: {}: unknown prop \"{name}\" dropped",
                component.name
            ));
            return Ok(None);
        };
        if value.is_null() {
            return Ok(None);
        }
        let limit = string_limit(component.name, name, kind);
        scan_prop(path, name, value, limit)?;
        let enum_ok = |allowed: &[&str]| value.as_str().is_some_and(|s| allowed.contains(&s));
        let ok = match kind {
            PropKind::String | PropKind::Label | PropKind::Text | PropKind::Icon => {
                value.is_string()
            }
            PropKind::Number => value.is_number(),
            PropKind::Bool => value.is_boolean(),
            PropKind::Enum(allowed) => enum_ok(allowed),
            PropKind::Tone => enum_ok(catalog::TONES),
            PropKind::Size => enum_ok(catalog::SIZES),
            PropKind::Space => enum_ok(catalog::SPACES),
            PropKind::Length => match value {
                Value::Number(n) => n.as_f64().is_some_and(|n| n >= 0.0),
                Value::String(s) => is_length_text(s),
                _ => false,
            },
            PropKind::Callback => value.get("$cb").is_some_and(Value::is_string),
            PropKind::Json => true,
        };
        if !ok {
            let what = match kind {
                PropKind::Enum(_) | PropKind::Tone | PropKind::Size | PropKind::Space => {
                    "value not allowed"
                }
                _ => "wrong type",
            };
            self.warn(format!(
                "{path}: {}: prop \"{name}\" dropped ({what}: {})",
                component.name,
                short(value)
            ));
            return Ok(None);
        }
        Ok(Some(value.clone()))
    }
}

/// Whether a node of `kind` may sit in an inline parent (an unknown
/// component, drawn as a placeholder, may).
fn inline_ok(kind: &str) -> bool {
    catalog::find(kind).is_none() || catalog::is_inline(kind)
}

/// A short rendering of a value for a warning.
fn short(value: &Value) -> String {
    match value {
        Value::String(s) => {
            let mut end = s.len().min(40);
            while !s.is_char_boundary(end) {
                end -= 1;
            }
            format!("\"{}\"", &s[..end])
        }
        Value::Array(_) => "a list".to_owned(),
        Value::Object(_) => "an object".to_owned(),
        other => other.to_string(),
    }
}
