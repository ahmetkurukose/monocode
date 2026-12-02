//! /connectsession: the user confirms the other project a thread may reach,
//! and a session messaged there answers back to that thread.
use super::*;
use monocode_core::app_access as app;

/// A message a connected thread sent, whose reply is owed to it.
pub(super) struct ConnectReply {
    pub caller: i64,
    /// The receiving session's `submission_generation` before the message.
    pub generation: u64,
}
#[derive(Default)]
pub(super) struct ConnectSessions {
    /// Composers waiting for the confirmation, with the project they name.
    pending: Vec<(i64, String)>,
    /// Replies owed, by the session that was messaged.
    pub replies: HashMap<i64, ConnectReply>,
}
impl ConnectSessions {
    pub(super) fn asked(&self) -> bool {
        !self.pending.is_empty()
    }
}
impl Shell {
    pub(super) fn observe_connect_session(
        &mut self,
        view: &Entity<Conversation>,
        id: i64,
        cx: &mut Context<Self>,
    ) {
        self.observations.push(cx.subscribe(
            view,
            move |this, _, event: &crate::conversation::ConnectSession, cx| {
                this.connect_sessions.pending.push((id, event.0.clone()));
                cx.notify();
            },
        ));
    }
    /// Ask about each /connectsession a composer sent since the last frame.
    pub(super) fn confirm_connect_sessions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for (id, asked) in std::mem::take(&mut self.connect_sessions.pending) {
            let Some(view) = self.sessions.get(&id).cloned() else {
                continue;
            };
            let (own, connected) = {
                let view = view.read(cx);
                (
                    view.summary.cwd.clone(),
                    view.settings.connected_project.clone(),
                )
            };
            let project = match app::connect_target(&asked, &self.workspace.projects, &own) {
                Ok(project) => project.clone(),
                Err(error) => {
                    view.update(cx, |view, cx| view.connect_session_refused(error, cx));
                    continue;
                }
            };
            let same = |a: &str, b: &str| {
                monocode_core::files::path_key(a) == monocode_core::files::path_key(b)
            };
            // Asked once for a thread and project; a later message there goes on.
            if connected.as_deref().is_some_and(|old| same(old, &project)) {
                view.update(cx, |view, cx| {
                    view.connect_session_confirmed(asked, project, cx)
                });
                continue;
            }
            let mut detail = format!(
                "The agent in this session will be able to list, read and message sessions in {project}."
            );
            if let Some(old) = connected {
                detail.push_str(&format!(" This replaces its connection to {old}."));
            }
            let answer = window.prompt(
                gpui::PromptLevel::Warning,
                "Connect this session to another project?",
                Some(&detail),
                &["Connect", "Cancel"],
                cx,
            );
            cx.spawn(async move |_, cx| {
                if answer.await == Ok(0) {
                    let _ = view.update(cx, |view, cx| {
                        view.connect_session_confirmed(asked, project, cx)
                    });
                }
            })
            .detach();
        }
    }
    /// Hand a messaged session's answer to the thread that asked, once its
    /// turn is over.
    pub(super) fn connect_session_changed(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(owed) = self.connect_sessions.replies.get(&id) else {
            return;
        };
        let Some(view) = self.sessions.get(&id) else {
            return;
        };
        let view = view.read(cx);
        if view.external_submission_pending() {
            return;
        }
        let started = view.submission_generation != owed.generation;
        let message = app::connected_reply(
            id,
            &view.summary.title,
            &view.summary.cwd,
            &view.connected_reply_text(cx),
        );
        let Some(owed) = self.connect_sessions.replies.remove(&id) else {
            return;
        };
        // A message that never became a turn has no answer to hand over.
        if !started {
            return;
        }
        if let Some(caller) = self.ensure_session(owed.caller, cx) {
            caller.update(cx, |caller, cx| caller.deliver_connected_reply(message, cx));
        }
    }
}
