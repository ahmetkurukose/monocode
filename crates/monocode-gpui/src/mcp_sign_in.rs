//! Signing in to an MCP server: what Claude Code's `/mcp` → Authenticate
//! does in its terminal, as a dialog. The provider's CLI runs on a PTY of its
//! own (`monocode_core::mcp::login`), opens the browser and waits for the
//! redirect; the dialog shows the link, takes a pasted redirect when the
//! browser cannot reach the CLI, and reports how it ended.
use crate::{
    input::{self, Input},
    modal,
    theme::*,
};
use gpui::{
    ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, Role, SharedString,
    Subscription, Task, Window, div, prelude::*, px, rgb,
};
use monocode_core::mcp::login::{Login, LoginEvent};
use std::sync::Arc;

pub(crate) enum McpSignInEvent {
    Close,
    /// Signed in; MCP status and warm agents are already refreshed.
    SignedIn,
}

enum Phase {
    Starting,
    Waiting,
    Done,
    Failed(String),
}

pub(crate) struct McpSignIn {
    name: String,
    phase: Phase,
    url: Option<String>,
    awaiting_redirect: bool,
    show_paste: bool,
    copied: bool,
    paste_error: Option<String>,
    redirect: Entity<Input>,
    login: Option<Arc<Login>>,
    focus: FocusHandle,
    _task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<McpSignInEvent> for McpSignIn {}
impl Focusable for McpSignIn {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl McpSignIn {
    pub(crate) fn new(cwd: String, provider: String, name: String, cx: &mut Context<Self>) -> Self {
        let redirect = cx.new(|cx| {
            let mut input = Input::field(
                "Redirect URL".to_owned(),
                "http://localhost:…/callback?code=…".to_owned(),
                content(0.35),
                cx,
            );
            input.set_font_size(12.);
            input
        });
        let subscriptions = vec![
            cx.subscribe(&redirect, |this, _, _: &input::Submitted, cx| {
                this.submit_redirect(cx)
            }),
        ];
        let mut this = Self {
            name,
            phase: Phase::Starting,
            url: None,
            awaiting_redirect: false,
            show_paste: false,
            copied: false,
            paste_error: None,
            redirect,
            login: None,
            focus: cx.focus_handle(),
            _task: None,
            _subscriptions: subscriptions,
        };
        this.start(cwd, provider, cx);
        this
    }

    fn start(&mut self, cwd: String, provider: String, cx: &mut Context<Self>) {
        let name = self.name.clone();
        let work = cx.background_executor().spawn({
            let (cwd, provider, name) = (cwd.clone(), provider.clone(), name.clone());
            async move { monocode_core::mcp::login::start(&cwd, &provider, &name) }
        });
        self._task = Some(cx.spawn(async move |this, cx| {
            let login = match work.await {
                Ok(login) => Arc::new(login),
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        this.phase = Phase::Failed(error);
                        cx.notify();
                    });
                    return;
                }
            };
            if this
                .update(cx, |this, cx| {
                    this.login = Some(login.clone());
                    this.phase = Phase::Waiting;
                    cx.notify();
                })
                .is_err()
            {
                return;
            }
            while let Some(event) = login.next().await {
                let finished = matches!(event, LoginEvent::Finished(_));
                let applied = this.update(cx, |this, cx| {
                    match event {
                        LoginEvent::Url(url) => this.url = Some(url),
                        LoginEvent::AwaitingRedirect => this.awaiting_redirect = true,
                        LoginEvent::Finished(Ok(())) => {
                            this.phase = Phase::Done;
                            this.login = None;
                            monocode_core::mcp::forget_status();
                            if provider == "claude" {
                                monocode_core::provider::reload_mcp_servers(
                                    monocode_core::provider::Kind::Claude,
                                );
                            }
                            cx.emit(McpSignInEvent::SignedIn);
                        }
                        LoginEvent::Finished(Err(error)) => {
                            this.phase = Phase::Failed(error);
                            this.login = None;
                        }
                    }
                    cx.notify();
                });
                if finished || applied.is_err() {
                    break;
                }
            }
        }));
    }

    fn submit_redirect(&mut self, cx: &mut Context<Self>) {
        let text = self.redirect.read(cx).content.trim().to_owned();
        let Some(login) = &self.login else {
            return;
        };
        match login.submit_redirect(&text) {
            Ok(()) => {
                self.paste_error = None;
                self.redirect
                    .update(cx, |input, cx| input.set_text(String::new(), cx));
            }
            Err(error) => self.paste_error = Some(error),
        }
        cx.notify();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        if let Some(login) = self.login.take() {
            login.cancel();
        }
        cx.emit(McpSignInEvent::Close);
    }

    pub(crate) fn initial_focus(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }

    fn status_line(&self) -> (SharedString, Option<gpui::Hsla>) {
        match &self.phase {
            Phase::Starting => ("Starting sign-in…".into(), None),
            Phase::Waiting if self.url.is_none() => ("Contacting the server…".into(), None),
            Phase::Waiting => (
                "Approve access in your browser. This window updates when you are done.".into(),
                None,
            ),
            Phase::Done => (
                format!(
                    "Signed in to {}. Your next message uses it — no restart needed.",
                    self.name
                )
                .into(),
                Some(rgb(0x4ade80).into()),
            ),
            Phase::Failed(error) => (error.clone().into(), Some(rgb(0xf87171).into())),
        }
    }
}

impl Render for McpSignIn {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let waiting = matches!(self.phase, Phase::Waiting | Phase::Starting);
        let (status, color) = self.status_line();
        let url = self.url.clone();
        let show_paste =
            waiting && self.url.is_some() && (self.show_paste || self.awaiting_redirect);
        let mut body = modal::card_body()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(modal::title(format!("Sign in to {}", self.name)))
                    .child(
                        modal::body("Authorize this MCP server so agents can use its tools.")
                            .text_size(px(12.)),
                    ),
            )
            .child(
                div()
                    .id("mcp-sign-in-status")
                    .debug_selector(|| "mcp-sign-in-status".into())
                    .role(if matches!(self.phase, Phase::Failed(_)) {
                        Role::Alert
                    } else {
                        Role::Status
                    })
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(color.unwrap_or(content(0.75)))
                    .when(waiting, |d| d.child(icon("loader", 13.).flex_shrink_0()))
                    .child(div().flex_1().min_w_0().child(status)),
            );
        if let (true, Some(url)) = (waiting, url.clone()) {
            let open = url.clone();
            let copy = url.clone();
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("mcp-sign-in-url")
                            .debug_selector(|| "mcp-sign-in-url".into())
                            .max_h(px(54.))
                            .overflow_hidden()
                            .p(px(8.))
                            .rounded(px(8.))
                            .bg(content(0.05))
                            .font_family(crate::fonts::mono())
                            .text_size(px(11.))
                            .line_height(px(15.))
                            .text_color(content(0.6))
                            .child(url),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                modal::ghost_button("mcp-sign-in-open", "Open in browser")
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| cx.open_url(&open)),
                            )
                            .child(
                                modal::ghost_button(
                                    "mcp-sign-in-copy",
                                    if self.copied { "Copied" } else { "Copy link" },
                                )
                                .cursor_pointer()
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy.clone(),
                                        ));
                                        this.copied = true;
                                        cx.notify();
                                    },
                                )),
                            )
                            .when(!show_paste, |d| {
                                d.child(
                                    modal::ghost_button(
                                        "mcp-sign-in-paste-toggle",
                                        "Paste redirect URL",
                                    )
                                    .cursor_pointer()
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            this.show_paste = true;
                                            window.focus(
                                                &this.redirect.read(cx).focus_handle(cx),
                                                cx,
                                            );
                                            cx.notify();
                                        },
                                    )),
                                )
                            }),
                    ),
            );
        }
        if show_paste {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_size(px(11.)).text_color(content(0.5)).child(
                        "If the browser shows an error page after you approve, copy \
                                 that page's full address and paste it here.",
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                div()
                                    .debug_selector(|| "mcp-sign-in-redirect".into())
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(32.))
                                    .px(px(10.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(8.))
                                    .border_1()
                                    .border_color(content(0.12))
                                    .bg(content(0.04))
                                    .child(div().flex_1().min_w_0().child(self.redirect.clone())),
                            )
                            .child(
                                modal::ghost_button("mcp-sign-in-submit", "Submit")
                                    .cursor_pointer()
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.submit_redirect(cx)),
                                    ),
                            ),
                    )
                    .when_some(self.paste_error.clone(), |d, error| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(0xf87171))
                                .child(error),
                        )
                    }),
            );
        }
        let done = !waiting;
        body = body.child(modal::actions().mt(px(4.)).child(if done {
            modal::primary_button("mcp-sign-in-close", "Done")
                .debug_selector(|| "mcp-sign-in-close".into())
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
        } else {
            modal::ghost_button("mcp-sign-in-cancel", "Cancel")
                .debug_selector(|| "mcp-sign-in-cancel".into())
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
        }));
        let card = modal::card().w(px(460.)).child(body);
        let entity = cx.weak_entity();
        div()
            .id("mcp-sign-in")
            .debug_selector(|| "mcp-sign-in".into())
            .role(Role::Dialog)
            .aria_label("Sign in to MCP server")
            .absolute()
            .inset_0()
            .track_focus(&self.focus)
            .key_context("McpSignIn")
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.close(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &crate::popover::Cancel, _, cx| {
                cx.stop_propagation();
                this.close(cx);
            }))
            .on_action(cx.listener(|this, _: &crate::shell::DismissMenu, _, cx| {
                cx.stop_propagation();
                this.close(cx);
            }))
            .child(modal::overlay("mcp-sign-in", card, move |_, cx| {
                // A stray click outside must not abandon a sign-in in progress.
                let _ = entity.update(cx, |this, cx| {
                    if !matches!(this.phase, Phase::Waiting | Phase::Starting) {
                        this.close(cx);
                    }
                });
            }))
    }
}
