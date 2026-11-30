//! The command line at the bottom (ctrl+`): redis-cli commands on the
//! selected database, answers printed the way redis-cli prints them.
//! Writes on a read-only source are refused and sweeping commands ask
//! first, as in the Database console.

use super::*;
use monocode_core::db::QueryResult;

pub(super) struct Cli {
    pub open: bool,
    input: Entity<Input>,
    log: Vec<(String, String, bool)>,
    history: Vec<String>,
    running: bool,
}

impl Cli {
    pub(super) fn new(cx: &mut Context<RedisView>) -> Self {
        let input = cx.new(|cx| {
            let mut input = Input::field(
                "Command",
                "Redis command, e.g. HGETALL user:1",
                content(0.35),
                cx,
            );
            input.set_font_size(12.5);
            input
        });
        cx.subscribe(&input, |this, _, _: &input::Submitted, cx| {
            this.submit_cli(cx)
        })
        .detach();
        Self {
            open: false,
            input,
            log: Vec::new(),
            history: Vec::new(),
            running: false,
        }
    }
}

/// A reply as redis-cli prints it.
pub(super) fn print(result: &QueryResult) -> String {
    let cell = |c: &Option<String>| c.clone().unwrap_or_else(|| "(nil)".into());
    if result.rows.is_empty() {
        return "(empty)".into();
    }
    if result.columns.len() == 1 && result.rows.len() == 1 {
        let value = cell(&result.rows[0][0]);
        return if result.columns[0].name == "integer" {
            format!("(integer) {value}")
        } else {
            value
        };
    }
    let mut out = String::new();
    if result.columns.len() > 1 && result.columns[0].name != "#" {
        out.push_str(
            &result
                .columns
                .iter()
                .map(|c| c.name.clone())
                .collect::<Vec<_>>()
                .join(" | "),
        );
        out.push('\n');
    }
    for (i, row) in result.rows.iter().enumerate().take(1_000) {
        let cells: Vec<String> = row.iter().map(cell).collect();
        if result.columns.first().is_some_and(|c| c.name == "#") {
            out.push_str(&format!(
                "{}) {}\n",
                i + 1,
                cells.get(1).cloned().unwrap_or_default()
            ));
        } else {
            out.push_str(&cells.join(" | "));
            out.push('\n');
        }
    }
    if result.has_more || result.rows.len() > 1_000 {
        out.push_str("…\n");
    }
    out.trim_end().to_owned()
}

impl RedisView {
    fn submit_cli(&mut self, cx: &mut Context<Self>) {
        let line = self.cli.input.read(cx).content.trim().to_owned();
        if line.is_empty() || self.cli.running {
            return;
        }
        self.cli
            .input
            .update(cx, |input, cx| input.set_text(String::new(), cx));
        self.cli.history.push(line.clone());
        let assessed = core::assess(&line);
        if self.source().is_some_and(|s| s.read_only) && assessed.impact.writes {
            self.cli.log.push((
                line,
                "(error) This source is read-only; turn off Read-only in its settings to write."
                    .into(),
                true,
            ));
            cx.notify();
            return;
        }
        if let Some(reason) = assessed.reason {
            self.ask_cli(line, reason, cx);
            return;
        }
        self.run_cli_line(line, cx);
    }

    pub(super) fn run_cli_line(&mut self, line: String, cx: &mut Context<Self>) {
        let Some(conn) = self.redis() else {
            return;
        };
        // SELECT here picks the database for the whole view.
        let args = core::parse::tokenize(&line).unwrap_or_default();
        if core::commands::command_name(&args) == "select" {
            // Only a database the server listed: another number would make
            // every scan of the view fail.
            match args
                .get(1)
                .and_then(|a| std::str::from_utf8(a).ok())
                .and_then(core::db_index)
                .filter(|db| {
                    *db >= 0 && (self.dbs.is_empty() || self.dbs.iter().any(|d| d.index == *db))
                }) {
                Some(db) => {
                    self.set_db(db, cx);
                    self.cli.log.push((line, "OK".into(), false));
                }
                None => self.cli.log.push((
                    line,
                    "(error) SELECT takes the number of a database of the server".into(),
                    true,
                )),
            }
            cx.notify();
            return;
        }
        self.cli.running = true;
        let statement = format!("SELECT {}\n{line}", self.db);
        let work = async move { conn.execute(&statement, 1_000).await };
        self.spawn(cx, work, move |this, out, cx| {
            this.cli.running = false;
            match out {
                Ok(result) => this.cli.log.push((line, print(&result), false)),
                Err(error) => this
                    .cli
                    .log
                    .push((line, format!("(error) {}", error.message), true)),
            }
            if this.cli.log.len() > 200 {
                this.cli.log.remove(0);
            }
            // A write may have changed what the browser shows.
            if this.browser.detail.is_some() {
                this.reload_key(cx);
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn cli_drawer(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.cli.open;
        let head = div()
            .id("redis-cli-toggle")
            .h(px(28.))
            .flex_shrink_0()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_t_1()
            .border_color(content(0.07))
            .cursor_pointer()
            .text_size(px(12.))
            .text_color(content(0.6))
            .hover(|s| s.bg(content(0.05)))
            .child(icon("terminal", 13.))
            .child(format!("Command line · {}", core::db_name(self.db)))
            .child(div().flex_1())
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(content(0.4))
                    .child("ctrl+`"),
            )
            .child(icon(if open { "chevron-down" } else { "chevron-up" }, 12.))
            .on_click(cx.listener(|this, _, window, cx| {
                this.cli.open = !this.cli.open;
                if this.cli.open {
                    window.focus(&this.cli.input.focus_handle(cx), cx);
                }
                cx.notify();
            }));
        if !open {
            return head.into_any_element();
        }
        let log: Vec<(usize, String, String, bool)> = self
            .cli
            .log
            .iter()
            .enumerate()
            .rev()
            .map(|(i, (c, o, e))| (i, c.clone(), o.clone(), *e))
            .collect();
        div()
            .h(px(260.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .child(head)
            .child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().font_family("monospace").text_size(px(12.)).child(">"))
                    .child(div().flex_1().child(self.cli.input.clone()))
                    .when(self.cli.running, |d| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(content(0.5))
                                .child("running…"),
                        )
                    }),
            )
            .child(
                div()
                    .id("redis-cli-log")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(12.))
                    .pb(px(8.))
                    .font_family("monospace")
                    .text_size(px(12.))
                    .children(log.into_iter().map(|(i, command, output, error)| {
                        div()
                            .id(("redis-cli-entry", i))
                            .pb(px(6.))
                            .child(div().text_color(content(0.5)).child(format!("> {command}")))
                            .child(
                                div()
                                    .text_color(if error {
                                        rgb(0xf87171).into()
                                    } else {
                                        content(0.9)
                                    })
                                    .child(SharedString::from(output)),
                            )
                    })),
            )
            .into_any_element()
    }
}
