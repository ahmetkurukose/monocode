//! Host-owned data of plugin views (ui.md §8, protocol.md §8): table and
//! tree sources (`table.patch`, `tree.patch`), and streams opened with
//! `stream.open` (`log`, `table`, `bytes`) with their `seq` check and
//! credit.
//!
//! Everything lives in one [`Global`], per plugin key:
//! - table and tree sources by `source` id, each with a generation that
//!   grows with every change (render code caches on it);
//! - streams by id (`s-<n>`, unique per plugin for the app's life): a
//!   [`LogRing`], a [`TableSource`] or a bounded byte buffer with the
//!   terminal text it makes ([`TermText`]).
//!
//! After data is applied, the plugin's open views whose tree names the
//! source or stream (`source` / `stream` props) are notified, once each per
//! event. A stream that a view showed and no open view shows any more is
//! cancelled (`stream.cancel` to the worker); a periodic sweep notices views
//! that closed while the stream was quiet. Credit is returned with
//! `stream.credit` once half of the 1 MiB window was applied.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use gpui::{App, Entity, Global};
use monocode_core::plugins::socode_plugins::protocol::ErrorCode;
use serde_json::{Value, json};
use socode_plugins::ui::data::{LogRing, TableSource, TreeSource};
use socode_plugins::ui::limits::{DEFAULT_LOG_LINES, MAX_LOG_LINE_BYTES, MAX_LOG_LINES};
use socode_plugins::ui::tree::{Child, Node};

use super::{PluginView, note, notify_worker, views_of};
use crate::plugin_api::Request;

/// The credit each stream starts with (protocol.md §8).
pub(crate) const INITIAL_CREDIT: usize = 1024 * 1024;
/// Credit goes back once this much was applied.
const RETURN_CREDIT_AT: usize = INITIAL_CREDIT / 2;
/// Streams a plugin may hold open at once.
const MAX_OPEN_STREAMS: usize = 64;
/// Streams (open or ended) a plugin's data keeps; the oldest ended ones go
/// first.
const MAX_KEPT_STREAMS: usize = 256;
/// Table and tree sources per plugin.
const MAX_SOURCES: usize = 64;
/// The raw bytes a `bytes` stream keeps (the newest).
pub(crate) const MAX_STREAM_BYTES: usize = 4 * 1024 * 1024;
/// The terminal lines a `bytes` stream keeps (the newest).
const MAX_TERM_LINES: usize = 10_000;
/// How often open streams are checked for views that went away.
const SWEEP_EVERY: Duration = Duration::from_secs(2);
/// How long a stream no view has shown yet may wait for one.
const UNWATCHED_GRACE: Duration = Duration::from_secs(30);

/// What a stream carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StreamKind {
    Log,
    Table,
    Bytes,
}

impl StreamKind {
    fn parse(kind: &str) -> Option<Self> {
        match kind {
            "log" | "lines" => Some(Self::Log),
            "table" => Some(Self::Table),
            "bytes" | "text" => Some(Self::Bytes),
            _ => None,
        }
    }
}

pub(crate) enum StreamData {
    Log(LogRing),
    Table(TableSource),
    Bytes(Bytes),
}

/// A `bytes` stream's data: the newest raw bytes (base64-decoded `data`, or
/// `text` as UTF-8) and the terminal text they make.
pub(crate) struct Bytes {
    raw: VecDeque<u8>,
    /// Bytes ever received, dropped ones included.
    total: u64,
    pub text: TermText,
}

impl Bytes {
    fn new() -> Self {
        Self {
            raw: VecDeque::new(),
            total: 0,
            text: TermText::new(MAX_TERM_LINES),
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        self.total += chunk.len() as u64;
        if chunk.len() >= MAX_STREAM_BYTES {
            self.raw.clear();
            self.raw
                .extend(chunk[chunk.len() - MAX_STREAM_BYTES..].iter().copied());
        } else {
            let over = (self.raw.len() + chunk.len()).saturating_sub(MAX_STREAM_BYTES);
            self.raw.drain(..over);
            self.raw.extend(chunk.iter().copied());
        }
        self.text.feed(chunk);
    }

    /// The bytes kept, oldest first.
    pub(crate) fn raw(&self) -> Vec<u8> {
        self.raw.iter().copied().collect()
    }

    /// The bytes kept as text (invalid UTF-8 replaced).
    pub(crate) fn utf8(&self) -> String {
        let (front, back) = self.raw.as_slices();
        if back.is_empty() {
            String::from_utf8_lossy(front).into_owned()
        } else {
            String::from_utf8_lossy(&self.raw()).into_owned()
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.raw.len()
    }

    /// Bytes ever received.
    #[allow(dead_code)]
    pub(crate) fn total(&self) -> u64 {
        self.total
    }
}

/// Terminal output as lines for a read-only display: SGR colour sequences
/// stay in the text (the renderer reads them), other escape sequences are
/// dropped, `\r` rewrites the line (progress bars), `ESC[2J` clears. Lines
/// only leave from the front, so a view tracks them like a log ring with
/// [`TermText::len`] and [`TermText::pushed`].
pub(crate) struct TermText {
    lines: VecDeque<String>,
    capacity: usize,
    /// Lines ever started.
    pushed: u64,
    /// The end of a chunk that is not whole UTF-8 yet.
    partial: Vec<u8>,
    /// An escape sequence still arriving.
    escape: Option<String>,
    /// A carriage return waits: the next printable character starts the
    /// line over.
    carriage: bool,
}

impl TermText {
    fn new(capacity: usize) -> Self {
        Self {
            lines: VecDeque::new(),
            capacity: capacity.max(1),
            pushed: 0,
            partial: Vec::new(),
            escape: None,
            carriage: false,
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.lines.len()
    }

    #[allow(dead_code)]
    pub(crate) fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub(crate) fn get(&self, index: usize) -> Option<&str> {
        self.lines.get(index).map(String::as_str)
    }

    pub(crate) fn pushed(&self) -> u64 {
        self.pushed
    }

    fn feed(&mut self, bytes: &[u8]) {
        let mut buffer = std::mem::take(&mut self.partial);
        buffer.extend_from_slice(bytes);
        let (text, rest): (Cow<'_, str>, &[u8]) = match std::str::from_utf8(&buffer) {
            Ok(text) => (Cow::Borrowed(text), &[]),
            Err(error) if error.error_len().is_none() => (
                String::from_utf8_lossy(&buffer[..error.valid_up_to()]),
                &buffer[error.valid_up_to()..],
            ),
            Err(_) => (String::from_utf8_lossy(&buffer), &[]),
        };
        let rest = rest.to_vec();
        let text = text.into_owned();
        self.partial = rest;
        for ch in text.chars() {
            self.feed_char(ch);
        }
    }

    fn current(&mut self) -> &mut String {
        if self.lines.is_empty() {
            self.start_line();
        }
        self.lines.back_mut().expect("a line was just started")
    }

    fn start_line(&mut self) {
        self.lines.push_back(String::new());
        self.pushed += 1;
        while self.lines.len() > self.capacity {
            self.lines.pop_front();
        }
    }

    fn feed_char(&mut self, ch: char) {
        if let Some(escape) = &mut self.escape {
            escape.push(ch);
            if let Some(done) = escape_done(escape) {
                let sequence = std::mem::take(escape);
                self.escape = None;
                if done {
                    self.apply_escape(&sequence);
                }
            }
            return;
        }
        match ch {
            '\u{1b}' => self.escape = Some(String::from(ch)),
            '\n' => {
                self.carriage = false;
                if self.lines.is_empty() {
                    self.start_line();
                }
                self.start_line();
            }
            '\r' => self.carriage = true,
            '\t' => self.print("    "),
            ch if (ch as u32) < 0x20 || ch == '\u{7f}' => {}
            ch => {
                let mut buffer = [0; 4];
                self.print(ch.encode_utf8(&mut buffer));
            }
        }
    }

    fn print(&mut self, text: &str) {
        if self.carriage {
            self.carriage = false;
            self.current().clear();
        }
        let line = self.current();
        line.push_str(text);
        if line.len() >= MAX_LOG_LINE_BYTES {
            self.start_line();
        }
    }

    fn apply_escape(&mut self, sequence: &str) {
        let Some(body) = sequence.strip_prefix("\u{1b}[") else {
            return;
        };
        let Some(last) = body.chars().last() else {
            return;
        };
        let params = &body[..body.len() - last.len_utf8()];
        match last {
            // Colours stay in the text for the renderer.
            'm' => {
                if self.carriage {
                    self.carriage = false;
                    self.current().clear();
                }
                self.current().push_str(sequence);
            }
            // Erase in line: the rest of a rewritten line goes.
            'K' if self.carriage || params == "2" => {
                self.carriage = false;
                self.current().clear();
            }
            'J' if params == "2" || params == "3" => {
                self.lines.clear();
                self.carriage = false;
                self.start_line();
            }
            _ => {}
        }
    }
}

/// Whether an escape sequence is complete: `Some(true)` to apply it,
/// `Some(false)` to drop it, `None` while it goes on. Runaway sequences are
/// dropped.
fn escape_done(sequence: &str) -> Option<bool> {
    if sequence.len() > 256 {
        return Some(false);
    }
    let mut chars = sequence.chars().skip(1);
    let Some(second) = chars.next() else {
        return None;
    };
    match second {
        '[' => {
            let last = sequence.chars().last()?;
            (sequence.len() > 2 && ('\u{40}'..='\u{7e}').contains(&last)).then_some(true)
        }
        ']' | 'P' | '_' | '^' => {
            let done = sequence.ends_with('\u{7}') || sequence.ends_with("\u{1b}\\");
            done.then_some(false)
        }
        '(' | ')' | '*' | '+' => (sequence.chars().count() >= 3).then_some(false),
        _ => Some(false),
    }
}

/// How a stream ended.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Ended {
    Done,
    /// The worker cancelled it, or no view showed it any more.
    Cancelled,
    /// Why it failed: the worker's message, a `seq` gap, data the host
    /// refused, or the worker stopping.
    Error(String),
}

pub(crate) struct Stream {
    pub kind: StreamKind,
    pub title: Option<String>,
    pub data: StreamData,
    pub ended: Option<Ended>,
    /// Grows with every change (data, end).
    pub generation: u64,
    number: u64,
    /// The last `seq` applied.
    seq: u64,
    /// Bytes applied since credit was last returned.
    used: usize,
    /// A view has shown it.
    watched: bool,
    opened: Instant,
}

/// What render code needs to know about a stream besides its data.
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub(crate) struct Status {
    pub kind: StreamKind,
    pub title: Option<String>,
    pub generation: u64,
    pub ended: Option<Ended>,
}

struct Sourced<T> {
    source: T,
    generation: u64,
}

#[derive(Default)]
struct PluginData {
    /// The last stream number given out.
    next: u64,
    tables: HashMap<String, Sourced<TableSource>>,
    trees: HashMap<String, Sourced<TreeSource>>,
    streams: HashMap<String, Stream>,
}

/// The ids a view's tree names (`source` and `stream` props), with the
/// revision and tree they were read from.
struct Binding {
    rev: u64,
    root: usize,
    ids: Rc<HashSet<String>>,
}

#[derive(Default)]
struct Streams {
    plugins: HashMap<String, PluginData>,
    bindings: HashMap<String, Binding>,
    sweeping: bool,
}
impl Global for Streams {}

// ---------------------------------------------------------------------------
// stream.open

/// `stream.open { kind, title?, capacity? }` → `{ stream }`.
pub(crate) fn open(request: Request, cx: &mut App) {
    if request.method != "stream.open" {
        return request.unknown();
    }
    let Some(kind) = request
        .params
        .get("kind")
        .and_then(Value::as_str)
        .and_then(StreamKind::parse)
    else {
        return request.fail(
            ErrorCode::InvalidParams,
            "\"kind\" must be \"log\", \"table\" or \"bytes\"",
        );
    };
    let capacity = match request.params.get("capacity") {
        None | Some(Value::Null) => DEFAULT_LOG_LINES,
        Some(value) => match value.as_u64() {
            Some(n) if n >= 1 && n as usize <= MAX_LOG_LINES => n as usize,
            _ => {
                return request.fail(
                    ErrorCode::InvalidParams,
                    format!("\"capacity\" must be a number from 1 to {MAX_LOG_LINES}"),
                );
            }
        },
    };
    let title = match request.params.get("title") {
        None | Some(Value::Null) => None,
        Some(Value::String(title)) => Some(cut(title, 1024)),
        Some(_) => {
            return request.fail(ErrorCode::InvalidParams, "\"title\" must be a string");
        }
    };
    let streams = cx.default_global::<Streams>();
    let plugin = streams.plugins.entry(request.key.clone()).or_default();
    let open = plugin
        .streams
        .values()
        .filter(|s| s.ended.is_none())
        .count();
    if open >= MAX_OPEN_STREAMS {
        return request.fail(
            ErrorCode::RateLimited,
            format!("a plugin may hold at most {MAX_OPEN_STREAMS} open streams; end some first"),
        );
    }
    // Room for the new one: the oldest ended streams go.
    while plugin.streams.len() >= MAX_KEPT_STREAMS {
        let oldest = plugin
            .streams
            .iter()
            .filter(|(_, s)| s.ended.is_some())
            .min_by_key(|(_, s)| s.number)
            .map(|(id, _)| id.clone());
        match oldest {
            Some(id) => {
                plugin.streams.remove(&id);
            }
            None => break,
        }
    }
    plugin.next += 1;
    let number = plugin.next;
    let id = format!("s-{number}");
    let data = match kind {
        StreamKind::Log => StreamData::Log(LogRing::new(capacity)),
        StreamKind::Table => StreamData::Table(TableSource::default()),
        StreamKind::Bytes => StreamData::Bytes(Bytes::new()),
    };
    plugin.streams.insert(
        id.clone(),
        Stream {
            kind,
            title,
            data,
            ended: None,
            generation: 1,
            number,
            seq: 0,
            used: 0,
            watched: false,
            opened: Instant::now(),
        },
    );
    start_sweep(cx);
    request.ok(json!({ "stream": id }));
}

fn cut(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

// ---------------------------------------------------------------------------
// Events from the worker

/// `table.patch`, `tree.patch`, `stream.data`, `stream.end`,
/// `stream.cancel` from `key`'s worker.
pub(crate) fn on_event(key: &str, event: &str, payload: &Value, cx: &mut App) {
    match event {
        "table.patch" => patch_table(key, payload, cx),
        "tree.patch" => patch_tree(key, payload, cx),
        "stream.data" => data(key, payload, cx),
        "stream.end" => end(key, payload, cx),
        "stream.cancel" => cancelled_by_worker(key, payload, cx),
        _ => {}
    }
}

fn stream_id(payload: &Value) -> Option<String> {
    payload
        .get("stream")
        .or_else(|| payload.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

fn patch_table(key: &str, payload: &Value, cx: &mut App) {
    let Some(source) = payload["source"].as_str().map(str::to_owned) else {
        note(key, "socode: table.patch without a \"source\" dropped", cx);
        return;
    };
    let result = {
        let plugin = cx
            .default_global::<Streams>()
            .plugins
            .entry(key.to_owned())
            .or_default();
        if !plugin.tables.contains_key(&source) && plugin.tables.len() >= MAX_SOURCES {
            Err(format!("a plugin may feed at most {MAX_SOURCES} tables"))
        } else {
            let table = plugin
                .tables
                .entry(source.clone())
                .or_insert_with(|| Sourced {
                    source: TableSource::default(),
                    generation: 0,
                });
            table.generation += 1;
            table.source.apply(&payload["ops"])
        }
    };
    if let Err(error) = result {
        note(
            key,
            &format!("socode: table.patch on \"{source}\": {error}"),
            cx,
        );
    }
    notify_views(key, &source, cx);
}

fn patch_tree(key: &str, payload: &Value, cx: &mut App) {
    let Some(source) = payload["source"].as_str().map(str::to_owned) else {
        note(key, "socode: tree.patch without a \"source\" dropped", cx);
        return;
    };
    let result = {
        let plugin = cx
            .default_global::<Streams>()
            .plugins
            .entry(key.to_owned())
            .or_default();
        if !plugin.trees.contains_key(&source) && plugin.trees.len() >= MAX_SOURCES {
            Err(format!("a plugin may feed at most {MAX_SOURCES} trees"))
        } else {
            let tree = plugin
                .trees
                .entry(source.clone())
                .or_insert_with(|| Sourced {
                    source: TreeSource::default(),
                    generation: 0,
                });
            tree.generation += 1;
            tree.source.apply(&payload["ops"])
        }
    };
    if let Err(error) = result {
        note(
            key,
            &format!("socode: tree.patch on \"{source}\": {error}"),
            cx,
        );
    }
    notify_views(key, &source, cx);
}

/// What applying one `stream.data` led to.
enum Applied {
    /// Unknown or already ended stream: nothing to do.
    Ignored,
    Ok {
        credit: Option<usize>,
    },
    /// The stream ended with an error; the worker is told to stop.
    Failed(String),
}

fn data(key: &str, payload: &Value, cx: &mut App) {
    let Some(id) = stream_id(payload) else {
        return;
    };
    let applied = {
        let stream = cx
            .default_global::<Streams>()
            .plugins
            .get_mut(key)
            .and_then(|p| p.streams.get_mut(&id));
        match stream {
            None => Applied::Ignored,
            Some(stream) if stream.ended.is_some() => Applied::Ignored,
            Some(stream) => apply(stream, payload),
        }
    };
    match applied {
        Applied::Ignored => return,
        Applied::Ok { credit } => {
            if let Some(bytes) = credit {
                notify_worker(
                    key,
                    "stream.credit",
                    json!({ "stream": id, "bytes": bytes }),
                    cx,
                );
            }
        }
        Applied::Failed(message) => {
            note(key, &format!("socode: stream {id} closed: {message}"), cx);
            notify_worker(key, "stream.cancel", json!({ "stream": id }), cx);
        }
    }
    let shown = notify_views(key, &id, cx);
    if !shown {
        cancel_if_unwatched(key, &id, cx);
    }
}

fn apply(stream: &mut Stream, payload: &Value) -> Applied {
    let expected = stream.seq + 1;
    let seq = payload.get("seq").and_then(Value::as_u64);
    stream.generation += 1;
    if seq != Some(expected) {
        let message = match seq {
            Some(seq) => format!("The stream lost data (expected part {expected}, got {seq})."),
            None => "The stream sent data without a sequence number.".to_owned(),
        };
        stream.ended = Some(Ended::Error(message.clone()));
        return Applied::Failed(message);
    }
    stream.seq = expected;
    let result = match &mut stream.data {
        StreamData::Log(ring) => ring.push(&payload["lines"]),
        StreamData::Table(table) => table.apply(&payload["ops"]),
        StreamData::Bytes(bytes) => decode(payload).map(|chunk| bytes.push(&chunk)),
    };
    if let Err(error) = result {
        let message = format!("The plugin sent data SOCode refused: {error}");
        stream.ended = Some(Ended::Error(message.clone()));
        return Applied::Failed(message);
    }
    stream.used += approx_size(payload);
    let credit = (stream.used >= RETURN_CREDIT_AT).then(|| std::mem::take(&mut stream.used));
    Applied::Ok { credit }
}

/// A `bytes` stream's chunk: `data` (base64) or `text`.
fn decode(payload: &Value) -> Result<Vec<u8>, String> {
    if let Some(data) = payload.get("data").and_then(Value::as_str) {
        return base64::engine::general_purpose::STANDARD
            .decode(data.trim())
            .map_err(|e| format!("\"data\" is not base64: {e}"));
    }
    if let Some(text) = payload.get("text").and_then(Value::as_str) {
        return Ok(text.as_bytes().to_vec());
    }
    Err("a bytes stream's data needs \"data\" (base64) or \"text\"".to_owned())
}

/// About the size of a JSON value as sent, without serializing it.
fn approx_size(value: &Value) -> usize {
    match value {
        Value::Null | Value::Bool(_) => 5,
        Value::Number(_) => 8,
        Value::String(s) => s.len() + 2,
        Value::Array(items) => 2 + items.iter().map(|v| approx_size(v) + 1).sum::<usize>(),
        Value::Object(map) => {
            2 + map
                .iter()
                .map(|(k, v)| k.len() + 4 + approx_size(v))
                .sum::<usize>()
        }
    }
}

fn end(key: &str, payload: &Value, cx: &mut App) {
    let Some(id) = stream_id(payload) else {
        return;
    };
    {
        let Some(stream) = cx
            .default_global::<Streams>()
            .plugins
            .get_mut(key)
            .and_then(|p| p.streams.get_mut(&id))
        else {
            return;
        };
        if stream.ended.is_some() {
            return;
        }
        stream.ended = Some(match payload["reason"].as_str() {
            Some("error") => Ended::Error(
                payload["message"]
                    .as_str()
                    .map(|m| cut(m, 1024))
                    .unwrap_or_else(|| "The stream failed.".to_owned()),
            ),
            _ => Ended::Done,
        });
        stream.generation += 1;
    }
    notify_views(key, &id, cx);
}

/// The worker discards a stream: its data goes, views show it as ended.
fn cancelled_by_worker(key: &str, payload: &Value, cx: &mut App) {
    let Some(id) = stream_id(payload) else {
        return;
    };
    {
        let Some(stream) = cx
            .default_global::<Streams>()
            .plugins
            .get_mut(key)
            .and_then(|p| p.streams.get_mut(&id))
        else {
            return;
        };
        stream.data = match stream.kind {
            StreamKind::Log => StreamData::Log(LogRing::new(1)),
            StreamKind::Table => StreamData::Table(TableSource::default()),
            StreamKind::Bytes => StreamData::Bytes(Bytes::new()),
        };
        stream.ended = Some(Ended::Cancelled);
        stream.generation += 1;
    }
    notify_views(key, &id, cx);
}

/// `key`'s worker stopped: its streams end (their data stays on screen).
/// A plugin with no open view keeps nothing but its stream numbering.
pub(crate) fn worker_stopped(key: &str, cx: &mut App) {
    let ids: Vec<String> = {
        let Some(plugin) = cx.try_global::<Streams>().and_then(|s| s.plugins.get(key)) else {
            return;
        };
        plugin
            .streams
            .iter()
            .filter(|(_, s)| s.ended.is_none())
            .map(|(id, _)| id.clone())
            .collect()
    };
    let views = views_of(key, cx);
    if let Some(plugin) = cx.default_global::<Streams>().plugins.get_mut(key) {
        for id in &ids {
            if let Some(stream) = plugin.streams.get_mut(id) {
                stream.ended = Some(Ended::Error("The plugin stopped.".to_owned()));
                stream.generation += 1;
            }
        }
        if views.is_empty() {
            plugin.tables.clear();
            plugin.trees.clear();
            plugin.streams.clear();
        }
    }
    for view in views {
        cx.notify(view.entity_id());
    }
}

// ---------------------------------------------------------------------------
// Views and streams

/// The ids `view`'s tree names, read again only when its tree changed.
fn bound_ids(view: &Entity<PluginView>, cx: &mut App) -> Rc<HashSet<String>> {
    let (id, rev, root) = {
        let v = view.read(cx);
        (v.id.clone(), v.model.rev, v.root.clone())
    };
    let Some(root) = root else {
        return Rc::default();
    };
    let pointer = Rc::as_ptr(&root) as usize;
    let streams = cx.default_global::<Streams>();
    if let Some(binding) = streams.bindings.get(&id)
        && binding.rev == rev
        && binding.root == pointer
    {
        return binding.ids.clone();
    }
    let ids = Rc::new(scan(&root));
    streams.bindings.insert(
        id,
        Binding {
            rev,
            root: pointer,
            ids: ids.clone(),
        },
    );
    ids
}

/// Every `source` and `stream` prop in a tree.
fn scan(root: &Node) -> HashSet<String> {
    let mut ids = HashSet::new();
    let mut stack: Vec<&Node> = vec![root];
    while let Some(node) = stack.pop() {
        for prop in ["source", "stream"] {
            if let Some(id) = node.str(prop) {
                ids.insert(id.to_owned());
            }
        }
        for child in &node.children {
            if let Child::Node(child) = child {
                stack.push(child);
            }
        }
    }
    ids
}

/// `key`'s open views that show `id`.
pub(crate) fn views_showing(key: &str, id: &str, cx: &mut App) -> Vec<Entity<PluginView>> {
    let views = views_of(key, cx);
    // Forget the bindings of views that closed.
    let crowded = cx
        .try_global::<Streams>()
        .is_some_and(|s| s.bindings.len() > 64);
    if crowded {
        let open: HashSet<String> = cx
            .try_global::<super::Views>()
            .map(|v| v.open.keys().cloned().collect())
            .unwrap_or_default();
        cx.default_global::<Streams>()
            .bindings
            .retain(|view, _| open.contains(view));
    }
    views
        .into_iter()
        .filter(|view| bound_ids(view, cx).contains(id))
        .collect()
}

/// Notifies the views that show `id`, once each. Returns whether any does;
/// a stream shown now counts as watched from here on.
fn notify_views(key: &str, id: &str, cx: &mut App) -> bool {
    let views = views_showing(key, id, cx);
    if views.is_empty() {
        return false;
    }
    if let Some(stream) = cx
        .default_global::<Streams>()
        .plugins
        .get_mut(key)
        .and_then(|p| p.streams.get_mut(id))
    {
        stream.watched = true;
    }
    for view in views {
        cx.notify(view.entity_id());
    }
    true
}

/// Cancels an open stream nobody views: one a view showed before, or one
/// no view took up in time.
fn cancel_if_unwatched(key: &str, id: &str, cx: &mut App) {
    let cancel = {
        let Some(stream) = cx
            .default_global::<Streams>()
            .plugins
            .get_mut(key)
            .and_then(|p| p.streams.get_mut(id))
        else {
            return;
        };
        let due = stream.watched || stream.opened.elapsed() >= UNWATCHED_GRACE;
        if stream.ended.is_none() && due {
            stream.ended = Some(Ended::Cancelled);
            stream.generation += 1;
            true
        } else {
            false
        }
    };
    if cancel {
        notify_worker(key, "stream.cancel", json!({ "stream": id }), cx);
    }
}

fn start_sweep(cx: &mut App) {
    let streams = cx.default_global::<Streams>();
    if streams.sweeping {
        return;
    }
    streams.sweeping = true;
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(SWEEP_EVERY).await;
            if !cx.update(sweep) {
                break;
            }
        }
    })
    .detach();
}

/// Cancels open streams no view shows, and forgets ended ones no view
/// shows. Returns whether the sweep should go on (some stream is open).
fn sweep(cx: &mut App) -> bool {
    let ids: Vec<(String, String)> = cx
        .try_global::<Streams>()
        .map(|s| {
            s.plugins
                .iter()
                .flat_map(|(key, p)| p.streams.keys().map(move |id| (key.clone(), id.clone())))
                .collect()
        })
        .unwrap_or_default();
    for (key, id) in ids {
        if !views_showing(&key, &id, cx).is_empty() {
            if let Some(stream) = cx
                .default_global::<Streams>()
                .plugins
                .get_mut(&key)
                .and_then(|p| p.streams.get_mut(&id))
            {
                stream.watched = true;
            }
            continue;
        }
        let forget = cx
            .try_global::<Streams>()
            .and_then(|s| s.plugins.get(&key))
            .and_then(|p| p.streams.get(&id))
            .is_some_and(|s| {
                s.ended.is_some() && (s.watched || s.opened.elapsed() >= UNWATCHED_GRACE)
            });
        if forget {
            if let Some(plugin) = cx.default_global::<Streams>().plugins.get_mut(&key) {
                plugin.streams.remove(&id);
            }
        } else {
            cancel_if_unwatched(&key, &id, cx);
        }
    }
    let streams = cx.default_global::<Streams>();
    let more = streams
        .plugins
        .values()
        .any(|p| p.streams.values().any(|s| s.ended.is_none()));
    if !more {
        streams.sweeping = false;
    }
    more
}

// ---------------------------------------------------------------------------
// Accessors for render code

/// The table `id` names: a `table.patch` source, else a `table` stream.
pub(crate) fn with_table<R>(
    key: &str,
    id: &str,
    cx: &App,
    f: impl FnOnce(&TableSource) -> R,
) -> Option<R> {
    let plugin = cx.try_global::<Streams>()?.plugins.get(key)?;
    if let Some(table) = plugin.tables.get(id) {
        return Some(f(&table.source));
    }
    match &plugin.streams.get(id)?.data {
        StreamData::Table(table) => Some(f(table)),
        _ => None,
    }
}

/// The generation of the table `id` names (changes with every patch).
pub(crate) fn table_generation(key: &str, id: &str, cx: &App) -> Option<u64> {
    let plugin = cx.try_global::<Streams>()?.plugins.get(key)?;
    if let Some(table) = plugin.tables.get(id) {
        return Some(table.generation);
    }
    let stream = plugin.streams.get(id)?;
    (stream.kind == StreamKind::Table).then_some(stream.generation)
}

/// The tree source `id`.
pub(crate) fn with_tree<R>(
    key: &str,
    id: &str,
    cx: &App,
    f: impl FnOnce(&TreeSource) -> R,
) -> Option<R> {
    let tree = cx
        .try_global::<Streams>()?
        .plugins
        .get(key)?
        .trees
        .get(id)?;
    Some(f(&tree.source))
}

/// The generation of the tree source `id`.
pub(crate) fn tree_generation(key: &str, id: &str, cx: &App) -> Option<u64> {
    let tree = cx
        .try_global::<Streams>()?
        .plugins
        .get(key)?
        .trees
        .get(id)?;
    Some(tree.generation)
}

/// The ring of the log stream `id`.
pub(crate) fn with_log<R>(
    key: &str,
    id: &str,
    cx: &App,
    f: impl FnOnce(&LogRing) -> R,
) -> Option<R> {
    match &cx
        .try_global::<Streams>()?
        .plugins
        .get(key)?
        .streams
        .get(id)?
        .data
    {
        StreamData::Log(ring) => Some(f(ring)),
        _ => None,
    }
}

/// The data of the bytes stream `id`.
pub(crate) fn with_bytes<R>(
    key: &str,
    id: &str,
    cx: &App,
    f: impl FnOnce(&Bytes) -> R,
) -> Option<R> {
    match &cx
        .try_global::<Streams>()?
        .plugins
        .get(key)?
        .streams
        .get(id)?
        .data
    {
        StreamData::Bytes(bytes) => Some(f(bytes)),
        _ => None,
    }
}

/// A copy of the bytes the bytes stream `id` keeps (the newest 4 MiB).
#[allow(dead_code)]
pub(crate) fn bytes(key: &str, id: &str, cx: &App) -> Option<Vec<u8>> {
    with_bytes(key, id, cx, Bytes::raw)
}

/// The kind, title, generation and end of stream `id`.
pub(crate) fn status(key: &str, id: &str, cx: &App) -> Option<Status> {
    let stream = cx
        .try_global::<Streams>()?
        .plugins
        .get(key)?
        .streams
        .get(id)?;
    Some(Status {
        kind: stream.kind,
        title: stream.title.clone(),
        generation: stream.generation,
        ended: stream.ended.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &TermText) -> Vec<&str> {
        (0..t.len()).filter_map(|i| t.get(i)).collect()
    }

    #[test]
    fn term_text_splits_lines_and_rewrites_on_carriage_return() {
        let mut t = TermText::new(100);
        t.feed(b"one\ntwo\r\nprogress 10%\rprogress 90%\nend");
        assert_eq!(text(&t), ["one", "two", "progress 90%", "end"]);
    }

    #[test]
    fn term_text_keeps_colours_and_drops_other_sequences() {
        let mut t = TermText::new(100);
        t.feed(b"\x1b[31mred\x1b[0m \x1b[2Cx\x1b]0;title\x07!");
        assert_eq!(text(&t), ["\x1b[31mred\x1b[0m x!"]);
    }

    #[test]
    fn term_text_joins_split_utf8_and_escapes() {
        let mut t = TermText::new(100);
        let bytes = "a\u{15f}b".as_bytes();
        t.feed(&bytes[..2]);
        t.feed(&bytes[2..]);
        t.feed(b"\x1b[3");
        t.feed(b"2mg");
        assert_eq!(text(&t), ["a\u{15f}b\x1b[32mg"]);
    }

    #[test]
    fn term_text_drops_the_oldest_lines() {
        let mut t = TermText::new(2);
        t.feed(b"1\n2\n3");
        assert_eq!(text(&t), ["2", "3"]);
        assert_eq!(t.pushed(), 3);
    }

    #[test]
    fn bytes_keep_the_newest() {
        let mut b = Bytes::new();
        b.push(&vec![b'a'; MAX_STREAM_BYTES]);
        b.push(b"xyz");
        assert_eq!(b.len(), MAX_STREAM_BYTES);
        assert_eq!(b.total(), MAX_STREAM_BYTES as u64 + 3);
        assert!(b.raw().ends_with(b"aaxyz"));
    }

    #[test]
    fn sizes_are_estimated() {
        assert_eq!(approx_size(&json!("abc")), 5);
        assert!(approx_size(&json!({ "lines": vec!["x"; 10] })) > 30);
    }
}
