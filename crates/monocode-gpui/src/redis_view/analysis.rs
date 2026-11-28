//! Memory analysis of the selected database from a sample of its keys:
//! types, namespaces, the biggest keys and how long keys live. A namespace
//! or key opens in the browser.

use super::*;
use monocode_core::db::redis::analysis::Analysis;
use monocode_core::db::redis::info::human_bytes;
use monocode_core::db::redis::tree::{folder_pattern, thousands, ttl_text};
use std::sync::atomic::{AtomicU64, Ordering};

const SAMPLES: [(u64, &str); 3] = [
    (10_000, "10,000 keys"),
    (50_000, "50,000 keys"),
    (0, "Every key"),
];

pub(super) struct AnalysisState {
    limit: u64,
    running: bool,
    progress: Arc<AtomicU64>,
    result: Option<Analysis>,
    error: Option<String>,
    ticker: Option<Task<()>>,
}

impl Default for AnalysisState {
    fn default() -> Self {
        Self {
            limit: 10_000,
            running: false,
            progress: Arc::new(AtomicU64::new(0)),
            result: None,
            error: None,
            ticker: None,
        }
    }
}

/// A bar `share` (0–1) of the width.
fn bar(share: f64, hex: u32) -> AnyElement {
    div()
        .h(px(6.))
        .w_full()
        .rounded(px(3.))
        .bg(content(0.06))
        .child(
            div()
                .h_full()
                .w(gpui::relative(share.clamp(0., 1.) as f32))
                .rounded(px(3.))
                .bg(rgb(hex)),
        )
        .into_any_element()
}

impl RedisView {
    fn run_analysis(&mut self, cx: &mut Context<Self>) {
        let Some(conn) = self.redis() else {
            return;
        };
        if self.analysis.running {
            return;
        }
        self.analysis.running = true;
        self.analysis.error = None;
        self.analysis.progress.store(0, Ordering::Relaxed);
        let progress = self.analysis.progress.clone();
        let (db, limit, separator) = (self.db, self.analysis.limit, self.separator());
        let work = async move {
            conn.redis()
                .expect("a Redis connection")
                .analyze(db, limit, &separator, |n| {
                    progress.store(n, Ordering::Relaxed)
                })
                .await
        };
        self.spawn(cx, work, move |this, out, _| {
            // The database was switched meanwhile: its page starts empty.
            if this.db != db {
                return;
            }
            this.analysis.running = false;
            this.analysis.ticker = None;
            match out {
                Ok(result) => this.analysis.result = Some(result),
                Err(error) => this.analysis.error = Some(error.message),
            }
        })
        .detach();
        // Redraw the progress while it runs.
        self.analysis.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(300))
                    .await;
                let running = this
                    .update(cx, |this, cx| {
                        cx.notify();
                        this.analysis.running
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        }));
        cx.notify();
    }

    pub(super) fn analysis_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let total = self
            .dbs
            .iter()
            .find(|d| d.index == self.db)
            .map_or(0, |d| d.keys);
        let controls = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(content(0.6))
                    .child(format!(
                        "Analyse {} ({} keys) from",
                        core::db_name(self.db),
                        thousands(total)
                    )),
            )
            .children(SAMPLES.iter().map(|(n, label)| {
                let on = self.analysis.limit == *n;
                let n = *n;
                div()
                    .id(SharedString::from(format!("redis-sample-{n}")))
                    .role(Role::RadioButton)
                    .aria_label(*label)
                    .aria_selected(on)
                    .h(px(22.))
                    .px(px(8.))
                    .rounded(px(11.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(11.5))
                    .text_color(content(if on { 1. } else { 0.6 }))
                    .bg(content(if on { 0.12 } else { 0.04 }))
                    .child(*label)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.analysis.limit = n;
                        cx.notify();
                    }))
            }))
            .child(div().flex_1())
            .child(if self.analysis.running {
                div()
                    .text_size(px(12.))
                    .text_color(content(0.6))
                    .child(format!(
                        "Measured {} keys…",
                        thousands(self.analysis.progress.load(Ordering::Relaxed))
                    ))
                    .into_any_element()
            } else {
                modal::primary_button("redis-analyse", "Analyse")
                    .on_click(cx.listener(|this, _, _, cx| this.run_analysis(cx)))
                    .into_any_element()
            });
        let mut page = div()
            .id("redis-analysis")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(controls)
            .child(div().text_size(px(11.5)).text_color(content(0.45)).child(
                "Keys are found with SCAN and measured with MEMORY USAGE in pipelines; \
                         a sample smaller than the database is scaled up for the estimate.",
            ));
        if let Some(error) = self.analysis.error.clone() {
            page = page.child(
                div()
                    .text_size(px(12.5))
                    .text_color(rgb(0xf87171))
                    .child(error),
            );
        }
        let Some(a) = self.analysis.result.clone() else {
            return page.into_any_element();
        };
        let memory_known = !a.memory_unknown;
        let measure = |memory: u64, keys: u64| {
            if memory_known {
                format!("{} · {} keys", human_bytes(memory as f64), thousands(keys))
            } else {
                format!("{} keys", thousands(keys))
            }
        };
        let share = |memory: u64, keys: u64| {
            if memory_known {
                memory as f64 / a.memory.max(1) as f64
            } else {
                keys as f64 / a.sampled.max(1) as f64
            }
        };
        page = page.child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(10.))
                .child(card(
                    "Keys measured",
                    thousands(a.sampled),
                    Some(format!(
                        "of {} in {}",
                        thousands(a.total),
                        core::db_name(a.db)
                    )),
                ))
                .child(card(
                    "Memory of the sample",
                    if memory_known {
                        human_bytes(a.memory as f64)
                    } else {
                        "unknown".into()
                    },
                    Some(if memory_known {
                        format!(
                            "about {} for every key",
                            human_bytes(a.estimated_memory() as f64)
                        )
                    } else {
                        "MEMORY USAGE was refused".into()
                    }),
                ))
                .child(card(
                    "Without a TTL",
                    thousands(a.ttl.none),
                    Some(format!(
                        "{:.0}% of the sample",
                        a.ttl.none as f64 / a.sampled.max(1) as f64 * 100.
                    )),
                ))
                .child(card("Took", format!("{:.1} s", a.elapsed_ms / 1000.), None)),
        );
        let section = |title: &str| {
            div()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(content(0.7))
                .child(title.to_owned())
        };
        // Types.
        page = page
            .child(section("By type"))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(a.types.iter().map(|t| {
                        let (hex, short) = type_style(&t.name);
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .text_size(px(12.))
                            .child(div().w(px(44.)).child(badge(short, hex)))
                            .child(div().w(px(220.)).child(measure(t.memory, t.keys)))
                            .child(div().flex_1().child(bar(share(t.memory, t.keys), hex)))
                    })),
            );
        // Namespaces.
        page = page.child(section("Biggest namespaces")).child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .children(a.namespaces.iter().enumerate().map(|(i, n)| {
                    let pattern = (n.name != "(no namespace)").then(|| folder_pattern(&n.name));
                    div()
                        .id(("redis-namespace", i))
                        .h(px(26.))
                        .px(px(6.))
                        .rounded(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_size(px(12.))
                        .when(pattern.is_some(), |d| {
                            d.cursor_pointer().hover(|s| s.bg(content(0.06)))
                        })
                        .child(
                            div()
                                .w(px(260.))
                                .truncate()
                                .font_family("monospace")
                                .child(n.name.clone()),
                        )
                        .child(
                            div()
                                .w(px(220.))
                                .text_color(content(0.6))
                                .child(measure(n.memory, n.keys)),
                        )
                        .child(div().flex_1().child(bar(share(n.memory, n.keys), 0x60a5fa)))
                        .when_some(pattern, |d, pattern| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.filter_to(pattern.clone(), cx)
                            }))
                        })
                })),
        );
        // Biggest keys.
        if memory_known {
            page = page.child(section("Biggest keys")).child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(a.biggest.iter().enumerate().map(|(i, k)| {
                        let (hex, short) = type_style(&k.kind);
                        let info = KeyInfo {
                            raw: k.raw.clone(),
                            name: k.name.clone(),
                            kind: k.kind.clone(),
                            ttl_ms: k.ttl_ms,
                        };
                        div()
                            .id(("redis-big-key", i))
                            .h(px(26.))
                            .px(px(6.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .hover(|s| s.bg(content(0.06)))
                            .child(div().w(px(44.)).child(badge(short, hex)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family("monospace")
                                    .child(k.name.clone()),
                            )
                            .child(
                                div()
                                    .w(px(70.))
                                    .text_color(content(0.45))
                                    .child(ttl_text(k.ttl_ms).unwrap_or_default()),
                            )
                            .child(div().w(px(90.)).child(human_bytes(k.memory as f64)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.section = Section::Browser;
                                this.open_key_info(&info, cx);
                            }))
                    })),
            );
        }
        // TTLs.
        let spread = [
            ("No expiry", a.ttl.none),
            ("Under an hour", a.ttl.hour),
            ("Under a day", a.ttl.day),
            ("Under a week", a.ttl.week),
            ("Longer", a.ttl.longer),
        ];
        page = page.child(section("Time to live")).child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(spread.into_iter().map(|(label, n)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .text_size(px(12.))
                        .child(div().w(px(120.)).child(label))
                        .child(
                            div()
                                .w(px(90.))
                                .text_color(content(0.6))
                                .child(thousands(n)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .child(bar(n as f64 / a.sampled.max(1) as f64, 0xfacc15)),
                        )
                })),
        );
        page.into_any_element()
    }
}
