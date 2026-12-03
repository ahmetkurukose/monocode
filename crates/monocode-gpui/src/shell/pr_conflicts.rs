//! Resolving a pull request's conflicts from the Inbox. GitHub merges on its
//! side and refuses when the branch conflicts with its base, so the base is
//! merged into the pull request's branch here, the conflicts are resolved in
//! the Conflicts window, and the branch is pushed: in the project's checkout,
//! or in a worktree of its own when Settings › Worktrees says so.
use super::*;
use crate::conflict_dialog::{ConflictDialog, ConflictDialogEvent};
use monocode_core::inbox::{Item, PrMerge};
use std::path::{Path, PathBuf};

pub(super) struct PrConflicts {
    dialog: Entity<ConflictDialog>,
    /// The project the pull request belongs to.
    project: String,
    merge: PrMerge,
    _subscription: Subscription,
}

/// The folder worktrees go under, when pull request conflicts are to be
/// resolved in one instead of in the project's checkout.
fn worktree_root(store: &Database) -> Option<PathBuf> {
    let db = crate::runtime::locked(store).ok()?;
    let prefs = monocode_core::worktree::meta::prefs(&db).ok()?;
    prefs
        .resolve_pr_conflicts_in_worktree
        .then(|| prefs.root_or_default())
}

/// The worktree for one pull request's conflicts. Asks git, so not for the
/// UI thread.
fn worktree_path(root: &Path, project: &Path, number: i64) -> PathBuf {
    let main = monocode_core::git::worktrees(project)
        .ok()
        .and_then(|trees| trees.into_iter().next())
        .map(|tree| PathBuf::from(tree.path))
        .unwrap_or_else(|| project.to_path_buf());
    monocode_core::worktree::layout::repo_dir(root, &main).join(format!("pr-{number}-conflicts"))
}

impl Shell {
    /// Merges the pull request's base into its branch and opens the
    /// conflicts, unless an agent is working where that would happen.
    pub(super) fn resolve_pr_conflicts(
        &mut self,
        item: Item,
        base: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(inbox) = self.inbox.clone() else {
            return;
        };
        if self.pr_conflicts.is_some() {
            return;
        }
        let project = item.project_path.clone();
        let root = worktree_root(&self.store);
        if root.is_none()
            && let Some(agent) = self.agent_working_in(&project, cx)
        {
            let message = format!(
                "Can't switch branches while \"{agent}\" is working in this checkout. Wait for \
                 it to finish, stop it, or resolve pull request conflicts in a worktree \
                 (Settings › Worktrees)."
            );
            inbox.update(cx, |inbox, cx| inbox.finish_resolving(Err(message), cx));
            return;
        }
        inbox.update(cx, |inbox, cx| inbox.begin_resolving(cx));
        let (repo, number) = (item.repo.clone(), item.number);
        let folder = project.clone();
        let work = cx.background_executor().spawn(async move {
            let worktree = root.map(|root| worktree_path(&root, Path::new(&folder), number));
            monocode_core::inbox::pr_merge_base(
                Path::new(&folder),
                &repo,
                number,
                &base,
                worktree.as_deref(),
            )
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| {
                // The footer and the Changes panel follow the new branch.
                this.git.update(cx, |git, cx| git.changed(cx));
                let Some(inbox) = this.inbox.clone() else {
                    return;
                };
                match result {
                    Ok(merge) => {
                        inbox.update(cx, |inbox, cx| inbox.finish_resolving(Ok(None), cx));
                        this.open_pr_conflicts(project, merge, window, cx);
                    }
                    Err(error) => {
                        inbox.update(cx, |inbox, cx| inbox.finish_resolving(Err(error), cx))
                    }
                }
            });
        })
        .detach();
    }

    fn open_pr_conflicts(
        &mut self,
        project: String,
        merge: PrMerge,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cwd = merge.cwd.clone();
        let git = cx.new(|cx| crate::git_status::ProjectGit::new(cwd.clone(), cx));
        let dialog = cx.new(|cx| ConflictDialog::new(git, cwd, window, cx).pushing());
        let subscription = cx.subscribe(&dialog, |this, _, event: &ConflictDialogEvent, cx| {
            let Some(state) = this.pr_conflicts.take() else {
                return;
            };
            this.git.update(cx, |git, cx| git.changed(cx));
            let finished = match event {
                ConflictDialogEvent::Finished(what) => Some(what.clone()),
                ConflictDialogEvent::Close => None,
            };
            let mut notice = finished.clone();
            if state.merge.worktree {
                if finished.is_some() {
                    // Pushed or given up: the worktree has done its part.
                    let (project, path) = (state.project.clone(), state.merge.cwd.clone());
                    cx.background_executor()
                        .spawn(async move {
                            let _ = monocode_core::inbox::pr_merge_cleanup(
                                Path::new(&project),
                                Path::new(&path),
                            );
                        })
                        .detach();
                } else {
                    notice = Some(format!(
                        "The merge is kept in {}. Resolve conflicts again to go on.",
                        state.merge.cwd
                    ));
                }
            } else if finished.is_none() {
                notice = Some(format!(
                    "{} is left as it is, on {}. Resolve conflicts again to go on.",
                    state.project, state.merge.branch
                ));
            }
            if let Some(inbox) = this.inbox.clone() {
                inbox.update(cx, |inbox, cx| inbox.finish_resolving(Ok(notice), cx));
            }
            cx.notify();
        });
        self.pr_conflicts = Some(PrConflicts {
            dialog,
            project,
            merge,
            _subscription: subscription,
        });
        cx.notify();
    }

    /// The Conflicts window of a pull request, drawn over everything.
    pub(super) fn pr_conflict_overlay(&self, window: &Window) -> Option<AnyElement> {
        let state = self.pr_conflicts.as_ref()?;
        Some(crate::modal::window_overlay(window, state.dialog.clone()).into_any_element())
    }
}
