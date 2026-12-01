//! One open view's model on the host side: the revision on screen, the
//! tree, the acks (ui.md §4) and the `$edit` rule for host-owned values
//! (§6).

use std::collections::HashMap;

use serde_json::Value;

use super::tree::Node;

/// What the host answers a render or patch with (`ui.ack`, or `ui.resync`).
#[derive(Debug, Clone, PartialEq)]
pub enum Ack {
    /// Applied; warnings go to the plugin's log.
    Accepted { rev: u64, warnings: Vec<String> },
    /// Refused; the last good tree stays.
    Refused { rev: u64, reason: String },
    /// A patch whose `base` is not the revision on screen: ask for a full
    /// render (`ui.resync`).
    Resync,
}

#[derive(Debug, Default)]
pub struct ViewModel {
    pub view: String,
    /// The revision on screen (0 before the first render).
    pub rev: u64,
    pub root: Option<Node>,
    /// The last edit id the host sent per control path.
    edits: HashMap<String, u64>,
}

impl ViewModel {
    pub fn new(view: &str) -> Self {
        Self {
            view: view.to_owned(),
            ..Self::default()
        }
    }

    /// Applies a `ui.render` payload's `rev` and `tree`. A revision not
    /// above the current one is refused.
    pub fn render(&mut self, rev: u64, tree: &Value) -> Ack {
        if rev <= self.rev {
            return Ack::Refused {
                rev,
                reason: format!("revision {rev} is not above {}", self.rev),
            };
        }
        match super::tree::parse(tree) {
            Ok(parsed) => {
                self.root = Some(parsed.root);
                self.rev = rev;
                Ack::Accepted {
                    rev,
                    warnings: parsed.warnings,
                }
            }
            Err(reason) => Ack::Refused { rev, reason },
        }
    }

    /// Applies a `ui.patch` payload's `rev`, `base` and `ops`. A revision
    /// not above the current one is refused first (the host never goes
    /// back); then a view with no tree yet refuses, and a `base` that is not
    /// the revision on screen asks for a full render.
    pub fn patch(&mut self, rev: u64, base: u64, ops: &Value) -> Ack {
        if rev <= self.rev {
            return Ack::Refused {
                rev,
                reason: format!("revision {rev} is not above {}", self.rev),
            };
        }
        let Some(root) = &self.root else {
            return Ack::Refused {
                rev,
                reason: "no tree to patch yet".to_owned(),
            };
        };
        if base != self.rev {
            return Ack::Resync;
        }
        match super::patch::apply(root, ops) {
            Ok(parsed) => {
                self.root = Some(parsed.root);
                self.rev = rev;
                Ack::Accepted {
                    rev,
                    warnings: parsed.warnings,
                }
            }
            Err(reason) => Ack::Refused { rev, reason },
        }
    }

    /// A new edit id for the control at `path` (sent as `edit` in
    /// `ui.event`).
    pub fn next_edit(&mut self, path: &str) -> u64 {
        let id = self.edits.entry(path.to_owned()).or_default();
        *id += 1;
        *id
    }

    /// Whether the plugin's value for the control at `path` is newer than
    /// what the user typed: its `$edit` stamp is at least the last edit the
    /// host sent (or the host sent none).
    pub fn takes_value(&self, path: &str, node: &Node) -> bool {
        match self.edits.get(path) {
            None => true,
            Some(sent) => node.edit_stamp().is_some_and(|stamp| stamp >= *sent),
        }
    }
}
