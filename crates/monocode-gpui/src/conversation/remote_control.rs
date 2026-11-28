//! Claude Code's Remote Control for a conversation: `/rc` turns it on, the
//! link and its code open the conversation on claude.ai and in the Claude
//! phone app, and a turn started there is followed here like one of our own.
//!
//! The conversation only holds the wish (`settings.remote_control`) and what
//! the provider last told of the session. The process is asked by the next
//! turn, or by a silent turn of its own when none runs.
use super::*;
use monocode_core::agent::{RemoteControl, RemoteTurn};
use monocode_core::provider::{RemoteEvent, RemoteSession};
use std::time::{Duration, Instant};

const EMERALD: u32 = 0x34d399;
const AMBER: u32 = 0xfbbf24;
const QR_SIDE: f32 = 132.;

/// What the composer shows when somebody's message did not come with the turn.
const UNSEEN_PROMPT: &str = "(Message sent over Remote Control)";

#[derive(Default)]
pub(super) struct State {
    /// The session the provider last opened; kept while the wish stands so a
    /// replaced process takes it up again.
    session: Option<RemoteSession>,
    /// Whether a process holds the session now.
    live: bool,
    error: Option<String>,
    /// The link and its code are shown.
    open: bool,
    copied: bool,
    /// The last silent turn, so a process that keeps failing is not asked in
    /// a loop.
    asked: Option<Instant>,
    qr: Option<(String, Arc<Qr>)>,
}

/// A QR code's modules, row by row, without the quiet zone.
pub(super) struct Qr {
    width: usize,
    dark: Vec<bool>,
}

/// Low error correction keeps the modules large for a phone's camera.
fn qr(text: &str) -> Option<Qr> {
    let code =
        qrcode::QrCode::with_error_correction_level(text.as_bytes(), qrcode::EcLevel::L).ok()?;
    Some(Qr {
        width: code.width(),
        dark: code
            .to_colors()
            .into_iter()
            .map(|color| color == qrcode::Color::Dark)
            .collect(),
    })
}

/// A module edge on a device pixel, so cameras see crisp ink.
fn qr_edge(index: usize, modules: usize, side: f32, scale: f32) -> f32 {
    (index as f32 * side * scale / modules as f32).round() / scale
}

/// Dark modules on the white tile behind, with a two-module quiet zone.
fn qr_canvas(qr: Arc<Qr>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let modules = qr.width + 4;
            let side = bounds.size.width.min(bounds.size.height).as_f32();
            let scale = window.scale_factor();
            let origin = gpui::point(
                px((bounds.origin.x.as_f32() * scale).round() / scale),
                px((bounds.origin.y.as_f32() * scale).round() / scale),
            );
            for (y, row) in qr.dark.chunks(qr.width).enumerate() {
                let top = qr_edge(y + 2, modules, side, scale);
                let bottom = qr_edge(y + 3, modules, side, scale);
                let mut x = 0;
                while x < row.len() {
                    if !row[x] {
                        x += 1;
                        continue;
                    }
                    let start = x;
                    while x < row.len() && row[x] {
                        x += 1;
                    }
                    let left = qr_edge(start + 2, modules, side, scale);
                    let right = qr_edge(x + 2, modules, side, scale);
                    window.paint_quad(gpui::fill(
                        gpui::Bounds::new(
                            origin + gpui::point(px(left), px(top)),
                            gpui::size(px(right - left), px(bottom - top)),
                        ),
                        gpui::rgb(0x000000),
                    ));
                }
            }
        },
    )
    .size_full()
}

impl Conversation {
    /// Why this conversation cannot be reached over Remote Control, if it
    /// cannot.
    fn remote_control_unavailable(&self) -> Option<&'static str> {
        if Kind::from_id(&self.summary.provider) != Kind::Claude {
            Some("Remote Control needs a Claude Code conversation.")
        } else if self.settings.mono.is_some() {
            Some("Remote Control is not available here.")
        } else {
            None
        }
    }

    pub(crate) fn remote_control_on(&self) -> bool {
        self.settings.remote_control.is_some()
    }

    /// `/rc` and `/remote-control`: turn it on, or show the link again.
    pub(super) fn remote_control_command(&mut self, cx: &mut Context<Self>) {
        if let Some(reason) = self.remote_control_unavailable() {
            self.status = reason.into();
            cx.notify();
            return;
        }
        self.input.update(cx, |input, cx| {
            input.take(cx);
        });
        self.completion
            .update(cx, |completion, cx| completion.dismiss(cx));
        self.remote_control.open = true;
        if !self.remote_control_on() {
            self.set_remote_control(true, cx);
        }
        cx.notify();
    }

    pub(crate) fn set_remote_control(&mut self, on: bool, cx: &mut Context<Self>) {
        if on == self.remote_control_on() {
            return;
        }
        self.remote_control.error = None;
        self.remote_control.asked = None;
        if on {
            let title = self.summary.title.trim();
            self.settings.remote_control = Some(RemoteControl {
                name: if title.is_empty() {
                    "SOCode".into()
                } else {
                    title.to_owned()
                },
                reattach: None,
            });
        } else {
            self.settings.remote_control = None;
            self.remote_control.session = None;
            self.remote_control.open = false;
        }
        self.remote_control_ensure(cx);
        cx.notify();
    }

    /// Ask the process, in a silent turn, when it is not as the conversation
    /// wants and no turn runs that will ask it anyway.
    pub(super) fn remote_control_ensure(&mut self, cx: &mut Context<Self>) {
        let live = monocode_core::provider::remote_control_live(self.summary.id);
        self.remote_control.live = live;
        if self.remote_control_on() == live
            || self.remote_control_unavailable().is_some()
            || self.busy
            || self.stopping
            || self.account_switching
            || self.preparing_worktree
            || self.settings.pending_provider_switch.is_some()
            || self.settings.worktree_removed
            // A conversation that has not begun has no Claude session to
            // reach: its first turn turns Remote Control on.
            || self.summary.provider_id.is_none()
            || self
                .remote_control
                .asked
                .is_some_and(|at| at.elapsed() < Duration::from_secs(20))
        {
            return;
        }
        if !self.history_ready() {
            self.defer_history_action(|this, cx| this.remote_control_ensure(cx), cx);
            return;
        }
        self.remote_control.asked = Some(Instant::now());
        self.remote_turn(RemoteTurn::Sync, String::new(), cx);
    }

    fn remote_turn(&mut self, turn: RemoteTurn, prompt: String, cx: &mut Context<Self>) {
        self.settings.remote_turn = turn;
        self.launch_prompt(prompt, cx);
        self.settings.remote_turn = RemoteTurn::None;
        if turn == RemoteTurn::Sync && self.busy {
            // Nothing was answered: no sound, no notification.
            self.notification_cancelled = true;
        }
    }

    /// What the provider tells of this conversation's Remote Control.
    pub(crate) fn remote_control_event(&mut self, event: RemoteEvent, cx: &mut Context<Self>) {
        match event {
            RemoteEvent::Opened { session, .. } => {
                if let Some(wish) = &mut self.settings.remote_control {
                    wish.reattach = Some(session.id.clone());
                }
                self.remote_control.session = Some(session);
                self.remote_control.live = true;
                self.remote_control.error = None;
            }
            RemoteEvent::Off { .. } => {
                self.remote_control.live = false;
            }
            RemoteEvent::Failed { error, .. } => {
                self.settings.remote_control = None;
                self.remote_control.session = None;
                self.remote_control.live = false;
                self.remote_control.error = Some(error);
                self.remote_control.open = true;
            }
            RemoteEvent::Ended { .. } => {
                // Its replacement may be up already.
                self.remote_control.live =
                    monocode_core::provider::remote_control_live(self.summary.id);
                if !self.remote_control.live {
                    self.remote_control_ensure(cx);
                }
            }
            RemoteEvent::Turn { prompt, .. } => self.remote_control_turn(prompt, cx),
        }
        cx.emit(SessionChanged);
        cx.notify();
    }

    /// Follow a turn somebody started over Remote Control. The provider says
    /// so again every few seconds until the turn is followed, so a moment in
    /// which this conversation cannot is simply left.
    fn remote_control_turn(&mut self, prompt: Option<String>, cx: &mut Context<Self>) {
        if self.busy
            || self.stopping
            || self.account_switching
            || self.remote_control_unavailable().is_some()
        {
            return;
        }
        if !self.history_ready() {
            self.defer_history_action(move |this, cx| this.remote_control_turn(prompt, cx), cx);
            return;
        }
        if !self.remote_control_on() {
            // The process was left reachable by a view of this conversation
            // that is gone: keep it so, or the turn's end would turn it off.
            self.settings.remote_control = Some(RemoteControl {
                name: self.summary.title.clone(),
                reattach: None,
            });
            self.remote_control.live = true;
        }
        self.remote_turn(
            RemoteTurn::Attach,
            prompt.unwrap_or_else(|| UNSEEN_PROMPT.into()),
            cx,
        );
    }

    fn remote_control_qr(&mut self, url: &str) -> Option<Arc<Qr>> {
        if let Some((cached, qr)) = &self.remote_control.qr
            && cached == url
        {
            return Some(qr.clone());
        }
        let made = Arc::new(qr(url)?);
        self.remote_control.qr = Some((url.to_owned(), made.clone()));
        Some(made)
    }

    /// The strip above the composer while Remote Control is on, with the
    /// link and its code when asked for.
    pub(super) fn remote_control_notice(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let on = self.remote_control_on();
        let error = self.remote_control.error.clone();
        if !on && error.is_none() {
            return None;
        }
        let live = on && self.remote_control.live;
        let open = self.remote_control.open;
        let url = self
            .remote_control
            .session
            .as_ref()
            .map(|session| session.url.clone())
            .filter(|url| on && !url.is_empty());
        let waiting_for_first_turn = on && !live && self.summary.provider_id.is_none();
        let (dot, label): (gpui::Hsla, SharedString) = if let Some(error) = &error {
            (
                gpui::rgb(AMBER).into(),
                format!("Remote Control could not start: {error}").into(),
            )
        } else if live {
            (gpui::rgb(EMERALD).into(), "Remote Control is on".into())
        } else if waiting_for_first_turn {
            (
                gpui::rgb(AMBER).into(),
                "Remote Control starts with your first message".into(),
            )
        } else {
            (
                gpui::rgb(AMBER).into(),
                "Remote Control is connecting…".into(),
            )
        };
        let header = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().size(px(8.)).flex_shrink_0().rounded_full().bg(dot))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .when(on && url.is_some(), |d| {
                d.child(
                    crate::settings::widgets::secondary_button(
                        "remote-control-toggle-link",
                        if open { "Hide link" } else { "Show link" },
                        false,
                        false,
                    )
                    .child(if open { "Hide link" } else { "Show link" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.remote_control.open = !this.remote_control.open;
                        this.remote_control.copied = false;
                        cx.notify();
                    })),
                )
            })
            .child(if on {
                crate::settings::widgets::secondary_button(
                    "remote-control-off",
                    "Turn off",
                    false,
                    false,
                )
                .child("Turn off")
                .on_click(cx.listener(|this, _, _, cx| this.set_remote_control(false, cx)))
            } else {
                crate::settings::widgets::secondary_button(
                    "remote-control-dismiss",
                    "Dismiss",
                    false,
                    false,
                )
                .child("Dismiss")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.remote_control.error = None;
                    this.remote_control.open = false;
                    cx.notify();
                }))
            });
        let details = url.filter(|_| open).map(|url| {
            let code = self.remote_control_qr(&url);
            let copied = self.remote_control.copied;
            let (copy_url, open_url) = (url.clone(), url.clone());
            div()
                .mt_3()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .id("remote-control-code")
                        .debug_selector(|| "remote-control-code".into())
                        .role(Role::Image)
                        .aria_label("Scan to open this conversation in the Claude app")
                        .size(px(QR_SIDE))
                        .flex_shrink_0()
                        .rounded_lg()
                        .bg(gpui::rgb(0xffffff))
                        .p(px(6.))
                        .when_some(code, |d, code| d.child(qr_canvas(code))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(div().text_color(content(0.7)).child(
                            "Scan the code with your phone, or open the link on claude.ai \
                                 or in the Claude app, signed in to the same account. Turns \
                                 started there run on this computer.",
                        ))
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(content(0.55))
                                .truncate()
                                .child(url),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    crate::settings::widgets::secondary_button(
                                        "remote-control-copy",
                                        "Copy link",
                                        false,
                                        false,
                                    )
                                    .child(if copied { "Copied" } else { "Copy link" })
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                                copy_url.clone(),
                                            ));
                                            this.remote_control.copied = true;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    crate::settings::widgets::secondary_button(
                                        "remote-control-open",
                                        "Open in browser",
                                        false,
                                        false,
                                    )
                                    .child("Open in browser")
                                    .on_click(move |_, _, cx| cx.open_url(&open_url)),
                                ),
                        ),
                )
        });
        Some(
            div()
                .id("remote-control-notice")
                .debug_selector(|| "remote-control-notice".into())
                .mx_2()
                .mb_2()
                .p_3()
                .rounded_lg()
                .bg(content(0.04))
                .text_size(px(13.))
                .child(header)
                .children(details)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::locked;
    use gpui::TestAppContext;
    use std::path::Path;

    #[gpui::test]
    fn rc_turns_it_on_and_the_opened_session_shows_its_link_and_code(cx: &mut TestAppContext) {
        let store = Arc::new(std::sync::Mutex::new(
            monocode_core::store::Store::open(Path::new(":memory:")).unwrap(),
        ));
        // A conversation that has not begun: nothing is asked of a provider.
        let summary = locked(&store)
            .unwrap()
            .create("claude", "/fixture")
            .unwrap();
        let id = summary.id;
        let window = cx.update(|cx| {
            crate::accounts::install(store.clone(), cx);
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| {
                    let mut view = Conversation::new(summary, store, cx);
                    view.loaded = true;
                    view
                })
            })
            .unwrap()
        });
        let visual = &mut gpui::VisualTestContext::from_window(window.into(), cx);
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("remote-control-notice").is_none());

        window
            .update(visual, |view, _, cx| {
                view.input
                    .update(cx, |input, cx| input.set_text("/rc".into(), cx));
                assert!(view.handle_local_command(cx));
                assert!(view.remote_control_on());
                assert!(!view.busy, "its first turn turns Remote Control on");
                assert!(view.input.read(cx).content.is_empty());
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(visual.debug_bounds("remote-control-notice").is_some());
        assert!(
            visual.debug_bounds("remote-control-code").is_none(),
            "no link before a process opened the session"
        );

        window
            .update(visual, |view, _, cx| {
                view.remote_control_event(
                    RemoteEvent::Opened {
                        owner: id,
                        session: RemoteSession {
                            url: "https://claude.ai/code/session_1".into(),
                            id: "cse_1".into(),
                        },
                    },
                    cx,
                );
                assert_eq!(
                    view.settings
                        .remote_control
                        .as_ref()
                        .unwrap()
                        .reattach
                        .as_deref(),
                    Some("cse_1"),
                    "a replaced process takes the same session up"
                );
            })
            .unwrap();
        visual.refresh().unwrap();
        let code = visual.debug_bounds("remote-control-code").unwrap();
        assert_eq!(code.size, gpui::size(px(QR_SIDE), px(QR_SIDE)));

        window
            .update(visual, |view, _, cx| {
                view.remote_control_event(
                    RemoteEvent::Failed {
                        owner: id,
                        error: "Remote Control needs a claude.ai sign-in".into(),
                    },
                    cx,
                );
                assert!(!view.remote_control_on());
            })
            .unwrap();
        visual.refresh().unwrap();
        assert!(
            visual.debug_bounds("remote-control-notice").is_some(),
            "the reason stays until dismissed"
        );
        assert!(visual.debug_bounds("remote-control-code").is_none());
    }

    #[gpui::test]
    fn other_providers_are_told_why_not(cx: &mut TestAppContext) {
        let store = Arc::new(std::sync::Mutex::new(
            monocode_core::store::Store::open(Path::new(":memory:")).unwrap(),
        ));
        let summary = locked(&store).unwrap().create("codex", "/fixture").unwrap();
        let window = cx.update(|cx| {
            crate::accounts::install(store.clone(), cx);
            cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| {
                    let mut view = Conversation::new(summary, store, cx);
                    view.loaded = true;
                    view
                })
            })
            .unwrap()
        });
        window
            .update(cx, |view, _, cx| {
                view.input
                    .update(cx, |input, cx| input.set_text("/remote-control".into(), cx));
                assert!(view.handle_local_command(cx));
                assert!(!view.remote_control_on());
                assert_eq!(
                    view.status,
                    "Remote Control needs a Claude Code conversation."
                );
            })
            .unwrap();
    }

    #[test]
    fn a_session_link_fits_a_code_a_phone_reads() {
        let code = qr("https://claude.ai/code/session_011ZzPioye6vmRLfk1UTmCUe").unwrap();
        assert_eq!(code.dark.len(), code.width * code.width);
        assert!(
            code.width <= 37,
            "large modules at this size: {}",
            code.width
        );
        // The finder pattern's corner.
        assert!(code.dark[0]);
    }
}
