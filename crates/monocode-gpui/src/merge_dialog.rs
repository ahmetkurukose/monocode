//! Merge…: IntelliJ's "Merge into" window. A search field over the local and
//! remote branches, and `git merge`'s options behind "Modify options". The
//! window only asks; the panel that opened it runs the merge and shows what
//! came in.
use crate::{
    commit_form::{Check, CommitForm},
    input, modal,
    theme::*,
};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Role,
    ScrollStrategy, SharedString, Subscription, UniformListScrollHandle, Window, div, prelude::*,
    px, rgb, uniform_list,
};
use monocode_core::{
    git::{self, BranchInfo, BranchRow},
    scm::MergeOptions,
};
use std::path::PathBuf;

const ROW: f32 = 28.;
const RESULT_CAP: usize = 300;

pub(crate) enum MergeDialogEvent {
    Close,
    /// Merge `branch` (`origin/x` for a remote one) into the current branch.
    Merge {
        branch: String,
        options: MergeOptions,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flag {
    NoFf,
    FfOnly,
    Squash,
    Message,
    NoCommit,
    NoVerify,
    AllowUnrelated,
}

/// The options in IntelliJ's order and words, each with git's flag.
const FLAGS: [(Flag, &str, &str); 7] = [
    (
        Flag::NoFf,
        "Create a merge commit even if it can be fast-forwarded",
        "--no-ff",
    ),
    (
        Flag::FfOnly,
        "Merge only if it can be fast-forwarded",
        "--ff-only",
    ),
    (
        Flag::Squash,
        "Create a single commit for all merged changes",
        "--squash",
    ),
    (
        Flag::Message,
        "Specify a message for the merge commit",
        "-m",
    ),
    (
        Flag::NoCommit,
        "Do not commit the merge result",
        "--no-commit",
    ),
    (
        Flag::NoVerify,
        "Bypass the pre-merge and commit message hooks",
        "--no-verify",
    ),
    (
        Flag::AllowUnrelated,
        "Allow merging histories that do not share a common ancestor",
        "--allow-unrelated-histories",
    ),
];

/// `origin/feature` for a remote branch, `feature` for a local one.
fn full(row: &BranchRow) -> String {
    match &row.remote {
        Some(remote) => format!("{remote}/{}", row.name),
        None => row.name.clone(),
    }
}

/// The branches `query` finds, as indexes: every word must be in the name.
/// The current branch is left out, an exact name comes first, then local
/// branches before remote ones, each newest first as they were read.
fn matching(info: &BranchInfo, query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let words: Vec<&str> = query.split_whitespace().collect();
    let mut found: Vec<(bool, bool, usize)> = info
        .branches
        .iter()
        .enumerate()
        .filter(|(_, row)| row.remote.is_some() || info.current.as_deref() != Some(&row.name))
        // `origin/HEAD` names the remote's default branch again.
        .filter(|(_, row)| !(row.remote.is_some() && row.name == "HEAD"))
        .filter_map(|(ix, row)| {
            let name = full(row).to_lowercase();
            words.iter().all(|word| name.contains(word)).then_some((
                name != query,
                row.remote.is_some(),
                ix,
            ))
        })
        .collect();
    found.sort();
    found.truncate(RESULT_CAP);
    found.into_iter().map(|(_, _, ix)| ix).collect()
}

/// The options chosen last time, without the message.
fn remembered(cx: &gpui::App) -> MergeOptions {
    cx.try_global::<crate::settings::Preferences>()
        .map(|prefs| prefs.merge_options.clone())
        .unwrap_or_default()
}
fn remember(options: &MergeOptions, cx: &mut gpui::App) {
    if cx.has_global::<crate::settings::Preferences>() {
        let options = MergeOptions {
            message: None,
            ..options.clone()
        };
        cx.update_global::<crate::settings::Preferences, _>(|prefs, _| {
            prefs.merge_options = options;
        });
    }
}

pub(crate) struct MergeDialog {
    info: Option<BranchInfo>,
    search: Entity<input::Input>,
    message: Entity<input::Input>,
    options: MergeOptions,
    with_message: bool,
    options_open: bool,
    /// Indexes into `info.branches`, as the search left them.
    matches: Vec<usize>,
    active: usize,
    error: Option<String>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}
impl EventEmitter<MergeDialogEvent> for MergeDialog {}
impl Focusable for MergeDialog {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

impl MergeDialog {
    /// `branch` starts in the search field, so the list opens on it.
    pub(crate) fn new(
        cwd: PathBuf,
        branch: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            let mut input = input::Input::field(
                "Branch to merge",
                "Search for a branch to merge",
                content(0.4),
                cx,
            );
            if let Some(branch) = branch {
                input.set_text(branch, cx);
            }
            input
        });
        let message = cx.new(|cx| {
            input::Input::field(
                "Merge commit message",
                "Merge commit message",
                content(0.35),
                cx,
            )
        });
        let subscriptions = vec![
            cx.subscribe(&search, |this, _, _: &input::Changed, cx| {
                this.active = 0;
                this.rebuild(cx);
            }),
            cx.subscribe(&search, |this, _, _: &input::Submitted, cx| this.merge(cx)),
            cx.subscribe(&message, |this, _, _: &input::Submitted, cx| this.merge(cx)),
        ];
        let work = cx
            .background_executor()
            .spawn(async move { git::branch_info(&cwd) });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(info) => this.info = Some(info),
                    Err(error) => this.error = Some(error),
                }
                this.rebuild(cx);
            });
        })
        .detach();
        window.focus(&search.focus_handle(cx), cx);
        Self {
            info: None,
            search,
            message,
            options: remembered(cx),
            with_message: false,
            options_open: false,
            matches: vec![],
            active: 0,
            error: None,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).content.to_string();
        self.matches = self
            .info
            .as_ref()
            .map(|info| matching(info, &query))
            .unwrap_or_default();
        self.active = self.active.min(self.matches.len().saturating_sub(1));
        self.scroll
            .scroll_to_item(self.active, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// The branch Merge would bring in.
    fn branch(&self) -> Option<String> {
        let info = self.info.as_ref()?;
        self.matches
            .get(self.active)
            .and_then(|&ix| info.branches.get(ix))
            .map(full)
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.active = self
            .active
            .saturating_add_signed(delta)
            .min(self.matches.len().saturating_sub(1));
        self.scroll
            .scroll_to_item(self.active, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn on(&self, flag: Flag) -> bool {
        match flag {
            Flag::NoFf => self.options.no_ff,
            Flag::FfOnly => self.options.ff_only,
            Flag::Squash => self.options.squash,
            Flag::Message => self.with_message,
            Flag::NoCommit => self.options.no_commit,
            Flag::NoVerify => self.options.no_verify,
            Flag::AllowUnrelated => self.options.allow_unrelated,
        }
    }
    /// Turns an option on or off. Git takes one of `--no-ff`, `--ff-only`
    /// and `--squash`, so choosing one lets go of the others.
    fn toggle(&mut self, flag: Flag, window: &mut Window, cx: &mut Context<Self>) {
        let on = !self.on(flag);
        let options = &mut self.options;
        if on && matches!(flag, Flag::NoFf | Flag::FfOnly | Flag::Squash) {
            (options.no_ff, options.ff_only, options.squash) = (false, false, false);
        }
        match flag {
            Flag::NoFf => options.no_ff = on,
            Flag::FfOnly => options.ff_only = on,
            Flag::Squash => options.squash = on,
            Flag::NoCommit => options.no_commit = on,
            Flag::NoVerify => options.no_verify = on,
            Flag::AllowUnrelated => options.allow_unrelated = on,
            Flag::Message => {
                self.with_message = on;
                let focus = if on { &self.message } else { &self.search };
                window.focus(&focus.focus_handle(cx), cx);
            }
        }
        cx.notify();
    }

    fn merge(&mut self, cx: &mut Context<Self>) {
        let Some(branch) = self.branch() else {
            return;
        };
        let message = self.message.read(cx).content.trim().to_string();
        let options = MergeOptions {
            message: (self.with_message && !message.is_empty()).then_some(message),
            ..self.options.clone()
        };
        remember(&options, cx);
        cx.emit(MergeDialogEvent::Merge { branch, options });
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.options_open {
            self.options_open = false;
            cx.notify();
        } else {
            cx.emit(MergeDialogEvent::Close);
        }
    }

    fn row(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let base = div().id(("merge-row", ix)).h(px(ROW));
        let Some((info, branch)) = self.info.as_ref().and_then(|info| {
            let branch = info.branches.get(*self.matches.get(ix)?)?;
            Some((info, branch))
        }) else {
            return base.into_any_element();
        };
        let active = ix == self.active;
        let is_default =
            branch.remote.is_none() && info.default_branch.as_deref() == Some(branch.name.as_str());
        base.debug_selector(move || format!("merge-row-{ix}"))
            .mx(px(6.))
            .px(px(8.))
            .rounded(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .text_color(content(0.9))
            .cursor_pointer()
            .when(active, |d| d.bg(content(0.1)))
            .when(!active, |d| d.hover(|s| s.bg(content(0.05))))
            .child(if is_default {
                icon("star-filled", 14.).text_color(rgb(0xfbbf24))
            } else {
                icon("git-branch", 14.).text_color(content(0.55))
            })
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(active, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(full(branch)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex_shrink_0()
                    .max_w(px(200.))
                    .truncate()
                    .text_size(px(11.))
                    .text_color(content(0.4))
                    .child(match (&branch.remote, &branch.upstream) {
                        (Some(_), _) => "remote".to_string(),
                        (None, Some(upstream)) => upstream.clone(),
                        (None, None) => "local".to_string(),
                    }),
            )
            // A click picks; a double click merges.
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                this.active = ix;
                if event.click_count() >= 2 {
                    this.merge(cx);
                }
                cx.notify();
            }))
            .into_any_element()
    }

    /// The command as git will get it: `git merge --no-ff …` and the search.
    fn command_line(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chips = FLAGS
            .iter()
            .filter(|(flag, _, _)| self.on(*flag))
            .map(|&(flag, _, text)| {
                div()
                    .id(SharedString::from(format!("merge-chip-{text}")))
                    .role(Role::Button)
                    .aria_label(format!("Remove {text}"))
                    .flex_shrink_0()
                    .h(px(22.))
                    .pl(px(7.))
                    .pr(px(4.))
                    .rounded(px(5.))
                    .bg(content(0.08))
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .font_family(crate::fonts::mono())
                    .text_size(px(11.))
                    .text_color(content(0.8))
                    .cursor_pointer()
                    .hover(|s| s.bg(content(0.13)))
                    .child(text)
                    .child(icon("x", 10.).text_color(content(0.45)))
                    .on_click(cx.listener(move |this, _, window, cx| this.toggle(flag, window, cx)))
            })
            .collect::<Vec<_>>();
        div()
            .flex_shrink_0()
            .mx(px(14.))
            .min_h(px(36.))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(8.))
            .border_1()
            .border_color(content(0.12))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .flex_shrink_0()
                    .font_family(crate::fonts::mono())
                    .text_size(px(12.))
                    .text_color(content(0.55))
                    .child("git merge"),
            )
            .children(chips)
            .child(
                div()
                    .flex_1()
                    .min_w(px(180.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(icon("search", 13.).text_color(content(0.4)))
                    .child(div().flex_1().min_w_0().child(self.search.clone())),
            )
    }

    fn option_rows(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_shrink_0()
            .mx(px(14.))
            .py(px(4.))
            .rounded(px(8.))
            .border_1()
            .border_color(content(0.1))
            .bg(content(0.03))
            .flex()
            .flex_col()
            .children(FLAGS.iter().enumerate().map(|(ix, &(flag, label, text))| {
                let on = self.on(flag);
                div()
                    .id(("merge-option", ix))
                    .debug_selector(move || format!("merge-option{text}"))
                    .role(Role::CheckBox)
                    .aria_label(format!("{label} ({text})"))
                    .h(px(26.))
                    .mx(px(4.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .text_size(px(12.))
                    .text_color(content(if on { 0.95 } else { 0.8 }))
                    .cursor_pointer()
                    .hover(|s| s.bg(content(0.06)))
                    .child(CommitForm::checkbox(
                        ("merge-option-box", ix),
                        if on { Check::All } else { Check::None },
                    ))
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(crate::fonts::mono())
                            .text_size(px(11.))
                            .text_color(content(0.4))
                            .child(text),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| this.toggle(flag, window, cx)))
            }))
    }
}

impl Render for MergeDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let height = (f32::from(viewport.height) - 48.).clamp(320., 600.);
        let current = self.info.as_ref().and_then(|info| info.current.clone());
        let title = match &current {
            Some(current) => format!("Merge into {current}"),
            None => "Merge".to_string(),
        };
        let branch = self.branch();
        let count = self.matches.len();
        let entity = cx.entity();
        let list: AnyElement = if count > 0 {
            uniform_list("merge-rows", count, move |range, _, cx| {
                entity.update(cx, |this, cx| {
                    range.map(|ix| this.row(ix, cx)).collect::<Vec<_>>()
                })
            })
            .track_scroll(&self.scroll)
            .py(px(4.))
            .flex_1()
            .min_h_0()
            .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .px(px(20.))
                .py(px(10.))
                .text_size(px(12.))
                .text_color(content(0.45))
                .child(if self.info.is_none() && self.error.is_none() {
                    "Loading branches…"
                } else if self.info.is_none() {
                    "Couldn’t read the branches."
                } else {
                    "No branch matches."
                })
                .into_any_element()
        };
        let card = modal::card()
            .debug_selector(|| "merge-card".into())
            .w(px(600.))
            .h(px(height))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .h(px(46.))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("git-merge", 15.).text_color(content(0.6)))
                    .child(modal::title(title)),
            )
            .child(self.command_line(cx))
            .when(self.with_message, |d| {
                d.child(
                    div()
                        .flex_shrink_0()
                        .mx(px(14.))
                        .mt(px(8.))
                        .h(px(34.))
                        .px(px(10.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(content(0.12))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(crate::fonts::mono())
                                .text_size(px(12.))
                                .text_color(content(0.55))
                                .child("-m"),
                        )
                        .child(div().flex_1().min_w_0().child(self.message.clone())),
                )
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .mt(px(6.))
                    .flex()
                    .flex_col()
                    .child(list),
            )
            .when(self.options_open, |d| d.child(self.option_rows(cx)))
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .px(px(14.))
                    .py(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("merge-modify-options")
                            .debug_selector(|| "merge-modify-options".into())
                            .role(Role::Button)
                            .aria_label("Modify options")
                            .h(px(28.))
                            .px(px(8.))
                            .rounded(px(7.))
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(5.))
                            .text_size(px(13.))
                            .text_color(content(0.75))
                            .cursor_pointer()
                            .hover(|s| s.bg(content(0.07)).text_color(content(1.)))
                            .child("Modify options")
                            .child(
                                icon(
                                    if self.options_open {
                                        "chevron-down"
                                    } else {
                                        "chevron-right"
                                    },
                                    11.,
                                )
                                .text_color(content(0.5)),
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.options_open = !this.options_open;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .text_color(rgb(0xf87171))
                            .children(self.error.clone()),
                    )
                    .child(
                        modal::ghost_button("merge-cancel", "Cancel")
                            .cursor_pointer()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(MergeDialogEvent::Close))),
                    )
                    .child(
                        modal::disabled(
                            modal::primary_button("merge-go", "Merge"),
                            branch.is_none(),
                        )
                        .debug_selector(|| "merge-go".into())
                        .on_click(cx.listener(|this, _, _, cx| this.merge(cx))),
                    ),
            );
        div()
            .size_full()
            .key_context("MergeDialog")
            .capture_action(cx.listener(|this, _: &input::Up, _, cx| {
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Down, _, cx| {
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Submit, _, cx| {
                this.merge(cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.cancel(cx);
                    cx.stop_propagation();
                }
            }))
            .child(modal::overlay("merge-dialog", card, {
                let weak = cx.weak_entity();
                move |_, cx| {
                    let _ = weak.update(cx, |_, cx| cx.emit(MergeDialogEvent::Close));
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext, WindowHandle};
    use std::{cell::RefCell, rc::Rc};

    fn git(dir: &std::path::Path, args: &[&str]) {
        assert!(
            std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .status()
                .unwrap()
                .success()
        );
    }

    /// `main` checked out, with `feature/login` and `fix/typo` beside it.
    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "--quiet", "-b", "main"]);
        std::fs::write(dir.path().join("a.txt"), "one\n").unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "--quiet", "-m", "first"]);
        git(dir.path(), &["branch", "feature/login"]);
        git(dir.path(), &["branch", "fix/typo"]);
        dir
    }

    type Merges = Rc<RefCell<Vec<(String, MergeOptions)>>>;

    fn open(
        cx: &mut TestAppContext,
        dir: &tempfile::TempDir,
        branch: Option<&str>,
    ) -> (WindowHandle<MergeDialog>, Merges) {
        cx.update(input::bind);
        let cwd = dir.path().to_path_buf();
        let merges: Merges = Default::default();
        let log = merges.clone();
        let branch = branch.map(str::to_owned);
        let window = cx.update(|cx| {
            cx.open_window(Default::default(), |window, cx| {
                let dialog = cx.new(|cx| MergeDialog::new(cwd, branch, window, cx));
                cx.subscribe(&dialog, move |_, event: &MergeDialogEvent, _| {
                    if let MergeDialogEvent::Merge { branch, options } = event {
                        log.borrow_mut().push((branch.clone(), options.clone()));
                    }
                })
                .detach();
                dialog
            })
            .unwrap()
        });
        for _ in 0..6 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(300));
            cx.run_until_parked();
        }
        (window, merges)
    }

    fn click(visual: &mut VisualTestContext, selector: &'static str) {
        let bounds = visual.debug_bounds(selector).expect(selector);
        visual.simulate_click(bounds.center(), Default::default());
        visual.run_until_parked();
    }

    fn info(current: &str, rows: &[(&str, Option<&str>)]) -> BranchInfo {
        BranchInfo {
            current: Some(current.into()),
            branches: rows
                .iter()
                .map(|(name, remote)| BranchRow {
                    name: name.to_string(),
                    remote: remote.map(str::to_owned),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn the_search_finds_every_word_and_puts_an_exact_name_and_local_branches_first() {
        let info = info(
            "master",
            &[
                (
                    "FEATURE/credential-validation-system-binding",
                    Some("origin"),
                ),
                ("master", Some("origin")),
                ("HEAD", Some("origin")),
                ("master", None),
                ("FEATURE/credential-rotation", None),
                ("credential", None),
            ],
        );
        let names = |query: &str| {
            matching(&info, query)
                .into_iter()
                .map(|ix| full(&info.branches[ix]))
                .collect::<Vec<_>>()
        };
        // The current branch and origin/HEAD are not offered.
        assert_eq!(
            names(""),
            [
                "FEATURE/credential-rotation",
                "credential",
                "origin/FEATURE/credential-validation-system-binding",
                "origin/master"
            ]
        );
        assert_eq!(
            names("Credential"),
            [
                "credential",
                "FEATURE/credential-rotation",
                "origin/FEATURE/credential-validation-system-binding"
            ]
        );
        assert_eq!(
            names("cred binding"),
            ["origin/FEATURE/credential-validation-system-binding"]
        );
        assert_eq!(names("origin/master"), ["origin/master"]);
        assert!(names("nothing").is_empty());
    }

    #[gpui::test]
    fn searching_choosing_options_and_merge_asks_for_that_merge(cx: &mut TestAppContext) {
        let dir = repo();
        let (window, merges) = open(cx, &dir, None);
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(
            visual.debug_bounds("merge-row-1").is_some(),
            "both branches"
        );
        assert!(visual.debug_bounds("merge-option--no-ff").is_none());
        click(visual, "merge-modify-options");
        click(visual, "merge-option--squash");
        // --no-ff takes --squash's place; --no-commit joins it.
        click(visual, "merge-option--no-ff");
        click(visual, "merge-option--no-commit");
        visual.simulate_input("typo");
        visual.run_until_parked();
        assert!(visual.debug_bounds("merge-row-1").is_none(), "one match");
        click(visual, "merge-go");
        let wanted = MergeOptions {
            no_ff: true,
            no_commit: true,
            ..Default::default()
        };
        assert_eq!(*merges.borrow(), [("fix/typo".to_string(), wanted)]);
    }

    #[gpui::test]
    fn a_given_branch_is_ready_to_merge_with_enter_and_a_message(cx: &mut TestAppContext) {
        let dir = repo();
        let (window, merges) = open(cx, &dir, Some("feature/login"));
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        window
            .update(visual, |dialog, window, cx| {
                assert_eq!(dialog.branch().as_deref(), Some("feature/login"));
                dialog.toggle(Flag::Message, window, cx);
            })
            .unwrap();
        visual.run_until_parked();
        // The message field took the focus.
        visual.simulate_input("Bring login in");
        visual.simulate_keystrokes("enter");
        visual.run_until_parked();
        let merges = merges.borrow();
        assert_eq!(merges.len(), 1);
        assert_eq!(merges[0].0, "feature/login");
        assert_eq!(merges[0].1.message.as_deref(), Some("Bring login in"));
    }
}
