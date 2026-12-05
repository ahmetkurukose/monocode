//! Chats (`crate::chats`): the app's own folder as the first project, drawn
//! apart from the user's projects and never taken off the rail.
use super::project_rail::ProjectRailRow;
use super::*;
use gpui::{TestAppContext, VisualTestContext};

const CHATS: &str = "/app-data/Chats";

fn window(cx: &mut TestAppContext) -> gpui::WindowHandle<Shell> {
    cx.update(|cx| {
        cx.set_reduce_motion(true);
        crate::chats::install_at(CHATS, cx);
    });
    super::tests::window(cx).0
}

#[test]
fn chats_is_the_first_project_and_belongs_to_no_section() {
    let mut state = Workspace::default();
    state.add_project("/work/a");
    state.add_project(CHATS);
    state.add_project("/work/b");
    state.archived_projects.push(CHATS.into());
    state.project_rail_pinned.insert(CHATS.into());
    state.set_chats(CHATS.into());
    assert_eq!(state.projects, [CHATS, "/work/a", "/work/b"]);
    assert!(state.archived_projects.is_empty());
    assert!(state.project_rail_pinned.is_empty());
    assert!(state.is_chats(CHATS) && !state.is_chats("/work/a"));

    // Nothing reorders with it, and it leads the order the rail shows.
    state.classic_layout = true;
    state.project_rail_pinned.insert("/work/b".into());
    assert_eq!(state.visible_project_order(), [CHATS, "/work/b", "/work/a"]);
    assert_eq!(state.project_peers(CHATS), [CHATS]);
    assert_eq!(state.project_peers("/work/a"), ["/work/a"]);
    assert!(!state.step_project_order(CHATS, 1));
    assert_eq!(state.projects[0], CHATS);

    // A second call, as on the next launch, changes nothing.
    state.set_chats(CHATS.into());
    assert_eq!(state.projects, [CHATS, "/work/a", "/work/b"]);
}

#[test]
fn a_workspace_without_chats_treats_no_folder_as_chats() {
    let state = Workspace {
        project: "/work/a".into(),
        ..Default::default()
    };
    assert!(!state.in_chats() && !state.is_chats(""));
}

#[gpui::test]
fn the_rail_lists_chats_above_the_projects_and_keeps_it(cx: &mut TestAppContext) {
    let window = window(cx);
    let visual = &mut VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    window
        .update(visual, |shell, window, cx| {
            let rows = &shell.project_rail_list.rows;
            let chats = ProjectRailRow::Project {
                path: CHATS.into(),
                grouped: false,
            };
            let at = rows.iter().position(|row| *row == chats).unwrap();
            let heading = (rows.iter())
                .position(|row| *row == ProjectRailRow::Heading("Projects"))
                .unwrap();
            assert!(at < heading);
            assert_eq!(rows.iter().filter(|row| **row == chats).count(), 1);

            shell.archive_project(CHATS, window, cx);
            assert_eq!(shell.workspace.projects[0], CHATS);
            assert!(shell.workspace.archived_projects.is_empty());
        })
        .unwrap();
}

#[gpui::test]
fn choosing_chats_opens_a_composer_there(cx: &mut TestAppContext) {
    let window = window(cx);
    let visual = &mut VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    window
        .update(visual, |shell, window, cx| {
            assert!(!shell.workspace.in_chats());
            shell.select_project(CHATS.into(), window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(visual, |shell, _, cx| {
            assert!(shell.workspace.in_chats());
            let id = shell.workspace.active.expect("a blank chat");
            let view = shell.sessions[&id].read(cx);
            assert_eq!(view.summary.cwd, CHATS);
            assert!(view.in_chats(cx));
            // Nothing of a code project in the footer.
            assert!(shell.databases_button(cx).is_none());
            assert!(shell.terminal_footer(cx).is_none());
            assert!(shell.code_chips(cx).is_empty());
        })
        .unwrap();
}

#[gpui::test]
fn the_quick_composer_starts_in_chats(cx: &mut TestAppContext) {
    let window = window(cx);
    window
        .update(cx, |shell, _, cx| {
            assert_eq!(shell.quick_choice(cx).cwd, CHATS);
        })
        .unwrap();
}

#[gpui::test]
fn turning_chats_off_takes_it_off_the_rail_and_on_brings_it_back(cx: &mut TestAppContext) {
    let window = window(cx);
    let visual = &mut VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    window
        .update(visual, |shell, window, cx| {
            shell.select_project(CHATS.into(), window, cx);
        })
        .unwrap();
    visual.run_until_parked();
    let chat = window
        .update(visual, |shell, window, cx| {
            let chat = shell.workspace.active.expect("a blank chat");
            shell.workspace.preferences.chats = false;
            shell.apply_preferences(cx);
            shell.sync_chats(window, cx);
            chat
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(visual, |shell, window, cx| {
            assert_eq!(shell.workspace.chats, None);
            assert!(!shell.workspace.projects.iter().any(|p| p == CHATS));
            assert_ne!(shell.workspace.project, CHATS);
            assert!(shell.workspace.tab_of(chat).is_none());
            // The conversation is kept, and the quick composer goes elsewhere.
            assert!(shell.session_summaries.contains_key(&chat));
            assert_ne!(shell.quick_choice(cx).cwd, CHATS);
            let rows = &shell.project_rail_list.rows;
            assert!(
                !rows.iter().any(
                    |row| matches!(row, ProjectRailRow::Project { path, .. } if path == CHATS)
                )
            );

            shell.workspace.preferences.chats = true;
            shell.apply_preferences(cx);
            shell.sync_chats(window, cx);
            assert_eq!(shell.workspace.projects[0], CHATS);
            assert!(shell.workspace.is_chats(CHATS));
        })
        .unwrap();
}

const ANOTHER: &str = "/work/another-project";

/// The rail as a tree with `expanded` open.
fn tree(window: gpui::WindowHandle<Shell>, visual: &mut VisualTestContext, expanded: &[&str]) {
    visual.simulate_resize(gpui::size(px(1500.), px(900.)));
    window
        .update(visual, |shell, _, cx| {
            shell.workspace.classic_layout = true;
            shell.workspace.project_rail_open = true;
            shell.workspace.preferences.monos = false;
            shell.workspace.project_rail_expanded =
                expanded.iter().map(|p| p.to_string()).collect();
            shell.invalidate_chrome(cx);
            cx.notify();
        })
        .unwrap();
    visual.run_until_parked();
}

#[gpui::test]
fn the_tree_lists_a_folder_with_its_sessions_under_it(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, a, _) = super::tests::window(cx);
    let visual = &mut VisualTestContext::from_window(window.into(), cx);
    tree(window, visual, &[ANOTHER]);
    window
        .update(visual, |shell, _, cx| {
            assert!(shell.project_rail_tree_on());
            shell.update_project_groups(ANOTHER, cx, |groups| {
                groups.create_folder(&[a], "school".into());
                groups.rename_folder("school", "School");
            });
        })
        .unwrap();
    visual.run_until_parked();
    let folder = |sessions| ProjectRailRow::Folder {
        project: ANOTHER.into(),
        id: "school".into(),
        sessions,
        last: false,
    };
    window
        .update(visual, |shell, _, cx| {
            let rows = shell.project_rail_list.rows.clone();
            let at = rows.iter().position(|row| *row == folder(1)).unwrap();
            assert!(matches!(
                &rows[at + 1],
                ProjectRailRow::WorktreeSession { id, .. } if *id == a
            ));
            assert!(
                !rows
                    .iter()
                    .any(|row| matches!(row, ProjectRailRow::Session { id, .. } if *id == a))
            );
            // Closed, it keeps its row and its count.
            shell.update_project_groups(ANOTHER, cx, |groups| groups.toggle_folder("school"));
        })
        .unwrap();
    visual.run_until_parked();
    assert!(visual.debug_bounds("rail-folder-school").is_some());
    window
        .update(visual, |shell, _, _| {
            let rows = &shell.project_rail_list.rows;
            assert!(rows.iter().any(|row| matches!(
                row,
                ProjectRailRow::Folder { id, sessions: 1, .. } if id == "school"
            )));
            assert!(
                !rows.iter().any(
                    |row| matches!(row, ProjectRailRow::WorktreeSession { id, .. } if *id == a)
                )
            );
        })
        .unwrap();
}

#[gpui::test]
fn a_folders_instructions_reach_the_agents_of_its_sessions(cx: &mut TestAppContext) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let (window, a, b) = super::tests::window(cx);
    let visual = &mut VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    window
        .update(visual, |shell, window, cx| {
            shell.select_project(ANOTHER.into(), window, cx);
            shell.update_project_groups(ANOTHER, cx, |groups| {
                groups.create_folder(&[a], "school".into());
            });
            shell.open_folder_dialog("school".into(), window, cx);
            let dialog = shell.folder_dialog.as_ref().expect("the folder dialog");
            dialog
                .name
                .update(cx, |name, cx| name.set_text("School".into(), cx));
            dialog.instructions.update(cx, |field, cx| {
                field.set_text("Give hints, not answers.".into(), cx)
            });
            shell.save_folder_dialog(window, cx);
            assert!(shell.folder_dialog.is_none());
            let folder = shell.groups[ANOTHER].folder("school").unwrap();
            assert_eq!(folder.name, "School");
            assert_eq!(folder.instructions, "Give hints, not answers.");
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(visual, |shell, _, cx| {
            assert_eq!(
                crate::chats::folder_instructions(a, cx).as_deref(),
                Some("Give hints, not answers.")
            );
            assert_eq!(crate::chats::folder_instructions(b, cx), None);
            let access = crate::conversation::default_access(cx);
            let told = shell.sessions[&a].read(cx).extra_instructions(access, cx);
            assert_eq!(told.as_deref(), Some("Give hints, not answers."));
            // Out of the folder, the session is told nothing more.
            shell.update_project_groups(ANOTHER, cx, |groups| groups.remove_sessions(&[a]));
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(visual, |_, _, cx| {
            assert_eq!(crate::chats::folder_instructions(a, cx), None);
        })
        .unwrap();
}

#[gpui::test]
fn a_chat_moves_to_a_project_and_opens_there(cx: &mut TestAppContext) {
    let window = window(cx);
    let visual = &mut VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    let chat = window
        .update(visual, |shell, window, cx| {
            let summary = locked(&shell.store)
                .and_then(|store| store.create("claude", CHATS))
                .unwrap();
            let id = summary.id;
            shell.add(summary, cx);
            shell.update_project_groups(CHATS, cx, |groups| {
                groups.create_folder(&[id], "research".into());
            });
            // Only a chat offers the move, and never to Chats itself.
            assert!(shell.move_to_project_menu(id, cx).is_some());
            let other = (shell.session_summaries.values())
                .find(|s| s.cwd == ANOTHER)
                .map(|s| s.id)
                .unwrap();
            assert!(shell.move_to_project_menu(other, cx).is_none());
            shell.move_session_to_project(id, ANOTHER.into(), window, cx);
            id
        })
        .unwrap();
    visual.run_until_parked();
    window
        .update(visual, |shell, _, cx| {
            assert_eq!(shell.session_summaries[&chat].cwd, ANOTHER);
            assert_eq!(shell.workspace.project, ANOTHER);
            assert!(shell.workspace.tab_of(chat).is_some());
            assert_eq!(shell.sessions[&chat].read(cx).summary.cwd, ANOTHER);
            assert!(!shell.sessions[&chat].read(cx).in_chats(cx));
            // It left its folder in Chats, which went with its last session.
            assert!(shell.groups[CHATS].folders.is_empty());
            let stored = locked(&shell.store)
                .and_then(|store| store.sessions())
                .unwrap();
            assert_eq!(stored.iter().find(|s| s.id == chat).unwrap().cwd, ANOTHER);
        })
        .unwrap();
}
