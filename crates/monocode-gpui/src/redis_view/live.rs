//! Pub/Sub (pattern subscriptions, a message log, publishing) and MONITOR
//! (the server's command stream), each on a connection of its own.

use super::dialogs::FormAction;
use super::*;
use monocode_core::db::redis::decode::{self, Decoder};
use monocode_core::db::redis::live::{Live, LiveEvent};
use std::collections::VecDeque;

const KEEP_MESSAGES: usize = 2_000;
const KEEP_COMMANDS: usize = 5_000;

pub(super) struct Message {
    at: String,
    channel: String,
    pattern: Option<String>,
    text: String,
}

pub(super) struct LiveState {
    patterns: Entity<Input>,
    subscription: Option<(Live, Task<()>)>,
    subscribed_to: String,
    messages: VecDeque<Message>,
    channels: Vec<(String, u64)>,
    monitor: Option<(Live, Task<()>)>,
    commands: VecDeque<String>,
    filter: Entity<Input>,
    error: Option<String>,
}

fn now_text() -> String {
    chrono::Local::now().format("%H:%M:%S%.3f").to_string()
}

impl LiveState {
    pub(super) fn new(cx: &mut Context<RedisView>) -> Self {
        let patterns = cx.new(|cx| {
            let mut input = Input::field(
                "Channels",
                "news.* orders (Enter subscribes)",
                content(0.35),
                cx,
            );
            input.set_font_size(12.5);
            input
        });
        let filter = cx.new(|cx| {
            let mut input = Input::field("Filter", "Show lines containing…", content(0.35), cx);
            input.set_font_size(12.5);
            input
        });
        cx.subscribe(&patterns, |this, _, _: &input::Submitted, cx| {
            this.subscribe(cx)
        })
        .detach();
        cx.subscribe(&filter, |_, _, _: &input::Changed, cx| cx.notify())
            .detach();
        Self {
            patterns,
            subscription: None,
            subscribed_to: String::new(),
            messages: VecDeque::new(),
            channels: Vec::new(),
            monitor: None,
            commands: VecDeque::new(),
            filter,
            error: None,
        }
    }

    pub(super) fn stop_monitor(&mut self) {
        self.monitor = None;
    }

    pub(super) fn stop_all(&mut self) {
        self.subscription = None;
        self.monitor = None;
        self.messages.clear();
        self.commands.clear();
        self.channels.clear();
        self.error = None;
    }
}

impl RedisView {
    pub(super) fn load_channels(&mut self, cx: &mut Context<Self>) {
        let Some(conn) = self.redis() else {
            return;
        };
        let work = async move { conn.redis().expect("a Redis connection").channels("").await };
        self.spawn(cx, work, |this, out, _| match out {
            Ok(channels) => this.live.channels = channels,
            Err(error) => this.live.error = Some(error.message),
        })
        .detach();
    }

    /// Forwards a stream's events to the view, a batch per redraw.
    fn pump(
        &mut self,
        events: async_channel::Receiver<LiveEvent>,
        cx: &mut Context<Self>,
        monitor: bool,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Ok(first) = events.recv().await {
                let mut batch = vec![first];
                while batch.len() < 500 {
                    match events.try_recv() {
                        Ok(event) => batch.push(event),
                        Err(_) => break,
                    }
                }
                let alive = this.update(cx, |this, cx| {
                    for event in batch {
                        this.live_event(event, monitor);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
    }

    fn live_event(&mut self, event: LiveEvent, monitor: bool) {
        match event {
            LiveEvent::Started => self.live.error = None,
            LiveEvent::Message {
                channel,
                pattern,
                payload,
            } => {
                let text = decode::decode(&payload, Decoder::Auto).text;
                self.live.messages.push_front(Message {
                    at: now_text(),
                    channel,
                    pattern,
                    text,
                });
                self.live.messages.truncate(KEEP_MESSAGES);
            }
            LiveEvent::Command(line) => {
                self.live.commands.push_front(line);
                self.live.commands.truncate(KEEP_COMMANDS);
            }
            LiveEvent::Error(message) => self.live.error = Some(message),
            LiveEvent::Ended => {
                if monitor {
                    self.live.monitor = None;
                } else {
                    self.live.subscription = None;
                }
            }
        }
    }

    pub(super) fn subscribe(&mut self, cx: &mut Context<Self>) {
        let Some(conn) = self.redis() else {
            return;
        };
        let text = self.live.patterns.read(cx).content.trim().to_owned();
        let patterns: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
        if patterns.is_empty() {
            self.say("Name a channel or a pattern such as news.*", true);
            return;
        }
        self.live.subscription = None;
        let (tx, rx) = async_channel::unbounded();
        match conn
            .redis()
            .expect("a Redis connection")
            .subscribe(patterns, tx)
        {
            Ok(live) => {
                let task = self.pump(rx, cx, false);
                self.live.subscription = Some((live, task));
                self.live.subscribed_to = text;
            }
            Err(error) => self.live.error = Some(error.message),
        }
        cx.notify();
    }

    fn toggle_monitor(&mut self, cx: &mut Context<Self>) {
        if self.live.monitor.take().is_some() {
            cx.notify();
            return;
        }
        let Some(conn) = self.redis() else {
            return;
        };
        let (tx, rx) = async_channel::unbounded();
        match conn.redis().expect("a Redis connection").monitor(tx) {
            Ok(live) => {
                let task = self.pump(rx, cx, true);
                self.live.monitor = Some((live, task));
            }
            Err(error) => self.live.error = Some(error.message),
        }
        cx.notify();
    }

    fn input_box(input: &Entity<Input>, width: f32) -> AnyElement {
        div()
            .w(px(width))
            .rounded(px(6.))
            .border_1()
            .border_color(content(0.12))
            .bg(content(0.04))
            .px_2()
            .py(px(4.))
            .child(input.clone())
            .into_any_element()
    }

    pub(super) fn pubsub_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let listening = self.live.subscription.is_some();
        let channels = self.live.channels.clone();
        let messages: Vec<(usize, String, String, Option<String>, String)> = self
            .live
            .messages
            .iter()
            .enumerate()
            .map(|(i, m)| {
                (
                    i,
                    m.at.clone(),
                    m.channel.clone(),
                    m.pattern.clone(),
                    m.text.clone(),
                )
            })
            .collect();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .child(
                div()
                    .w(px(240.))
                    .flex_shrink_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .border_r_1()
                    .border_color(content(0.07))
                    .child(
                        div()
                            .px(px(12.))
                            .py(px(10.))
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(content(0.6))
                                    .child(format!("{} active channels", channels.len())),
                            )
                            .child(
                                icon_button("redis-channels-refresh", "Refresh channels", "refresh-cw")
                                    .size(px(24.))
                                    .on_click(cx.listener(|this, _, _, cx| this.load_channels(cx))),
                            ),
                    )
                    .child(
                        div()
                            .id("redis-channels")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .children(channels.into_iter().enumerate().map(|(i, (name, subscribers))| {
                                let pick = name.clone();
                                div()
                                    .id(("redis-channel", i))
                                    .h(px(24.))
                                    .px(px(12.))
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .cursor_pointer()
                                    .text_size(px(12.))
                                    .hover(|s| s.bg(content(0.06)))
                                    .child(div().flex_1().truncate().font_family("monospace").child(name))
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(content(0.4))
                                            .child(subscribers.to_string()),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.live
                                            .patterns
                                            .update(cx, |input, cx| input.set_text(pick.clone(), cx));
                                        this.subscribe(cx);
                                    }))
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(8.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(Self::input_box(&self.live.patterns, 300.))
                            .child(if listening {
                                small_button("redis-unsubscribe", "Stop")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.live.subscription = None;
                                        cx.notify();
                                    }))
                                    .into_any_element()
                            } else {
                                small_button("redis-subscribe", "Subscribe")
                                    .on_click(cx.listener(|this, _, _, cx| this.subscribe(cx)))
                                    .into_any_element()
                            })
                            .when(listening, |d| {
                                d.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(rgb(0x4ade80))
                                        .child(format!("listening to {}", self.live.subscribed_to)),
                                )
                            })
                            .child(div().flex_1())
                            .child(small_button("redis-messages-clear", "Clear").on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.live.messages.clear();
                                    cx.notify();
                                },
                            )))
                            .when(self.writable(), |d| {
                                d.child(small_button("redis-publish", "Publish…").on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.open_form(
                                            "Publish a message".into(),
                                            "PUBLISH: subscribers get it at once; it is not stored.".into(),
                                            vec![("Channel", String::new(), false), ("Message", String::new(), true)],
                                            FormAction::Publish,
                                            window,
                                            cx,
                                        )
                                    },
                                )))
                            }),
                    )
                    .when_some(self.live.error.clone(), |d, e| {
                        d.child(div().px(px(14.)).text_size(px(12.)).text_color(rgb(0xf87171)).child(e))
                    })
                    .child(
                        div()
                            .id("redis-messages")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .when(messages.is_empty(), |d| {
                                d.child(
                                    div()
                                        .p(px(14.))
                                        .text_size(px(12.5))
                                        .text_color(content(0.4))
                                        .child(if listening {
                                            "Waiting for messages…"
                                        } else {
                                            "Subscribe to see messages as they are published."
                                        }),
                                )
                            })
                            .children(messages.into_iter().map(|(i, at, channel, pattern, text)| {
                                let full = text.clone();
                                let title = format!("Message on {channel}");
                                div()
                                    .id(("redis-message", i))
                                    .min_h(px(24.))
                                    .px(px(14.))
                                    .py(px(2.))
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .cursor_pointer()
                                    .text_size(px(12.))
                                    .hover(|s| s.bg(content(0.05)))
                                    .child(div().w(px(90.)).text_color(content(0.45)).child(at))
                                    .child(
                                        div()
                                            .w(px(180.))
                                            .truncate()
                                            .font_family("monospace")
                                            .child(match pattern {
                                                Some(p) if p != channel => format!("{channel} ({p})"),
                                                _ => channel,
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .font_family("monospace")
                                            .text_color(content(0.75))
                                            .child(text.replace('\n', " ")),
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.preview = Some((title.clone(), full.clone()));
                                        cx.notify();
                                    }))
                            })),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn monitor_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let running = self.live.monitor.is_some();
        let filter = self.live.filter.read(cx).content.trim().to_lowercase();
        let lines: Vec<String> = self
            .live
            .commands
            .iter()
            .filter(|l| filter.is_empty() || l.to_lowercase().contains(&filter))
            .take(1_000)
            .cloned()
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
                    .child(
                        small_button(
                            "redis-monitor-toggle",
                            if running { "Stop" } else { "Start MONITOR" },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_monitor(cx))),
                    )
                    .child(Self::input_box(&self.live.filter, 260.))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(content(0.5))
                            .child(format!("{} commands kept", self.live.commands.len())),
                    )
                    .child(div().flex_1())
                    .child(
                        small_button("redis-monitor-clear", "Clear").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.live.commands.clear();
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(
                div()
                    .px(px(14.))
                    .pb(px(6.))
                    .text_size(px(11.5))
                    .text_color(rgb(0xfb923c))
                    .child(
                        "MONITOR sends every command the server runs to this app; it can halve a \
                         busy server's throughput. It stops when you leave this page.",
                    ),
            )
            .when_some(self.live.error.clone(), |d, e| {
                d.child(
                    div()
                        .px(px(14.))
                        .text_size(px(12.))
                        .text_color(rgb(0xf87171))
                        .child(e),
                )
            })
            .child(
                div()
                    .id("redis-monitor")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(14.))
                    .font_family("monospace")
                    .text_size(px(11.5))
                    .children(lines.into_iter().map(|line| div().truncate().child(line))),
            )
            .into_any_element()
    }
}
