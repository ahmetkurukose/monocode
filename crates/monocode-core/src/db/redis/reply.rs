//! A Redis reply as a grid. Scalars are one cell; flat arrays are numbered
//! rows; replies that come in pairs (`HGETALL`, `CONFIG GET`, `WITHSCORES`)
//! are two columns; `SCAN`, `XRANGE`, `SLOWLOG GET`, `INFO` and
//! `CLIENT LIST` get columns of their own. Values are shown as text: UTF-8
//! as it is, pickles decoded to JSON, other bytes escaped.

use super::parse::escape;
use super::pickle;
use ::redis::Value;
use serde_json::Value as Json;

pub struct Table {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub has_more: bool,
}

impl Table {
    fn new(columns: &[&str]) -> Self {
        Self {
            columns: columns.iter().map(|c| (*c).to_owned()).collect(),
            rows: Vec::new(),
            has_more: false,
        }
    }

    /// Adds a row unless the limit is reached; false once it is.
    fn push(&mut self, row: Vec<Option<String>>, max_rows: usize) -> bool {
        if self.rows.len() >= max_rows {
            self.has_more = true;
            return false;
        }
        self.rows.push(row);
        true
    }
}

/// How a value's bytes are stored, for the key header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
    Pickle,
    Binary,
}

impl Format {
    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Json => "JSON",
            Self::Pickle => "pickle",
            Self::Binary => "binary",
        }
    }
}

pub fn format_of(bytes: &[u8]) -> Format {
    if pickle::payload(bytes).is_some() {
        return Format::Pickle;
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => {
            let t = text.trim_start();
            if (t.starts_with('{') || t.starts_with('['))
                && serde_json::from_str::<Json>(text).is_ok()
            {
                Format::Json
            } else {
                Format::Text
            }
        }
        Err(_) => Format::Binary,
    }
}

/// A stored value as text: UTF-8 as it is, a pickle as JSON, otherwise
/// escaped the way redis-cli prints it.
pub fn display(bytes: &[u8]) -> String {
    if let Some(Ok(json)) = pickle::payload(bytes).map(pickle::decode) {
        return json.to_string();
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => escape(bytes),
    }
}

/// A reply value as JSON (nested replies are shown in one cell).
fn json(value: &Value) -> Json {
    match value {
        Value::Nil => Json::Null,
        Value::Int(n) => Json::from(*n),
        Value::BulkString(bytes) => {
            if let Some(Ok(json)) = pickle::payload(bytes).map(pickle::decode) {
                return json;
            }
            Json::String(match std::str::from_utf8(bytes) {
                Ok(text) => text.to_owned(),
                Err(_) => escape(bytes),
            })
        }
        Value::Array(items) | Value::Set(items) => Json::Array(items.iter().map(json).collect()),
        Value::Map(pairs) => Json::Object(
            pairs
                .iter()
                .map(|(k, v)| (cell(k).unwrap_or_default(), json(v)))
                .collect(),
        ),
        Value::Attribute { data, .. } => json(data),
        Value::Double(f) => serde_json::Number::from_f64(*f)
            .map(Json::Number)
            .unwrap_or_else(|| Json::String(f.to_string())),
        Value::Boolean(b) => Json::Bool(*b),
        Value::Push { data, .. } => Json::Array(data.iter().map(json).collect()),
        other => cell(other).map_or(Json::Null, Json::String),
    }
}

/// One reply value as a grid cell; `None` is nil.
pub fn cell(value: &Value) -> Option<String> {
    Some(match value {
        Value::Nil => return None,
        Value::Int(n) => n.to_string(),
        Value::BulkString(bytes) => display(bytes),
        Value::SimpleString(s) => s.clone(),
        Value::Okay => "OK".into(),
        Value::Double(f) => f.to_string(),
        Value::Boolean(b) => b.to_string(),
        Value::VerbatimString { text, .. } => text.clone(),
        Value::BigNumber(n) => String::from_utf8_lossy(n).into_owned(),
        Value::ServerError(e) => format!("(error) {e}"),
        Value::Attribute { data, .. } => return cell(data),
        Value::Array(_) | Value::Set(_) | Value::Map(_) | Value::Push { .. } => {
            json(value).to_string()
        }
        // The enum may grow: show what it debug-prints.
        other => format!("{other:?}"),
    })
}

fn has_arg(args: &[Vec<u8>], word: &str) -> bool {
    args.iter()
        .skip(1)
        .any(|a| a.eq_ignore_ascii_case(word.as_bytes()))
}

/// The column names when a flat array is really pairs.
fn pair_columns(name: &str, args: &[Vec<u8>]) -> Option<[&'static str; 2]> {
    match name {
        "hgetall" => Some(["field", "value"]),
        "hrandfield" if has_arg(args, "withvalues") => Some(["field", "value"]),
        "config|get" => Some(["parameter", "value"]),
        "zrange" | "zrangebyscore" | "zrevrange" | "zrevrangebyscore" | "zrandmember"
        | "zunion" | "zinter" | "zdiff"
            if has_arg(args, "withscores") =>
        {
            Some(["member", "score"])
        }
        "zpopmin" | "zpopmax" => Some(["member", "score"]),
        "memory|stats" | "xinfo|stream" | "object|help" => Some(["field", "value"]),
        _ => None,
    }
}

/// The grid for `value`, the reply to `args` (whose classification name is `name`).
pub fn table(name: &str, args: &[Vec<u8>], value: &Value, max_rows: usize) -> Table {
    if let Value::Attribute { data, .. } = value {
        return table(name, args, data, max_rows);
    }
    match (name, value) {
        ("info", Value::BulkString(bytes)) => return info_table(bytes, max_rows),
        ("info", Value::VerbatimString { text, .. }) => {
            return info_table(text.as_bytes(), max_rows)
        }
        ("client|list", Value::BulkString(bytes)) => return client_list(bytes, max_rows),
        ("scan" | "hscan" | "sscan" | "zscan", Value::Array(parts)) if parts.len() == 2 => {
            return scan_table(name, parts, max_rows);
        }
        ("xrange" | "xrevrange", Value::Array(entries)) => return stream_table(entries, max_rows),
        ("slowlog|get", Value::Array(entries)) => return slowlog_table(entries, max_rows),
        _ => {}
    }
    match value {
        Value::Map(pairs) => {
            let mut t = Table::new(&["field", "value"]);
            for (k, v) in pairs {
                if !t.push(vec![cell(k), cell(v)], max_rows) {
                    break;
                }
            }
            t
        }
        Value::Array(items) | Value::Set(items) => {
            if let (Some([a, b]), true) = (pair_columns(name, args), items.len() % 2 == 0) {
                let mut t = Table::new(&[a, b]);
                for pair in items.chunks(2) {
                    if !t.push(vec![cell(&pair[0]), cell(&pair[1])], max_rows) {
                        break;
                    }
                }
                return t;
            }
            let mut t = Table::new(&["#", "value"]);
            for (i, item) in items.iter().enumerate() {
                if !t.push(vec![Some((i + 1).to_string()), cell(item)], max_rows) {
                    break;
                }
            }
            if items.is_empty() {
                t.columns = vec!["value".into()];
            }
            t
        }
        Value::Int(_) => {
            let mut t = Table::new(&["integer"]);
            t.rows.push(vec![cell(value)]);
            t
        }
        _ => {
            let mut t = Table::new(&["value"]);
            t.rows.push(vec![cell(value)]);
            t
        }
    }
}

fn scan_table(name: &str, parts: &[Value], max_rows: usize) -> Table {
    let cursor = cell(&parts[0]).unwrap_or_else(|| "0".into());
    let items: &[Value] = match &parts[1] {
        Value::Array(items) | Value::Set(items) => items,
        _ => &[],
    };
    let note = if cursor == "0" {
        "end of scan".to_owned()
    } else {
        format!("next cursor {cursor}")
    };
    let columns: Vec<String> = match name {
        "hscan" => vec![format!("field ({note})"), "value".into()],
        "zscan" => vec![format!("member ({note})"), "score".into()],
        "sscan" => vec![format!("member ({note})")],
        _ => vec![format!("key ({note})")],
    };
    let mut t = Table {
        columns,
        rows: Vec::new(),
        has_more: false,
    };
    if matches!(name, "hscan" | "zscan") {
        for pair in items.chunks(2) {
            if !t.push(vec![cell(&pair[0]), pair.get(1).and_then(cell)], max_rows) {
                break;
            }
        }
    } else {
        for item in items {
            if !t.push(vec![cell(item)], max_rows) {
                break;
            }
        }
    }
    t.has_more |= cursor != "0";
    t
}

fn stream_table(entries: &[Value], max_rows: usize) -> Table {
    let mut t = Table::new(&["id", "field", "value"]);
    'entries: for entry in entries {
        let Value::Array(parts) = entry else { continue };
        let id = parts.first().and_then(cell);
        let fields: &[Value] = match parts.get(1) {
            Some(Value::Array(f)) => f,
            _ => &[],
        };
        for pair in fields.chunks(2) {
            if !t.push(
                vec![id.clone(), cell(&pair[0]), pair.get(1).and_then(cell)],
                max_rows,
            ) {
                break 'entries;
            }
        }
    }
    t
}

fn slowlog_table(entries: &[Value], max_rows: usize) -> Table {
    let mut t = Table::new(&["id", "time", "duration µs", "command", "client", "name"]);
    for entry in entries {
        let Value::Array(parts) = entry else { continue };
        let when = parts
            .get(1)
            .and_then(cell)
            .and_then(|s| s.parse::<i64>().ok())
            .map(|secs| {
                chrono::DateTime::from_timestamp(secs, 0)
                    .map(|t| t.format("%Y-%m-%d %H:%M:%S UTC").to_string())
                    .unwrap_or_else(|| secs.to_string())
            });
        let command = match parts.get(3) {
            Some(Value::Array(args)) => Some(
                args.iter()
                    .map(|a| match a {
                        Value::BulkString(b) => super::parse::quote(b),
                        other => cell(other).unwrap_or_default(),
                    })
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            _ => None,
        };
        let row = vec![
            parts.first().and_then(cell),
            when,
            parts.get(2).and_then(cell),
            command,
            parts.get(4).and_then(cell),
            parts.get(5).and_then(cell),
        ];
        if !t.push(row, max_rows) {
            break;
        }
    }
    t
}

/// `INFO` as section · key · value rows, after a summary of the numbers
/// people look for first.
fn info_table(bytes: &[u8], max_rows: usize) -> Table {
    let text = String::from_utf8_lossy(bytes);
    let info = super::info::parse(&text);
    let mut t = Table::new(&["section", "key", "value"]);
    for (key, value) in super::info::summary(&info) {
        t.push(
            vec![Some("Summary".into()), Some(key), Some(value)],
            max_rows,
        );
    }
    for (section, key, value) in info {
        if !t.push(vec![Some(section), Some(key), Some(value)], max_rows) {
            break;
        }
    }
    t
}

/// `CLIENT LIST`: one row per client, one column per field.
fn client_list(bytes: &[u8], max_rows: usize) -> Table {
    let text = String::from_utf8_lossy(bytes);
    let mut columns: Vec<String> = Vec::new();
    let mut parsed: Vec<Vec<(String, String)>> = Vec::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        let fields: Vec<(String, String)> = line
            .split(' ')
            .filter_map(|f| f.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        for (k, _) in &fields {
            if !columns.contains(k) {
                columns.push(k.clone());
            }
        }
        parsed.push(fields);
    }
    let mut t = Table {
        columns: columns.clone(),
        rows: Vec::new(),
        has_more: false,
    };
    for fields in parsed {
        let row = columns
            .iter()
            .map(|c| fields.iter().find(|(k, _)| k == c).map(|(_, v)| v.clone()))
            .collect();
        if !t.push(row, max_rows) {
            break;
        }
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bulk(s: &str) -> Value {
        Value::BulkString(s.as_bytes().to_vec())
    }

    fn args(line: &str) -> Vec<Vec<u8>> {
        super::super::parse::tokenize(line).unwrap()
    }

    #[test]
    fn scalars_are_one_cell() {
        let t = table("get", &args("GET k"), &bulk("hello"), 10);
        assert_eq!(t.columns, ["value"]);
        assert_eq!(t.rows, [[Some("hello".to_owned())]]);
        let t = table("get", &args("GET k"), &Value::Nil, 10);
        assert_eq!(t.rows, [[None]]);
        let t = table("incr", &args("INCR k"), &Value::Int(3), 10);
        assert_eq!(t.columns, ["integer"]);
    }

    #[test]
    fn pairs_become_two_columns_and_the_limit_holds() {
        let reply = Value::Array(vec![bulk("f1"), bulk("v1"), bulk("f2"), bulk("v2")]);
        let t = table("hgetall", &args("HGETALL h"), &reply, 10);
        assert_eq!(t.columns, ["field", "value"]);
        assert_eq!(t.rows.len(), 2);
        let t = table("hgetall", &args("HGETALL h"), &reply, 1);
        assert_eq!(t.rows.len(), 1);
        assert!(t.has_more);
        let t = table("zrange", &args("ZRANGE z 0 -1 WITHSCORES"), &reply, 10);
        assert_eq!(t.columns, ["member", "score"]);
        let t = table("zrange", &args("ZRANGE z 0 -1"), &reply, 10);
        assert_eq!(t.columns, ["#", "value"]);
    }

    #[test]
    fn scans_show_the_next_cursor() {
        let reply = Value::Array(vec![bulk("17"), Value::Array(vec![bulk("a"), bulk("b")])]);
        let t = table("scan", &args("SCAN 0"), &reply, 10);
        assert_eq!(t.columns, ["key (next cursor 17)"]);
        assert_eq!(t.rows.len(), 2);
        assert!(t.has_more);
    }

    #[test]
    fn streams_and_nested_replies() {
        let entry = Value::Array(vec![
            bulk("1-0"),
            Value::Array(vec![bulk("a"), bulk("1"), bulk("b"), bulk("2")]),
        ]);
        let t = table(
            "xrange",
            &args("XRANGE s - +"),
            &Value::Array(vec![entry]),
            10,
        );
        assert_eq!(t.columns, ["id", "field", "value"]);
        assert_eq!(t.rows.len(), 2);
        let nested = Value::Array(vec![Value::Array(vec![bulk("x"), Value::Int(1)])]);
        let t = table("command|docs", &args("COMMAND DOCS get"), &nested, 10);
        assert_eq!(t.rows[0][1].as_deref(), Some(r#"["x",1]"#));
    }

    #[test]
    fn values_show_pickles_as_json_and_bytes_escaped() {
        let mut pickled = b"!".to_vec();
        pickled.extend([0x80, 4, b'}', 0x94, 0x8c, 1, b'a', b'K', 1, b's', b'.']);
        assert_eq!(display(&pickled), r#"{"a":1}"#);
        assert_eq!(format_of(&pickled), Format::Pickle);
        assert_eq!(display(&[0xff, b'a']), "\\xffa");
        assert_eq!(format_of(&[0xff]), Format::Binary);
        assert_eq!(format_of(br#"{"a": 1}"#), Format::Json);
        assert_eq!(format_of(b"plain"), Format::Text);
    }

    #[test]
    fn client_list_has_a_column_per_field() {
        let reply = bulk("id=3 addr=127.0.0.1:5000 name=\nid=4 addr=127.0.0.1:5001 name=w db=2\n");
        let t = table("client|list", &args("CLIENT LIST"), &reply, 10);
        assert_eq!(t.columns, ["id", "addr", "name", "db"]);
        assert_eq!(t.rows[1][3].as_deref(), Some("2"));
        assert_eq!(t.rows[0][3], None);
    }
}
