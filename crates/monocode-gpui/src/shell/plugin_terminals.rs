//! The shell's side of the plugins' `terminal.*` methods
//! (`crate::plugin_api::terminal`): opening a shell in a project's dock the
//! way the user's Terminal: New does, and listing the dock's terminals.
use super::*;
use monocode_core::files::path_key;

impl Shell {
    /// Opens a login shell in `project`'s dock, in `cwd`, started with the
    /// project's terminal setup plus `env`, and types `command` once the
    /// shell is ready. The tab is not saved with the dock: it ends with the
    /// app, like a run's. `focus` gives it the keyboard when the project is
    /// in front. An error is a sentence for the caller.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plugin_open_terminal(
        &mut self,
        project: &str,
        cwd: String,
        env: Vec<(String, String)>,
        command: Option<String>,
        title: Option<String>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Entity<Terminal>, String> {
        let key = path_key(project);
        let project = (self.workspace.projects.iter())
            .find(|known| path_key(known) == key)
            .cloned()
            .ok_or_else(|| "This project is not open.".to_owned())?;
        if self.refuse_terminal_in_removed_worktree(&cwd, cx) {
            return Err("The folder is in a worktree that is being removed.".into());
        }
        self.wake_project(&project, cx);
        // A restored dock's shells come first, so the lists stay in step.
        self.ensure_terminals(&project, cx);
        let mut launch = self.terminal_launch(&project, &cwd);
        launch.environment.extend(env);
        let terminal = self.spawn_terminal_with(cwd.clone(), launch, cx);
        if let Some(title) = title {
            terminal.update(cx, |terminal, cx| terminal.pin_title(title, cx));
        }
        if let Some(command) = command {
            terminal.update(cx, |terminal, cx| terminal.run(&command, cx));
        }
        let viewport = self.viewport();
        let dock = self.workspace.docks.entry(project.clone()).or_default();
        let was_open = dock.open && !dock.terminals.is_empty();
        dock.size = dock.side.clamp(dock.size, viewport);
        let added = dock.add_transient(cwd);
        self.terminals
            .entry(project.clone())
            .or_default()
            .push(terminal.clone());
        if project == self.workspace.project {
            self.dock_tab_scroll.scroll_to_item(added);
            if !was_open {
                self.slide_dock(true, cx);
            }
            if focus {
                self.focus_terminal(window, cx);
            }
            self.fit_sidebar(cx);
        }
        self.persist(cx);
        cx.notify();
        Ok(terminal)
    }

    /// Every dock tab that is a terminal (a shell or a run, not a feature's
    /// view), with the project whose dock holds it.
    pub(crate) fn plugin_dock_terminals(&self, cx: &App) -> Vec<(String, Entity<Terminal>)> {
        let mut found = Vec::new();
        for project in &self.workspace.projects {
            let Some(tabs) = self.terminals.get(project) else {
                continue;
            };
            for tab in tabs {
                if tab.read(cx).hosted_view().is_none() {
                    found.push((project.clone(), tab.clone()));
                }
            }
        }
        found
    }
}
