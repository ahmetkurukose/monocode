//! `code.*` host methods (docs/native/plugins/host-api.md §3): what the
//! language servers say, through the same `lsp::Manager` the editor and the
//! agents' `monocode_code` tools use. Like those tools these never start a
//! language server (its program comes out of the project's own folders):
//! they join the servers that already run for the file, the editor's or
//! ones an agent started, and fail with `unavailable` when there are none.
//! A question about a file an editor has open is asked about the editor's
//! text, unsaved changes included.
//!
//! Positions follow the code bridge and the editor's status bar: `line`
//! counts from 1, and `column` (in a question) or `character` (in a range)
//! counts Unicode characters from 1 within the line. A range is
//! `{ start: { line, character }, end: { line, character } }`, its end
//! exclusive.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::App;
use monocode_core::code::lsp::{
    self, CancelToken, DocumentSymbol, Language, LineIndex, LspError, Point, Span,
};
use monocode_core::code::services::services;
use monocode_core::plugins::socode_plugins::protocol::{ErrorCode, WireError};
use serde_json::{Value, json};

use super::Request;
use super::workspace::{count_param, project_path};
use crate::code_editor::{self, Severity};

/// How long `code.diagnostics` waits for the servers to report on a file.
const SETTLE: Duration = Duration::from_secs(10);
const MAX_LOCATIONS: usize = 500;
const MAX_SYMBOLS: usize = 2_000;
const MAX_HOVER_BYTES: usize = 64 * 1024;
/// Decorations a plugin sets on files are its own, not diagnostics.
pub(super) const PLUGIN_SOURCE: &str = "plugin:";

pub(super) fn call(request: Request, cx: &mut App) {
    match request.method.as_str() {
        "code.diagnostics" => diagnostics(request, cx),
        "code.symbols" => symbols(request, cx),
        "code.definition" | "code.references" | "code.hover" => positional(request, cx),
        _ => request.unknown(),
    }
}

// Positions.

/// The 1-based character column of `point` (a byte column) in `text`.
fn character_of(text: &str, index: &LineIndex, point: Point) -> u32 {
    let start = index.offset_of(
        text,
        Point {
            line: point.line,
            column: 0,
        },
    );
    let at = index.offset_of(text, point).max(start);
    let count = text[start..at].chars().count();
    u32::try_from(count).unwrap_or(u32::MAX).saturating_add(1)
}

fn point_json(text: &str, index: &LineIndex, point: Point) -> Value {
    json!({
        "line": point.line.saturating_add(1),
        "character": character_of(text, index, point),
    })
}

/// A range of the language server core's (lines and byte columns).
pub(super) fn span_json(text: &str, index: &LineIndex, span: Span) -> Value {
    json!({
        "start": point_json(text, index, span.start),
        "end": point_json(text, index, span.end),
    })
}

/// A range of bytes of `text`.
pub(super) fn bytes_json(text: &str, index: &LineIndex, range: std::ops::Range<usize>) -> Value {
    json!({
        "start": point_json(text, index, index.point_at(text, range.start)),
        "end": point_json(text, index, index.point_at(text, range.end)),
    })
}

/// The byte offset of a 1-based line and character in `text`. A character
/// past the end of its line is the line's end.
pub(super) fn offset_at(
    text: &str,
    index: &LineIndex,
    line: u64,
    character: u64,
) -> Result<usize, WireError> {
    if line == 0 || character == 0 {
        return Err(WireError::new(
            ErrorCode::InvalidParams,
            "lines and characters count from 1",
        ));
    }
    let lines = index.line_count();
    let row = usize::try_from(line - 1).unwrap_or(usize::MAX);
    if row >= lines {
        return Err(WireError::new(
            ErrorCode::InvalidParams,
            format!("the text has {lines} lines; there is no line {line}"),
        ));
    }
    let row = u32::try_from(row).unwrap_or(u32::MAX);
    let start = index.offset_of(
        text,
        Point {
            line: row,
            column: 0,
        },
    );
    let end = index
        .offset_of(
            text,
            Point {
                line: row,
                column: u32::MAX,
            },
        )
        .max(start);
    let content = &text[start..end];
    let skip = usize::try_from(character - 1).unwrap_or(usize::MAX);
    Ok(start
        + content
            .char_indices()
            .nth(skip)
            .map_or(content.len(), |(at, _)| at))
}

/// `{ line, character }` (or `column`) of a param, both from 1.
pub(super) fn position_param(value: &Value, what: &str) -> Result<(u64, u64), WireError> {
    let line = value.get("line").and_then(Value::as_u64);
    let character = value
        .get("character")
        .or_else(|| value.get("column"))
        .and_then(Value::as_u64);
    match (line, character) {
        (Some(line), Some(character)) if line >= 1 && character >= 1 => Ok((line, character)),
        _ => Err(WireError::new(
            ErrorCode::InvalidParams,
            format!("\"{what}\" must be {{ line, character }}, both counting from 1"),
        )),
    }
}

/// A `{ start, end }` range param as bytes of `text`.
pub(super) fn range_param(
    value: Option<&Value>,
    text: &str,
    index: &LineIndex,
) -> Result<std::ops::Range<usize>, WireError> {
    let invalid = || WireError::new(ErrorCode::InvalidParams, "a range must be { start, end }");
    let value = value.ok_or_else(invalid)?;
    let (start, end) = (
        value.get("start").ok_or_else(invalid)?,
        value.get("end").ok_or_else(invalid)?,
    );
    let (line, character) = position_param(start, "range.start")?;
    let start = offset_at(text, index, line, character)?;
    let (line, character) = position_param(end, "range.end")?;
    let end = offset_at(text, index, line, character)?;
    if end < start {
        return Err(WireError::new(
            ErrorCode::InvalidParams,
            "a range must not end before it starts",
        ));
    }
    Ok(start..end)
}

// Language servers.

fn lsp_error(path: &Path, error: LspError) -> WireError {
    let shown = path.display();
    match error {
        LspError::NoServer => WireError::new(
            ErrorCode::Unavailable,
            format!(
                "No language server is running for {shown}; open it in the editor (or have \
                 an agent start its servers) and ask again"
            ),
        ),
        LspError::NotOpen => WireError::new(
            ErrorCode::Unavailable,
            format!("{shown} is not open in a language server"),
        ),
        LspError::Unsupported => WireError::new(
            ErrorCode::Unavailable,
            format!("The language server for {shown} does not support this"),
        ),
        LspError::Timeout => WireError::new(ErrorCode::Timeout, error.to_string()),
        LspError::Cancelled => WireError::new(ErrorCode::Cancelled, error.to_string()),
        error => WireError::new(ErrorCode::ActionFailed, error.to_string()),
    }
}

fn no_language(path: &Path) -> WireError {
    WireError::new(
        ErrorCode::Unavailable,
        format!(
            "No language server is known for {}: code insight covers Python, TypeScript and \
             JavaScript, Go and Rust files",
            path.display()
        ),
    )
}

/// Runs `work` on a thread of its own (it waits on language servers) and
/// answers with what it returns. If the thread cannot start, the request
/// is dropped unanswered, which answers `unavailable`.
fn off_thread(
    request: Request,
    work: impl FnOnce(&Request) -> Result<Value, WireError> + Send + 'static,
) {
    let _ = std::thread::Builder::new()
        .name("plugin-code".into())
        .spawn(move || {
            let result = work(&request);
            request.answer(result);
        });
}

/// Opens `path` with the servers that already run for it (joining the
/// editor's copy), and runs `ask` with the manager and the text it holds.
/// Blocks.
fn with_file(
    key: &str,
    path: &Path,
    ask: impl FnOnce(&lsp::Manager, &str) -> Result<Value, WireError>,
) -> Result<Value, WireError> {
    if Language::of(path).is_none() {
        return Err(no_language(path));
    }
    let services = services();
    let context = services.context(path).document();
    let owner = format!("plugin:{key}");
    services
        .lsp()
        .with_running_file(path, &context, &owner, |manager| {
            let text = manager
                .document_text(path)
                .ok_or_else(|| lsp_error(path, LspError::NotOpen))?;
            ask(manager, &text[..])
        })
        .map_err(|error| lsp_error(path, error))?
}

/// The texts of the files results point into, read once each.
struct Texts<'a> {
    manager: &'a lsp::Manager,
    texts: HashMap<PathBuf, Option<(Arc<str>, LineIndex)>>,
}
impl<'a> Texts<'a> {
    fn new(manager: &'a lsp::Manager) -> Self {
        Self {
            manager,
            texts: HashMap::new(),
        }
    }
    fn range(&mut self, path: &Path, span: Span) -> Value {
        let manager = self.manager;
        let entry = self.texts.entry(path.to_path_buf()).or_insert_with(|| {
            let text = manager
                .document_text(path)
                .or_else(|| std::fs::read_to_string(path).ok().map(Arc::<str>::from))?;
            let index = LineIndex::new(&text);
            Some((text, index))
        });
        match entry.as_ref() {
            Some((text, index)) => span_json(&text[..], index, span),
            // A file that cannot be read: its byte columns stand in.
            None => json!({
                "start": { "line": span.start.line + 1, "character": span.start.column + 1 },
                "end": { "line": span.end.line + 1, "character": span.end.column + 1 },
            }),
        }
    }
}

fn locations_json(manager: &lsp::Manager, found: Vec<lsp::Location>) -> Value {
    let mut texts = Texts::new(manager);
    let locations: Vec<Value> = found
        .into_iter()
        .take(MAX_LOCATIONS)
        .map(|location| {
            let range = texts.range(&location.path, location.range);
            json!({ "path": location.path, "range": range })
        })
        .collect();
    json!({ "locations": locations })
}

fn severity_name(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Info => "info",
        Severity::Hint => "hint",
    }
}

fn lsp_severity_name(severity: lsp::Severity) -> &'static str {
    match severity {
        lsp::Severity::Error => "error",
        lsp::Severity::Warning => "warning",
        lsp::Severity::Information => "info",
        lsp::Severity::Hint => "hint",
    }
}

/// What the editors show for an open file, from the hub: every source's
/// diagnostics but the plugins' own decorations. `None` for a file no
/// editor has open.
fn open_diagnostics(path: &Path, cx: &mut App) -> Option<Vec<Value>> {
    let hub = code_editor::hub(cx);
    let hub = hub.read(cx);
    let open = hub.document(path)?;
    let text: &str = &open.text;
    let index = LineIndex::new(text);
    let items = hub
        .diagnostic_sources(path)
        .into_iter()
        .filter(|source| !source.starts_with(PLUGIN_SOURCE))
        .flat_map(|source| hub.diagnostics(path, Some(&*source)))
        .map(|item| {
            json!({
                "path": path,
                "range": bytes_json(text, &index, item.range.clone()),
                "severity": severity_name(item.severity),
                "message": item.message.to_string(),
                "source": item.source.to_string(),
            })
        })
        .collect();
    Some(items)
}

/// `code.diagnostics { path? }`: one file's problems, or those of every
/// file an editor has open (inside the user's projects) without `path`.
/// An open file answers from what its editors show; another is opened with
/// the running servers and waited on until they have reported (10 s at most).
fn diagnostics(request: Request, cx: &mut App) {
    let raw = match request.params.get("path") {
        None | Some(Value::Null) => None,
        Some(_) => match request.str_param("path") {
            Ok(raw) => Some(raw),
            Err(error) => return request.answer(Err(error)),
        },
    };
    let Some(raw) = raw else {
        let hub = code_editor::hub(cx);
        let open: Vec<PathBuf> = (hub.read(cx).open_documents())
            .map(|open| open.doc.path.clone())
            .collect();
        let mut items = Vec::new();
        for path in open {
            let Some(path_text) = path.to_str() else {
                continue;
            };
            if project_path(path_text, cx).is_err() {
                continue;
            }
            items.extend(open_diagnostics(&path, cx).unwrap_or_default());
        }
        return request.ok(json!({ "items": items }));
    };
    let path = match project_path(&raw, cx) {
        Ok((path, _)) => path,
        Err(error) => return request.answer(Err(error)),
    };
    if let Some(items) = open_diagnostics(&path, cx) {
        return request.ok(json!({ "items": items }));
    }
    if Language::of(&path).is_none() {
        return request.ok(json!({ "items": [] }));
    }
    off_thread(request, move |request| {
        with_file(&request.key, &path, |manager, text| {
            let found = manager
                .diagnostics_settled(&path, SETTLE)
                .map_err(|error| lsp_error(&path, error))?;
            let index = LineIndex::new(text);
            let items: Vec<Value> = found
                .iter()
                .map(|item| {
                    let message = match item.code.as_deref() {
                        Some(code) if !code.is_empty() => format!("{} ({code})", item.message),
                        _ => item.message.clone(),
                    };
                    json!({
                        "path": path,
                        "range": span_json(text, &index, item.range),
                        "severity": lsp_severity_name(item.severity),
                        "message": message,
                        "source": item.server,
                    })
                })
                .collect();
            Ok(json!({ "items": items }))
        })
    });
}

fn symbol_json(
    symbol: &DocumentSymbol,
    text: &str,
    index: &LineIndex,
    budget: &mut usize,
) -> Option<Value> {
    if *budget == 0 {
        return None;
    }
    *budget -= 1;
    let children: Vec<Value> = (symbol.children.iter())
        .map_while(|child| symbol_json(child, text, index, budget))
        .collect();
    Some(json!({
        "name": symbol.name,
        "detail": symbol.detail,
        "kind": format!("{:?}", symbol.kind).to_lowercase(),
        "range": span_json(text, index, symbol.range),
        "selectionRange": span_json(text, index, symbol.selection_range),
        "children": children,
    }))
}

/// `code.symbols { path }` → `{ symbols: [{ name, detail, kind, range,
/// selectionRange, children }] }`, the file's outline (2 000 symbols at most).
fn symbols(request: Request, cx: &mut App) {
    let path = match request
        .str_param("path")
        .and_then(|raw| project_path(&raw, cx))
    {
        Ok((path, _)) => path,
        Err(error) => return request.answer(Err(error)),
    };
    off_thread(request, move |request| {
        with_file(&request.key, &path, |manager, text| {
            let found = manager
                .document_symbols(&path, &CancelToken::new())
                .map_err(|error| lsp_error(&path, error))?;
            let index = LineIndex::new(text);
            let mut budget = MAX_SYMBOLS;
            let symbols: Vec<Value> = found
                .iter()
                .map_while(|symbol| symbol_json(symbol, text, &index, &mut budget))
                .collect();
            Ok(json!({ "symbols": symbols }))
        })
    });
}

/// `code.definition`, `code.references` (`includeDeclaration`, default
/// true) and `code.hover`, each `{ path, line, column }`: `{ locations:
/// [{ path, range }] }` (500 at most), or `{ markdown? }`.
fn positional(request: Request, cx: &mut App) {
    let parsed = (|| {
        let raw = request.str_param("path")?;
        let (path, _) = project_path(&raw, cx)?;
        let line = count_param(&request, "line")?;
        let column = count_param(&request, "column")?;
        let (Some(line), Some(column)) = (line, column) else {
            return Err(WireError::new(
                ErrorCode::InvalidParams,
                "\"line\" and \"column\" are required, both counting from 1",
            ));
        };
        let declaration = match request.params.get("includeDeclaration") {
            None | Some(Value::Null) => true,
            Some(value) => value.as_bool().ok_or_else(|| {
                WireError::new(
                    ErrorCode::InvalidParams,
                    "\"includeDeclaration\" must be true or false",
                )
            })?,
        };
        Ok((path, line, column, declaration))
    })();
    let (path, line, column, declaration) = match parsed {
        Ok(parsed) => parsed,
        Err(error) => return request.answer(Err(error)),
    };
    off_thread(request, move |request| {
        let method = request.method.clone();
        with_file(&request.key, &path, |manager, text| {
            let index = LineIndex::new(text);
            let offset = offset_at(text, &index, line, column)?;
            let cancel = CancelToken::new();
            let failed = |error| lsp_error(&path, error);
            match method.as_str() {
                "code.definition" => {
                    let found = manager.definition(&path, offset, &cancel).map_err(failed)?;
                    Ok(locations_json(manager, found))
                }
                "code.references" => {
                    let found = manager
                        .references(&path, offset, declaration, &cancel)
                        .map_err(failed)?;
                    Ok(locations_json(manager, found))
                }
                _ => {
                    let found = manager.hover(&path, offset, &cancel).map_err(failed)?;
                    let markdown = found
                        .map(|hover| hover.contents.trim().to_owned())
                        .filter(|contents| !contents.is_empty())
                        .map(|mut contents| {
                            if contents.len() > MAX_HOVER_BYTES {
                                let mut cut = MAX_HOVER_BYTES;
                                while !contents.is_char_boundary(cut) {
                                    cut -= 1;
                                }
                                contents.truncate(cut);
                            }
                            contents
                        });
                    Ok(json!({ "markdown": markdown }))
                }
            }
        })
    });
}
