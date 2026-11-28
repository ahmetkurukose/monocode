//! A key's value, by type: a string (or RedisJSON document) through a
//! decoder; hashes, sets and sorted sets scanned with a filter; lists and
//! sorted sets by rank; a stream's newest entries. Each entry can be
//! previewed, edited and deleted.

use super::browser::PAGE;
use super::dialogs::FormAction;
use super::*;
use monocode_core::db::redis::browse::{Entry, Page, StreamEntry};
use monocode_core::db::redis::decode::{self, Decoded, Decoder};
use std::sync::atomic::{AtomicU64, Ordering};

static LOADS: AtomicU64 = AtomicU64::new(1);

/// A fresh load id: an answer is applied only while its id is current.
pub(super) fn next_load() -> u64 {
    LOADS.fetch_add(1, Ordering::Relaxed)
}

/// At most this much of a string is drawn; Copy takes all of it.
const SHOWN_CHARS: usize = 300_000;

/// An entry as its row draws it, decoded once when it is read.
#[derive(Clone)]
pub(super) struct Shown {
    pub first: String,
    pub second: Option<String>,
    /// What the preview shows.
    pub full: String,
    pub title: String,
}

/// A stream entry's fields on one line, and in full for the preview.
#[derive(Clone)]
pub(super) struct ShownStream {
    pub fields: String,
    pub full: String,
}

/// One line of a value, for a table cell.
fn cell_text(bytes: &[u8]) -> String {
    let shown = decode::decode(bytes, Decoder::Auto);
    let flat: String = if shown.json {
        serde_json::from_str::<serde_json::Value>(&shown.text)
            .map(|v| v.to_string())
            .unwrap_or(shown.text)
    } else {
        shown.text
    };
    flat.chars()
        .take(400)
        .map(|c| if c == '\n' { '⏎' } else { c })
        .collect()
}

fn shown_entry(kind: &str, entry: &Entry) -> Shown {
    let first = core::key_text(&entry.field);
    Shown {
        second: match kind {
            "hash" | "list" => Some(cell_text(&entry.value)),
            "zset" => entry.score.map(|s| s.to_string()),
            _ => None,
        },
        full: match kind {
            "hash" | "list" => decode::decode(&entry.value, Decoder::Auto).text,
            _ => decode::decode(&entry.field, Decoder::Auto).text,
        },
        title: match kind {
            "list" => format!("Item {first}"),
            "hash" => format!("Field {first}"),
            _ => "Member".to_owned(),
        },
        first,
    }
}

fn shown_stream(entry: &StreamEntry) -> ShownStream {
    ShownStream {
        fields: entry
            .fields
            .iter()
            .map(|(f, v)| format!("{}={}", core::key_text(f), cell_text(v)))
            .collect::<Vec<_>>()
            .join("  "),
        full: entry
            .fields
            .iter()
            .map(|(f, v)| {
                format!(
                    "{}:\n{}",
                    core::key_text(f),
                    decode::decode(v, Decoder::Auto).text
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
    }
}

/// The part of a decoded string that is drawn, and whether it was cut.
pub(super) fn drawn_text(decoded: &Decoded) -> (SharedString, bool) {
    match decoded.text.char_indices().nth(SHOWN_CHARS) {
        Some((at, _)) => (SharedString::from(decoded.text[..at].to_owned()), true),
        None => (SharedString::from(decoded.text.clone()), false),
    }
}

impl RedisView {
    /// Shows the string through `decoder`, decoding off the UI thread.
    pub(super) fn set_decoder(&mut self, decoder: Decoder, cx: &mut Context<Self>) {
        let Some(detail) = self.browser.detail.as_mut() else {
            return;
        };
        detail.decoder = decoder;
        let Some(bytes) = detail.bytes.clone() else {
            return;
        };
        let id = detail.load_id;
        let work = async move {
            let decoded = decode::decode(&bytes, decoder);
            let drawn = drawn_text(&decoded);
            (decoded, drawn)
        };
        self.spawn(cx, work, move |this, (decoded, drawn), _| {
            if let Some(detail) = this
                .browser
                .detail
                .as_mut()
                .filter(|d| d.load_id == id && d.decoder == decoder)
            {
                detail.decoded = Some(decoded);
                detail.drawn = Some(drawn);
            }
        })
        .detach();
    }

    /// Reads the open key's value for its type.
    pub(super) fn load_value(&mut self, cx: &mut Context<Self>) {
        let Some(detail) = self.browser.detail.as_mut() else {
            return;
        };
        match detail.kind() {
            "string" | "ReJSON-RL" => self.load_string(cx),
            "hash" | "set" | "zset" | "list" | "stream" => self.load_entries(false, cx),
            _ => detail.loading = false,
        }
    }

    fn load_string(&mut self, cx: &mut Context<Self>) {
        let (Some(conn), Some(detail)) = (self.redis(), self.browser.detail.as_mut()) else {
            return;
        };
        detail.load_id = next_load();
        let id = detail.load_id;
        let (db, raw, json, decoder) = (
            self.db,
            detail.raw.clone(),
            detail.kind() == "ReJSON-RL",
            detail.decoder,
        );
        let work = async move {
            let redis = conn.redis().expect("a Redis connection");
            let bytes = if json {
                redis
                    .json_document(db, &raw)
                    .await
                    .map(|d| d.map(String::into_bytes))?
            } else {
                redis.value(db, &raw).await?
            };
            // Decoding a big pickle takes a while: here, not on the UI thread.
            Ok::<_, DbError>(bytes.map(|bytes| {
                let decoded = decode::decode(&bytes, decoder);
                let drawn = drawn_text(&decoded);
                (bytes, decoded, drawn)
            }))
        };
        self.spawn(cx, work, move |this, out, _| {
            let Some(detail) = this.browser.detail.as_mut().filter(|d| d.load_id == id) else {
                return;
            };
            detail.loading = false;
            match out {
                Ok(Some((bytes, decoded, drawn))) => {
                    detail.bytes = Some(bytes);
                    detail.decoded = Some(decoded);
                    detail.drawn = Some(drawn);
                }
                Ok(None) => detail.error = Some("This key no longer exists.".into()),
                Err(error) => detail.error = Some(error.message),
            }
        })
        .detach();
    }

    /// Reads the first page of a collection (`more`: the next one, with the
    /// filter the first page was read with).
    pub(super) fn load_entries(&mut self, more: bool, cx: &mut Context<Self>) {
        let (Some(conn), Some(detail)) = (self.redis(), self.browser.detail.as_mut()) else {
            return;
        };
        if more && detail.loading {
            return;
        }
        if !more {
            detail.entries.clear();
            detail.shown.clear();
            detail.stream.clear();
            detail.stream_shown.clear();
            detail.next = 0;
            detail.more = false;
            detail.entry_pattern = self.browser.entry_filter.read(cx).content.trim().to_owned();
            detail.load_id = next_load();
        }
        detail.loading = true;
        let id = detail.load_id;
        let pattern = detail.entry_pattern.clone();
        let (db, raw, kind, next) = (
            self.db,
            detail.raw.clone(),
            detail.kind().to_owned(),
            detail.next,
        );
        let before = detail
            .stream
            .last()
            .map(|e| format!("({}", e.id))
            .unwrap_or_else(|| "+".into());
        let filtered = !pattern.is_empty();
        let work = async move {
            let redis = conn.redis().expect("a Redis connection");
            let ranked = |entries: Vec<Entry>| {
                let full = entries.len() == PAGE;
                Page {
                    cursor: if full { next + PAGE as u64 } else { 0 },
                    entries,
                }
            };
            let page = match kind.as_str() {
                "hash" | "set" => {
                    redis
                        .scan_entries(db, &kind, &raw, next, &pattern, PAGE)
                        .await?
                }
                "zset" if filtered => {
                    redis
                        .scan_entries(db, &kind, &raw, next, &pattern, PAGE)
                        .await?
                }
                "zset" => {
                    let start = next as i64;
                    ranked(
                        redis
                            .zset_range(db, &raw, start, start + PAGE as i64 - 1)
                            .await?,
                    )
                }
                "list" => {
                    let start = next as i64;
                    ranked(
                        redis
                            .list_range(db, &raw, start, start + PAGE as i64 - 1)
                            .await?,
                    )
                }
                _ => Page::default(),
            };
            let stream = if kind == "stream" {
                redis.stream_entries(db, &raw, &before, PAGE).await?
            } else {
                Vec::new()
            };
            let shown: Vec<Shown> = page.entries.iter().map(|e| shown_entry(&kind, e)).collect();
            let stream_shown: Vec<ShownStream> = stream.iter().map(shown_stream).collect();
            Ok::<_, DbError>((page, shown, stream, stream_shown))
        };
        self.spawn(cx, work, move |this, out, _| {
            // A newer read (another filter, a reload) replaced this one.
            let Some(detail) = this.browser.detail.as_mut().filter(|d| d.load_id == id) else {
                return;
            };
            detail.loading = false;
            match out {
                Ok((page, shown, stream, stream_shown)) => {
                    detail.more = if detail.kind() == "stream" {
                        stream.len() == PAGE
                    } else {
                        page.cursor != 0
                    };
                    detail.next = page.cursor;
                    detail.entries.extend(page.entries);
                    detail.shown.extend(shown);
                    detail.stream.extend(stream);
                    detail.stream_shown.extend(stream_shown);
                }
                Err(error) => detail.error = Some(error.message),
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn value_view(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(detail) = &self.browser.detail else {
            return div().into_any_element();
        };
        if detail.loading
            && detail.entries.is_empty()
            && detail.decoded.is_none()
            && detail.stream.is_empty()
        {
            return div()
                .p(px(14.))
                .text_size(px(12.))
                .text_color(content(0.45))
                .child("Loading…")
                .into_any_element();
        }
        match detail.kind() {
            "string" | "ReJSON-RL" => self.string_view(cx),
            "hash" | "list" | "set" | "zset" => self.entries_view(cx),
            "stream" => self.stream_view(cx),
            other => div()
                .p(px(14.))
                .text_size(px(12.5))
                .text_color(content(0.55))
                .child(format!(
                    "A {other} key is not shown here; use the command line (ctrl+`) to read it."
                ))
                .into_any_element(),
        }
    }

    fn string_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(detail) = &self.browser.detail else {
            return div().into_any_element();
        };
        let Some(decoded) = detail.decoded.clone() else {
            return div().into_any_element();
        };
        let json_doc = detail.kind() == "ReJSON-RL";
        let decoder = detail.decoder;
        let writable = self.writable();
        let text = decoded.text.clone();
        let (shown, cut) = detail.drawn.clone().unwrap_or_default();
        let raw = detail.raw.clone();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(14.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(11.5))
                    .text_color(content(0.55))
                    .when(!json_doc, |d| {
                        d.child(
                            small_button("redis-decoder", format!("View: {} ▾", decoder.label()))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, e: &gpui::MouseDownEvent, window, cx| {
                                        this.open_menu(MenuTarget::Decoder, e.position, window, cx);
                                        cx.stop_propagation();
                                    }),
                                ),
                        )
                    })
                    .child(format!("shown as {}", decoded.label))
                    .when_some(decoded.error.clone(), |d, e| {
                        d.child(div().text_color(rgb(0xfb923c)).child(e))
                    })
                    .child(div().flex_1())
                    .child(
                        small_button("redis-value-copy", "Copy").on_click(cx.listener({
                            let text = text.clone();
                            move |_, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                            }
                        })),
                    )
                    .when(writable && (decoded.editable || json_doc), |d| {
                        d.child(
                            small_button("redis-value-edit", "Edit").on_click(cx.listener(
                                move |this, _, window, cx| {
                                    let Some(detail) = &this.browser.detail else {
                                        return;
                                    };
                                    let current = detail
                                        .bytes
                                        .as_deref()
                                        .map(|b| String::from_utf8_lossy(b).into_owned())
                                        .unwrap_or_default();
                                    let action = if json_doc {
                                        FormAction::JsonSet { raw: raw.clone() }
                                    } else {
                                        FormAction::SetString { raw: raw.clone() }
                                    };
                                    this.open_form(
                                        format!("Edit {}", detail.name),
                                        "Saved with the key's TTL kept.".into(),
                                        vec![("Value", current, true)],
                                        action,
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                    }),
            )
            .child(
                div()
                    .id("redis-string")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .mx(px(14.))
                    .mb(px(10.))
                    .p(px(10.))
                    .rounded(px(6.))
                    .bg(content(0.04))
                    .font_family("monospace")
                    .text_size(px(12.))
                    .text_color(content(0.9))
                    .child(shown),
            )
            .when(cut, |d| {
                d.child(
                    div()
                        .px(px(14.))
                        .pb(px(6.))
                        .text_size(px(11.))
                        .text_color(content(0.45))
                        .child("Showing the first 300,000 characters; Copy takes it all."),
                )
            })
            .into_any_element()
    }

    fn entries_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(detail) = &self.browser.detail else {
            return div().into_any_element();
        };
        let kind = detail.kind().to_owned();
        let writable = self.writable();
        let filterable = matches!(kind.as_str(), "hash" | "set" | "zset");
        let (first, second): (&str, Option<&str>) = match kind.as_str() {
            "hash" => ("field", Some("value")),
            "list" => ("index", Some("value")),
            "zset" => ("member", Some("score")),
            _ => ("member", None),
        };
        let add_label = match kind.as_str() {
            "hash" => "Add field",
            "list" => "Append",
            "zset" | "set" => "Add member",
            _ => "Add",
        };
        let entries: Vec<(usize, Entry, Shown)> = detail
            .entries
            .iter()
            .cloned()
            .zip(detail.shown.iter().cloned())
            .enumerate()
            .map(|(i, (entry, shown))| (i, entry, shown))
            .collect();
        let more = detail.more;
        let loading = detail.loading;
        let raw = detail.raw.clone();
        let count = entries.len();
        let header = div()
            .h(px(26.))
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(10.))
            .border_b_1()
            .border_color(content(0.07))
            .text_size(px(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(content(0.5))
            .child(
                div()
                    .w(px(220.))
                    .flex_shrink_0()
                    .child(first.to_uppercase()),
            )
            .when_some(second, |d, s| {
                d.child(div().flex_1().child(s.to_uppercase()))
            })
            .when(second.is_none(), |d| d.child(div().flex_1()))
            .child(div().w(px(56.)));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(14.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .when(filterable, |d| {
                        d.child(
                            div()
                                .w(px(260.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(content(0.12))
                                .bg(content(0.04))
                                .px_2()
                                .py(px(3.))
                                .child(self.browser.entry_filter.clone()),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(content(0.5))
                            .child(format!(
                                "{count} shown{}",
                                if more { " · more available" } else { "" }
                            )),
                    )
                    .child(div().flex_1())
                    .when(writable && kind == "list", |d| {
                        d.child(small_button("redis-list-prepend", "Prepend").on_click(
                            cx.listener({
                                let raw = raw.clone();
                                move |this, _, window, cx| {
                                    this.open_form(
                                        "Add to the start".into(),
                                        "LPUSH".into(),
                                        vec![("Value", String::new(), true)],
                                        FormAction::ListPush {
                                            raw: raw.clone(),
                                            head: true,
                                        },
                                        window,
                                        cx,
                                    )
                                }
                            }),
                        ))
                    })
                    .when(writable, |d| {
                        let kind = kind.clone();
                        d.child(
                            small_button("redis-entry-add", add_label).on_click(cx.listener({
                                let raw = raw.clone();
                                move |this, _, window, cx| {
                                    this.ask_add_entry(&kind, &raw, window, cx)
                                }
                            })),
                        )
                    }),
            )
            .child(header)
            .child(
                div()
                    .id("redis-entries")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(entries.into_iter().map(|(i, entry, shown)| {
                        self.entry_row(i, &kind, &raw, entry, shown, writable, cx)
                    }))
                    .when(more, |d| {
                        d.child(
                            div().p(px(10.)).child(
                                small_button(
                                    "redis-entries-more",
                                    if loading { "Loading…" } else { "Load more" },
                                )
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.load_entries(true, cx)),
                                ),
                            ),
                        )
                    }),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn entry_row(
        &self,
        i: usize,
        kind: &str,
        raw: &[u8],
        entry: Entry,
        shown: Shown,
        writable: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Shown {
            first,
            second,
            full,
            title: preview_title,
        } = shown;
        let edit_kind = kind.to_owned();
        let delete_kind = kind.to_owned();
        let (edit_raw, delete_raw) = (raw.to_vec(), raw.to_vec());
        let (edit_entry, delete_entry) = (entry.clone(), entry);
        div()
            .id(("redis-entry", i))
            .min_h(px(24.))
            .px(px(14.))
            .py(px(3.))
            .flex()
            .items_center()
            .gap(px(10.))
            .text_size(px(12.))
            .font_family("monospace")
            .hover(|s| s.bg(content(0.05)))
            .child(
                div()
                    .w(px(220.))
                    .flex_shrink_0()
                    .truncate()
                    .text_color(content(0.85))
                    .child(first),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(content(0.7))
                    .child(second.unwrap_or_default()),
            )
            .child(
                div()
                    .w(px(56.))
                    .flex_shrink_0()
                    .flex()
                    .gap(px(2.))
                    .justify_end()
                    .when(writable && kind != "set", |d| {
                        d.child(
                            div()
                                .id(("redis-entry-edit", i))
                                .role(Role::Button)
                                .aria_label("Edit")
                                .size(px(20.))
                                .rounded(px(4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(content(0.4))
                                .hover(|s| s.bg(content(0.1)).text_color(content(1.)))
                                .child(icon("pencil-edit", 11.))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.ask_edit_entry(
                                        &edit_kind,
                                        &edit_raw,
                                        &edit_entry,
                                        window,
                                        cx,
                                    );
                                    cx.stop_propagation();
                                })),
                        )
                    })
                    .when(writable, |d| {
                        d.child(
                            div()
                                .id(("redis-entry-delete", i))
                                .role(Role::Button)
                                .aria_label("Delete")
                                .size(px(20.))
                                .rounded(px(4.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(content(0.4))
                                .hover(|s| s.bg(content(0.1)).text_color(rgb(0xf87171)))
                                .child(icon("trash", 11.))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.ask_delete_entry(
                                        &delete_kind,
                                        &delete_raw,
                                        &delete_entry,
                                        window,
                                        cx,
                                    );
                                    cx.stop_propagation();
                                })),
                        )
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.preview = Some((preview_title.clone(), full.clone()));
                cx.notify();
            }))
            .into_any_element()
    }

    fn stream_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(detail) = &self.browser.detail else {
            return div().into_any_element();
        };
        let raw = detail.raw.clone();
        let more = detail.more;
        let writable = self.writable();
        let entries: Vec<(StreamEntry, ShownStream)> = detail
            .stream
            .iter()
            .cloned()
            .zip(detail.stream_shown.iter().cloned())
            .collect();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(14.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(11.5))
                    .text_color(content(0.5))
                    .child(format!("{} newest entries", entries.len()))
                    .child(div().flex_1())
                    .when(writable, |d| {
                        d.child(small_button("redis-stream-add", "Add entry").on_click(
                            cx.listener({
                                let raw = raw.clone();
                                move |this, _, window, cx| {
                                    this.ask_add_entry("stream", &raw, window, cx)
                                }
                            }),
                        ))
                    }),
            )
            .child(
                div()
                    .id("redis-stream")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(entries.into_iter().enumerate().map(|(i, (entry, shown))| {
                        let ShownStream { fields, full } = shown;
                        let id = entry.id.clone();
                        let delete_raw = raw.clone();
                        div()
                            .id(("redis-stream-entry", i))
                            .min_h(px(24.))
                            .px(px(14.))
                            .py(px(3.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .font_family("monospace")
                            .text_size(px(12.))
                            .hover(|s| s.bg(content(0.05)))
                            .child(div().w(px(190.)).flex_shrink_0().child(entry.id.clone()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(content(0.7))
                                    .child(fields),
                            )
                            .when(writable, |d| {
                                d.child(
                                    div()
                                        .id(("redis-stream-delete", i))
                                        .role(Role::Button)
                                        .aria_label("Delete entry")
                                        .size(px(20.))
                                        .rounded(px(4.))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(content(0.4))
                                        .hover(|s| s.bg(content(0.1)).text_color(rgb(0xf87171)))
                                        .child(icon("trash", 11.))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            let entry = Entry {
                                                field: id.clone().into_bytes(),
                                                value: Vec::new(),
                                                score: None,
                                            };
                                            this.ask_delete_entry(
                                                "stream",
                                                &delete_raw,
                                                &entry,
                                                window,
                                                cx,
                                            );
                                            cx.stop_propagation();
                                        })),
                                )
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.preview = Some((format!("Entry {}", entry.id), full.clone()));
                                cx.notify();
                            }))
                    }))
                    .when(more, |d| {
                        d.child(div().p(px(10.)).child(
                            small_button("redis-stream-more", "Older entries").on_click(
                                cx.listener(|this, _, _, cx| this.load_entries(true, cx)),
                            ),
                        ))
                    }),
            )
            .into_any_element()
    }
}
