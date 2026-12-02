//! The composer's /connectsession command: the shell confirms the project
//! with the user before the thread may reach that project's sessions.
use super::*;

/// The composer asks to connect this thread to the project named.
pub(crate) struct ConnectSession(pub(crate) String);

impl Conversation {
    /// Whether the composer's message waits for the shell's confirmation.
    pub(super) fn request_connect_session(&mut self, cx: &mut Context<Self>) -> bool {
        let content = self.input.read(cx).content.clone();
        let Some((project, _)) = monocode_core::composer::connect_session(&content) else {
            self.connect_confirmed = None;
            return false;
        };
        if self
            .connect_confirmed
            .as_ref()
            .is_some_and(|(asked, _)| asked == project)
        {
            return false;
        }
        self.connect_confirmed = None;
        self.completion
            .update(cx, |completion, cx| completion.dismiss(cx));
        cx.emit(ConnectSession(project.to_owned()));
        true
    }
    /// The user confirmed `path` for the project the composer names as `asked`.
    pub(crate) fn connect_session_confirmed(
        &mut self,
        asked: String,
        path: String,
        cx: &mut Context<Self>,
    ) {
        self.connect_confirmed = Some((asked, path));
        self.send(cx);
    }
    pub(crate) fn connect_session_refused(&mut self, reason: String, cx: &mut Context<Self>) {
        self.connect_confirmed = None;
        self.status = reason.into();
        cx.notify();
    }
    /// Take a confirmed /connectsession off the message being sent and grant
    /// this thread its project.
    pub(super) fn consume_connect_command(
        &mut self,
        text: String,
        cx: &mut Context<Self>,
    ) -> String {
        let Some((_, path)) = self.connect_confirmed.take() else {
            return text;
        };
        let Some((_, rest)) = monocode_core::composer::connect_session(&text) else {
            return text;
        };
        let rest = rest.to_owned();
        self.settings.connected_project = Some(path);
        self.save_settings(cx);
        if rest.is_empty() {
            "List the sessions of the connected project.".into()
        } else {
            rest
        }
    }
    /// What this session answered to the message a connected thread sent it.
    pub(crate) fn connected_reply_text(&self, cx: &gpui::App) -> String {
        let rows = self.transcript.read(cx).source_rows();
        let start = rows.iter().rposition(|row| row.role == "user").unwrap_or(0);
        monocode_core::response::final_prose(&rows[start..])
    }
    /// A connected session's reply starts a turn here when this thread is
    /// idle, and otherwise joins its follow-ups without touching the composer.
    pub(crate) fn deliver_connected_reply(&mut self, message: String, cx: &mut Context<Self>) {
        if !self.history_ready() || self.stopping {
            self.defer_history_action(
                move |this, cx| this.deliver_connected_reply(message, cx),
                cx,
            );
            return;
        }
        if self.ready_for_external(cx)
            && !self.has_saved_draft()
            && self.follow_ups.state.messages.is_empty()
        {
            self.install_transfer(self.settings.clone(), Some(message), cx);
            return;
        }
        // The files being attached belong to the message being written.
        let attachments = std::mem::take(&mut self.attachments);
        self.enqueue_follow_up(message, None, cx);
        self.attachments = attachments;
        self.pump_follow_ups(cx);
    }
}

#[cfg(test)]
impl Conversation {
    /// A running turn that takes no follow-up yet: one sent now stays queued.
    pub(crate) fn start_mock_unready_turn(&mut self) {
        self.busy = true;
        self.follow_ups.ready = false;
    }
    /// Send what the composer holds, as Enter does.
    pub(crate) fn submit_for_test(&mut self, cx: &mut Context<Self>) {
        self.send(cx);
    }
    pub(crate) fn queued_follow_ups(&self) -> Vec<String> {
        self.follow_ups
            .state
            .messages
            .iter()
            .map(|message| message.text.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use monocode_core::store::Store;
    use std::sync::Mutex;

    fn conversation(cx: &mut TestAppContext) -> gpui::WindowHandle<Conversation> {
        let store = Store::open(Path::new(":memory:")).unwrap();
        // The turn fails at startup, without ever launching a real provider.
        let mut summary = store.create("codex", "/missing/connect-project").unwrap();
        summary.provider = "fixture".into();
        cx.update(|cx| {
            input::bind(cx);
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| {
                    let mut view = Conversation::new(summary, Arc::new(Mutex::new(store)), cx);
                    view.loaded = true;
                    view
                })
            })
            .unwrap()
        })
    }

    #[gpui::test]
    fn connectsession_waits_for_the_confirmation_and_then_grants_the_project(
        cx: &mut TestAppContext,
    ) {
        let window = conversation(cx);
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = asked.clone();
        let _events = window
            .update(cx, |_, _, cx| {
                cx.subscribe(&cx.entity(), move |_, _, event: &ConnectSession, _| {
                    seen.borrow_mut().push(event.0.clone())
                })
            })
            .unwrap();
        window
            .update(cx, |view, _, cx| {
                view.input.update(cx, |input, cx| {
                    input.set_text("/connectsession frontend Ask for the schema".into(), cx)
                });
                view.send(cx);
                // Nothing is sent or granted before the user answers.
                assert!(!view.busy);
                assert!(view.settings.connected_project.is_none());
                assert_eq!(
                    view.input.read(cx).content,
                    "/connectsession frontend Ask for the schema"
                );
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(*asked.borrow(), ["frontend"]);
        window
            .update(cx, |view, _, cx| {
                // A confirmation for another name does not cover this message.
                view.connect_confirmed = Some(("backend".into(), "/work/backend".into()));
                view.send(cx);
                assert!(!view.busy);
                assert!(view.settings.connected_project.is_none());
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(*asked.borrow(), ["frontend", "frontend"]);
        window
            .update(cx, |view, _, cx| {
                view.connect_session_confirmed("frontend".into(), "/work/frontend".into(), cx);
                assert!(view.busy);
                assert_eq!(
                    view.settings.connected_project.as_deref(),
                    Some("/work/frontend")
                );
                assert!(view.input.read(cx).content.is_empty());
                // The agent is sent the request, not the command.
                assert_eq!(
                    view.transcript.read(cx).source_rows()[0].text,
                    "Ask for the schema"
                );
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_refused_connectsession_keeps_the_message_and_says_why(cx: &mut TestAppContext) {
        let window = conversation(cx);
        window
            .update(cx, |view, _, cx| {
                view.input.update(cx, |input, cx| {
                    input.set_text("/connectsession nowhere Hello".into(), cx)
                });
                view.send(cx);
                view.connect_session_refused("No open project is named nowhere.".into(), cx);
                assert_eq!(view.status, "No open project is named nowhere.");
                assert_eq!(view.input.read(cx).content, "/connectsession nowhere Hello");
                assert!(!view.busy && view.settings.connected_project.is_none());
            })
            .unwrap();
    }

    #[gpui::test]
    fn a_reply_to_a_busy_thread_queues_without_touching_its_composer(cx: &mut TestAppContext) {
        let window = conversation(cx);
        window
            .update(cx, |view, _, cx| {
                let attachment = std::path::PathBuf::from("/missing/draft.png");
                view.attachments.push(attachment.clone());
                view.input
                    .update(cx, |input, cx| input.set_text("my own draft".into(), cx));
                view.start_mock_unready_turn();
                view.deliver_connected_reply("[Reply from session 7]\n\nDone".into(), cx);
                assert_eq!(view.queued_follow_ups(), ["[Reply from session 7]\n\nDone"]);
                assert_eq!(view.input.read(cx).content, "my own draft");
                assert_eq!(view.attachments, [attachment]);
            })
            .unwrap();
    }
}
