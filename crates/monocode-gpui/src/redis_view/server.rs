//! The slow log and the connected clients.

use super::*;
use monocode_core::db::redis::browse::SlowEntry;

#[derive(Default)]
pub(super) struct ServerState {
    slow: Vec<SlowEntry>,
    slow_threshold: Option<String>,
    slow_max: Option<String>,
    clients: Vec<Vec<(String, String)>>,
    loading: bool,
    error: Option<String>,
}

/// The columns of the client list worth a glance, with their widths.
const CLIENT_COLUMNS: [(&str, &str, f32); 7] = [
    ("id", "ID", 60.),
    ("addr", "Address", 170.),
    ("name", "Name", 140.),
    ("db", "DB", 40.),
    ("age", "Age s", 70.),
    ("idle", "Idle s", 70.),
    ("cmd", "Last command", 160.),
];

impl RedisView {
    pub(super) fn load_slowlog(&mut self, cx: &mut Context<Self>) {
        let Some(conn) = self.redis() else {
            return;
        };
        self.server.loading = true;
        let work = async move {
            let redis = conn.redis().expect("a Redis connection");
            let entries = redis.slowlog(128).await?;
            let threshold = redis.config_value("slowlog-log-slower-than").await;
            let max = redis.config_value("slowlog-max-len").await;
            Ok::<_, DbError>((entries, threshold, max))
        };
        self.spawn(cx, work, |this, out, _| {
            this.server.loading = false;
            match out {
                Ok((entries, threshold, max)) => {
                    this.server.slow = entries;
                    this.server.slow_threshold = threshold;
                    this.server.slow_max = max;
                    this.server.error = None;
                }
                Err(error) => this.server.error = Some(error.message),
            }
        })
        .detach();
    }

    pub(super) fn load_clients(&mut self, cx: &mut Context<Self>) {
        let Some(conn) = self.redis() else {
            return;
        };
        self.server.loading = true;
        let work = async move { conn.redis().expect("a Redis connection").clients().await };
        self.spawn(cx, work, |this, out, _| {
            this.server.loading = false;
            match out {
                Ok(clients) => {
                    this.server.clients = clients;
                    this.server.error = None;
                }
                Err(error) => this.server.error = Some(error.message),
            }
        })
        .detach();
    }

    fn page_head(&self, title: String, buttons: Vec<AnyElement>) -> gpui::Div {
        div()
            .px(px(14.))
            .py(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(12.5))
                    .text_color(content(0.6))
                    .child(title),
            )
            .child(div().flex_1())
            .children(buttons)
    }

    pub(super) fn slowlog_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let threshold = self
            .server
            .slow_threshold
            .clone()
            .map(|t| format!("commands slower than {t} µs"))
            .unwrap_or_else(|| "slow commands".into());
        let max = self
            .server
            .slow_max
            .clone()
            .map(|m| format!(" · keeps {m}"))
            .unwrap_or_default();
        let mut buttons = vec![
            small_button("redis-slowlog-refresh", "Refresh")
                .on_click(cx.listener(|this, _, _, cx| this.load_slowlog(cx)))
                .into_any_element(),
        ];
        if self.writable() {
            buttons.push(
                small_button("redis-slowlog-reset", "Clear…")
                    .on_click(cx.listener(|this, _, _, cx| this.ask_reset_slowlog(cx)))
                    .into_any_element(),
            );
        }
        let entries = self.server.slow.clone();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.page_head(
                format!("{} entries of {threshold}{max}", entries.len()),
                buttons,
            ))
            .when_some(self.server.error.clone(), |d, e| {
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
                    .h(px(24.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .border_b_1()
                    .border_color(content(0.07))
                    .text_size(px(11.))
                    .text_color(content(0.5))
                    .child(div().w(px(150.)).child("TIME (UTC)"))
                    .child(div().w(px(90.)).child("DURATION"))
                    .child(div().flex_1().child("COMMAND"))
                    .child(div().w(px(170.)).child("CLIENT")),
            )
            .child(
                div()
                    .id("redis-slowlog")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(entries.into_iter().enumerate().map(|(i, e)| {
                        let when = chrono::DateTime::from_timestamp(e.at, 0)
                            .map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string())
                            .unwrap_or_default();
                        let duration = if e.micros >= 1000 {
                            format!("{:.1} ms", e.micros as f64 / 1000.)
                        } else {
                            format!("{} µs", e.micros)
                        };
                        let command = e.command.clone();
                        div()
                            .id(("redis-slow", i))
                            .min_h(px(24.))
                            .px(px(14.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .hover(|s| s.bg(content(0.05)))
                            .child(div().w(px(150.)).text_color(content(0.6)).child(when))
                            .child(div().w(px(90.)).child(duration))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family("monospace")
                                    .child(e.command),
                            )
                            .child(div().w(px(170.)).truncate().text_color(content(0.5)).child(
                                if e.name.is_empty() {
                                    e.client
                                } else {
                                    format!("{} ({})", e.client, e.name)
                                },
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.preview = Some(("Slow command".into(), command.clone()));
                                cx.notify();
                            }))
                    })),
            )
            .into_any_element()
    }

    pub(super) fn clients_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let clients = self.server.clients.clone();
        let writable = self.writable();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.page_head(
                format!("{} connected clients", clients.len()),
                vec![
                    small_button("redis-clients-refresh", "Refresh")
                        .on_click(cx.listener(|this, _, _, cx| this.load_clients(cx)))
                        .into_any_element(),
                ],
            ))
            .when_some(self.server.error.clone(), |d, e| {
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
                    .h(px(24.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .border_b_1()
                    .border_color(content(0.07))
                    .text_size(px(11.))
                    .text_color(content(0.5))
                    .children(
                        CLIENT_COLUMNS
                            .iter()
                            .map(|(_, label, w)| div().w(px(*w)).child(label.to_uppercase())),
                    ),
            )
            .child(
                div()
                    .id("redis-clients")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(clients.into_iter().enumerate().map(|(i, fields)| {
                        let get = |k: &str| {
                            fields
                                .iter()
                                .find(|(key, _)| key == k)
                                .map(|(_, v)| v.clone())
                                .unwrap_or_default()
                        };
                        let (id, addr) = (get("id"), get("addr"));
                        let mine = get("lib-name") == "Monocode";
                        div()
                            .id(("redis-client", i))
                            .min_h(px(24.))
                            .px(px(14.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .text_size(px(12.))
                            .hover(|s| s.bg(content(0.05)))
                            .children(
                                CLIENT_COLUMNS
                                    .iter()
                                    .map(|(key, _, w)| div().w(px(*w)).truncate().child(get(key))),
                            )
                            .when(mine, |d| d.child(badge("this app", 0x60a5fa)))
                            .child(div().flex_1())
                            .when(writable && !mine, |d| {
                                d.child(
                                    small_button(("redis-client-kill", i), "Disconnect").on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.ask_kill_client(id.clone(), addr.clone(), cx)
                                        }),
                                    ),
                                )
                            })
                    })),
            )
            .into_any_element()
    }
}
