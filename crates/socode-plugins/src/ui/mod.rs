//! Plugin views as data (docs/native/plugins/ui.md): the node tree a worker
//! sends, the component catalog, validation and limits, patches, revisions
//! and the `$edit` rule, and the host-owned data behind `Table`, `Tree` and
//! `LogView`. Pure logic: the app draws what this module holds.
//!
//! Contract for the app (`monocode-gpui` `plugin_views`):
//! - one [`view::ViewModel`] per open view; feed it `ui.render` /
//!   `ui.patch` payloads and send back the [`view::Ack`] it returns;
//! - draw from [`view::ViewModel::root`], node by node ([`tree::Node`]),
//!   using [`catalog`] to know what a component is;
//! - one [`data::TableSource`] / [`data::TreeSource`] per plugin `source`
//!   id, one [`data::LogRing`] per log stream.

pub mod catalog;
pub mod data;
pub mod patch;
pub mod tree;
pub mod view;

#[cfg(test)]
mod tests;

/// The catalog version sent in `init` as `ui.catalog`.
pub const CATALOG_VERSION: u32 = 1;

/// Limits of ui.md §11.
pub mod limits {
    pub const MAX_NODES: usize = 5_000;
    pub const MAX_DEPTH: usize = 64;
    pub const MAX_TREE_BYTES: usize = 512 * 1024;
    pub const MAX_TEXT_BYTES: usize = 16 * 1024;
    pub const MAX_LABEL_BYTES: usize = 1024;
    pub const MAX_PROPS: usize = 32;
    pub const MAX_EVENT_ARGS: usize = 8;
    pub const CALLBACK_REVISIONS: usize = 32;
    pub const MAX_TABLE_ROWS: usize = 200_000;
    pub const MAX_TABLE_COLUMNS: usize = 64;
    pub const MAX_CELL_BYTES: usize = 4 * 1024;
    pub const DEFAULT_LOG_LINES: usize = 100_000;
    pub const MAX_LOG_LINES: usize = 1_000_000;
    pub const MAX_LOG_LINE_BYTES: usize = 16 * 1024;
    pub const MAX_SAVED_STATE_BYTES: usize = 64 * 1024;
}
