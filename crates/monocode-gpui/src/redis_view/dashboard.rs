//! The live dashboard: `INFO` every two seconds while the page is shown,
//! headline numbers, the last five minutes as charts, and the keyspace.

use super::*;
use monocode_core::db::redis::browse::Stats;
use monocode_core::db::redis::info::human_bytes;
use monocode_core::db::redis::tree::thousands;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const EVERY: Duration = Duration::from_secs(2);
/// Five minutes of samples.
const KEEP: usize = 150;

pub(super) struct Sample {
    stats: Stats,
    /// Hits over lookups since the previous sample, 0–100.
    hit_rate: Option<f64>,
}

#[derive(Default)]
pub(super) struct Dashboard {
    samples: VecDeque<Sample>,
    poller: Option<Task<()>>,
    error: Option<String>,
}

impl RedisView {
    pub(super) fn start_dashboard(&mut self, cx: &mut Context<Self>) {
        if self.dashboard.poller.is_some() {
            return;
        }
        let generation = self.generation;
        self.dashboard.poller = Some(cx.spawn(async move |this, cx| {
            loop {
                let conn = match this.update(cx, |this, _| {
                    (this.section == Section::Dashboard && this.generation == generation)
                        .then(|| this.redis())
                        .flatten()
                }) {
                    Ok(Some(conn)) => conn,
                    _ => break,
                };
                let started = Instant::now();
                let out = runtime()
                    .spawn(async move { conn.redis().expect("a Redis connection").stats().await })
                    .await;
                let keep_going = this
                    .update(cx, |this, cx| {
                        if this.generation != generation {
                            return false;
                        }
                        match out {
                            Ok(Ok(stats)) => this.add_sample(stats),
                            Ok(Err(e)) => this.dashboard.error = Some(e.message),
                            Err(e) => this.dashboard.error = Some(e.to_string()),
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
                cx.background_executor()
                    .timer(EVERY.saturating_sub(started.elapsed()))
                    .await;
            }
            let _ = this.update(cx, |this, _| this.dashboard.poller = None);
        }));
    }

    fn add_sample(&mut self, stats: Stats) {
        let hit_rate = self.dashboard.samples.back().and_then(|last| {
            let hits = stats.hits.saturating_sub(last.stats.hits);
            let misses = stats.misses.saturating_sub(last.stats.misses);
            (hits + misses > 0).then(|| hits as f64 / (hits + misses) as f64 * 100.)
        });
        self.dashboard.error = None;
        self.dashboard.samples.push_back(Sample { stats, hit_rate });
        while self.dashboard.samples.len() > KEEP {
            self.dashboard.samples.pop_front();
        }
    }

    pub(super) fn dashboard_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.dashboard.poller.is_none() {
            self.start_dashboard(cx);
        }
        let Some(now) = self.dashboard.samples.back().map(|s| &s.stats) else {
            return div()
                .p(px(20.))
                .text_size(px(13.))
                .text_color(content(0.5))
                .child(
                    self.dashboard
                        .error
                        .clone()
                        .unwrap_or_else(|| "Reading INFO…".into()),
                )
                .into_any_element();
        };
        let memory_detail = if now.max_memory > 0 {
            format!(
                "of {} ({:.0}%) · peak {}",
                human_bytes(now.max_memory as f64),
                now.used_memory as f64 / now.max_memory as f64 * 100.,
                human_bytes(now.peak_memory as f64)
            )
        } else {
            format!(
                "no maxmemory · peak {}",
                human_bytes(now.peak_memory as f64)
            )
        };
        let cards = vec![
            card(
                "Server",
                format!("Redis {}", now.version),
                Some(format!(
                    "{} · up {}",
                    now.mode,
                    core::info::uptime(now.uptime_s as f64)
                )),
            ),
            card(
                "Memory",
                human_bytes(now.used_memory as f64),
                Some(memory_detail),
            ),
            card(
                "Keys",
                thousands(now.keys),
                Some(format!("{} with a TTL", thousands(now.expires))),
            ),
            card(
                "Hit rate",
                now.hit_rate().map_or("—".into(), |r| format!("{r:.1}%")),
                Some(format!(
                    "{} hits · {} misses",
                    thousands(now.hits),
                    thousands(now.misses)
                )),
            ),
            card(
                "Clients",
                thousands(now.clients),
                Some(format!("{} blocked", now.blocked)),
            ),
            card(
                "Operations / s",
                thousands(now.ops_per_sec),
                Some(format!(
                    "{:.1} KB/s in · {:.1} KB/s out",
                    now.input_kbps, now.output_kbps
                )),
            ),
            card(
                "Eviction",
                now.policy.clone(),
                Some(format!(
                    "{} evicted · {} expired",
                    thousands(now.evicted),
                    thousands(now.expired)
                )),
            ),
            card(
                "Fragmentation",
                format!("{:.2}", now.fragmentation),
                Some("used by the OS ÷ used by Redis".into()),
            ),
        ];
        let series = |f: &dyn Fn(&Sample) -> f64| -> Vec<f64> {
            self.dashboard.samples.iter().map(f).collect()
        };
        let charts = vec![
            (
                "Operations / s",
                series(&|s| s.stats.ops_per_sec as f64),
                0x60a5fa,
                None,
                format!("{}", now.ops_per_sec),
            ),
            (
                "Memory used",
                series(&|s| s.stats.used_memory as f64),
                0xc084fc,
                None,
                human_bytes(now.used_memory as f64),
            ),
            (
                "Clients",
                series(&|s| s.stats.clients as f64),
                0x4ade80,
                None,
                now.clients.to_string(),
            ),
            (
                "Hit rate (since last sample)",
                series(&|s| s.hit_rate.unwrap_or(0.)),
                0xfacc15,
                Some(100.),
                self.dashboard
                    .samples
                    .back()
                    .and_then(|s| s.hit_rate)
                    .map_or("—".into(), |r| format!("{r:.0}%")),
            ),
            (
                "Network in KB/s",
                series(&|s| s.stats.input_kbps),
                0x2dd4bf,
                None,
                format!("{:.1}", now.input_kbps),
            ),
            (
                "Network out KB/s",
                series(&|s| s.stats.output_kbps),
                0xfb923c,
                None,
                format!("{:.1}", now.output_kbps),
            ),
        ];
        let keyspace = now.keyspace.clone();
        let samples = self.dashboard.samples.len();
        div()
            .id("redis-dashboard")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().flex().flex_wrap().gap(px(10.)).children(cards))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(10.))
                    .children(
                        charts
                            .into_iter()
                            .map(|(title, values, hex, ceiling, now)| {
                                div()
                                    .min_w(px(320.))
                                    .flex_1()
                                    .p(px(10.))
                                    .rounded(px(8.))
                                    .bg(content(0.04))
                                    .border_1()
                                    .border_color(content(0.07))
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex()
                                            .justify_between()
                                            .text_size(px(11.5))
                                            .child(div().text_color(content(0.55)).child(title))
                                            .child(div().text_color(rgb(hex)).child(now)),
                                    )
                                    .child(
                                        div().h(px(70.)).w_full().child(
                                            chart::line(values, rgb(hex).into(), ceiling)
                                                .into_any_element(),
                                        ),
                                    )
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(content(0.4))
                    .child(format!(
                        "{samples} samples, one every {} s; the last {} minutes are kept.",
                        EVERY.as_secs(),
                        KEEP * EVERY.as_secs() as usize / 60
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(content(0.6))
                            .child("Keyspace"),
                    )
                    .children(keyspace.into_iter().map(|(db, keys, expires)| {
                        div()
                            .id(("redis-keyspace", db as usize))
                            .h(px(24.))
                            .px(px(8.))
                            .rounded(px(4.))
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .hover(|s| s.bg(content(0.06)))
                            .child(div().w(px(60.)).child(core::db_name(db)))
                            .child(div().w(px(140.)).child(format!("{} keys", thousands(keys))))
                            .child(
                                div()
                                    .text_color(content(0.5))
                                    .child(format!("{} with a TTL", thousands(expires))),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_db(db, cx);
                                this.set_section(Section::Browser, cx);
                            }))
                    })),
            )
            .into_any_element()
    }
}
