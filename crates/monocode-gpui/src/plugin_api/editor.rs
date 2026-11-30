//! `editor.*` host methods (docs/native/plugins/host-api.md §3), served
//! from `code_editor::Hub`: the documents file editors have open, their
//! text as the editors last reported it (a moment after typing pauses) and
//! that text's version, which moves by one per reported change.
//!
//! Positions are those of `code.*` (see `plugin_api::code`): `line` and
//! `character` count from 1, the character in Unicode characters.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{App, SharedString};
use monocode_core::code::lsp::LineIndex;
use monocode_core::plugins::socode_plugins::protocol::{ErrorCode, WireError};
use serde_json::{Value, json};

use super::Request;
use super::code::{PLUGIN_SOURCE, bytes_json, range_param};
use super::workspace::project_path;
use crate::code_editor::{
    self, ExternalDiagnostic, HubEvent, InlineNote, NoteTone, Severity, TextEdit,
};
use crate::code_shell::context;

/// How long `editor.edit` waits for the editor to report the edited text.
const APPLY_WAIT: Duration = Duration::from_secs(3);
const APPLY_POLL: Duration = Duration::from_millis(50);
const MAX_EDITS: usize = 10_000;
const MAX_DECORATIONS: usize = 5_000;
/// The largest file on disk a decoration's ranges are placed on.
const MAX_DECORATED_BYTES: u64 = 8 * 1024 * 1024;

pub(super) fn call(request: Request, cx: &mut App) {
    match request.method.as_str() {
        "editor.documents" => documents(request, cx),
        "editor.read" => read(request, cx),
        "editor.edit" => edit(request, cx),
        "editor.decorate" => decorate(request, cx),
        _ => request.unknown(),
    }
}

fn not_open(raw: &str) -> WireError {
    WireError::new(
        ErrorCode::NotFound,
        format!("{raw} is not open in an editor"),
    )
}

/// The `path` param: inside the user's projects.
fn path_param(request: &Request, cx: &App) -> Result<(String, PathBuf), WireError> {
    let raw = request.str_param("path")?;
    let (path, _) = project_path(&raw, cx)?;
    Ok((raw, path))
}

/// The focused file editor's unsaved state and selection, when it shows `path`.
struct Focused {
    dirty: bool,
    /// Bytes of `content`.
    selection: std::ops::Range<usize>,
    content: SharedString,
}

fn focused(path: &Path, cx: &App) -> Option<Focused> {
    let focused = context::focused_file(cx)?;
    if Path::new(&focused.path) != path {
        return None;
    }
    let editor = focused.editor.upgrade()?;
    let editor = editor.read(cx);
    let input = editor.input.read(cx);
    Some(Focused {
        dirty: editor.dirty,
        selection: input.selection_range(),
        content: input.content.clone(),
    })
}

/// `editor.documents` → `{ documents: [{ path, version, dirty, language }] }`
/// for the open documents inside the user's projects. `dirty` is the
/// focused editor's own flag for its file; for the others it compares the
/// reported text with the file on disk.
fn documents(request: Request, cx: &mut App) {
    let hub = code_editor::hub(cx);
    let open: Vec<(PathBuf, u64, Option<&'static str>, SharedString)> =
        (hub.read(cx).open_documents())
            .map(|open| {
                (
                    open.doc.path.clone(),
                    open.version,
                    open.doc.language,
                    open.text.clone(),
                )
            })
            .collect();
    let open: Vec<_> = open
        .into_iter()
        .filter(|(path, ..)| {
            path.to_str()
                .is_some_and(|raw| project_path(raw, cx).is_ok())
        })
        .map(|(path, version, language, text)| {
            let dirty = focused(&path, cx).map(|focused| focused.dirty);
            (path, version, language, text, dirty)
        })
        .collect();
    // Reading the files to compare: off the main thread.
    let spawned = std::thread::Builder::new()
        .name("plugin-documents".into())
        .spawn(move || {
            let mut documents: Vec<Value> = open
                .into_iter()
                .map(|(path, version, language, text, dirty)| {
                    let dirty = dirty.unwrap_or_else(|| {
                        std::fs::read_to_string(&path).map_or(true, |disk| disk != *text)
                    });
                    json!({
                        "path": path,
                        "version": version,
                        "dirty": dirty,
                        "language": language,
                    })
                })
                .collect();
            documents.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
            request.ok(json!({ "documents": documents }));
        });
    // On failure the request was dropped with the closure: `unavailable`.
    drop(spawned);
}

/// `editor.read { path }` → `{ text, version, selections: [{ start, end }] }`.
/// Selections come from the focused editor when it shows the file and has
/// nothing unreported; otherwise they are `[]`.
fn read(request: Request, cx: &mut App) {
    let (raw, path) = match path_param(&request, cx) {
        Ok(found) => found,
        Err(error) => return request.answer(Err(error)),
    };
    let hub = code_editor::hub(cx);
    let Some((text, version)) =
        (hub.read(cx).document(&path)).map(|open| (open.text.clone(), open.version))
    else {
        return request.answer(Err(not_open(&raw)));
    };
    let index = LineIndex::new(&text);
    let selections: Vec<Value> = focused(&path, cx)
        .filter(|focused| focused.content == text)
        .map(|focused| {
            let (start, end) = (focused.selection.start, focused.selection.end);
            bytes_json(&text, &index, start.min(end)..start.max(end))
        })
        .into_iter()
        .collect();
    request.ok(json!({
        "text": text.to_string(),
        "version": version,
        "selections": selections,
    }))
}

/// `text` with `edits` (sorted, not overlapping) carried out.
fn applied(text: &str, edits: &[TextEdit]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for edit in edits {
        out.push_str(&text[at..edit.range.start]);
        out.push_str(&edit.text);
        at = edit.range.end;
    }
    out.push_str(&text[at..]);
    out
}

/// `editor.edit { path, version, edits: [{ range, text }] }` → `{ version }`.
/// The edits are placed on the text of `version`, which must be the
/// document's current one (else `conflict`), and handed to the editors that
/// have the file open (as a rename's edits are). The answer waits for the
/// editor to report the edited text and carries its version; an editor
/// with typing it had not reported yet leaves the text as it is, and the
/// call fails with `conflict`.
fn edit(request: Request, cx: &mut App) {
    let parsed = (|| {
        let (raw, path) = path_param(&request, cx)?;
        let version = request
            .params
            .get("version")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                WireError::new(ErrorCode::InvalidParams, "\"version\" must be a number")
            })?;
        let edits = request
            .params
            .get("edits")
            .and_then(Value::as_array)
            .ok_or_else(|| WireError::new(ErrorCode::InvalidParams, "\"edits\" must be a list"))?;
        if edits.len() > MAX_EDITS {
            return Err(WireError::new(
                ErrorCode::TooLarge,
                format!("at most {MAX_EDITS} edits at a time"),
            ));
        }
        Ok((raw, path, version, edits.clone()))
    })();
    let (raw, path, version, edits) = match parsed {
        Ok(parsed) => parsed,
        Err(error) => return request.answer(Err(error)),
    };
    let hub = code_editor::hub(cx);
    let Some((base, current)) =
        (hub.read(cx).document(&path)).map(|open| (open.text.clone(), open.version))
    else {
        return request.answer(Err(not_open(&raw)));
    };
    if version != current {
        return request.fail(
            ErrorCode::Conflict,
            format!("{raw} is at version {current}, not {version}; read it again"),
        );
    }
    let index = LineIndex::new(&base);
    let mut placed: Vec<TextEdit> = Vec::with_capacity(edits.len());
    for edit in &edits {
        let range = match range_param(edit.get("range"), &base, &index) {
            Ok(range) => range,
            Err(error) => return request.answer(Err(error)),
        };
        let Some(text) = edit.get("text").and_then(Value::as_str) else {
            return request.fail(
                ErrorCode::InvalidParams,
                "each edit needs a \"text\" string",
            );
        };
        placed.push(TextEdit {
            range,
            text: text.to_owned(),
        });
    }
    placed.sort_by_key(|edit| (edit.range.start, edit.range.end));
    if placed
        .windows(2)
        .any(|pair| pair[1].range.start < pair[0].range.end)
    {
        return request.fail(ErrorCode::InvalidParams, "edits must not overlap");
    }
    let expected = applied(&base, &placed);
    if expected.as_str() == &*base {
        return request.ok(json!({ "version": current }));
    }
    let event = HubEvent::Apply {
        path: path.clone(),
        base,
        edits: placed,
    };
    hub.update(cx, |_, cx| cx.emit(event));
    cx.spawn(async move |cx| {
        let deadline = Instant::now() + APPLY_WAIT;
        loop {
            cx.background_executor().timer(APPLY_POLL).await;
            let now = cx.update(|cx| {
                (hub.read(cx).document(&path))
                    .map(|open| (open.version, &*open.text == expected.as_str()))
            });
            match now {
                None => {
                    return request.fail(
                        ErrorCode::Conflict,
                        format!("{raw} was closed before the edits arrived"),
                    );
                }
                Some((now, true)) if now > current => {
                    return request.ok(json!({ "version": now }));
                }
                Some((now, false)) if now > current => {
                    return request.fail(
                        ErrorCode::Conflict,
                        format!(
                            "{raw} changed before the edits arrived (now version {now}); read \
                             it again"
                        ),
                    );
                }
                _ if Instant::now() >= deadline => {
                    return request.fail(
                        ErrorCode::Conflict,
                        format!(
                            "the editor did not take the edits to {raw}; it may have changes \
                             it has not reported yet, so read it again"
                        ),
                    );
                }
                _ => {}
            }
        }
    })
    .detach();
}

/// What a decoration's `kind` draws.
enum Kind {
    /// A squiggle with its message on hover, like a diagnostic.
    Diagnostic(Severity),
    /// Text after the end of the range's first line.
    Note(NoteTone),
}

fn kind_of(name: &str) -> Option<Kind> {
    Some(match name {
        "error" => Kind::Diagnostic(Severity::Error),
        "warning" => Kind::Diagnostic(Severity::Warning),
        "info" => Kind::Diagnostic(Severity::Info),
        "hint" => Kind::Diagnostic(Severity::Hint),
        "note" => Kind::Note(NoteTone::Dim),
        "noteSuccess" => Kind::Note(NoteTone::Ok),
        "noteError" => Kind::Note(NoteTone::Error),
        _ => return None,
    })
}

/// `editor.decorate { path, set, items: [{ range, kind, message? }] }` →
/// `{}`. Replaces what this plugin set on the file under `set` (`[]`
/// clears it); a file no editor has open gets them when it opens. Kinds:
/// `error`, `warning`, `info` and `hint` underline the range and show
/// `message` on hover; `note`, `noteSuccess` and `noteError` show `message`
/// after the end of the range's first line. They are kept in the hub as
/// source `plugin:<key>/<set>`, apart from every other source's.
fn decorate(request: Request, cx: &mut App) {
    let parsed = (|| {
        let (raw, path) = path_param(&request, cx)?;
        let set = request.str_param("set")?;
        if set.is_empty() || set.chars().count() > 64 {
            return Err(WireError::new(
                ErrorCode::InvalidParams,
                "\"set\" must be 1 to 64 characters",
            ));
        }
        let items = request
            .params
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| WireError::new(ErrorCode::InvalidParams, "\"items\" must be a list"))?;
        if items.len() > MAX_DECORATIONS {
            return Err(WireError::new(
                ErrorCode::TooLarge,
                format!("at most {MAX_DECORATIONS} decorations in a set"),
            ));
        }
        Ok((raw, path, set, items))
    })();
    let (raw, path, set, items) = match parsed {
        Ok(parsed) => parsed,
        Err(error) => return request.answer(Err(error)),
    };
    let hub = code_editor::hub(cx);
    let open = (hub.read(cx).document(&path)).map(|open| (open.text.clone(), open.version));
    // Ranges are placed on the editors' text, or the file's on disk.
    let (text, version): (SharedString, Option<u64>) = match open {
        Some((text, version)) => (text, Some(version)),
        None if items.is_empty() => (SharedString::default(), None),
        None => {
            let size = std::fs::metadata(&path).map(|meta| meta.len());
            match size {
                Ok(size) if size > MAX_DECORATED_BYTES => {
                    return request.fail(
                        ErrorCode::TooLarge,
                        format!("{raw} is too large to decorate"),
                    );
                }
                Ok(_) => match std::fs::read_to_string(&path) {
                    Ok(text) => (text.into(), None),
                    Err(error) => {
                        return request.fail(ErrorCode::NotFound, format!("{raw}: {error}"));
                    }
                },
                Err(error) => {
                    return request.fail(ErrorCode::NotFound, format!("{raw}: {error}"));
                }
            }
        }
    };
    let index = LineIndex::new(&text);
    let (mut diagnostics, mut notes) = (Vec::new(), Vec::new());
    for item in &items {
        let range = match range_param(item.get("range"), &text, &index) {
            Ok(range) => range,
            Err(error) => return request.answer(Err(error)),
        };
        let Some(kind) = item.get("kind").and_then(Value::as_str).and_then(kind_of) else {
            return request.fail(
                ErrorCode::InvalidParams,
                "\"kind\" must be error, warning, info, hint, note, noteSuccess or noteError",
            );
        };
        let message = item
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            Kind::Diagnostic(severity) => diagnostics.push(ExternalDiagnostic::new(
                range,
                severity,
                message.to_owned(),
                request.key.clone(),
            )),
            Kind::Note(_) if message.is_empty() => {
                return request.fail(ErrorCode::InvalidParams, "a note needs a \"message\"");
            }
            Kind::Note(tone) => notes.push(InlineNote {
                row: code_editor::row_of(&text, range.start),
                text: message.to_owned().into(),
                tone,
            }),
        }
    }
    let source: SharedString = format!("{PLUGIN_SOURCE}{}/{set}", request.key).into();
    hub.update(cx, |hub, cx| {
        hub.set_diagnostics(&path, source.clone(), version, diagnostics, cx);
        hub.set_inline_notes(&path, source, notes, cx);
    });
    request.ok(json!({}));
}
