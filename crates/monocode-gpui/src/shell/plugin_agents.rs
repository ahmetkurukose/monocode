//! The shell's half of the plugin `agents.*` methods (`plugin_api::agents`,
//! docs/native/plugins/host-api.md §3): a project's sessions, starting one
//! with a prompt the way the app access bridge's `sessions.start` does,
//! sending a prompt to one the way its `sessions.send` does, and
//! `agent.statusChanged` when a session's status changes. Plugins see
//! sessions, their metadata and status, never conversation contents.

use super::*;
use crate::plugin_api::Request;
use monocode_core::app_access as app;
use monocode_core::files::path_key;
use monocode_core::plugins::socode_plugins::protocol::ErrorCode;
use serde_json::{Value, json};

/// The longest prompt a plugin may launch a session with or send, in bytes.
const MAX_PROMPT: usize = 32 * 1024;

/// The status each session last reported to plugins.
#[derive(Default)]
struct Statuses(HashMap<i64, &'static str>);
impl gpui::Global for Statuses {}

type Failure = (ErrorCode, String);

impl Shell {
    /// Serves `agents.sessions`, `agents.launch` and `agents.send`.
    pub(crate) fn plugin_agents_call(
        &mut self,
        request: Request,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = window;
        match request.method.as_str() {
            "agents.sessions" => self.plugin_sessions(request, cx),
            "agents.launch" => self.plugin_launch(request, cx),
            "agents.send" => self.plugin_send(request, cx),
            _ => request.unknown(),
        }
    }

    /// The project a call is about: `project` when given (a project open in
    /// the app), else the focused one.
    fn plugin_project(&self, params: &Value) -> Result<String, Failure> {
        match params.get("project") {
            None | Some(Value::Null) if !self.workspace.project.is_empty() => {
                Ok(self.workspace.project.clone())
            }
            None | Some(Value::Null) => Err((ErrorCode::NotFound, "No project is open".into())),
            Some(Value::String(path)) => {
                let key = path_key(path);
                self.workspace
                    .projects
                    .iter()
                    .find(|project| path_key(project) == key)
                    .cloned()
                    .ok_or_else(|| {
                        (
                            ErrorCode::NotFound,
                            format!("\"{path}\" is not a project in SOCode"),
                        )
                    })
            }
            Some(_) => Err((
                ErrorCode::InvalidParams,
                "\"project\" must be a string".into(),
            )),
        }
    }

    /// Whether plugins see a session: those the app access bridge lists
    /// (not Monos' hidden chats, not orchestration workers).
    fn plugin_visible(&self, id: i64, cx: &App) -> bool {
        (self.sessions.contains_key(&id) || self.session_summaries.contains_key(&id))
            && !self.orchestration_worker(id)
            && !self
                .monos
                .as_ref()
                .is_some_and(|monos| monos.read(cx).hidden_session(id))
    }

    /// A session's status as plugins see it. The caller checked that the
    /// session exists.
    fn plugin_status(&self, id: i64, cx: &App) -> &'static str {
        let metadata = self.session_metadata(id, cx);
        if metadata.summary.archived {
            "archived"
        } else if metadata.needs_approval() {
            "waiting"
        } else if metadata.responding() {
            "running"
        } else {
            "idle"
        }
    }

    /// The checkout a session works in: its worktree, else the project.
    fn plugin_checkout(&self, id: i64, cwd: &str, cx: &App) -> String {
        self.sessions
            .get(&id)
            .and_then(|view| view.read(cx).settings.worktree_cwd.clone())
            .or_else(|| self.session_worktrees.get(&id).cloned().flatten())
            .unwrap_or_else(|| cwd.to_owned())
    }

    fn plugin_sessions(&mut self, request: Request, cx: &mut Context<Self>) {
        let cx: &App = cx;
        let project = match self.plugin_project(&request.params) {
            Ok(project) => project,
            Err((code, message)) => return request.fail(code, message),
        };
        let key = path_key(&project);
        let sessions: Vec<Value> = self
            .order
            .iter()
            .copied()
            .filter(|&id| self.plugin_visible(id, cx))
            .filter_map(|id| {
                let metadata = self.session_metadata(id, cx);
                if path_key(&metadata.summary.cwd) != key {
                    return None;
                }
                Some(json!({
                    "id": id,
                    "title": metadata.display_title(),
                    "provider": metadata.summary.provider,
                    "status": self.plugin_status(id, cx),
                    "checkout": self.plugin_checkout(id, &metadata.summary.cwd, cx),
                    "updatedAt": metadata.summary.updated_at,
                }))
            })
            .collect();
        request.ok(json!({ "sessions": sessions }));
    }

    /// Starts a session with the user's defaults for the project (or the
    /// given provider), its prompt saved as a draft first and then sent, as
    /// the app access bridge's `sessions.start` does. The session shows up in
    /// the sidebar as usual and, unless `background`, opens. The plugin is
    /// recorded as the session's origin (`plugin-launch:<id>`).
    fn plugin_launch(&mut self, request: Request, cx: &mut Context<Self>) {
        let params = &request.params;
        let parsed = (|| {
            let prompt = plugin_prompt(params)?;
            let project = self.plugin_project(params)?;
            let choice = match params.get("provider") {
                None | Some(Value::Null) => self.new_chat_choice(&project),
                Some(Value::String(id)) => {
                    let kind = Kind::parse(id).ok_or_else(|| {
                        (
                            ErrorCode::InvalidParams,
                            format!("Unknown provider \"{id}\"; agents.providers lists them"),
                        )
                    })?;
                    super::new_chat_choice::NewChatChoice::explicit(
                        &self.workspace.preferences,
                        &project,
                        kind,
                    )
                }
                Some(_) => {
                    return Err((
                        ErrorCode::InvalidParams,
                        "\"provider\" must be a string".to_owned(),
                    ));
                }
            };
            // `launch_checkout` checks the checkout is one of the project's.
            let checkout = match params.get("checkout") {
                None | Some(Value::Null) => json!({}),
                Some(Value::String(path)) => json!({ "worktreeCwd": path }),
                Some(_) => {
                    return Err((
                        ErrorCode::InvalidParams,
                        "\"checkout\" must be a string".to_owned(),
                    ));
                }
            };
            let background = params["background"].as_bool().unwrap_or(false);
            Ok((prompt, project, choice, checkout, background))
        })();
        let (prompt, project, choice, checkout, background) = match parsed {
            Ok(parsed) => parsed,
            Err((code, message)) => return request.fail(code, message),
        };
        let defaults = super::session_loading::NewSessionDefaults::read(choice, &project, cx);
        let store = self.store.clone();
        let plugin = request.key.clone();
        let work = cx.background_executor().spawn(async move {
            let (mut summary, mut settings) = defaults.create(&*locked(&store)?, &project, None)?;
            // Worktree checks run Git; the store is not held meanwhile.
            if let Err(error) = app::launch_checkout(
                &checkout,
                &project,
                summary.id,
                &prompt,
                &store,
                &mut settings,
            ) {
                let _ = locked(&store)?.delete(summary.id);
                return Err(error);
            }
            settings.revision = 0;
            let title: String = prompt.chars().take(160).collect();
            let db = locked(&store)?;
            db.title(summary.id, &title)?;
            summary.title = title;
            db.configure_agent(summary.id, &summary.provider, &settings)?;
            db.save_setting(&format!("plugin-launch:{}", summary.id), &plugin)?;
            db.prepare_app_prompt(
                summary.id,
                &format!("plugin:{plugin}:{}", summary.id),
                &prompt,
            )?;
            summary.has_messages = true;
            Ok::<_, String>((summary, settings))
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Err(error) => request.fail(ErrorCode::ActionFailed, error),
                Ok((summary, settings)) => {
                    let id = summary.id;
                    this.draft_sessions.insert(id);
                    this.sidebar_hidden_sessions.remove(&id);
                    if settings.worktree_cwd.is_some() {
                        this.invalidate_rail_worktrees(cx);
                    }
                    this.session_worktrees
                        .insert(id, settings.worktree_cwd.clone());
                    this.add(summary, cx);
                    this.order.retain(|other| *other != id);
                    this.order.insert(0, id);
                    if let Some(view) = this.sessions.get(&id) {
                        view.update(cx, |view, cx| view.install_app_launch(settings, true, cx));
                    }
                    this.app_place_launch(id, None, !background, window, cx);
                    this.invalidate_chrome(cx);
                    cx.notify();
                    request.ok(json!({ "session": id }));
                }
            });
        })
        .detach();
    }

    /// Sends a prompt to an idle session of the user's (not a Mono's), as
    /// the app access bridge's `sessions.send` does; a session whose history
    /// is not loaded yet sends it once loaded.
    fn plugin_send(&mut self, request: Request, cx: &mut Context<Self>) {
        let id = match request.params.get("session") {
            Some(Value::Number(id)) => id.as_i64(),
            Some(Value::String(id)) => id.parse().ok(),
            _ => None,
        };
        let Some(id) = id else {
            return request.fail(ErrorCode::InvalidParams, "\"session\" must be a session id");
        };
        let prompt = match plugin_prompt(&request.params) {
            Ok(prompt) => prompt,
            Err((code, message)) => return request.fail(code, message),
        };
        if !self.plugin_visible(id, cx)
            || self
                .monos
                .as_ref()
                .is_some_and(|monos| monos.read(cx).is_mono_session(id))
        {
            return request.fail(ErrorCode::NotFound, format!("No session {id}"));
        }
        if self.session_metadata(id, cx).summary.archived {
            return request.fail(ErrorCode::NotPermitted, "The session is archived");
        }
        let Some(view) = self.ensure_session(id, cx) else {
            return request.fail(ErrorCode::NotFound, format!("No session {id}"));
        };
        if view.read(cx).has_saved_draft() {
            return request.fail(
                ErrorCode::Conflict,
                "The session has an unsent draft; it was kept",
            );
        }
        view.update(cx, |view, cx| view.load(cx));
        let sent = if view.read(cx).ready_for_external(cx) {
            view.update(cx, |view, cx| {
                view.install_transfer(view.settings.clone(), Some(prompt), cx)
            });
            Ok(())
        } else {
            // Still loading: sent once its history is in.
            view.update(cx, |view, cx| view.mono_external_send(prompt, false, cx))
        };
        match sent {
            Ok(()) => request.ok(json!({})),
            Err(error) => request.fail(ErrorCode::Conflict, error),
        }
    }

    /// Tells plugins when a session's status changes (`agent.statusChanged`).
    /// Called whenever the shell refreshes a session's mark; the first look at
    /// a session reports only a status other than idle.
    pub(super) fn plugin_agent_status(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.plugin_visible(id, cx) {
            return;
        }
        let status = self.plugin_status(id, cx);
        let previous = cx.default_global::<Statuses>().0.insert(id, status);
        if previous == Some(status) || (previous.is_none() && status == "idle") {
            return;
        }
        cx.defer(move |cx| {
            crate::plugin_workers::emit(
                "agent.statusChanged",
                json!({ "session": id, "status": status }),
                cx,
            );
        });
    }
}

/// A prompt from a plugin: a non-empty string of at most [`MAX_PROMPT`]
/// bytes, checked the way the app access bridge checks its prompts.
fn plugin_prompt(params: &Value) -> Result<String, Failure> {
    let Some(text) = params.get("prompt").and_then(Value::as_str) else {
        return Err((
            ErrorCode::InvalidParams,
            "\"prompt\" must be a string".to_owned(),
        ));
    };
    if text.len() > MAX_PROMPT {
        return Err((
            ErrorCode::TooLarge,
            format!("\"prompt\" is longer than {MAX_PROMPT} bytes"),
        ));
    }
    app::prompt(&json!({ "prompt": text })).map_err(|error| (ErrorCode::InvalidParams, error))
}
