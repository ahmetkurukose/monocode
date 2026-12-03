//! Conflicts: IntelliJ's window for the files a merge, rebase, cherry-pick
//! or stash left unmerged. Each file can be resolved with one side as it is,
//! or opened in the three-way merge; once none is left the window commits
//! the merge or lets the rebase go on.
use crate::{
    dialog_resize::{self, DialogResize},
    file_icons::file_type_icon,
    git_status::ProjectGit,
    merge_view::{MergeView, MergeViewEvent},
    modal,
    right_panel::{spinner, stroke},
    theme::*,
};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent,
    SharedString, Subscription, Task, Window, div, prelude::*, px, rgb,
};
use monocode_core::{
    merge3::Side,
    scm::{self, ConflictFile, ConflictOperation, Conflicts, Continued},
};
use std::path::PathBuf;

const ROW: f32 = 34.;
static REMEMBERED_SIZE: dialog_resize::Remembered = dialog_resize::remembered();

pub(crate) enum ConflictDialogEvent {
    /// Closed, perhaps with conflicts left.
    Close,
    /// Nothing is left to do here; the text says what happened.
    Finished(String),
}

pub(crate) struct ConflictDialog {
    git: Entity<ProjectGit>,
    cwd: String,
    conflicts: Option<Conflicts>,
    /// What is running: a label for the footer.
    busy: Option<&'static str>,
    error: Option<String>,
    /// The file open in the three-way merge.
    merge: Option<(String, Entity<MergeView>, Subscription)>,
    /// Finishing also pushes the branch: the merge was started to update a
    /// pull request.
    push: bool,
    _tasks: Vec<Task<()>>,
    focus: FocusHandle,
    size: DialogResize,
}
impl EventEmitter<ConflictDialogEvent> for ConflictDialog {}
impl dialog_resize::Resizable for ConflictDialog {
    fn dialog_resize(&mut self) -> &mut DialogResize {
        &mut self.size
    }
}
impl Focusable for ConflictDialog {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

/// What finishing the operation is called, and what to say once it is done.
fn finish_words(operation: ConflictOperation) -> (&'static str, &'static str) {
    match operation {
        ConflictOperation::Merge => ("Commit Merge", "Merge committed"),
        ConflictOperation::Rebase => ("Continue Rebase", "Rebase finished"),
        ConflictOperation::CherryPick => ("Continue Cherry-Pick", "Cherry-pick finished"),
        ConflictOperation::Revert => ("Continue Revert", "Revert finished"),
        ConflictOperation::None => ("Done", "Conflicts resolved: the files are staged"),
    }
}

impl ConflictDialog {
    pub(crate) fn new(
        git: Entity<ProjectGit>,
        cwd: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut this = Self {
            git,
            cwd,
            conflicts: None,
            busy: None,
            error: None,
            merge: None,
            push: false,
            _tasks: Vec::new(),
            focus,
            size: DialogResize::new(&REMEMBERED_SIZE),
        };
        this.reload(cx);
        this
    }

    /// Finishing pushes the branch as well.
    pub(crate) fn pushing(mut self) -> Self {
        self.push = true;
        self
    }

    #[cfg(test)]
    pub(crate) fn files(&self) -> Vec<String> {
        (self.conflicts.iter())
            .flat_map(|found| &found.files)
            .map(|file| file.path.clone())
            .collect()
    }
    #[cfg(test)]
    pub(crate) fn merge_view(&self) -> Option<Entity<MergeView>> {
        self.merge.as_ref().map(|(_, view, _)| view.clone())
    }

    /// Runs git work off the UI thread, then `done` with its result. The
    /// repository's state is read again either way.
    fn run<T: Send + 'static>(
        &mut self,
        label: &'static str,
        work: impl FnOnce(PathBuf) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        self.busy = Some(label);
        self.error = None;
        let cwd = PathBuf::from(&self.cwd);
        let work = cx.background_executor().spawn(async move { work(cwd) });
        self._tasks.push(cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                this.git.update(cx, |git, cx| git.changed(cx));
                match result {
                    Ok(value) => done(this, value, window, cx),
                    Err(error) => {
                        // Part of the work may have gone through.
                        this.reload(cx);
                        this.error = Some(error);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        let cwd = PathBuf::from(&self.cwd);
        let work = cx
            .background_executor()
            .spawn(async move { scm::conflicts(&cwd) });
        self._tasks.push(cx.spawn(async move |this, cx| {
            let result = work.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(found) => this.conflicts = Some(found),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        }));
    }

    fn accept(&mut self, path: String, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        self.run(
            "Resolving…",
            move |cwd| scm::resolve_conflict_with(&cwd, &path, side),
            |this, (), _, cx| this.reload(cx),
            window,
            cx,
        );
    }

    /// Opens a file in the three-way merge.
    fn open_merge(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = &self.conflicts else {
            return;
        };
        let labels = [found.ours_label.clone(), found.theirs_label.clone()];
        let file = path.clone();
        self.run(
            "Reading…",
            move |cwd| scm::conflict_sides(&cwd, &file),
            move |this, sides, window, cx| {
                if sides.opaque {
                    this.error = Some(format!(
                        "{path} is not text or is too large to merge here. Accept one side instead."
                    ));
                    return;
                }
                if !sides.file.ours || !sides.file.theirs {
                    this.error = Some(format!(
                        "One side deleted {path}, so there is nothing to merge line by line. \
                         Accept the side to keep."
                    ));
                    return;
                }
                let name = path.clone();
                let view = cx.new(|cx| {
                    MergeView::new(
                        name,
                        labels,
                        &sides.base,
                        &sides.ours,
                        &sides.theirs,
                        window,
                        cx,
                    )
                });
                let subscription = cx.subscribe_in(
                    &view,
                    window,
                    |this, _, event: &MergeViewEvent, window, cx| match event {
                        MergeViewEvent::Cancel => this.close_merge(window, cx),
                        MergeViewEvent::Apply(text) => this.apply_merge(text.clone(), window, cx),
                    },
                );
                this.merge = Some((path, view, subscription));
            },
            window,
            cx,
        );
    }

    fn close_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.merge = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn apply_merge(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.merge.as_ref().map(|(path, ..)| path.clone()) else {
            return;
        };
        self.run(
            "Saving…",
            move |cwd| scm::resolve_conflict_content(&cwd, &path, &text),
            |this, (), window, cx| {
                this.close_merge(window, cx);
                this.reload(cx);
            },
            window,
            cx,
        );
    }

    /// Commits the merge or lets the rebase go on, once no file conflicts.
    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = &self.conflicts else {
            return;
        };
        let push = self.push;
        let said = if push {
            "Conflicts resolved and pushed"
        } else {
            finish_words(found.operation).1
        };
        self.run(
            if push {
                "Finishing and pushing…"
            } else {
                "Finishing…"
            },
            move |cwd| {
                let continued = scm::continue_after_conflicts(&cwd)?;
                if push && !matches!(continued, Continued::Conflicts(_)) {
                    scm::push(&cwd).map_err(|error| {
                        format!("The branch is ready, but pushing it failed: {error}")
                    })?;
                }
                Ok(continued)
            },
            move |this, continued, _, cx| match continued {
                Continued::Done | Continued::Staged => {
                    cx.emit(ConflictDialogEvent::Finished(said.into()))
                }
                // A rebase stopped on its next commit.
                Continued::Conflicts(next) => this.conflicts = Some(next),
            },
            window,
            cx,
        );
    }

    fn abort(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = &self.conflicts else {
            return;
        };
        let said = format!("Aborted the {}", found.operation.noun());
        self.run(
            "Aborting…",
            |cwd| scm::abort_conflicts(&cwd),
            move |_, (), _, cx| cx.emit(ConflictDialogEvent::Finished(said)),
            window,
            cx,
        );
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        // Escape in the merge is too easy a way to lose work: only the list
        // closes by it.
        if event.keystroke.key == "escape" && self.busy.is_none() && self.merge.is_none() {
            cx.emit(ConflictDialogEvent::Close);
            cx.stop_propagation();
        }
    }

    fn row_button(id: String, label: &'static str, enabled: bool) -> gpui::Stateful<gpui::Div> {
        div()
            .id(SharedString::from(id.clone()))
            .debug_selector(move || id.clone())
            .role(gpui::Role::Button)
            .aria_label(label)
            .h(px(24.))
            .px_2()
            .flex()
            .flex_shrink_0()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(stroke())
            .text_size(px(12.))
            .whitespace_nowrap()
            .text_color(content(if enabled { 0.8 } else { 0.3 }))
            .when(enabled, |d| {
                d.cursor_pointer()
                    .hover(|s| s.bg(content(0.08)).text_color(content(1.)))
            })
            .child(label)
    }

    fn file_row(&self, ix: usize, file: &ConflictFile, cx: &mut Context<Self>) -> AnyElement {
        let idle = self.busy.is_none();
        let name = file
            .path
            .rsplit('/')
            .next()
            .unwrap_or(&file.path)
            .to_string();
        let folder = file.path[..file.path.len() - name.len()]
            .trim_end_matches('/')
            .to_string();
        let mergeable = file.ours && file.theirs;
        let path = file.path.clone();
        let (yours, theirs, merge) = (path.clone(), path.clone(), path.clone());
        div()
            .id(("conflict-row", ix))
            .h(px(ROW))
            .px_4()
            .flex()
            .items_center()
            .gap_2()
            .hover(|s| s.bg(content(0.04)))
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                    if event.click_count() == 2 && mergeable && this.busy.is_none() {
                        this.open_merge(path.clone(), window, cx);
                    }
                }),
            )
            .child(file_type_icon(&name, false, false, 14.))
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(13.))
                    .text_color(content(0.9))
                    .child(name),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(content(0.4))
                    .child(folder),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .mr_2()
                    .text_size(px(12.))
                    .text_color(rgb(0xf87171))
                    .child(file.summary()),
            )
            .child(
                Self::row_button(format!("conflict-yours-{ix}"), "Accept Yours", idle).on_click(
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.accept(yours.clone(), Side::Ours, window, cx)
                    }),
                ),
            )
            .child(
                Self::row_button(format!("conflict-theirs-{ix}"), "Accept Theirs", idle).on_click(
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.accept(theirs.clone(), Side::Theirs, window, cx)
                    }),
                ),
            )
            .child(
                Self::row_button(format!("conflict-merge-{ix}"), "Merge…", idle && mergeable)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if mergeable {
                            this.open_merge(merge.clone(), window, cx)
                        }
                    })),
            )
            .into_any_element()
    }

    fn subtitle(&self) -> String {
        let Some(found) = &self.conflicts else {
            return "Reading conflicts…".into();
        };
        let sides = format!(
            "Yours: {} · Theirs: {}",
            found.ours_label, found.theirs_label
        );
        match found.files.len() {
            0 => "No conflicts left".into(),
            1 => format!("1 file · {sides}"),
            n => format!("{n} files · {sides}"),
        }
    }
}

impl Render for ConflictDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let (width, height) = if self.merge.is_some() {
            // Three texts side by side need all the room there is.
            (
                (viewport.width.as_f32() - 2. * dialog_resize::MARGIN).max(320.),
                (viewport.height.as_f32() - 2. * dialog_resize::MARGIN).max(240.),
            )
        } else {
            self.size.size(viewport)
        };
        let title = match &self.merge {
            Some((path, ..)) => format!("Merge {path}"),
            None => "Conflicts".to_string(),
        };
        let operation = self.conflicts.as_ref().map(|found| found.operation);
        let left = self.conflicts.as_ref().map_or(0, |found| found.files.len());
        let body: AnyElement = match (&self.merge, &self.conflicts) {
            (Some((_, view, _)), _) => div()
                .flex_1()
                .min_h_0()
                .child(view.clone())
                .into_any_element(),
            (None, None) => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .text_size(px(13.))
                .text_color(content(0.55))
                .when(self.error.is_none(), |d| {
                    d.child(spinner("conflict-spin", "loader", 16.))
                        .child("Reading conflicts…")
                })
                .into_any_element(),
            (None, Some(found)) if found.files.is_empty() => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .p_6()
                .text_size(px(13.))
                .text_color(content(0.6))
                .child(match found.operation {
                    ConflictOperation::None => {
                        "No file conflicts any more. The resolved files are staged."
                    }
                    ConflictOperation::Merge => {
                        "Every conflict is resolved. Commit the merge to finish it."
                    }
                    _ => "Every conflict is resolved. Continue to finish.",
                })
                .into_any_element(),
            (None, Some(found)) => div()
                .id("conflict-files")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .py_1()
                .children(
                    (found.files.iter().enumerate()).map(|(ix, file)| self.file_row(ix, file, cx)),
                )
                .into_any_element(),
        };
        let footer = self.merge.is_none().then(|| {
            let busy = self.busy.is_some();
            let abortable = operation.is_some_and(|op| op != ConflictOperation::None);
            let finish = operation.filter(|_| left == 0).map(|operation| {
                let (label, said) = finish_words(operation);
                match (self.push, operation) {
                    (true, ConflictOperation::Merge) => ("Commit Merge and Push", said),
                    (true, ConflictOperation::None) => ("Push", said),
                    _ => (label, said),
                }
            });
            div()
                .flex_shrink_0()
                .px_4()
                .py_3()
                .flex()
                .items_center()
                .gap_2()
                .border_t_1()
                .border_color(stroke())
                .child(
                    div().flex_1().min_w_0().text_size(px(12.)).child(
                        match (&self.error, self.busy) {
                            (Some(error), _) => div()
                                .debug_selector(|| "conflict-error".into())
                                .text_color(rgb(0xf87171))
                                .child(error.clone()),
                            (None, Some(label)) => div().text_color(content(0.5)).child(label),
                            (None, None) => div(),
                        },
                    ),
                )
                .when(abortable, |d| {
                    let noun = operation.map_or("merge", ConflictOperation::noun);
                    d.child(
                        modal::disabled(
                            modal::danger_ghost_button("conflict-abort", format!("Abort {noun}"))
                                .debug_selector(|| "conflict-abort".into()),
                            busy,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.abort(window, cx))),
                    )
                })
                .child(
                    modal::disabled(
                        modal::ghost_button("conflict-close", "Close")
                            .debug_selector(|| "conflict-close".into()),
                        busy,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.busy.is_none() {
                            cx.emit(ConflictDialogEvent::Close)
                        }
                    })),
                )
                .when_some(finish, |d, (label, _)| {
                    d.child(
                        modal::disabled(
                            modal::primary_button("conflict-finish", label)
                                .debug_selector(|| "conflict-finish".into()),
                            busy,
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.finish(window, cx))),
                    )
                })
        });
        let card = modal::card()
            .debug_selector(|| "conflict-card".into())
            .w(px(width))
            .h(px(height))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .h(px(44.))
                    .flex_shrink_0()
                    .px_4()
                    .flex()
                    .items_center()
                    .gap_3()
                    .border_b_1()
                    .border_color(stroke())
                    .id("conflict-header")
                    .when(self.merge.is_none(), |d| {
                        d.on_click(cx.listener(dialog_resize::header_click))
                    })
                    .child(modal::title(title))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(FontWeight::NORMAL)
                            .text_color(content(0.5))
                            .child(self.subtitle()),
                    )
                    .when(self.merge.is_none(), |d| {
                        d.child(dialog_resize::maximize_button(
                            "conflict-maximize",
                            self.size.maximized(),
                            cx,
                        ))
                    }),
            )
            .child(body)
            .children(footer)
            .when(self.merge.is_none(), |d| {
                d.child(dialog_resize::corner_grip(
                    "conflict-resize",
                    (width, height),
                    cx,
                ))
            });
        div()
            .size_full()
            .child(dialog_resize::drag_listener(cx))
            .track_focus(&self.focus)
            .key_context("ConflictDialog")
            .on_key_down(cx.listener(Self::key))
            // A press outside does not close it: the merge would be lost.
            .child(modal::overlay("conflict-dialog", card, |_, _| {}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};
    use std::path::Path;

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .args(["-c", "user.name=SOCode", "-c", "user.email=socode@test"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            status.status.success() || args[0] == "merge",
            "git {args:?}: {}",
            String::from_utf8_lossy(&status.stderr)
        );
    }

    /// A checkout stopped in a merge of `topic` into `main`, with one file
    /// both changed and one `topic` deleted.
    fn conflicted() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.name", "SOCode"]);
        git(root, &["config", "user.email", "socode@test"]);
        git(root, &["config", "commit.gpgsign", "false"]);
        std::fs::write(root.join("same.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(root.join("gone.txt"), "keep\n").unwrap();
        git(root, &["add", "."]);
        git(root, &["commit", "-qm", "init"]);
        git(root, &["checkout", "-q", "-b", "topic"]);
        std::fs::write(root.join("same.txt"), "one\ntopic\nthree\n").unwrap();
        git(root, &["rm", "-q", "gone.txt"]);
        git(root, &["commit", "-qam", "topic"]);
        git(root, &["checkout", "-q", "main"]);
        std::fs::write(root.join("same.txt"), "one\nmain\nthree\n").unwrap();
        std::fs::write(root.join("gone.txt"), "keep\nmore\n").unwrap();
        git(root, &["commit", "-qam", "main"]);
        git(root, &["merge", "topic"]);
        dir
    }

    fn open(dir: &Path, cx: &mut TestAppContext) -> gpui::WindowHandle<ConflictDialog> {
        let cwd = dir.to_string_lossy().to_string();
        cx.update(|cx| {
            cx.open_window(Default::default(), |window, cx| {
                let git = cx.new(|cx| ProjectGit::new(cwd.clone(), cx));
                cx.new(|cx| ConflictDialog::new(git, cwd, window, cx))
            })
            .unwrap()
        })
    }

    /// Git runs on a real thread: wait until `ready` holds.
    fn settle(
        visual: &mut VisualTestContext,
        dialog: &Entity<ConflictDialog>,
        ready: impl Fn(&ConflictDialog) -> bool,
    ) {
        for _ in 0..400 {
            visual.run_until_parked();
            if dialog.read_with(visual, |dialog, _| dialog.busy.is_none() && ready(dialog)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the dialog did not settle");
    }

    fn click(visual: &mut VisualTestContext, selector: &'static str) {
        let bounds = visual
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not on screen"));
        visual.simulate_click(bounds.center(), Default::default());
        visual.run_until_parked();
    }

    #[gpui::test]
    fn files_are_resolved_by_a_side_or_the_merge_and_the_merge_is_committed(
        cx: &mut TestAppContext,
    ) {
        cx.executor().allow_parking();
        let dir = conflicted();
        let window = open(dir.path(), cx);
        let dialog = window.root(cx).unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        settle(visual, &dialog, |dialog| dialog.conflicts.is_some());
        assert_eq!(
            dialog.read_with(visual, |dialog, _| dialog.files()),
            ["gone.txt", "same.txt"]
        );
        assert!(visual.debug_bounds("conflict-finish").is_none());
        // Their side deleted gone.txt: accepting ours keeps the file.
        click(visual, "conflict-yours-0");
        settle(visual, &dialog, |dialog| dialog.files().len() == 1);
        assert!(dir.path().join("gone.txt").exists());
        // The other file goes through the three-way merge.
        click(visual, "conflict-merge-0");
        settle(visual, &dialog, |dialog| dialog.merge.is_some());
        let view = dialog
            .read_with(visual, |dialog, _| dialog.merge_view())
            .unwrap();
        assert_eq!(
            view.read_with(visual, |view, cx| view.result_text(cx)),
            "one\ntwo\nthree\n"
        );
        click(visual, "merge-accept-theirs-0");
        click(visual, "merge-ignore-ours-0");
        click(visual, "merge-apply");
        settle(visual, &dialog, |dialog| {
            dialog.merge.is_none() && dialog.files().is_empty()
        });
        assert_eq!(
            std::fs::read_to_string(dir.path().join("same.txt")).unwrap(),
            "one\ntopic\nthree\n"
        );
        let finished = std::rc::Rc::new(std::cell::RefCell::new(None));
        let seen = finished.clone();
        let _subscription = visual.update(|_, cx| {
            cx.subscribe(&dialog, move |_, event: &ConflictDialogEvent, _| {
                if let ConflictDialogEvent::Finished(text) = event {
                    *seen.borrow_mut() = Some(text.clone());
                }
            })
        });
        click(visual, "conflict-finish");
        settle(visual, &dialog, |_| finished.borrow().is_some());
        assert_eq!(finished.borrow().as_deref(), Some("Merge committed"));
        assert!(!scm::merge_in_progress(dir.path()));
    }

    #[gpui::test]
    fn a_file_one_side_deleted_cannot_be_merged_and_abort_restores(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        let dir = conflicted();
        let window = open(dir.path(), cx);
        let dialog = window.root(cx).unwrap();
        let visual = &mut VisualTestContext::from_window(window.into(), cx);
        settle(visual, &dialog, |dialog| dialog.conflicts.is_some());
        // gone.txt has no "theirs" to merge with.
        click(visual, "conflict-merge-0");
        settle(visual, &dialog, |_| true);
        assert!(dialog.read_with(visual, |dialog, _| dialog.merge.is_none()));
        let finished = std::rc::Rc::new(std::cell::RefCell::new(None));
        let seen = finished.clone();
        let _subscription = visual.update(|_, cx| {
            cx.subscribe(&dialog, move |_, event: &ConflictDialogEvent, _| {
                if let ConflictDialogEvent::Finished(text) = event {
                    *seen.borrow_mut() = Some(text.clone());
                }
            })
        });
        click(visual, "conflict-abort");
        settle(visual, &dialog, |_| finished.borrow().is_some());
        assert_eq!(finished.borrow().as_deref(), Some("Aborted the merge"));
        assert!(!scm::merge_in_progress(dir.path()));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("same.txt")).unwrap(),
            "one\nmain\nthree\n"
        );
    }
}
