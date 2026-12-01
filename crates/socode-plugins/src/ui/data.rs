//! Host-owned data (ui.md §8): table rows and tree items sent with
//! `table.patch` / `tree.patch` (or a `table` stream), and the log lines of
//! a `LogView` stream, kept in a ring.

use std::collections::VecDeque;

use serde_json::{Map, Value};

/// One table row: a key and its cells by column id. A cell is a string, a
/// number, or `{ text, tone?, icon?, mono? }`.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub key: String,
    pub cells: Map<String, Value>,
}

/// A `Table` source's rows, in arrival order.
#[derive(Debug, Default)]
pub struct TableSource {
    pub rows: Vec<Row>,
}

impl TableSource {
    /// Applies `table.patch` ops (`upsert` with `rows`, `remove` with
    /// `keys`, `clear`) or a `table` stream's ops (`upsert`/`remove` with
    /// `key` and `cells`). Limits: 200 000 rows, 4 KiB per cell.
    pub fn apply(&mut self, ops: &Value) -> Result<(), String> {
        let _ = ops;
        todo!("ui::data::TableSource::apply")
    }

    /// Indices of the rows to draw: those matching `filter` (a fuzzy,
    /// case-insensitive match over the `columns` given), sorted by
    /// `sort` = (column, ascending) by cell value (numbers as numbers,
    /// text by its text) when the sort is the host's, else arrival order.
    pub fn visible(
        &self,
        filter: &str,
        columns: &[&str],
        sort: Option<(&str, bool)>,
    ) -> Vec<usize> {
        let _ = (filter, columns, sort);
        todo!("ui::data::TableSource::visible")
    }

    pub fn row(&self, index: usize) -> Option<&Row> {
        self.rows.get(index)
    }
}

/// One tree item (ui.md §8.2).
#[derive(Debug, Clone, PartialEq)]
pub struct TreeItem {
    pub key: String,
    pub parent: Option<String>,
    pub label: String,
    pub icon: Option<String>,
    /// `{ text, tone? }`.
    pub badge: Option<Value>,
    pub trailing: Option<String>,
    pub has_children: bool,
    /// As the plugin sent it; the host's own expansion state overrides it
    /// once the user toggles.
    pub expanded: bool,
}

#[derive(Debug, Default)]
pub struct TreeSource {
    pub items: Vec<TreeItem>,
}

impl TreeSource {
    /// Applies `tree.patch` ops (`upsert` with `items`, `remove` with `keys`
    /// — removing an item removes its descendants — and `clear`).
    pub fn apply(&mut self, ops: &Value) -> Result<(), String> {
        let _ = ops;
        todo!("ui::data::TreeSource::apply")
    }

    /// The items to draw in order, with their depth: roots in arrival order,
    /// each followed by its children when `expanded(key)` says so, and only
    /// items matching `filter` (with their ancestors) when it is not empty.
    pub fn visible(
        &self,
        filter: &str,
        expanded: &dyn Fn(&TreeItem) -> bool,
    ) -> Vec<(usize, usize)> {
        let _ = (filter, expanded);
        todo!("ui::data::TreeSource::visible")
    }
}

/// One log line of a `LogView` stream.
#[derive(Debug, Clone, PartialEq)]
pub struct LogLine {
    pub text: String,
    pub level: Option<String>,
    pub ts: Option<String>,
}

/// A log stream's ring buffer: the newest `capacity` lines (lines over
/// 16 KiB cut), and how many were ever pushed, so a view can tell where it
/// is after old lines dropped.
#[derive(Debug)]
pub struct LogRing {
    capacity: usize,
    lines: VecDeque<LogLine>,
    pushed: u64,
}

impl LogRing {
    /// `capacity` is clamped to 1..=1 000 000.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.clamp(1, super::limits::MAX_LOG_LINES),
            lines: VecDeque::new(),
            pushed: 0,
        }
    }

    /// Adds a `stream.data` payload's `lines` (each a string or
    /// `{ text, level?, ts? }`).
    pub fn push(&mut self, lines: &Value) -> Result<(), String> {
        let _ = lines;
        todo!("ui::data::LogRing::push")
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&LogLine> {
        self.lines.get(index)
    }

    /// Lines ever pushed (dropped ones included).
    pub fn pushed(&self) -> u64 {
        self.pushed
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }
}
