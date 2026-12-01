//! Host-owned data (ui.md §8): table rows and tree items sent with
//! `table.patch` / `tree.patch` (or a `table` stream), and the log lines of
//! a `LogView` stream, kept in a ring.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::{Map, Value};

use super::limits::{MAX_CELL_BYTES, MAX_LOG_LINE_BYTES, MAX_TABLE_COLUMNS, MAX_TABLE_ROWS};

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
        let ops = parse_table_ops(ops)?;
        let mut position: HashMap<String, usize> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| (row.key.clone(), i))
            .collect();
        for op in ops {
            match op {
                TableOp::Upsert(rows) => {
                    for row in rows {
                        if let Some(&i) = position.get(&row.key) {
                            self.rows[i].cells = row.cells;
                        } else {
                            if self.rows.len() >= MAX_TABLE_ROWS {
                                return Err(format!("a table holds at most {MAX_TABLE_ROWS} rows"));
                            }
                            position.insert(row.key.clone(), self.rows.len());
                            self.rows.push(row);
                        }
                    }
                }
                TableOp::Remove(keys) => {
                    let keys: HashSet<String> = keys.into_iter().collect();
                    if keys.iter().any(|k| position.contains_key(k)) {
                        self.rows.retain(|row| !keys.contains(&row.key));
                        position = self
                            .rows
                            .iter()
                            .enumerate()
                            .map(|(i, row)| (row.key.clone(), i))
                            .collect();
                    }
                }
                TableOp::Clear => {
                    self.rows.clear();
                    position.clear();
                }
            }
        }
        Ok(())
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
        let terms = terms(filter);
        let mut keep: Vec<usize> = (0..self.rows.len())
            .filter(|&i| {
                terms.is_empty() || {
                    let row = &self.rows[i];
                    let mut text = String::new();
                    let mut add = |cell: &Value| {
                        if let Some(t) = cell_text(cell) {
                            text.push_str(&t.to_lowercase());
                            text.push('\n');
                        }
                    };
                    if columns.is_empty() {
                        row.cells.values().for_each(&mut add);
                    } else {
                        columns
                            .iter()
                            .filter_map(|c| row.cells.get(*c))
                            .for_each(&mut add);
                    }
                    terms.iter().all(|term| text.contains(term.as_str()))
                }
            })
            .collect();
        if let Some((column, ascending)) = sort {
            let keys: Vec<SortKey> = keep
                .iter()
                .map(|&i| SortKey::of(self.rows[i].cells.get(column)))
                .collect();
            let mut order: Vec<usize> = (0..keep.len()).collect();
            order.sort_by(|&a, &b| SortKey::compare(&keys[a], &keys[b], ascending));
            let sorted: Vec<usize> = order.into_iter().map(|o| keep[o]).collect();
            keep = sorted;
        }
        keep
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
        let ops = parse_tree_ops(ops)?;
        for op in ops {
            match op {
                TreeOp::Upsert(items) => {
                    let mut position: HashMap<String, usize> = self
                        .items
                        .iter()
                        .enumerate()
                        .map(|(i, item)| (item.key.clone(), i))
                        .collect();
                    for item in items {
                        if let Some(&i) = position.get(&item.key) {
                            self.items[i] = item;
                        } else {
                            if self.items.len() >= MAX_TABLE_ROWS {
                                return Err(format!("a tree holds at most {MAX_TABLE_ROWS} items"));
                            }
                            position.insert(item.key.clone(), self.items.len());
                            self.items.push(item);
                        }
                    }
                }
                TreeOp::Remove(keys) => {
                    // The keys and every descendant of theirs.
                    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
                    for item in &self.items {
                        if let Some(parent) = &item.parent {
                            children.entry(parent.as_str()).or_default().push(&item.key);
                        }
                    }
                    let mut gone: HashSet<String> = HashSet::new();
                    let mut stack: Vec<&str> = keys.iter().map(String::as_str).collect();
                    while let Some(key) = stack.pop() {
                        if gone.insert(key.to_owned())
                            && let Some(kids) = children.get(key)
                        {
                            stack.extend(kids.iter().copied());
                        }
                    }
                    drop(children);
                    self.items.retain(|item| !gone.contains(&item.key));
                }
                TreeOp::Clear => self.items.clear(),
            }
        }
        Ok(())
    }

    /// The items to draw in order, with their depth: roots in arrival order,
    /// each followed by its children when `expanded(key)` says so, and only
    /// items matching `filter` (with their ancestors) when it is not empty.
    pub fn visible(
        &self,
        filter: &str,
        expanded: &dyn Fn(&TreeItem) -> bool,
    ) -> Vec<(usize, usize)> {
        let mut children: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut roots = Vec::new();
        for (i, item) in self.items.iter().enumerate() {
            match &item.parent {
                Some(parent) => children.entry(parent.as_str()).or_default().push(i),
                None => roots.push(i),
            }
        }
        let terms = terms(filter);
        // With a filter: the matching items and their ancestors, shown open.
        let kept: Option<HashSet<usize>> = (!terms.is_empty()).then(|| {
            let by_key: HashMap<&str, usize> = self
                .items
                .iter()
                .enumerate()
                .map(|(i, item)| (item.key.as_str(), i))
                .collect();
            let mut kept = HashSet::new();
            for (i, item) in self.items.iter().enumerate() {
                let label = item.label.to_lowercase();
                if !terms.iter().all(|t| label.contains(t.as_str())) {
                    continue;
                }
                let mut at = Some(i);
                // Bounded so a parent cycle cannot loop.
                let mut steps = 0;
                while let Some(j) = at {
                    if !kept.insert(j) || steps > self.items.len() {
                        break;
                    }
                    steps += 1;
                    at = self.items[j]
                        .parent
                        .as_deref()
                        .and_then(|p| by_key.get(p).copied());
                }
            }
            kept
        });
        let shown = |i: usize| kept.as_ref().is_none_or(|k| k.contains(&i));
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let mut stack: Vec<(usize, usize)> = roots
            .iter()
            .rev()
            .filter(|&&i| shown(i))
            .map(|&i| (i, 0))
            .collect();
        while let Some((i, depth)) = stack.pop() {
            if !seen.insert(i) {
                continue;
            }
            out.push((i, depth));
            let item = &self.items[i];
            let open = match &kept {
                Some(_) => true,
                None => expanded(item),
            };
            if open && let Some(kids) = children.get(item.key.as_str()) {
                stack.extend(
                    kids.iter()
                        .rev()
                        .filter(|&&k| shown(k))
                        .map(|&k| (k, depth + 1)),
                );
            }
        }
        out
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
        let parsed: Vec<LogLine> = match lines {
            Value::Array(items) => items.iter().map(log_line).collect::<Result<_, _>>()?,
            Value::String(_) | Value::Object(_) => vec![log_line(lines)?],
            _ => return Err("lines must be a list".to_owned()),
        };
        let count = parsed.len();
        self.pushed += count as u64;
        let skip = count.saturating_sub(self.capacity);
        for line in parsed.into_iter().skip(skip) {
            if self.lines.len() == self.capacity {
                self.lines.pop_front();
            }
            self.lines.push_back(line);
        }
        Ok(())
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

enum TableOp {
    Upsert(Vec<Row>),
    Remove(Vec<String>),
    Clear,
}

enum TreeOp {
    Upsert(Vec<TreeItem>),
    Remove(Vec<String>),
    Clear,
}

/// The op list of a payload: a list of ops, one op, or `{ ops: [...] }`.
fn op_list(ops: &Value) -> Result<&[Value], String> {
    match ops {
        Value::Array(list) => Ok(list.as_slice()),
        Value::Object(map) => match map.get("ops") {
            Some(Value::Array(list)) => Ok(list.as_slice()),
            Some(_) => Err("ops must be a list".to_owned()),
            None => Ok(std::slice::from_ref(ops)),
        },
        _ => Err("ops must be a list".to_owned()),
    }
}

fn op_name(op: &Value) -> Result<&str, String> {
    op.get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| "an op needs a string \"op\"".to_owned())
}

/// A row or item key: a string, or a number as its text.
fn key_of(value: Option<&Value>) -> Result<String, String> {
    match value {
        Some(Value::String(s)) if s.len() <= MAX_CELL_BYTES => Ok(s.clone()),
        Some(Value::String(_)) => Err(format!("a key is longer than {MAX_CELL_BYTES} bytes")),
        Some(Value::Number(n)) => Ok(n.to_string()),
        _ => Err("a row or item needs a string \"key\"".to_owned()),
    }
}

/// The keys of a `remove` op: `keys`, or one `key`.
fn remove_keys(op: &Value) -> Result<Vec<String>, String> {
    match op.get("keys") {
        Some(Value::Array(keys)) => keys.iter().map(|k| key_of(Some(k))).collect(),
        Some(_) => Err("\"keys\" must be a list".to_owned()),
        None => Ok(vec![key_of(op.get("key"))?]),
    }
}

fn parse_table_ops(ops: &Value) -> Result<Vec<TableOp>, String> {
    op_list(ops)?
        .iter()
        .map(|op| match op_name(op)? {
            "upsert" => {
                let rows = match op.get("rows") {
                    Some(Value::Array(rows)) => rows.iter().map(table_row).collect(),
                    Some(_) => Err("\"rows\" must be a list".to_owned()),
                    None => table_row(op).map(|row| vec![row]),
                }?;
                Ok(TableOp::Upsert(rows))
            }
            "remove" => Ok(TableOp::Remove(remove_keys(op)?)),
            "clear" => Ok(TableOp::Clear),
            other => Err(format!("unknown table op \"{other}\"")),
        })
        .collect()
}

/// One row (`{ key, cells }`), with its cells checked: a string, a number
/// or a flat `{ text, tone?, icon?, mono? }`, each at most 4 KiB; `null`
/// cells are left out.
fn table_row(value: &Value) -> Result<Row, String> {
    let key = key_of(value.get("key"))?;
    let cells = match value.get("cells") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(cells)) => cells.clone(),
        Some(_) => return Err(format!("row \"{key}\": cells must be an object")),
    };
    if cells.len() > MAX_TABLE_COLUMNS {
        return Err(format!(
            "row \"{key}\": more than {MAX_TABLE_COLUMNS} cells"
        ));
    }
    let mut kept = Map::new();
    for (column, cell) in cells {
        let size = match &cell {
            Value::Null => continue,
            Value::String(s) => s.len(),
            Value::Number(_) => 0,
            Value::Object(fields) => {
                if !fields
                    .get("text")
                    .is_some_and(|t| t.is_string() || t.is_number())
                {
                    return Err(format!(
                        "row \"{key}\", cell \"{column}\": a cell object needs a \"text\""
                    ));
                }
                let mut size = 0;
                for (name, field) in fields {
                    size += name.len();
                    size += match field {
                        Value::String(s) => s.len(),
                        Value::Number(_) | Value::Bool(_) | Value::Null => 8,
                        _ => {
                            return Err(format!(
                                "row \"{key}\", cell \"{column}\": a cell object must be flat"
                            ));
                        }
                    };
                }
                size
            }
            _ => {
                return Err(format!(
                    "row \"{key}\", cell \"{column}\": a cell is a string, a number or an object"
                ));
            }
        };
        if size > MAX_CELL_BYTES {
            return Err(format!(
                "row \"{key}\", cell \"{column}\": longer than {MAX_CELL_BYTES} bytes"
            ));
        }
        kept.insert(column, cell);
    }
    Ok(Row { key, cells: kept })
}

fn parse_tree_ops(ops: &Value) -> Result<Vec<TreeOp>, String> {
    op_list(ops)?
        .iter()
        .map(|op| match op_name(op)? {
            "upsert" => {
                let items = match op.get("items") {
                    Some(Value::Array(items)) => items.iter().map(tree_item).collect(),
                    Some(_) => Err("\"items\" must be a list".to_owned()),
                    None => tree_item(op).map(|item| vec![item]),
                }?;
                Ok(TreeOp::Upsert(items))
            }
            "remove" => Ok(TreeOp::Remove(remove_keys(op)?)),
            "clear" => Ok(TreeOp::Clear),
            other => Err(format!("unknown tree op \"{other}\"")),
        })
        .collect()
}

/// One tree item; strings at most 4 KiB, a missing label is the key.
fn tree_item(value: &Value) -> Result<TreeItem, String> {
    let key = key_of(value.get("key"))?;
    let text = |name: &str| -> Result<Option<String>, String> {
        match value.get(name) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if s.len() <= MAX_CELL_BYTES => Ok(Some(s.clone())),
            Some(Value::String(_)) => Err(format!(
                "item \"{key}\": \"{name}\" is longer than {MAX_CELL_BYTES} bytes"
            )),
            Some(Value::Number(n)) => Ok(Some(n.to_string())),
            Some(_) => Err(format!("item \"{key}\": \"{name}\" must be a string")),
        }
    };
    let parent = match value.get("parent") {
        None | Some(Value::Null) => None,
        Some(p) => Some(key_of(Some(p))?),
    };
    let badge = match value.get("badge") {
        None | Some(Value::Null) => None,
        Some(badge) if badge.is_string() || badge.is_number() => Some(badge.clone()),
        Some(Value::Object(fields)) => {
            let size: usize = fields
                .iter()
                .map(|(k, v)| k.len() + v.as_str().map_or(8, str::len))
                .sum();
            if size > MAX_CELL_BYTES || fields.values().any(|v| v.is_array() || v.is_object()) {
                return Err(format!(
                    "item \"{key}\": the badge is too large or not flat"
                ));
            }
            Some(Value::Object(fields.clone()))
        }
        Some(_) => {
            return Err(format!(
                "item \"{key}\": the badge must be text or an object"
            ));
        }
    };
    let flag = |name: &str| value.get(name).and_then(Value::as_bool).unwrap_or(false);
    Ok(TreeItem {
        label: text("label")?.unwrap_or_else(|| key.clone()),
        icon: text("icon")?,
        trailing: text("trailing")?,
        has_children: flag("hasChildren"),
        expanded: flag("expanded"),
        badge,
        parent,
        key,
    })
}

/// One log line: a string or `{ text, level?, ts? }`, its text cut to
/// 16 KiB at a char boundary.
fn log_line(value: &Value) -> Result<LogLine, String> {
    let (text, level, ts) = match value {
        Value::String(text) => (text.as_str(), None, None),
        Value::Object(fields) => {
            let text = fields
                .get("text")
                .and_then(Value::as_str)
                .ok_or("a log line object needs a string \"text\"")?;
            let level = fields
                .get("level")
                .and_then(Value::as_str)
                .map(|l| cut(l, 64).to_owned());
            let ts = match fields.get("ts") {
                Some(Value::String(ts)) => Some(cut(ts, 64).to_owned()),
                Some(Value::Number(ts)) => Some(ts.to_string()),
                _ => None,
            };
            (text, level, ts)
        }
        _ => return Err("a log line is a string or an object".to_owned()),
    };
    Ok(LogLine {
        text: cut(text, MAX_LOG_LINE_BYTES).to_owned(),
        level,
        ts,
    })
}

/// `s` cut to at most `max` bytes at a char boundary.
fn cut(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// A filter's terms, lowercased.
fn terms(filter: &str) -> Vec<String> {
    filter.split_whitespace().map(str::to_lowercase).collect()
}

/// The text of a cell, for filtering.
fn cell_text(cell: &Value) -> Option<String> {
    match cell {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Object(fields) => match fields.get("text")? {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        },
        _ => None,
    }
}

/// How a cell sorts: numbers by value, then text without case; missing
/// cells always last.
enum SortKey {
    Number(f64),
    Text(String),
    Missing,
}

impl SortKey {
    fn of(cell: Option<&Value>) -> SortKey {
        let value = match cell {
            Some(Value::Object(fields)) => fields.get("text"),
            other => other,
        };
        match value {
            Some(Value::Number(n)) => n.as_f64().map_or(SortKey::Missing, SortKey::Number),
            Some(Value::String(s)) => SortKey::Text(s.to_lowercase()),
            _ => SortKey::Missing,
        }
    }

    fn compare(a: &SortKey, b: &SortKey, ascending: bool) -> Ordering {
        let ordered = |o: Ordering| if ascending { o } else { o.reverse() };
        match (a, b) {
            (SortKey::Missing, SortKey::Missing) => Ordering::Equal,
            (SortKey::Missing, _) => Ordering::Greater,
            (_, SortKey::Missing) => Ordering::Less,
            (SortKey::Number(x), SortKey::Number(y)) => {
                ordered(x.partial_cmp(y).unwrap_or(Ordering::Equal))
            }
            (SortKey::Text(x), SortKey::Text(y)) => ordered(x.cmp(y)),
            (SortKey::Number(_), SortKey::Text(_)) => ordered(Ordering::Less),
            (SortKey::Text(_), SortKey::Number(_)) => ordered(Ordering::Greater),
        }
    }
}
