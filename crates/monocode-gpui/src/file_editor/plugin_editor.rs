//! A plugin's editor for this file (docs/native/plugins/ui.md §10): its page
//! shows in place of the text, while the file editor keeps owning the
//! document. The page sends whole documents against the version it last
//! received; accepted ones replace the text (so dirty state, save, undo of
//! the source and the close prompt work as for any file). Changes made
//! elsewhere (on disk, or in Source) reach the page as a new version.
use super::FileEditor;
use crate::plugin_editors::{self, Call};
use gpui::{AnyElement, Context, Role, Task, div, prelude::*, px};
use serde_json::{Value, json};
use std::{collections::HashMap, rc::Rc, time::Duration};

use crate::theme::content;

/// How long a save waits for the page to hand over its pending edits.
const FLUSH_WAIT: Duration = Duration::from_secs(1);

pub(super) struct PluginEditor {
    key: String,
    title: String,
    url: String,
    token: String,
    page: crate::browser::EmbeddedPage,
    /// The version of the document the page has.
    version: u64,
    /// The text the page has, as far as the editor knows.
    text: String,
    /// Whether the page was last told the app is dark.
    dark: bool,
    flushes: HashMap<u64, async_channel::Sender<()>>,
    next_flush: u64,
    _calls: Task<()>,
    engine: gpui::Entity<crate::browser::Engine>,
    _engine_watch: gpui::Subscription,
}

impl Drop for PluginEditor {
    fn drop(&mut self) {
        plugin_editors::close_session(&self.token);
    }
}

impl FileEditor {
    /// Gives the file the plugin editor that opens its kind, if any active
    /// plugin has one. Called once the text is loaded.
    pub(super) fn attach_plugin_editor(&mut self, cx: &mut Context<Self>) {
        if self.plugin_editor.is_some() {
            return;
        }
        let Some(choice) = cx
            .try_global::<crate::plugins::Plugins>()
            .and_then(|p| p.editor_for(&self.path))
        else {
            return;
        };
        let config = json!({
            "theme": plugin_editors::theme(),
            "locale": sys_locale(),
        });
        let (token, calls) = plugin_editors::open_session(&choice.key, config);
        let task = cx.spawn(async move |this, cx| {
            while let Ok(call) = calls.recv().await {
                if this
                    .update(cx, |this, cx| this.plugin_call(call, cx))
                    .is_err()
                {
                    break;
                }
            }
        });
        // Plugin pages keep their own storage, apart from the browser's
        // and from each other's.
        let profile = monocode_cef::Profile::Isolated(format!("plugin-{}", choice.key));
        // The page needs Chromium, which starts the first time anything
        // asks for it; the editor draws again once it runs.
        let engine = crate::browser::Engine::global(cx);
        if let Some(profiles) = crate::plugins::browser_profiles(cx) {
            engine.update(cx, |engine, cx| engine.ensure(profiles, cx));
        }
        let engine_watch = cx.observe(&engine, |_, _, cx| cx.notify());
        self.plugin_editor = Some(PluginEditor {
            engine,
            _engine_watch: engine_watch,
            url: plugin_editors::page_url(&choice.key, &choice.entry, &token),
            key: choice.key,
            title: choice.title,
            token,
            page: crate::browser::EmbeddedPage::new(profile),
            version: 1,
            text: self.input.read(cx).content.to_string(),
            dark: !crate::theme::is_light(),
            flushes: HashMap::new(),
            next_flush: 0,
            _calls: task,
        });
        self.plugin_view = true;
        cx.notify();
    }

    pub(super) fn has_plugin_editor(&self) -> bool {
        self.plugin_editor.is_some()
    }

    pub(crate) fn shows_plugin_editor(&self) -> bool {
        self.plugin_editor.is_some() && self.plugin_view
    }

    fn plugin_document(&mut self, cx: &mut Context<Self>) -> Value {
        self.plugin_catch_up(cx);
        let Some(editor) = &self.plugin_editor else {
            return Value::Null;
        };
        json!({
            "version": editor.version,
            "readOnly": false,
            "content": { "kind": "text", "text": editor.text },
        })
    }

    /// Moves the page's version on when the text changed under it.
    fn plugin_catch_up(&mut self, cx: &mut Context<Self>) -> bool {
        let current = self.input.read(cx).content.to_string();
        let Some(editor) = &mut self.plugin_editor else {
            return false;
        };
        if editor.text == current {
            return false;
        }
        editor.text = current;
        editor.version += 1;
        true
    }

    /// Sends the page the current text if it changed elsewhere: on disk, or
    /// in Source.
    pub(super) fn sync_plugin_document(&mut self, cx: &mut Context<Self>) {
        if !self.plugin_catch_up(cx) {
            return;
        }
        let document = self.plugin_document(cx);
        if let Some(editor) = &self.plugin_editor {
            plugin_editors::push(
                &editor.token,
                json!({ "type": "document", "document": document }),
            );
        }
    }

    /// Tells the page when the app turned dark or light.
    pub(super) fn sync_plugin_theme_if_changed(&mut self) {
        let Some(editor) = &mut self.plugin_editor else {
            return;
        };
        let dark = !crate::theme::is_light();
        if editor.dark != dark {
            editor.dark = dark;
            plugin_editors::push(
                &editor.token,
                json!({ "type": "theme", "theme": plugin_editors::theme() }),
            );
        }
    }

    fn plugin_call(&mut self, call: Call, cx: &mut Context<Self>) {
        let reply = self.plugin_reply(&call.op, cx);
        call.responder.json(200, &reply);
    }

    /// The answer to one call of the page.
    pub(super) fn plugin_reply(&mut self, op: &Value, cx: &mut Context<Self>) -> Value {
        let ok = |value: Value| json!({ "ok": true, "value": value });
        let error = |code: &str, message: &str| json!({ "ok": false, "error": { "code": code, "message": message } });
        match op["op"].as_str().unwrap_or_default() {
            "subscribe" => ok(self.plugin_document(cx)),
            "applyEdit" => self.plugin_apply_edit(op, cx).map_or_else(
                |(code, message)| error(code, &message),
                |()| ok(Value::Null),
            ),
            "flushed" => {
                let id = op["id"].as_u64().unwrap_or_default();
                if let Some(done) = self
                    .plugin_editor
                    .as_mut()
                    .and_then(|e| e.flushes.remove(&id))
                {
                    let _ = done.try_send(());
                }
                ok(Value::Null)
            }
            "save" => {
                self.save(cx);
                ok(Value::Null)
            }
            other => error(
                "unknown_method",
                &format!("SOCode does not know \"{other}\""),
            ),
        }
    }

    fn plugin_apply_edit(
        &mut self,
        op: &Value,
        cx: &mut Context<Self>,
    ) -> Result<(), (&'static str, String)> {
        if self.document.is_none() {
            return Err(("unavailable", "The file is not loaded yet.".into()));
        }
        self.plugin_catch_up(cx);
        let version = self.plugin_editor.as_ref().map_or(0, |e| e.version);
        if op["baseVersion"].as_u64() != Some(version) {
            return Err((
                "conflict",
                "The file changed; merge with the newer version.".into(),
            ));
        }
        if op["content"]["kind"].as_str() != Some("text") {
            return Err((
                "invalid_params",
                "This editor's file is text; send {kind: \"text\", text}.".into(),
            ));
        }
        let Some(text) = op["content"]["text"].as_str() else {
            return Err(("invalid_params", "The document has no text.".into()));
        };
        let text = text.to_owned();
        if let Some(editor) = &mut self.plugin_editor {
            editor.text = text.clone();
        }
        let current = self.input.read(cx).content.clone();
        if current.as_ref() != text {
            let cursor = text.len();
            self.input.update(cx, |input, cx| {
                input.replace_bytes(0..current.len(), &text, cursor, cx)
            });
        }
        Ok(())
    }

    /// Asks the page to hand over pending edits; done when it answered or
    /// after [`FLUSH_WAIT`]. `None` when no page is open.
    pub(super) fn flush_plugin_editor(&mut self, cx: &mut Context<Self>) -> Option<Task<()>> {
        let editor = self.plugin_editor.as_mut()?;
        editor.next_flush += 1;
        let id = editor.next_flush;
        // The page's answer or the timer, whichever comes first.
        let (done, wait) = async_channel::bounded(2);
        editor.flushes.insert(id, done.clone());
        plugin_editors::push(&editor.token, json!({ "type": "flush", "id": id }));
        let timer = cx.background_executor().timer(FLUSH_WAIT);
        cx.background_executor()
            .spawn(async move {
                timer.await;
                let _ = done.try_send(());
            })
            .detach();
        Some(cx.background_executor().spawn(async move {
            let _ = wait.recv().await;
        }))
    }

    /// The page, in place of the text.
    pub(super) fn plugin_editor_body(&self, cx: &gpui::App) -> Option<AnyElement> {
        let editor = self.plugin_editor.as_ref()?;
        // Until Chromium runs, say so rather than show an empty pane.
        if !crate::browser::engine_started() {
            let message = match &editor.engine.read(cx).state {
                crate::browser::EngineState::Failed(error) => {
                    format!("The editor could not start: {error}")
                }
                _ => format!("Opening {}…", editor.title),
            };
            return Some(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.))
                    .text_color(content(0.5))
                    .child(message)
                    .into_any_element(),
            );
        }
        let origin = plugin_editors::origin(&editor.key);
        Some(
            div()
                .size_full()
                .child(editor.page.element(
                    editor.url.clone(),
                    Rc::new(move |view| view.seal_to(Some(origin.clone()))),
                    // Permission prompts, popups and downloads are refused
                    // by default (unanswered) and by the seal.
                    Rc::new(|_, _| {}),
                ))
                .into_any_element(),
        )
    }

    /// The Editor / Source switch in the header.
    pub(super) fn plugin_mode_control(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let editor = self.plugin_editor.as_ref()?;
        let showing = self.plugin_view;
        Some(
            div()
                .id("plugin-file-mode")
                .role(Role::TabList)
                .aria_label("File view")
                .h(px(super::chrome::CONTROL_HEIGHT))
                .flex_shrink_0()
                .flex()
                .items_center()
                .rounded_md()
                .bg(content(0.1))
                .p(px(2.))
                .children(
                    [(editor.title.clone(), true), ("Source".to_owned(), false)].map(
                        |(label, plugin)| {
                            div()
                                .id(if plugin {
                                    "plugin-editor"
                                } else {
                                    "plugin-source"
                                })
                                .debug_selector(move || {
                                    if plugin {
                                        "file-plugin-editor".into()
                                    } else {
                                        "file-plugin-source".into()
                                    }
                                })
                                .role(Role::Tab)
                                .aria_label(label.clone())
                                .aria_selected(showing == plugin)
                                .cursor_pointer()
                                .h_full()
                                .flex()
                                .items_center()
                                .px_2()
                                .rounded(px(4.))
                                .text_size(px(11.))
                                .line_height(px(14.))
                                .text_color(content(if showing == plugin { 1. } else { 0.45 }))
                                .when(showing == plugin, |d| d.bg(content(0.15)))
                                .hover(|s| s.bg(content(0.1)).text_color(content(1.)))
                                .child(label)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.show_plugin_editor(plugin, cx)
                                }))
                        },
                    ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn show_plugin_editor(&mut self, show: bool, cx: &mut Context<Self>) {
        if self.plugin_view == show {
            return;
        }
        if !show && let Some(editor) = &self.plugin_editor {
            editor.page.release_keyboard();
        }
        self.plugin_view = show;
        if show {
            // Edits made in Source reach the page.
            self.sync_plugin_document(cx);
        }
        cx.notify();
    }
}

/// The user's language for the page, as `en-US`.
fn sys_locale() -> String {
    std::env::var("LANG")
        .ok()
        .and_then(|lang| lang.split('.').next().map(|l| l.replace('_', "-")))
        .filter(|l| !l.is_empty() && l != "C" && l != "POSIX")
        .unwrap_or_else(|| "en-US".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_status::ProjectGit;
    use gpui::{AppContext, TestAppContext};
    use monocode_core::store::Store;
    use std::sync::{Arc, Mutex};

    /// A `web` plugin that edits `.sketch` files, as a development folder,
    /// approved.
    fn plugin(cx: &mut TestAppContext) -> (tempfile::TempDir, tempfile::TempDir) {
        let data = tempfile::tempdir().unwrap();
        let plugin = tempfile::tempdir().unwrap();
        std::fs::write(
            plugin.path().join("socode-plugin.json"),
            r#"{"manifestVersion":1,"id":"sketch","name":"Sketch","version":"1.0.0",
                "engines":{"socode":">=0.16.0"},"execution":"web",
                "contributes":{"customEditors":[{"id":"sketch","title":"Sketch",
                  "extensions":[".sketch"],"entry":"editor/index.html"}]}}"#,
        )
        .unwrap();
        std::fs::create_dir(plugin.path().join("editor")).unwrap();
        std::fs::write(
            plugin.path().join("editor/index.html"),
            "<html><head></head></html>",
        )
        .unwrap();
        let store = Store::open_monocode(&data.path().join("monocode.db")).unwrap();
        monocode_core::plugins::add_dev_folder(&store, plugin.path()).unwrap();
        let found = monocode_core::plugins::load(
            &store,
            monocode_core::plugins::socode_plugins::discovery::Verify::Lockfile,
        );
        monocode_core::plugins::approve(&store, found[0].key(), found[0].fingerprint().unwrap())
            .unwrap();
        cx.update(|cx| crate::plugins::init(Arc::new(Mutex::new(store)), cx));
        cx.run_until_parked();
        (data, plugin)
    }

    #[gpui::test]
    fn the_page_edits_the_document_the_editor_owns(cx: &mut TestAppContext) {
        let (_data, _plugin) = plugin(cx);
        let dir = tempfile::tempdir().unwrap();
        let path = std::fs::canonicalize(dir.path()).unwrap().join("a.sketch");
        std::fs::write(&path, "{\"v\":1}").unwrap();
        cx.update(|cx| cx.set_global(crate::settings::Preferences::default()));
        let (editor, cx) = cx.add_window_view(|_, cx| {
            let git = cx.new(|cx| ProjectGit::new(dir.path().to_string_lossy().into_owned(), cx));
            FileEditor::new(path.to_string_lossy().into_owned(), git, cx)
        });
        cx.run_until_parked();
        let reply = |op: Value, cx: &mut gpui::VisualTestContext| {
            editor.update(cx, |e, cx| e.plugin_reply(&op, cx))
        };

        // The plugin takes the file; the page gets version 1.
        assert!(editor.read_with(cx, |e, _| e.shows_plugin_editor()));
        let first = reply(json!({"op": "subscribe"}), cx);
        assert_eq!(first["value"]["version"], 1);
        assert_eq!(first["value"]["content"]["text"], "{\"v\":1}");

        // An edit against it becomes the text: the file is unsaved.
        let accepted = reply(
            json!({"op": "applyEdit", "baseVersion": 1, "content": {"kind": "text", "text": "{\"v\":2}"}}),
            cx,
        );
        assert_eq!(accepted["ok"], true, "{accepted}");
        cx.run_until_parked();
        editor.read_with(cx, |e, cx| {
            assert_eq!(e.input.read(cx).content.as_ref(), "{\"v\":2}");
            assert!(e.dirty);
        });

        // Typing in Source moves the version on: an edit against the old
        // one is refused, so the page merges.
        editor.update(cx, |e, cx| {
            e.show_plugin_editor(false, cx);
            e.input
                .update(cx, |i, cx| i.replace_bytes(0..0, " ", 0, cx));
        });
        let stale = reply(
            json!({"op": "applyEdit", "baseVersion": 1, "content": {"kind": "text", "text": "x"}}),
            cx,
        );
        assert_eq!(stale["error"]["code"], "conflict");
        let latest = reply(json!({"op": "subscribe"}), cx);
        assert_eq!(latest["value"]["version"], 2);
        assert_eq!(latest["value"]["content"]["text"], " {\"v\":2}");

        // Saved, then changed on disk: the page gets the new version.
        editor.update(cx, |e, cx| e.save(cx));
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), " {\"v\":2}");
        std::fs::write(&path, "{\"v\":3}").unwrap();
        editor.update(cx, |e, cx| e.load(true, cx));
        cx.run_until_parked();
        let outside = reply(json!({"op": "subscribe"}), cx);
        assert_eq!(outside["value"]["version"], 3);
        assert_eq!(outside["value"]["content"]["text"], "{\"v\":3}");

        let unknown = reply(json!({"op": "launch"}), cx);
        assert_eq!(unknown["error"]["code"], "unknown_method");
    }
}
