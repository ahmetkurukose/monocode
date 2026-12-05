//! Archiving and deleting projects from their menu, and opening them in an
//! external editor (useProjectMenu.tsx and App.tsx's onRemoveProject).
use super::*;
use monocode_core::external_editor::{self, ExternalEditor};

impl Shell {
    /// Finds installed editors once, off the main thread; the first lookup
    /// may read the login shell's PATH.
    pub(super) fn scan_external_editors(&mut self, cx: &mut Context<Self>) {
        let work = cx
            .background_executor()
            .spawn(async { external_editor::installed() });
        cx.spawn(async move |this, cx| {
            let editors = work.await;
            let _ = this.update(cx, |this, _| this.external_editors = Some(editors));
        })
        .detach();
    }
    pub(super) fn external_editor_menu(&self) -> MenuAction {
        let item = MenuAction::new("external-editor", "Open in editor").icon("app-window");
        let none =
            |label: &str| vec![MenuAction::new("external-editor:none", label).disabled(true)];
        match &self.external_editors {
            None => item.disabled(true).submenu(none("Looking for editors…")),
            Some(editors) if editors.is_empty() => item.submenu(none("No supported editors found")),
            Some(editors) => item.submenu(
                editors
                    .iter()
                    .map(|ExternalEditor { id, name }| {
                        MenuAction::new(format!("external-editor:{id}"), *name)
                    })
                    .collect(),
            ),
        }
    }
    pub(super) fn open_in_external_editor(
        &mut self,
        editor: &str,
        path: &str,
        cx: &mut Context<Self>,
    ) {
        let (editor, path) = (editor.to_owned(), path.to_owned());
        let work = cx
            .background_executor()
            .spawn(async move { external_editor::open(&editor, &path) });
        cx.spawn(async move |this, cx| {
            if let Err(error) = work.await {
                let _ = this.update(cx, |this, cx| {
                    this.error = Some(error);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Closes the project's tabs and drops it from the rail. Its chats stay in
    /// history, and opening the folder again (or a new chat there) restores it.
    pub(super) fn archive_project(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.is_chats(path) {
            return;
        }
        self.leave_project(path, window, cx);
        self.workspace.archived_projects.retain(|p| p != path);
        self.workspace.archived_projects.insert(0, path.to_owned());
        self.persist(cx);
        self.sync_settings(cx);
        cx.notify();
    }
    pub(super) fn unarchive_project(&mut self, path: &str, cx: &mut Context<Self>) {
        self.workspace.add_project(path);
        self.persist(cx);
        self.sync_settings(cx);
        cx.notify();
    }
    /// Asks before deleting every conversation in the project. The folder on
    /// disk is left alone; opening it again brings the project back empty.
    pub(super) fn confirm_delete_project(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.project_sessions(&path).len();
        let detail = match count {
            0 => String::new(),
            1 => "Its 1 saved conversation will be deleted. ".into(),
            n => format!("Its {n} saved conversations will be deleted. "),
        } + "The folder on disk stays put, and opening it again brings the project back empty.";
        let prompt = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("Delete “{}”?", self.project_label(&path)),
            Some(&detail),
            &["Delete", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if prompt.await != Ok(0) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.delete_project(&path, window, cx)
            });
        })
        .detach();
    }
    pub(super) fn delete_project(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sessions = self.project_sessions(path);
        self.leave_project(path, window, cx);
        self.workspace.archived_projects.retain(|p| p != path);
        self.workspace.project_rail_assignments.remove(path);
        self.workspace.project_appearance.remove(path);
        self.set_project_terminal_setup(path, None, cx);
        self.save_project_runs(path, Default::default(), cx);
        self.workspace.project_focus.remove(path);
        self.workspace.collapsed.remove(path);
        self.persist(cx);
        self.sync_settings(cx);
        for id in sessions {
            self.delete_session(id, window, cx);
        }
        cx.notify();
    }
    /// Asks before permanently deleting the conversation in a tab.
    pub(super) fn confirm_delete_session(
        &mut self,
        id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let title = self.session_metadata(id, cx).display_title();
        let prompt = window.prompt(
            gpui::PromptLevel::Warning,
            &format!("Delete “{title}”?"),
            Some("This conversation and its saved settings will be removed permanently."),
            &["Delete", "Cancel"],
            cx,
        );
        cx.spawn(async move |this, cx| {
            if prompt.await != Ok(0) {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| this.delete_session(id, window, cx));
        })
        .detach();
    }

    pub(super) fn project_sessions(&self, path: &str) -> Vec<i64> {
        self.session_summaries
            .values()
            .filter(|summary| summary.cwd == path)
            .map(|summary| summary.id)
            .collect()
    }
    /// Follows the Chats setting: lists the Chats folder first, or closes
    /// its tabs and takes it off the rail. Its conversations stay in history
    /// and come back with it.
    pub(super) fn sync_chats(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match (crate::chats::folder(cx), self.workspace.chats.clone()) {
            (Some(folder), None) => self.workspace.set_chats(folder),
            (None, Some(folder)) => {
                // First, so that closing its last tab opens no new chat.
                self.workspace.chats = None;
                self.leave_project(&folder, window, cx);
            }
            _ => return,
        }
        self.persist(cx);
        self.invalidate_chrome(cx);
        cx.notify();
    }
    /// Closes the project's panes and moves to another project if it was current.
    fn leave_project(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        let sessions: HashSet<i64> = self.project_sessions(path).into_iter().collect();
        // Its app view, Search and Mono tabs go with it.
        let scope = format!("{}\0", monocode_core::files::path_key(path));
        let panes: Vec<i64> = self
            .workspace
            .open_sessions()
            .into_iter()
            .filter(|pane| {
                sessions.contains(&self.workspace.session_for_pane(*pane))
                    || (self.view_pane_scope(*pane)).is_some_and(|s| s.starts_with(&scope))
            })
            .collect();
        for pane in panes {
            self.close_pane(pane, window, cx);
        }
        self.workspace.projects.retain(|p| p != path);
        self.forget_project_sleep(path);
        self.workspace.project_rail_sessions_shown.remove(path);
        let gone =
            |tab: &TitleTab| matches!(tab, TitleTab::ProjectApp { project, .. } if project == path);
        self.workspace.title_order.retain(|tab| !gone(tab));
        self.workspace.scope_focus.retain(|_, tab| !gone(tab));
        self.workspace.prune_pinned_tabs();
        self.workspace.project_rail_pinned.remove(path);
        self.workspace.project_rail_expanded.remove(path);
        if self.workspace.project == path {
            let next = self
                .workspace
                .projects
                .first()
                .cloned()
                .unwrap_or_else(|| std::env::var("HOME").unwrap_or_else(|_| "/".into()));
            if !self.workspace.projects.contains(&next) {
                self.workspace.add_project(&next);
            }
            self.select_project(next, window, cx);
        }
    }
}
