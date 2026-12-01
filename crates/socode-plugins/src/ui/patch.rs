//! `ui.patch` operations (ui.md §5): `replace`, `props`, `insert`,
//! `remove`, `move`, applied in order to a copy of the tree; any failure
//! refuses the whole patch and leaves the tree untouched. The patched tree
//! is checked like a rendered one.

use serde_json::Value;

use super::tree::{Node, Parsed};

/// Applies `ops` to `root`, returning the new tree (with its node count
/// and warnings), or why the patch is refused.
pub fn apply(root: &Node, ops: &Value) -> Result<Parsed, String> {
    let _ = (root, ops);
    todo!("ui::patch::apply")
}
