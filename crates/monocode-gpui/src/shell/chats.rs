//! What Chats (`crate::chats`) adds to the shell beyond its row: folders as
//! rows of the project tree, each with a name and instructions for its
//! sessions' agents, and moving a conversation to another project.
use super::project_rail::ProjectRailRow;
use super::*;
use monocode_core::session_groups::Groups;

/// The folder dialog: a folder's name and its instructions.
pub(super) struct FolderDialog {
    project: String,
    folder: String,
    pub(super) name: Entity<input::Input>,
    pub(super) instructions: Entity<input::Input>,
    _events: Vec<Subscription>,
}

impl Shell {
    /// Changes one project's folders, whichever project the view is on.
    pub(super) fn update_project_groups(
        &mut self,
        project: &str,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Groups),
    ) {
        let project = project.to_owned();
        let groups = self.groups.entry(project.clone()).or_default();
        change(groups);
        let groups = groups.clone();
        self.store_write("save folders", cx, move |store| {
            store.save_groups(&project, &groups)
        });
        self.invalidate_chrome(cx);
        cx.notify();
    }

    /// Publishes each filed session's folder instructions for conversations
    /// to read when a turn starts. Cheap: only folders that have any count.
    pub(super) fn sync_folder_instructions(&self, cx: &mut Context<Self>) {
        let mut instructions = HashMap::new();
        for groups in self.groups.values() {
            for folder in groups.folders.iter().filter(|f| !f.instructions.is_empty()) {
                for session in &folder.session_ids {
                    instructions.insert(*session, folder.instructions.clone());
                }
            }
        }
        let instructions = crate::chats::FolderInstructions(instructions);
        if cx.try_global::<crate::chats::FolderInstructions>() != Some(&instructions) {
            cx.set_global(instructions);
        }
    }

    // --- folders in the project tree -------------------------------------

    /// The rows of `project`'s folders, each followed by its sessions while
    /// open. Takes those sessions out of `ids`, which lists what the tree
    /// would otherwise show under the project, newest first.
    pub(super) fn project_rail_folder_rows(
        &self,
        project: &str,
        ids: &mut Vec<i64>,
    ) -> Vec<ProjectRailRow> {
        let Some(groups) = self.groups.get(project).filter(|g| !g.folders.is_empty()) else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for folder in &groups.folders {
            let sessions: Vec<i64> = (ids.iter().copied())
                .filter(|id| folder.session_ids.contains(id))
                .collect();
            ids.retain(|id| !sessions.contains(id));
            rows.push(ProjectRailRow::Folder {
                project: project.to_owned(),
                id: folder.id.clone(),
                sessions: sessions.len(),
                last: false,
            });
            if !folder.collapsed {
                rows.extend(
                    sessions
                        .into_iter()
                        .map(|id| ProjectRailRow::WorktreeSession {
                            project: project.to_owned(),
                            id,
                            last: false,
                        }),
                );
            }
        }
        rows
    }

    pub(super) fn project_rail_folder_row(
        &mut self,
        project: String,
        id: String,
        sessions: usize,
        last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(folder) = (self.groups.get(&project))
            .and_then(|groups| groups.folder(&id))
            .cloned()
        else {
            return div().into_any_element();
        };
        let n = super::project_rail_worktrees::ordinal(&format!("{project}\0{id}"));
        let expanded = !folder.collapsed;
        let instructed = !folder.instructions.is_empty();
        let selector = format!("rail-folder-{id}");
        let add_selector = format!("rail-folder-new-{id}");
        let (toggle_project, toggle_id) = (project.clone(), id.clone());
        let (menu_project, menu_id) = (project.clone(), id.clone());
        let (add_project, add_id) = (project.clone(), id.clone());
        let label = format!("Folder, {}", folder.name);
        self.project_rail_child_frame(("rail-folder-row", n).into(), &project, last, cx)
            .child(
                self.project_rail_child_button(&project, ("rail-folder", n), label, false)
                    .debug_selector(move || selector.clone())
                    .group("rail-folder-hover")
                    .aria_expanded(expanded)
                    .gap(px(6.))
                    .child(
                        div()
                            .size(px(14.))
                            .ml(px(-4.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                icon(
                                    if expanded {
                                        "chevron-down"
                                    } else {
                                        "chevron-right"
                                    },
                                    11.,
                                )
                                .text_color(content(0.5)),
                            ),
                    )
                    .child(
                        icon(if expanded { "folder-open" } else { "folder" }, 13.)
                            .flex_shrink_0()
                            .text_color(content(0.5)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(SharedString::from(folder.name.clone())),
                    )
                    // A folder that tells its agents something says so.
                    .when(instructed, |d| {
                        d.child(
                            icon("sparkles", 11.)
                                .flex_shrink_0()
                                .text_color(content(0.4)),
                        )
                    })
                    .when(sessions > 0, |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(content(0.4))
                                .group_hover("rail-folder-hover", |s| s.invisible())
                                .child(sessions.to_string()),
                        )
                    })
                    .child(
                        div()
                            .id(("rail-folder-new", n))
                            .debug_selector(move || add_selector.clone())
                            .role(Role::Button)
                            .aria_label(format!("New session in {}", folder.name))
                            .absolute()
                            .right(px(4.))
                            .top(px(3.))
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .invisible()
                            .group_hover("rail-folder-hover", |s| s.visible())
                            .hover(|s| s.bg(content(0.12)))
                            .child(icon("plus", 13.))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.new_session_in_folder(&add_project, &add_id, window, cx);
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let id = toggle_id.clone();
                        this.update_project_groups(&toggle_project, cx, |groups| {
                            groups.toggle_folder(&id)
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            // The folder menu works on the project in view.
                            if this.workspace.project != menu_project {
                                this.select_project(menu_project.clone(), window, cx);
                            }
                            this.open_menu(
                                MenuTarget::Folder(menu_id.clone()),
                                Anchor::Point(e.position),
                                window,
                                cx,
                            );
                        }),
                    ),
            )
            .into_any_element()
    }

    /// A folder just made from the session menu gets its name: in the
    /// sidebar's own row, or, in the tree, in the folder dialog.
    pub(super) fn name_new_folder(
        &mut self,
        project: &str,
        folder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.project != project {
            self.select_project(project.to_owned(), window, cx);
        }
        self.open_folder_dialog(folder, window, cx);
    }

    /// A new session filed in `folder`, in the project the folder is in.
    pub(super) fn new_session_in_folder(
        &mut self,
        project: &str,
        folder: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.project != project {
            self.select_project(project.to_owned(), window, cx);
        }
        if self.workspace.project == project {
            self.create_in_folder(folder.to_owned(), cx);
        }
    }

    // --- the folder dialog ------------------------------------------------

    pub(super) fn open_folder_dialog(
        &mut self,
        folder: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = self.workspace.project.clone();
        let Some(current) = (self.groups.get(&project))
            .and_then(|groups| groups.folder(&folder))
            .cloned()
        else {
            return;
        };
        self.close_menu(cx);
        self.close_preview(cx);
        let name = cx.new(|cx| {
            let mut name = input::Input::field("Folder name", "Name", content(0.3), cx);
            name.set_text(current.name.clone(), cx);
            name
        });
        let instructions = cx.new(|cx| {
            let mut field = input::Input::new(cx);
            field.set_font_size(13.);
            field.set_line_height(20.);
            field.set_min_height(120.);
            field.set_max_height(280.);
            field.set_placeholder(
                "For example: explain as you would to an eight-year-old, and \
                 give hints instead of the answer.",
                cx,
            );
            field.set_text(current.instructions.clone(), cx);
            field
        });
        let events = vec![
            cx.subscribe_in(
                &name,
                window,
                |this, _, _: &input::Submitted, window, cx| this.save_folder_dialog(window, cx),
            ),
            cx.subscribe_in(
                &instructions,
                window,
                |this, _, _: &input::Submitted, window, cx| this.save_folder_dialog(window, cx),
            ),
        ];
        window.focus(&instructions.read(cx).focus_handle(cx), cx);
        self.folder_dialog = Some(FolderDialog {
            project,
            folder,
            name,
            instructions,
            _events: events,
        });
        cx.notify();
    }

    pub(super) fn close_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.folder_dialog.take().is_some() {
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    pub(super) fn save_folder_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.folder_dialog.take() else {
            return;
        };
        let name = dialog.name.read(cx).content.to_string();
        let instructions = dialog.instructions.read(cx).content.to_string();
        let folder = dialog.folder.clone();
        self.update_project_groups(&dialog.project, cx, |groups| {
            groups.rename_folder(&folder, &name);
            groups.set_instructions(&folder, &instructions);
        });
        self.focus_active(window, cx);
    }

    /// The folder dialog, centred over the window.
    pub(super) fn folder_modal(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.folder_dialog.as_ref()?;
        let viewport = window.viewport_size();
        let width = 460f32.min(viewport.width.as_f32() - 24.);
        let weak = cx.weak_entity();
        let field = |input: Entity<input::Input>, single: bool| {
            div()
                .px(px(10.))
                .when(single, |d| d.h(px(36.)).flex().items_center())
                .when(!single, |d| d.py_2())
                .rounded_md()
                .border_1()
                .border_color(content(0.1))
                .bg(content(0.05))
                .text_size(px(13.))
                .text_color(content(1.))
                .child(input)
        };
        let caption = |text: &'static str| {
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(content(0.8))
                .child(text)
        };
        Some(
            div()
                .absolute()
                .size_full()
                .child(crate::modal::scrim("folder-dialog-scrim"))
                .child(
                    popover("folder-dialog-modal", Anchor::Center)
                        .modal_surface(self.workspace.boxy_layout())
                        .width(width)
                        .gap(0.)
                        .priority(60)
                        .on_dismiss(move |window, cx| {
                            let _ =
                                weak.update(cx, |this, cx| this.close_folder_dialog(window, cx));
                        })
                        .child(
                            div()
                                .id("folder-dialog")
                                .debug_selector(|| "folder-dialog".into())
                                .role(Role::Dialog)
                                .aria_label("Folder")
                                .p_4()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .text_size(px(12.))
                                .child(
                                    div()
                                        .text_size(px(14.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(content(1.))
                                        .child("Folder"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1p5()
                                        .child(caption("Name"))
                                        .child(field(dialog.name.clone(), true)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_1p5()
                                        .child(caption("Instructions"))
                                        .child(field(dialog.instructions.clone(), false))
                                        .child(
                                            div()
                                                .text_size(px(11.))
                                                .text_color(content(0.45))
                                                .child(
                                                    "Every session in this folder follows these, \
                                                     starting with its next message. Shift+Enter \
                                                     starts a new line.",
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap_2()
                                        .child(
                                            crate::modal::ghost_button("folder-cancel", "Cancel")
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.close_folder_dialog(window, cx)
                                                })),
                                        )
                                        .child(
                                            crate::modal::primary_button("folder-save", "Save")
                                                .debug_selector(|| "folder-save".into())
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.save_folder_dialog(window, cx)
                                                })),
                                        ),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    // --- moving a conversation to a project -------------------------------

    /// The session menu's "Move to project" for a conversation in Chats: the
    /// user's projects, in the rail's order.
    pub(super) fn move_to_project_menu(&self, id: i64, cx: &App) -> Option<MenuItem> {
        let cwd = self.session_metadata(id, cx).summary.cwd.clone();
        if !self.workspace.is_chats(&cwd) {
            return None;
        }
        let projects: Vec<MenuAction> = (self.workspace.visible_project_order().into_iter())
            .filter(|project| *project != cwd)
            .map(|project| {
                MenuAction::new(format!("move-to:{project}"), self.project_label(&project))
            })
            .collect();
        Some(
            MenuAction::new("move-to", "Move to project")
                .icon("folder-open")
                .disabled(projects.is_empty())
                .submenu(projects)
                .into(),
        )
    }

    /// Moves a conversation to `project` and shows it there. Its history
    /// goes along; the agent starts a new session of its own in the
    /// project's folder and is given what was said so far with the next
    /// message.
    pub(super) fn move_session_to_project(
        &mut self,
        id: i64,
        project: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(from) = self.session_summaries.get(&id).map(|s| s.cwd.clone()) else {
            return;
        };
        if from == project {
            return;
        }
        if self.session_metadata(id, cx).busy {
            self.error = Some("Wait for the agent to finish before moving the conversation".into());
            cx.notify();
            return;
        }
        // What it opened stays with another chat of the folder it leaves.
        if !self.hand_over_panes(id, window, cx) {
            return;
        }
        if self.workspace.tab_of(id).is_some() {
            self.close_pane(id, window, cx);
        }
        if self.workspace.tab_of(id).is_some() {
            self.error = Some("Could not move a conversation that is still open".into());
            cx.notify();
            return;
        }
        // The loaded conversation belongs to the old folder: its checkout,
        // completions and agent process. It is read again from the store.
        self.sessions.remove(&id);
        self.update_project_groups(&from, cx, |groups| groups.remove_sessions(&[id]));
        let store = self.store.clone();
        let target = project.clone();
        let work = cx
            .background_executor()
            .spawn(async move { locked(&store)?.move_session(id, &target) });
        cx.spawn_in(window, async move |this, cx| {
            let result = work.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(summary) => {
                    this.session_summaries.insert(id, summary);
                    this.workspace.add_project(&project);
                    this.select_project(project, window, cx);
                    this.open_main_agent(id, window, cx);
                    this.invalidate_chrome(cx);
                    this.persist(cx);
                    cx.notify();
                }
                Err(error) => {
                    this.error = Some(format!("Could not move the conversation: {error}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
