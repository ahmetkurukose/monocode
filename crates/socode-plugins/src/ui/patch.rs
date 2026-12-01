//! `ui.patch` operations (ui.md §5): `replace`, `props`, `insert`,
//! `remove`, `move`, applied in order to a copy of the tree; any failure
//! refuses the whole patch and leaves the tree untouched. The patched tree
//! is checked like a rendered one.
//!
//! The copy is the tree as JSON ([`tree::to_value`]); after the ops it goes
//! through [`tree::parse`] again, so a patched tree passes exactly the
//! checks of a render. Paths are resolved op by op on the tree as the
//! earlier ops left it, so an index key (`#3`) names the node at that index
//! at that moment.

use serde_json::{Map, Value};

use super::limits::MAX_TREE_BYTES;
use super::tree::{self, Node, Parsed};

/// Applies `ops` to `root`, returning the new tree (with its node count
/// and warnings), or why the patch is refused.
pub fn apply(root: &Node, ops: &Value) -> Result<Parsed, String> {
    let Value::Array(list) = ops else {
        return Err("ops must be a list".to_owned());
    };
    // Bounds size and nesting before any op node is copied.
    tree::measure(ops, MAX_TREE_BYTES)?;
    let mut working = tree::to_value(root);
    for (i, op) in list.iter().enumerate() {
        apply_op(&mut working, op).map_err(|e| format!("patch op {i}: {e}"))?;
    }
    tree::parse(&working)
}

fn apply_op(tree: &mut Value, op: &Value) -> Result<(), String> {
    let name = op
        .get("op")
        .and_then(Value::as_str)
        .ok_or("an op needs a string \"op\"")?;
    match name {
        "replace" => {
            let chain = resolve(tree, path_field(op, "path")?)?;
            let node = node_field(op)?;
            *node_mut(tree, &chain)? = node.clone();
        }
        "props" => {
            let chain = resolve(tree, path_field(op, "path")?)?;
            let set = match op.get("set") {
                None | Some(Value::Null) => None,
                Some(Value::Object(map)) => Some(map),
                Some(_) => return Err("\"set\" must be an object".to_owned()),
            };
            let unset: Vec<&str> = match op.get("unset") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => items
                    .iter()
                    .map(|v| v.as_str().ok_or("\"unset\" must list prop names"))
                    .collect::<Result<_, _>>()?,
                Some(_) => return Err("\"unset\" must be a list".to_owned()),
            };
            let node = node_mut(tree, &chain)?
                .as_object_mut()
                .ok_or("the target is not a node")?;
            let props = node
                .entry("props")
                .or_insert_with(|| Value::Object(Map::new()));
            if !props.is_object() {
                *props = Value::Object(Map::new());
            }
            let props = props
                .as_object_mut()
                .expect("props was just made an object");
            if let Some(set) = set {
                for (k, v) in set {
                    if v.is_null() {
                        props.remove(k);
                    } else {
                        props.insert(k.clone(), v.clone());
                    }
                }
            }
            for k in unset {
                props.remove(k);
            }
        }
        "insert" => {
            let parent = resolve(tree, path_field(op, "parent")?)?;
            let index = index_field(op)?;
            let node = node_field(op)?.clone();
            insert(tree, &parent, index, node)?;
        }
        "remove" => {
            let chain = resolve(tree, path_field(op, "path")?)?;
            take(tree, &chain)?;
        }
        "move" => {
            let chain = resolve(tree, path_field(op, "path")?)?;
            let mut parent = resolve(tree, path_field(op, "parent")?)?;
            let index = index_field(op)?;
            if parent.starts_with(&chain) {
                return Err("cannot move a node into itself".to_owned());
            }
            let node = take(tree, &chain)?;
            // Removing the node shifts its later siblings, which may lie on
            // the parent's chain.
            let level = chain.len() - 1;
            if parent.len() > level
                && parent[..level] == chain[..level]
                && parent[level] > chain[level]
            {
                parent[level] -= 1;
            }
            insert(tree, &parent, index, node)?;
        }
        other => return Err(format!("unknown op \"{other}\"")),
    }
    Ok(())
}

fn path_field<'a>(op: &'a Value, field: &str) -> Result<&'a str, String> {
    op.get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("\"{field}\" must be a path"))
}

fn index_field(op: &Value) -> Result<usize, String> {
    op.get("index")
        .and_then(Value::as_u64)
        .and_then(|i| usize::try_from(i).ok())
        .ok_or_else(|| "\"index\" must be a whole number".to_owned())
}

fn node_field(op: &Value) -> Result<&Value, String> {
    match op.get("node") {
        Some(node) if node.is_object() => Ok(node),
        _ => Err("\"node\" must be a node".to_owned()),
    }
}

/// The child indices leading from the root to the node at `path`.
fn resolve(tree: &Value, path: &str) -> Result<Vec<usize>, String> {
    let mut parts = path.split('/');
    let first = parts.next().unwrap_or_default();
    if tree::raw_root_key(tree).as_deref() != Some(first) {
        return Err(format!("no node at \"{path}\""));
    }
    let mut node = tree;
    let mut chain = Vec::new();
    for part in parts {
        let found = node
            .get("children")
            .and_then(Value::as_array)
            .and_then(|children| {
                children.iter().enumerate().find(|(i, child)| {
                    child.is_object() && tree::raw_key(child, *i).as_deref() == Some(part)
                })
            });
        let Some((i, child)) = found else {
            return Err(format!("no node at \"{path}\""));
        };
        chain.push(i);
        node = child;
    }
    Ok(chain)
}

fn node_mut<'a>(tree: &'a mut Value, chain: &[usize]) -> Result<&'a mut Value, String> {
    let mut node = tree;
    for &i in chain {
        node = node
            .get_mut("children")
            .and_then(Value::as_array_mut)
            .and_then(|children| children.get_mut(i))
            .ok_or("a path no longer resolves")?;
    }
    Ok(node)
}

/// The children list of the node at `chain`, made if it has none.
fn children_mut<'a>(tree: &'a mut Value, chain: &[usize]) -> Result<&'a mut Vec<Value>, String> {
    let node = node_mut(tree, chain)?
        .as_object_mut()
        .ok_or("the parent is not a node")?;
    let children = node
        .entry("children")
        .or_insert_with(|| Value::Array(Vec::new()));
    if children.is_null() {
        *children = Value::Array(Vec::new());
    }
    children
        .as_array_mut()
        .ok_or_else(|| "the parent's children are not a list".to_owned())
}

fn insert(tree: &mut Value, parent: &[usize], index: usize, node: Value) -> Result<(), String> {
    let children = children_mut(tree, parent)?;
    if index > children.len() {
        return Err(format!(
            "index {index} is past the parent's {} children",
            children.len()
        ));
    }
    children.insert(index, node);
    Ok(())
}

/// Removes the node at `chain` (not the root) and returns it.
fn take(tree: &mut Value, chain: &[usize]) -> Result<Value, String> {
    let Some((&last, parent)) = chain.split_last() else {
        return Err("cannot remove or move the root".to_owned());
    };
    let children = children_mut(tree, parent)?;
    if last >= children.len() {
        return Err("a path no longer resolves".to_owned());
    }
    Ok(children.remove(last))
}
