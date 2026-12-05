//! The conversations window: a project's "All conversations…" or "Show
//! archived…", or the command palette. It lists the conversations of one
//! project, or of every project, either the active ones or the archived
//! ones, and the projects archived from the rail. Rows are searchable and
//! drawn only while in view, so a long list stays quick. A conversation opens
//! (which takes it out of the archive), is archived or unarchived in place,
//! or deleted.

use crate::{
    everywhere::{hint, keycap},
    input::{self, Input},
    theme::*,
};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Render, Role,
    ScrollStrategy, SharedString, Stateful, Subscription, UniformListScrollHandle, Window, div,
    prelude::*, px, uniform_list,
};

const ROW: f32 = 36.;
const LIST_HEIGHT: f32 = 440.;

/// A listed conversation, archived or not.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ArchivedSession {
    pub id: i64,
    pub archived: bool,
    pub title: String,
    pub provider: String,
    /// Its project's folder and name.
    pub project: String,
    pub project_label: String,
    pub updated_at: u64,
}

/// A project archived from the rail.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ArchivedProject {
    pub path: String,
    pub label: String,
    /// How many conversations it keeps.
    pub sessions: usize,
}

/// Every conversation, newest first, and the archived projects.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Archive {
    pub sessions: Vec<ArchivedSession>,
    pub projects: Vec<ArchivedProject>,
}

pub(crate) enum Event {
    Open(i64),
    Archive(i64),
    Unarchive(i64),
    Delete(i64),
    UnarchiveProject(String),
    DeleteProject(String),
    Dismiss,
}

/// What the list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    /// The conversations of the project the window was opened for.
    Project,
    /// Every project's conversations.
    All,
    /// The archived projects.
    Projects,
}

/// Which conversations the list shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shelf {
    Active,
    Archived,
}

/// The order of the rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Sort {
    /// Last used first.
    Newest,
    Oldest,
    /// By title, A to Z.
    Title,
    /// By project name, each project's newest first.
    Project,
}

/// The row a first press of Delete is waiting on.
#[derive(Clone, Debug, PartialEq)]
enum Pending {
    Session(i64),
    Project(String),
}

pub(crate) struct ArchiveView {
    pub(crate) search: Entity<Input>,
    /// The project the window was opened for: its folder and name.
    project: Option<(String, String)>,
    scope: Scope,
    shelf: Shelf,
    archive: Archive,
    /// The shown rows, as indices into the scope's list.
    visible: Vec<usize>,
    active: Option<usize>,
    /// Delete asks once more before it deletes.
    sort: Sort,
    pending: Option<Pending>,
    scroll: UniformListScrollHandle,
    _changed: Subscription,
}

impl EventEmitter<Event> for ArchiveView {}
impl Focusable for ArchiveView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

/// "Nov 3", with the year once it is not this one.
fn date_label(at: u64, now: i64) -> String {
    use chrono::{Datelike, Local, TimeZone};
    if at == 0 {
        return String::new();
    }
    let (Some(day), Some(today)) = (
        Local
            .timestamp_millis_opt(at.min(i64::MAX as u64) as i64)
            .single(),
        Local.timestamp_millis_opt(now).single(),
    ) else {
        return String::new();
    };
    if day.year() == today.year() {
        day.format("%b %-d").to_string()
    } else {
        day.format("%b %-d, %Y").to_string()
    }
}

impl ArchiveView {
    /// `project` is the folder and name of the project to list first; without
    /// one, or with `scope` set, the window starts elsewhere.
    pub(crate) fn new(
        project: Option<(String, String)>,
        scope: Option<Scope>,
        shelf: Shelf,
        archive: Archive,
        cx: &mut Context<Self>,
    ) -> Self {
        let search =
            cx.new(|cx| Input::command_field("Search Conversations", Self::placeholder(shelf), cx));
        let changed = cx.subscribe(&search, |this, _, _: &input::Changed, cx| {
            this.active = None;
            this.pending = None;
            this.refilter(cx);
        });
        let fallback = if project.is_some() {
            Scope::Project
        } else {
            Scope::All
        };
        let mut this = Self {
            search,
            scope: scope
                .filter(|scope| *scope != Scope::Project || project.is_some())
                .unwrap_or(fallback),
            project,
            shelf,
            archive,
            visible: Vec::new(),
            active: None,
            sort: Sort::Newest,
            pending: None,
            scroll: UniformListScrollHandle::new(),
            _changed: changed,
        };
        this.refilter(cx);
        this
    }

    /// The archive changed underneath the window.
    pub(crate) fn set_archive(&mut self, archive: Archive, cx: &mut Context<Self>) {
        if self.archive != archive {
            self.archive = archive;
            self.refilter(cx);
        }
    }

    pub(crate) fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if self.scope != scope && (scope != Scope::Project || self.project.is_some()) {
            self.scope = scope;
            self.active = None;
            self.pending = None;
            self.refilter(cx);
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
    }

    fn placeholder(shelf: Shelf) -> &'static str {
        match shelf {
            Shelf::Active => "Search conversations…",
            Shelf::Archived => "Search archive…",
        }
    }

    pub(crate) fn set_shelf(&mut self, shelf: Shelf, cx: &mut Context<Self>) {
        if self.shelf != shelf {
            self.shelf = shelf;
            self.active = None;
            self.pending = None;
            self.search.update(cx, |field, cx| {
                field.set_placeholder(Self::placeholder(shelf), cx)
            });
            self.refilter(cx);
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
    }

    pub(crate) fn set_sort(&mut self, sort: Sort, cx: &mut Context<Self>) {
        if self.sort != sort {
            self.sort = sort;
            self.active = None;
            self.pending = None;
            self.refilter(cx);
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
    }

    /// The orders the scope offers: only every project's list sorts by project.
    fn sorts(&self) -> &'static [(Sort, &'static str, &'static str)] {
        const ALL: [(Sort, &str, &str); 4] = [
            (Sort::Newest, "archive-sort-newest", "Newest"),
            (Sort::Oldest, "archive-sort-oldest", "Oldest"),
            (Sort::Title, "archive-sort-title", "Title"),
            (Sort::Project, "archive-sort-project", "Project"),
        ];
        match self.scope {
            Scope::All => &ALL,
            Scope::Project => &ALL[..3],
            // Projects carry no date: as archived, or by name.
            Scope::Projects => &ALL[..0],
        }
    }

    fn refilter(&mut self, cx: &mut Context<Self>) {
        // Every word has to be somewhere in the row, in any order.
        let query = self.search.read(cx).content.to_lowercase();
        let words: Vec<&str> = query.split_whitespace().collect();
        let matches = |texts: &[&str]| {
            words.is_empty() || {
                let row = texts.join("\n").to_lowercase();
                words.iter().all(|word| row.contains(word))
            }
        };
        self.visible = match self.scope {
            Scope::Projects => (self.archive.projects.iter().enumerate())
                .filter(|(_, p)| matches(&[&p.label, &p.path]))
                .map(|(ix, _)| ix)
                .collect(),
            scope => {
                let project = (scope == Scope::Project)
                    .then(|| self.project.as_ref().map(|(path, _)| path.as_str()))
                    .flatten();
                let archived = self.shelf == Shelf::Archived;
                (self.archive.sessions.iter().enumerate())
                    .filter(|(_, s)| s.archived == archived)
                    .filter(|(_, s)| project.is_none_or(|path| s.project == path))
                    .filter(|(_, s)| match project {
                        Some(_) => matches(&[&s.title, &s.provider]),
                        None => matches(&[&s.title, &s.provider, &s.project_label]),
                    })
                    .map(|(ix, _)| ix)
                    .collect()
            }
        };
        if self.scope != Scope::Projects {
            // The archive arrives newest first, and the sorts are stable.
            let sessions = &self.archive.sessions;
            let sort = if self.sorts().iter().any(|(sort, ..)| *sort == self.sort) {
                self.sort
            } else {
                Sort::Newest
            };
            match sort {
                Sort::Newest => {}
                Sort::Oldest => self.visible.reverse(),
                Sort::Title => self
                    .visible
                    .sort_by_cached_key(|ix| sessions[*ix].title.to_lowercase()),
                Sort::Project => self
                    .visible
                    .sort_by_cached_key(|ix| sessions[*ix].project_label.to_lowercase()),
            }
        }
        if self.active.is_some_and(|a| a >= self.visible.len()) {
            self.active = self.visible.len().checked_sub(1);
        }
        let pending_shown = match &self.pending {
            None => true,
            Some(Pending::Session(id)) => self.shown_sessions().any(|s| s.id == *id),
            Some(Pending::Project(path)) => self.shown_projects().any(|p| p.path == *path),
        };
        if !pending_shown {
            self.pending = None;
        }
        cx.notify();
    }

    fn shown_sessions(&self) -> impl Iterator<Item = &ArchivedSession> {
        let sessions = (self.scope != Scope::Projects).then_some(&self.archive.sessions);
        (self.visible.iter()).filter_map(move |ix| sessions?.get(*ix))
    }

    fn shown_projects(&self) -> impl Iterator<Item = &ArchivedProject> {
        let projects = (self.scope == Scope::Projects).then_some(&self.archive.projects);
        (self.visible.iter()).filter_map(move |ix| projects?.get(*ix))
    }

    #[cfg(test)]
    pub(crate) fn titles(&self) -> Vec<String> {
        if self.scope == Scope::Projects {
            self.shown_projects().map(|p| p.label.clone()).collect()
        } else {
            self.shown_sessions().map(|s| s.title.clone()).collect()
        }
    }

    fn step(&mut self, step: isize, cx: &mut Context<Self>) {
        let len = self.visible.len();
        if len == 0 {
            return;
        }
        let next = match self.active {
            None if step < 0 => len - 1,
            None => 0,
            Some(active) => (active as isize + step).rem_euclid(len as isize) as usize,
        };
        self.active = Some(next);
        self.pending = None;
        self.scroll.scroll_to_item(next, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Opens the conversation in row `row`; a project row comes back instead.
    pub(crate) fn open(&mut self, row: usize, cx: &mut Context<Self>) {
        if self.scope == Scope::Projects {
            self.toggle_archive(row, cx);
        } else if let Some(session) = self.shown_sessions().nth(row) {
            cx.emit(Event::Open(session.id));
        }
    }

    /// Archives the conversation in row `row`, or brings an archived one (or
    /// an archived project) back.
    pub(crate) fn toggle_archive(&mut self, row: usize, cx: &mut Context<Self>) {
        self.pending = None;
        if self.scope == Scope::Projects {
            if let Some(project) = self.shown_projects().nth(row) {
                cx.emit(Event::UnarchiveProject(project.path.clone()));
            }
        } else if let Some(session) = self.shown_sessions().nth(row) {
            cx.emit(if session.archived {
                Event::Unarchive(session.id)
            } else {
                Event::Archive(session.id)
            });
        }
        cx.notify();
    }

    /// The first press asks; the second deletes.
    pub(crate) fn delete(&mut self, row: usize, cx: &mut Context<Self>) {
        let target = if self.scope == Scope::Projects {
            (self.shown_projects().nth(row)).map(|p| Pending::Project(p.path.clone()))
        } else {
            (self.shown_sessions().nth(row)).map(|s| Pending::Session(s.id))
        };
        let Some(target) = target else {
            return;
        };
        if self.pending.as_ref() != Some(&target) {
            self.pending = Some(target);
            cx.notify();
            return;
        }
        self.pending = None;
        cx.emit(match target {
            Pending::Session(id) => Event::Delete(id),
            Pending::Project(path) => Event::DeleteProject(path),
        });
        cx.notify();
    }

    fn row_button(
        id: (&'static str, usize),
        label: &'static str,
        danger_ink: bool,
    ) -> Stateful<gpui::Div> {
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .flex_shrink_0()
            .px(px(8.))
            .h(px(22.))
            .flex()
            .items_center()
            .rounded(px(6.))
            .cursor_pointer()
            .text_size(px(11.5))
            .text_color(if danger_ink {
                gpui::hsla(0., 0.66, if is_light() { 0.5 } else { 0.55 }, 1.)
            } else {
                content(0.75)
            })
            .bg(content(0.06))
            .hover(|s| s.bg(content(0.12)))
            .child(label)
    }

    /// Archive or Unarchive, and Delete, shown on the row under the pointer or
    /// the keys.
    fn row_actions(
        &self,
        row: usize,
        archived: bool,
        shown: bool,
        confirm: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(4.))
            .opacity(if shown { 1. } else { 0. })
            .group_hover("archive-row", |s| s.opacity(1.))
            .child(
                Self::row_button(
                    ("archive-unarchive", row),
                    if archived { "Unarchive" } else { "Archive" },
                    false,
                )
                .debug_selector(move || format!("archive-unarchive-{row}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.toggle_archive(row, cx);
                })),
            )
            .child(
                Self::row_button(
                    ("archive-delete", row),
                    if confirm {
                        "Delete — click again"
                    } else {
                        "Delete"
                    },
                    true,
                )
                .debug_selector(move || format!("archive-delete-{row}"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.delete(row, cx);
                })),
            )
    }

    fn row_frame(&self, row: usize, label: SharedString) -> Stateful<gpui::Div> {
        div()
            .id(("archive-row", row))
            .debug_selector(move || format!("archive-row-{row}"))
            .role(Role::ListBoxOption)
            .aria_label(label)
            .group("archive-row")
            .mx(px(8.))
            .h(px(ROW))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(8.))
            .cursor_pointer()
            .when(self.active == Some(row), |d| d.bg(content(0.08)))
            .hover(|s| s.bg(content(0.06)))
    }

    fn session_row(&self, row: usize, now: i64, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.shown_sessions().nth(row)?;
        let confirm = self.pending == Some(Pending::Session(session.id));
        let shown = confirm || self.active == Some(row);
        let project = (self.scope == Scope::All).then(|| session.project_label.clone());
        Some(
            self.row_frame(row, session.title.clone().into())
                .child(provider_icon(&session.provider, 14.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .text_color(content(0.92))
                        .child(session.title.clone()),
                )
                .children(project.map(|project| {
                    div()
                        .flex_shrink_0()
                        .max_w(px(160.))
                        .truncate()
                        .px(px(6.))
                        .rounded(px(5.))
                        .bg(content(0.06))
                        .text_size(px(10.5))
                        .text_color(content(0.55))
                        .child(project)
                }))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(content(0.45))
                        .child(date_label(session.updated_at, now)),
                )
                .child(self.row_actions(row, session.archived, shown, confirm, cx))
                .on_click(cx.listener(move |this, _, _, cx| this.open(row, cx)))
                .into_any_element(),
        )
    }

    fn project_row(&self, row: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let project = self.shown_projects().nth(row)?;
        let confirm = self.pending == Some(Pending::Project(project.path.clone()));
        let count = match project.sessions {
            0 => "No conversations".to_owned(),
            1 => "1 conversation".to_owned(),
            n => format!("{n} conversations"),
        };
        Some(
            self.row_frame(row, project.label.clone().into())
                .cursor_default()
                .child(icon("folder", 14.).text_color(content(0.45)))
                .child(
                    div()
                        .flex_shrink_0()
                        .max_w(px(220.))
                        .truncate()
                        .text_size(px(13.))
                        .text_color(content(0.92))
                        .child(project.label.clone()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(content(0.45))
                        .child(project.path.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(content(0.45))
                        .child(count),
                )
                // A project has no click of its own, so its buttons stay up.
                .child(self.row_actions(row, true, true, confirm, cx))
                .into_any_element(),
        )
    }

    fn scope_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.scope;
        let option = |id: &'static str, label: String, scope: Scope| {
            let on = current == scope;
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::RadioButton)
                .aria_label(SharedString::from(label.clone()))
                .px(px(10.))
                .h(px(24.))
                .max_w(px(160.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .cursor_pointer()
                .text_size(px(12.))
                .when(on, |d| d.bg(content(0.1)).text_color(content(1.)))
                .when(!on, |d| {
                    d.text_color(content(0.55))
                        .hover(|s| s.text_color(content(0.9)))
                })
                .child(div().truncate().child(label))
                .on_click(cx.listener(move |this, _, _, cx| this.set_scope(scope, cx)))
        };
        div()
            .id("archive-scope")
            .role(Role::RadioGroup)
            .aria_label("What to list")
            .flex()
            .flex_shrink_0()
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(content(0.05))
            .children(
                self.project
                    .as_ref()
                    .map(|(_, name)| option("archive-scope-project", name.clone(), Scope::Project)),
            )
            .child(option(
                "archive-scope-all",
                "All projects".to_owned(),
                Scope::All,
            ))
            .child(option(
                "archive-scope-projects",
                "Archived projects".to_owned(),
                Scope::Projects,
            ))
    }

    fn sort_bar(&self, count: String, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.sort;
        let sorts = self.sorts();
        div()
            .h(px(34.))
            .flex_shrink_0()
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(4.))
            .border_b_1()
            .border_color(content(0.07))
            .text_size(px(12.))
            .when(!sorts.is_empty(), |d| {
                d.child(div().pr(px(4.)).text_color(content(0.42)).child("Sort by"))
            })
            .children(sorts.iter().map(|&(sort, id, label)| {
                let on = current == sort;
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .role(Role::RadioButton)
                    .aria_label(label)
                    .px(px(8.))
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(content(0.1)).text_color(content(1.)))
                    .when(!on, |d| {
                        d.text_color(content(0.55))
                            .hover(|s| s.text_color(content(0.9)))
                    })
                    .child(label)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_sort(sort, cx)))
            }))
            .child(div().flex_1())
            .when(self.scope != Scope::Projects, |d| {
                d.child(self.shelf_switch(cx))
            })
            .child(
                div()
                    .pl(px(8.))
                    .text_size(px(11.))
                    .text_color(content(0.45))
                    .child(count),
            )
    }

    /// Active or archived conversations.
    fn shelf_switch(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let current = self.shelf;
        div()
            .id("archive-shelf")
            .role(Role::RadioGroup)
            .aria_label("Which conversations")
            .flex()
            .flex_shrink_0()
            .gap(px(2.))
            .children(
                [
                    (Shelf::Active, "archive-shelf-active", "Active"),
                    (Shelf::Archived, "archive-shelf-archived", "Archived"),
                ]
                .map(|(shelf, id, label)| {
                    let on = current == shelf;
                    div()
                        .id(id)
                        .debug_selector(move || id.into())
                        .role(Role::RadioButton)
                        .aria_label(label)
                        .px(px(8.))
                        .h(px(22.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(on, |d| d.bg(content(0.1)).text_color(content(1.)))
                        .when(!on, |d| {
                            d.text_color(content(0.55))
                                .hover(|s| s.text_color(content(0.9)))
                        })
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_shelf(shelf, cx)))
                }),
            )
    }

    fn empty_note(&self, searching: bool) -> String {
        match (self.scope, searching) {
            (Scope::Projects, true) => "No project matches.".into(),
            (Scope::Projects, false) => "No archived projects.".into(),
            (_, true) => "No conversation matches.".into(),
            (scope, false) => {
                let kind = match self.shelf {
                    Shelf::Active => "conversations",
                    Shelf::Archived => "archived conversations",
                };
                match (&self.project, scope) {
                    (Some((_, name)), Scope::Project) => format!("No {kind} in {name}."),
                    _ => format!("No {kind}."),
                }
            }
        }
    }
}

impl Render for ArchiveView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let len = self.visible.len();
        let searching = !self.search.read(cx).content.trim().is_empty();
        let projects = self.scope == Scope::Projects;
        let count = match (projects, len) {
            (true, 1) => "1 project".to_owned(),
            (true, n) => format!("{n} projects"),
            (false, 1) => "1 conversation".to_owned(),
            (false, n) => format!("{n} conversations"),
        };
        let archived = projects || self.shelf == Shelf::Archived;
        let entity = cx.entity();
        div()
            .id("archive")
            .debug_selector(|| "archive".into())
            .role(Role::Dialog)
            .aria_label(if archived { "Archive" } else { "Conversations" })
            .w_full()
            .flex()
            .flex_col()
            .text_color(content(1.))
            .capture_action(cx.listener(|this, _: &input::Up, _, cx| {
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Down, _, cx| {
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &input::Submit, _, cx| {
                if let Some(active) = this.active {
                    this.open(active, cx);
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|_, _: &crate::shell::DismissMenu, _, cx| {
                cx.emit(Event::Dismiss);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|_, _: &crate::shell::FocusNext, _, cx| cx.stop_propagation()))
            .on_action(
                cx.listener(|_, _: &crate::shell::FocusPrevious, _, cx| cx.stop_propagation()),
            )
            .child(
                div()
                    .h(px(54.))
                    .flex_shrink_0()
                    .px(px(18.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .border_b_1()
                    .border_color(content(0.07))
                    .child(
                        icon(if archived { "archive" } else { "chat" }, 17.)
                            .text_color(content(0.45)),
                    )
                    .child(div().flex_1().min_w_0().child(self.search.clone()))
                    .child(self.scope_switch(cx)),
            )
            .child(self.sort_bar(count, cx))
            .child(
                div()
                    .id("archive-list")
                    .role(Role::ListBox)
                    .aria_label(if projects {
                        "Archived projects"
                    } else if archived {
                        "Archived conversations"
                    } else {
                        "Conversations"
                    })
                    .h(px(LIST_HEIGHT))
                    .py(px(6.))
                    .flex()
                    .flex_col()
                    .when(len == 0, |d| {
                        d.child(
                            div()
                                .py(px(40.))
                                .flex()
                                .justify_center()
                                .text_size(px(13.))
                                .text_color(content(0.5))
                                .child(self.empty_note(searching)),
                        )
                    })
                    .when(len > 0, |d| {
                        d.child(
                            uniform_list("archive-rows", len, move |range, _, cx| {
                                let now = chrono::Local::now().timestamp_millis();
                                entity.update(cx, |this, cx| {
                                    range
                                        .filter_map(|row| match this.scope {
                                            Scope::Projects => this.project_row(row, cx),
                                            _ => this.session_row(row, now, cx),
                                        })
                                        .collect::<Vec<_>>()
                                })
                            })
                            .track_scroll(&self.scroll)
                            .flex_1()
                            .min_h_0(),
                        )
                    }),
            )
            .child(
                div()
                    .h(px(34.))
                    .flex_shrink_0()
                    .px(px(14.))
                    .border_t_1()
                    .border_color(content(0.07))
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .text_size(px(11.))
                    .text_color(content(0.45))
                    .child(hint(&["↑", "↓"], "Navigate"))
                    .child(hint(&["↵"], if projects { "Unarchive" } else { "Open" }))
                    .child(div().flex_1())
                    .child(keycap("esc")),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(id: i64, title: &str, project: &str, updated_at: u64) -> ArchivedSession {
        ArchivedSession {
            id,
            archived: true,
            title: title.into(),
            provider: "claude".into(),
            project: project.into(),
            project_label: project.trim_start_matches('/').into(),
            updated_at,
        }
    }

    fn archive() -> Archive {
        Archive {
            sessions: vec![
                session(3, "Fix the login form", "/app", 30),
                session(2, "Billing export", "/shop", 20),
                session(1, "Rename the crate", "/app", 10),
            ],
            projects: vec![ArchivedProject {
                path: "/old".into(),
                label: "old".into(),
                sessions: 4,
            }],
        }
    }

    #[test]
    fn dates_name_the_year_only_when_it_differs() {
        use chrono::{Local, TimeZone};
        let at = |y, m, d| {
            Local
                .with_ymd_and_hms(y, m, d, 12, 0, 0)
                .unwrap()
                .timestamp_millis()
        };
        let now = at(2026, 12, 3);
        assert_eq!(date_label(at(2026, 11, 3) as u64, now), "Nov 3");
        assert_eq!(date_label(at(2025, 11, 3) as u64, now), "Nov 3, 2025");
        assert_eq!(date_label(0, now), "");
    }

    #[gpui::test]
    fn the_window_scopes_searches_and_asks_before_deleting(cx: &mut gpui::TestAppContext) {
        let view = cx.new(|cx| {
            ArchiveView::new(
                Some(("/app".into(), "app".into())),
                None,
                Shelf::Archived,
                archive(),
                cx,
            )
        });
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = events.clone();
        let _events = cx.update(|cx| {
            cx.subscribe(&view, move |_, event: &Event, _| {
                seen.borrow_mut().push(match event {
                    Event::Open(id) => format!("open {id}"),
                    Event::Archive(id) => format!("archive {id}"),
                    Event::Unarchive(id) => format!("unarchive {id}"),
                    Event::Delete(id) => format!("delete {id}"),
                    Event::UnarchiveProject(path) => format!("unarchive {path}"),
                    Event::DeleteProject(path) => format!("delete {path}"),
                    Event::Dismiss => "dismiss".into(),
                })
            })
        });
        view.update(cx, |view, cx| {
            assert_eq!(view.titles(), ["Fix the login form", "Rename the crate"]);
            view.set_scope(Scope::All, cx);
            assert_eq!(view.titles().len(), 3);
            view.set_sort(Sort::Oldest, cx);
            assert_eq!(view.titles()[0], "Rename the crate");
            view.set_sort(Sort::Title, cx);
            assert_eq!(
                view.titles(),
                ["Billing export", "Fix the login form", "Rename the crate"]
            );
            view.set_sort(Sort::Project, cx);
            assert_eq!(
                view.titles(),
                ["Fix the login form", "Rename the crate", "Billing export"]
            );
            // A project has one project: its list falls back to newest first.
            view.set_scope(Scope::Project, cx);
            assert_eq!(view.titles(), ["Fix the login form", "Rename the crate"]);
            view.set_scope(Scope::All, cx);
            view.set_sort(Sort::Newest, cx);
            // Words match in any order, across the title and the provider.
            view.search
                .update(cx, |f, cx| f.set_text("form claude fix".into(), cx));
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(view.titles(), ["Fix the login form"]);
            // In every project, a project's name finds its conversations.
            view.search
                .update(cx, |f, cx| f.set_text("SHOP".into(), cx));
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            assert_eq!(view.titles(), ["Billing export"]);
            view.toggle_archive(0, cx);
            view.delete(0, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            ["unarchive 2"],
            "the first press only asks"
        );
        view.update(cx, |view, cx| {
            view.delete(0, cx);
            view.open(0, cx);
            view.search
                .update(cx, |f, cx| f.set_text(String::new(), cx));
        });
        cx.run_until_parked();
        assert_eq!(*events.borrow(), ["unarchive 2", "delete 2", "open 2"]);
        view.update(cx, |view, cx| {
            // The archive moved on underneath: the row is gone.
            let mut next = archive();
            next.sessions.remove(1);
            view.set_archive(next, cx);
            assert_eq!(view.titles().len(), 2);
            view.set_scope(Scope::Projects, cx);
            assert_eq!(view.titles(), ["old"]);
            view.open(0, cx);
            view.delete(0, cx);
            view.delete(0, cx);
        });
        cx.run_until_parked();
        assert_eq!(events.borrow()[3..], ["unarchive /old", "delete /old"]);
    }

    #[gpui::test]
    fn without_a_project_the_window_lists_every_project(cx: &mut gpui::TestAppContext) {
        let view = cx
            .new(|cx| ArchiveView::new(None, Some(Scope::Project), Shelf::Archived, archive(), cx));
        view.update(cx, |view, cx| {
            assert_eq!(view.titles().len(), 3);
            view.set_scope(Scope::Project, cx);
            assert_eq!(view.titles().len(), 3, "there is no project to narrow to");
        });
    }

    #[gpui::test]
    fn the_shelf_switches_between_active_and_archived(cx: &mut gpui::TestAppContext) {
        let mut all = archive();
        all.sessions[1].archived = false;
        all.sessions[2].archived = false;
        let view = cx.new(|cx| {
            ArchiveView::new(
                Some(("/app".into(), "app".into())),
                None,
                Shelf::Active,
                all,
                cx,
            )
        });
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = events.clone();
        let _events = cx.update(|cx| {
            cx.subscribe(&view, move |_, event: &Event, _| {
                seen.borrow_mut().push(match event {
                    Event::Archive(id) => format!("archive {id}"),
                    Event::Unarchive(id) => format!("unarchive {id}"),
                    _ => "other".into(),
                })
            })
        });
        view.update(cx, |view, cx| {
            assert_eq!(view.titles(), ["Rename the crate"]);
            view.set_scope(Scope::All, cx);
            assert_eq!(view.titles(), ["Billing export", "Rename the crate"]);
            view.toggle_archive(0, cx);
            view.set_shelf(Shelf::Archived, cx);
            assert_eq!(view.titles(), ["Fix the login form"]);
            view.toggle_archive(0, cx);
        });
        cx.run_until_parked();
        assert_eq!(*events.borrow(), ["archive 2", "unarchive 3"]);
    }
}
