use super::*;
use gpui::{TestAppContext, WindowHandle};
use monocode_core::store::Store;
use std::sync::mpsc;

fn setup(cx: &mut TestAppContext) -> (WindowHandle<Shell>, i64, i64) {
    let (window, other, caller) = crate::shell::tests::window(cx);
    window
        .update(cx, |shell, _, cx| {
            shell.sessions[&caller].update(cx, |v, cx| {
                v.install_transfer(
                    Settings {
                        operator_enabled: true,
                        ..Default::default()
                    },
                    None,
                    cx,
                );
            });
        })
        .unwrap();
    cx.run_until_parked();
    (window, other, caller)
}
fn call(
    window: WindowHandle<Shell>,
    caller: i64,
    request: &str,
    action: &str,
    input: Value,
    cx: &mut TestAppContext,
) -> Result<Value, String> {
    let (reply, result) = mpsc::channel();
    window
        .update(cx, |shell, window, cx| {
            shell.handle_app_call(
                Call {
                    session: caller,
                    request_id: request.into(),
                    action: action.into(),
                    input,
                    reply,
                },
                window,
                cx,
            )
        })
        .unwrap();
    cx.run_until_parked();
    result
        .try_recv()
        .expect("the app action must settle after its writes")
}
fn launch(
    window: WindowHandle<Shell>,
    caller: i64,
    request: &str,
    input: Value,
    cx: &mut TestAppContext,
) -> i64 {
    let mut input = input;
    input["draft"] = json!(true);
    input["prompt"] = json!("Review this project");
    call(window, caller, request, "sessions.start", input, cx).unwrap()["sessionId"]
        .as_i64()
        .unwrap()
}

#[gpui::test]
fn submitted_operator_access_survives_the_composer_reset(cx: &mut TestAppContext) {
    let (window, _, caller) = crate::shell::tests::window(cx);
    window
        .update(cx, |shell, _, cx| {
            shell.sessions[&caller].update(cx, |view, cx| {
                // Save the turn, then fail without starting a real provider.
                view.summary.provider = "fixture".into();
                view.quick_submit(
                    "/operator Start a test session".into(),
                    Settings::default(),
                    cx,
                );
                assert!(view.busy);
                assert!(!view.settings.operator);
                assert!(view.settings.operator_enabled);
            });
            let (reply, _) = mpsc::channel();
            shell
                .authorize_app_call(
                    &Call {
                        session: caller,
                        request_id: "after-submit".into(),
                        action: "sessions.list".into(),
                        input: json!({}),
                        reply,
                    },
                    cx,
                )
                .unwrap();
        })
        .unwrap();
    cx.run_until_parked();
    assert!(call(window, caller, "later", "sessions.list", json!({}), cx).is_ok());
    window
        .update(cx, |shell, _, cx| {
            let saved = locked(&shell.store)
                .unwrap()
                .agent_settings(caller)
                .unwrap()
                .unwrap();
            assert!(!saved.operator);
            assert!(saved.operator_enabled);
            shell.sessions[&caller].update(cx, |view, cx| {
                view.quick_submit("List my sessions".into(), saved, cx);
                assert!(!view.settings.operator);
                assert!(view.settings.operator_enabled);
            });
        })
        .unwrap();
    assert!(call(window, caller, "next-turn", "sessions.list", json!({}), cx).is_ok());
    let child = launch(
        window,
        caller,
        "after-reset",
        json!({"harness":"codex"}),
        cx,
    );
    window
        .update(cx, |shell, _, cx| {
            assert!(!shell.sessions[&child].read(cx).settings.operator_enabled);
        })
        .unwrap();
}

#[gpui::test]
fn unsent_operator_selection_does_not_grant_app_access(cx: &mut TestAppContext) {
    let (window, _, caller) = crate::shell::tests::window(cx);
    window
        .update(cx, |shell, _, cx| {
            shell.sessions[&caller].update(cx, |view, cx| view.enable_mode("operator", cx));
        })
        .unwrap();
    assert_eq!(
        call(window, caller, "unsent", "sessions.list", json!({}), cx).unwrap_err(),
        "Operator is not enabled for this thread."
    );
}

#[gpui::test]
fn operator_planning_turns_keep_read_only_app_access_after_submission(cx: &mut TestAppContext) {
    for mode in ["plan", "orchestrator"] {
        let (window, _, caller) = setup(cx);
        window
            .update(cx, |shell, _, cx| {
                shell.sessions[&caller].update(cx, |view, cx| {
                    view.summary.provider = "fixture".into();
                    view.quick_submit(
                        format!("/{mode} Inspect my sessions"),
                        view.settings.clone(),
                        cx,
                    );
                    assert!(view.busy);
                    assert!(!view.settings.plan && !view.settings.orchestrator);
                });
            })
            .unwrap();
        assert!(call(window, caller, "plan-read", "sessions.list", json!({}), cx).is_ok());
        assert!(
            call(
                window,
                caller,
                "plan-write",
                "notes.write",
                json!({"title":"Do not save", "body":"Plan only"}),
                cx,
            )
            .unwrap_err()
            .contains("read-only")
        );
    }
}

#[gpui::test]
fn operator_scopes_sessions_and_preserves_an_unsent_draft(cx: &mut TestAppContext) {
    let (window, other, caller) = setup(cx);
    window
        .update(cx, |shell, _, cx| {
            shell.sessions[&caller].update(cx, |v, cx| {
                v.input
                    .update(cx, |i, cx| i.set_text("keep my draft".into(), cx))
            })
        })
        .unwrap();
    let list = call(window, caller, "list", "sessions.list", json!({}), cx).unwrap();
    assert!(
        list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == caller)
    );
    assert!(
        !list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == other)
    );
    assert!(
        call(
            window,
            caller,
            "outside",
            "sessions.read",
            json!({"sessionId":other}),
            cx
        )
        .is_err()
    );
    assert!(
        call(
            window,
            caller,
            "self-draft",
            "sessions.draft",
            json!({"sessionId":caller,"prompt":"replace"}),
            cx
        )
        .is_err()
    );
    window
        .update(cx, |shell, _, cx| {
            assert_eq!(
                shell.sessions[&caller].read(cx).input.read(cx).content,
                "keep my draft"
            );
            shell.sessions[&caller].update(cx, |v, _| {
                v.settings.access = monocode_core::agent::AccessMode::ReadOnly
            });
        })
        .unwrap();
    assert!(
        call(
            window,
            caller,
            "readonly",
            "notes.write",
            json!({"title":"Do not save","body":"Read only"}),
            cx
        )
        .unwrap_err()
        .contains("read-only")
    );
}

#[gpui::test]
fn operator_children_are_visible_durable_and_do_not_navigate_by_default(cx: &mut TestAppContext) {
    let (window, _, caller) = setup(cx);
    let child = launch(
        window,
        caller,
        "draft",
        json!({"runtimeMode":"read-only"}),
        cx,
    );
    window
        .update(cx, |shell, _, cx| {
            assert_eq!(shell.workspace.active, Some(caller));
            assert!(shell.sidebar_session_ids(cx).contains(&child));
            assert!(!shell.sidebar_hidden_sessions.contains(&child));
            assert!(!shell.monos.as_ref().unwrap().read(cx).hidden_session(child));
            let view = shell.sessions[&child].read(cx);
            assert_eq!(
                view.settings.access,
                monocode_core::agent::AccessMode::ReadOnly
            );
            assert!(view.has_saved_draft());
            assert!(!view.busy);
            let db = locked(&shell.store).unwrap();
            assert_eq!(
                db.follow_ups(child).unwrap().draft.unwrap().text,
                "Review this project"
            );
            assert_eq!(db.started_links().unwrap()[&child], caller);
            assert!(db.draft_sessions().unwrap().contains(&child));
        })
        .unwrap();
    let opened = launch(window, caller, "visible", json!({"reveal":true}), cx);
    window
        .update(cx, |shell, _, _| {
            assert_eq!(shell.workspace.active, Some(opened))
        })
        .unwrap();
    assert!(
        call(
            window,
            caller,
            "hidden",
            "sessions.start",
            json!({"prompt":"Do not hide","draft":true,"sidebarHidden":true}),
            cx
        )
        .is_err()
    );
}

#[gpui::test]
fn operator_launches_can_build_nested_splits(cx: &mut TestAppContext) {
    let (window, _, caller) = setup(cx);
    let right = launch(window, caller, "right", json!({"placement":"right"}), cx);
    let down = launch(
        window,
        caller,
        "down",
        json!({"placement":"down","besideSessionId":right}),
        cx,
    );
    window
        .update(cx, |shell, _, _| {
            let tab = shell.workspace.tab_of(caller).unwrap();
            let layout = shell.workspace.layout(tab);
            assert!(layout.contains(right) && layout.contains(down));
            assert_eq!(layout.leaf_ids().len(), 3);
            assert_eq!(shell.workspace.active, Some(down));
        })
        .unwrap();
}

#[gpui::test]
fn operator_archive_delete_and_folder_actions_settle_after_persistence(cx: &mut TestAppContext) {
    let (window, _, caller) = setup(cx);
    let archived = launch(window, caller, "archive-child", json!({}), cx);
    let deleted = launch(window, caller, "delete-child", json!({"reveal":true}), cx);
    let folder = call(
        window,
        caller,
        "folder",
        "folders.move",
        json!({"sessionId":deleted,"newFolderName":"Review tasks"}),
        cx,
    )
    .unwrap();
    assert!(folder["folderId"].is_string());
    assert_eq!(
        call(
            window,
            caller,
            "archive",
            "sessions.archive",
            json!({"sessionId":archived}),
            cx
        )
        .unwrap()["archived"],
        true
    );
    assert_eq!(
        call(
            window,
            caller,
            "delete",
            "sessions.delete",
            json!({"sessionId":deleted}),
            cx
        )
        .unwrap()["deleted"],
        true
    );
    window
        .update(cx, |shell, _, _| {
            assert!(shell.session_summaries[&archived].archived);
            assert!(!shell.session_summaries.contains_key(&deleted));
            assert!(shell.workspace.tab_of(deleted).is_none());
            assert!(
                shell
                    .groups
                    .values()
                    .all(|g| g.folder_of(deleted).is_none())
            );
            let db = locked(&shell.store).unwrap();
            assert!(
                db.sessions()
                    .unwrap()
                    .iter()
                    .find(|s| s.id == archived)
                    .unwrap()
                    .archived
            );
            assert!(!db.sessions().unwrap().iter().any(|s| s.id == deleted));
        })
        .unwrap();
    assert!(
        call(
            window,
            caller,
            "self-delete",
            "sessions.delete",
            json!({"sessionId":caller}),
            cx
        )
        .is_err()
    );
}

#[gpui::test]
fn operator_retries_use_durable_receipts_and_reject_changed_input(cx: &mut TestAppContext) {
    let (window, _, caller) = setup(cx);
    let child = launch(window, caller, "repeat", json!({}), cx);
    window
        .update(cx, |shell, _, _| shell.app_results.clear())
        .unwrap();
    let retry = launch(window, caller, "repeat", json!({}), cx);
    assert_eq!(retry, child);
    assert!(
        call(
            window,
            caller,
            "repeat",
            "sessions.start",
            json!({"draft":true,"prompt":"Different input"}),
            cx
        )
        .unwrap_err()
        .contains("different input")
    );
    window
        .update(cx, |shell, _, _| {
            assert_eq!(
                shell
                    .started_by
                    .values()
                    .filter(|id| **id == caller)
                    .count(),
                1
            )
        })
        .unwrap();
}

#[gpui::test]
fn operator_notes_and_conversation_paging_use_the_project_api(cx: &mut TestAppContext) {
    let (window, _, caller) = setup(cx);
    let child = launch(window, caller, "read-child", json!({}), cx);
    let note = call(
        window,
        caller,
        "note",
        "notes.write",
        json!({"body":"# Review notes\n\nKeep this","tags":["work"]}),
        cx,
    )
    .unwrap();
    let changed = call(
        window,
        caller,
        "note-edit",
        "notes.write",
        json!({"id":note["id"],"tags":["done"]}),
        cx,
    )
    .unwrap();
    assert_eq!(changed["body"], note["body"]);
    assert_eq!(changed["tags"], json!(["done"]));
    let page = call(
        window,
        caller,
        "note-page",
        "notes.list",
        json!({"limit":1,"offset":0}),
        cx,
    )
    .unwrap();
    assert_eq!(page["total"], 1);
    assert_eq!(page["notes"][0]["id"], note["id"]);
    let read = call(
        window,
        caller,
        "read",
        "sessions.read",
        json!({"sessionId":child,"limit":1,"maxChars":200}),
        cx,
    )
    .unwrap();
    assert_eq!(read["hasDraft"], true);
    assert_eq!(read["turns"], json!([]));
    assert!(
        call(
            window,
            caller,
            "ignored-field",
            "sessions.read",
            json!({"sessionId":child,"typo":1}),
            cx
        )
        .is_err()
    );
}

#[gpui::test]
fn operator_creates_selects_and_validates_real_worktrees(cx: &mut TestAppContext) {
    let root = std::env::temp_dir().join(format!(
        "operator-worktrees-{}",
        monocode_core::mono::new_id()
    ));
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&project)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    std::fs::write(project.join("README.md"), "Fixture\n").unwrap();
    git(&["add", "."]);
    git(&[
        "-c",
        "user.name=Operator Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "-qm",
        "Fixture",
    ]);
    let project = project.to_string_lossy().into_owned();
    let store = Arc::new(Mutex::new(Store::open(&root.join("native.db")).unwrap()));
    // New worktrees go under the test's own folder.
    monocode_core::worktree::meta::save_prefs(
        &locked(&store).unwrap(),
        &monocode_core::worktree::Prefs {
            root: Some(root.join("workspaces")),
            ..Default::default()
        },
    )
    .unwrap();
    let caller = locked(&store).unwrap().create("codex", &project).unwrap();
    let id = caller.id;
    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| Shell::new(store, vec![caller], project.clone(), None, cx))
        })
        .unwrap()
    });
    cx.run_until_parked();
    window
        .update(cx, |shell, _, cx| {
            shell.ensure_session(id, cx).unwrap().update(cx, |v, cx| {
                v.install_transfer(
                    Settings {
                        operator_enabled: true,
                        ..Default::default()
                    },
                    None,
                    cx,
                );
            })
        })
        .unwrap();
    cx.run_until_parked();
    let before = window
        .update(cx, |shell, _, _| shell.rail_worktrees.invalidations)
        .unwrap();
    let tree = call(
        window,
        id,
        "create-tree",
        "worktrees.create",
        json!({"branch":"operator-review","base":"HEAD"}),
        cx,
    )
    .unwrap();
    let path = tree["path"].as_str().unwrap();
    assert!(std::path::Path::new(path).join("README.md").is_file());
    assert_eq!(tree["branch"], "operator-review");
    assert!(
        std::path::Path::new(path).starts_with(root.join("workspaces").canonicalize().unwrap())
    );
    // The rail and Settings read their lists again after an API create.
    let invalidations = window
        .update(cx, |shell, _, _| shell.rail_worktrees.invalidations)
        .unwrap();
    assert!(
        invalidations > before,
        "worktrees.create marks the rail lists stale"
    );
    // An invalid branch fails as it always did, instead of being renamed.
    assert_eq!(
        call(
            window,
            id,
            "bad-tree",
            "worktrees.create",
            json!({"branch":"-bad"}),
            cx
        )
        .unwrap_err(),
        "Enter a valid branch name"
    );
    // A branch only origin has becomes a new local branch, from HEAD, as before.
    git(&["update-ref", "refs/remotes/origin/shared-name", "HEAD"]);
    let shared = call(
        window,
        id,
        "shared-tree",
        "worktrees.create",
        json!({"branch":"shared-name"}),
        cx,
    )
    .unwrap();
    assert_eq!(shared["branch"], "shared-name");
    assert!(std::path::Path::new(shared["path"].as_str().unwrap()).is_dir());
    let listed = call(window, id, "list-trees", "worktrees.list", json!({}), cx).unwrap();
    assert!(
        listed["worktrees"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["path"] == path)
    );
    let selected = launch(window, id, "select-tree", json!({"worktreeCwd":path}), cx);
    window
        .update(cx, |shell, _, cx| {
            assert_eq!(
                shell.sessions[&selected]
                    .read(cx)
                    .settings
                    .worktree_cwd
                    .as_deref(),
                Some(path)
            )
        })
        .unwrap();
    let fresh = launch(
        window,
        id,
        "new-tree",
        json!({"workspaceMode":"worktree","worktreeBase":"HEAD"}),
        cx,
    );
    window
        .update(cx, |shell, _, cx| {
            let path = shell.sessions[&fresh]
                .read(cx)
                .settings
                .worktree_cwd
                .as_deref()
                .unwrap();
            assert_ne!(path, project);
            assert!(std::path::Path::new(path).join("README.md").is_file());
        })
        .unwrap();
    let before = window
        .update(cx, |shell, _, _| {
            locked(&shell.store).unwrap().sessions().unwrap().len()
        })
        .unwrap();
    assert!(
        call(
            window,
            id,
            "invalid-checkout",
            "sessions.start",
            json!({"prompt":"Must not launch","draft":true,"worktreeCwd":"/unrelated-checkout"}),
            cx
        )
        .is_err()
    );
    window
        .update(cx, |shell, _, _| {
            assert_eq!(
                locked(&shell.store).unwrap().sessions().unwrap().len(),
                before
            )
        })
        .unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[gpui::test]
fn app_launch_submission_uses_the_saved_message_identity(cx: &mut TestAppContext) {
    let (window, _, caller) = setup(cx);
    let child = launch(window, caller, "queued-seed", json!({}), cx);
    let expected = window
        .update(cx, |shell, _, cx| {
            let view = shell.sessions[&child].clone();
            let expected = locked(&shell.store)
                .unwrap()
                .follow_ups(child)
                .unwrap()
                .draft
                .unwrap()
                .id;
            view.update(cx, |v, cx| {
                // Hold the provider boundary: verify queue acceptance without starting
                // a real CLI or making an inference request.
                v.busy = true;
                v.install_app_launch(v.settings.clone(), true, cx);
            });
            expected
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |shell, _, cx| {
            let state = locked(&shell.store).unwrap().follow_ups(child).unwrap();
            assert!(state.draft.is_none());
            assert_eq!(state.messages.len(), 1);
            assert_eq!(state.messages[0].id, expected);
            assert_eq!(state.messages[0].text, "Review this project");
            shell.sessions[&child].update(cx, |v, _| v.busy = false);
        })
        .unwrap();
}

#[gpui::test]
fn operator_api_actions_are_gated_like_the_others_and_report_a_missing_collection(
    cx: &mut TestAppContext,
) {
    let (window, _, caller) = setup(cx);
    assert!(!mutating("api.list") && !mutating("api.read"));
    assert!(mutating("api.run") && mutating("api.import_curl"));
    let listed = call(window, caller, "api-list", "api.list", json!({}), cx).unwrap();
    assert_eq!(listed["collections"], json!([]));
    assert_eq!(listed["environments"], json!([]));
    let error = call(
        window,
        caller,
        "api-read",
        "api.read",
        json!({"request":"Login"}),
        cx,
    )
    .unwrap_err();
    assert!(error.contains("no API collections"), "{error}");
    // Another project's folder is refused, as for every action.
    let error = call(
        window,
        caller,
        "api-other",
        "api.list",
        json!({"project":"/work/another-project"}),
        cx,
    )
    .unwrap_err();
    assert!(error.contains("this thread's project"), "{error}");
}

#[test]
fn a_repeated_start_request_waits_for_the_first_to_finish() {
    let first = StartGuard::claim(1, "same-request");
    let (done, finished) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let _second = StartGuard::claim(1, "same-request");
        done.send(()).unwrap();
    });
    // Another request (or caller) is never held up.
    drop(StartGuard::claim(1, "other-request"));
    drop(StartGuard::claim(2, "same-request"));
    assert!(
        finished
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_err(),
        "the retry waits while the first is still starting"
    );
    drop(first);
    finished
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the retry proceeds once the first finished");
    waiter.join().unwrap();
}

#[gpui::test]
fn operator_merges_and_deletes_worktrees_as_the_ui_does(cx: &mut TestAppContext) {
    let root =
        std::env::temp_dir().join(format!("operator-merge-{}", monocode_core::mono::new_id()));
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let git = |cwd: &std::path::Path, args: &[&str]| {
        let output = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Operator Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&project, &["init", "-q"]);
    std::fs::write(project.join("README.md"), "Fixture\n").unwrap();
    git(&project, &["add", "."]);
    git(&project, &["commit", "-qm", "Fixture"]);
    let store = Arc::new(Mutex::new(Store::open(&root.join("native.db")).unwrap()));
    monocode_core::worktree::meta::save_prefs(
        &locked(&store).unwrap(),
        &monocode_core::worktree::Prefs {
            root: Some(root.join("workspaces")),
            ..Default::default()
        },
    )
    .unwrap();
    let made = |name: &str| {
        monocode_core::worktree_callers::named(
            &project,
            name,
            None,
            false,
            monocode_core::worktree::CreatedBy::Api,
            &store,
        )
        .unwrap()
        .path
    };
    let feature = made("feature");
    let solo = made("solo");
    std::fs::write(std::path::Path::new(&feature).join("work.txt"), "work\n").unwrap();
    git(std::path::Path::new(&feature), &["add", "work.txt"]);
    git(std::path::Path::new(&feature), &["commit", "-qm", "Work"]);
    let project = project.to_string_lossy().into_owned();
    let operator = |worktree: Option<&str>| Settings {
        operator_enabled: true,
        worktree_cwd: worktree.map(str::to_owned),
        ..Default::default()
    };
    // A thread in the main checkout, one working in `feature`, one in `solo`.
    let (caller, in_feature, in_solo) = {
        let db = locked(&store).unwrap();
        let caller = db.create("codex", &project).unwrap();
        let in_feature = db.create("codex", &project).unwrap();
        let in_solo = db.create("codex", &project).unwrap();
        db.save_agent_settings(in_feature.id, &operator(Some(&feature)))
            .unwrap();
        db.save_agent_settings(in_solo.id, &operator(Some(&solo)))
            .unwrap();
        (caller, in_feature, in_solo)
    };
    let (id, feature_id, solo_id) = (caller.id, in_feature.id, in_solo.id);
    let window = cx.update(|cx| {
        cx.open_window(Default::default(), |_, cx| {
            cx.new(|cx| {
                Shell::new(
                    store.clone(),
                    vec![caller, in_feature, in_solo],
                    project.clone(),
                    None,
                    cx,
                )
            })
        })
        .unwrap()
    });
    cx.run_until_parked();
    window
        .update(cx, |shell, _, cx| {
            for session in [id, feature_id, solo_id] {
                let worktree = locked(&shell.store)
                    .unwrap()
                    .agent_settings(session)
                    .unwrap()
                    .and_then(|s| s.worktree_cwd);
                shell
                    .ensure_session(session, cx)
                    .unwrap()
                    .update(cx, |v, cx| {
                        v.install_transfer(operator(worktree.as_deref()), None, cx);
                    })
            }
        })
        .unwrap();
    cx.run_until_parked();

    // Not a worktree, and nothing named: refused without changes.
    assert!(
        call(window, id, "m0", "worktrees.merge", json!({}), cx)
            .unwrap_err()
            .contains("Name the worktree")
    );
    assert!(
        call(
            window,
            id,
            "m1",
            "worktrees.merge",
            json!({"path": project}),
            cx
        )
        .unwrap_err()
        .contains("main checkout")
    );

    // Merge and delete `feature` from the main checkout's thread.
    let merged = call(
        window,
        id,
        "m2",
        "worktrees.merge",
        json!({"branch": "feature", "delete": true}),
        cx,
    )
    .unwrap();
    assert_eq!(merged["commits"], 1);
    assert_eq!(merged["deleted"], true);
    assert_eq!(merged["branchDeleted"], true);
    assert!(std::path::Path::new(&project).join("work.txt").is_file());
    assert!(!std::path::Path::new(&feature).exists());
    window
        .update(cx, |shell, _, cx| {
            // The chat that worked there carries on in the main checkout.
            let view = shell.sessions[&feature_id].read(cx);
            assert!(!view.settings.worktree_removed);
            assert_eq!(view.settings.worktree_cwd, None);
            assert_eq!(shell.session_worktrees.get(&feature_id), Some(&None));
            assert!(shell.worktree_ui.merged.is_some(), "the merged toast shows");
        })
        .unwrap();

    // `solo`'s own thread deletes its worktree while its turn runs: after the turn.
    let busy = |busy: bool, cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.sessions[&solo_id].update(cx, |v, cx| {
                    v.busy = busy;
                    cx.notify();
                });
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
    };
    busy(true, cx);
    let deferred = call(window, solo_id, "d1", "worktrees.delete", json!({}), cx).unwrap();
    assert_eq!(deferred["deleteAfterTurn"], true);
    window
        .update(cx, |shell, window, cx| {
            shell.run_worktree_deletes_after_turns(window, cx);
            assert_eq!(shell.worktree_ui.after_turn.len(), 1, "still waiting");
        })
        .unwrap();
    cx.run_until_parked();
    assert!(std::path::Path::new(&solo).exists());
    busy(false, cx);
    window
        .update(cx, |shell, window, cx| {
            shell.run_worktree_deletes_after_turns(window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert!(!std::path::Path::new(&solo).exists());
    window
        .update(cx, |shell, _, cx| {
            assert!(shell.worktree_ui.after_turn.is_empty());
            assert!(!shell.sessions[&solo_id].read(cx).settings.worktree_removed);
        })
        .unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

const OTHER_PROJECT: &str = "/work/another-project";
/// The caller as a confirmed /connectsession leaves it: no /operator.
fn connected(cx: &mut TestAppContext) -> (WindowHandle<Shell>, i64, i64) {
    let (window, other, caller) = crate::shell::tests::window(cx);
    window
        .update(cx, |shell, _, cx| {
            shell.sessions[&caller].update(cx, |v, cx| {
                v.install_transfer(
                    Settings {
                        connected_project: Some(OTHER_PROJECT.into()),
                        ..Default::default()
                    },
                    None,
                    cx,
                );
            });
        })
        .unwrap();
    cx.run_until_parked();
    (window, other, caller)
}

#[gpui::test]
fn a_connected_thread_reaches_only_the_other_projects_sessions(cx: &mut TestAppContext) {
    let (window, other, caller) = connected(cx);
    let list = call(
        window,
        caller,
        "list",
        "sessions.list",
        json!({"project":OTHER_PROJECT}),
        cx,
    )
    .unwrap();
    assert_eq!(list["cwd"], OTHER_PROJECT);
    let listed = |id: i64| {
        list["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == id)
    };
    assert!(listed(other) && !listed(caller));
    assert!(
        call(
            window,
            caller,
            "read",
            "sessions.read",
            json!({"project":OTHER_PROJECT,"sessionId":other}),
            cx
        )
        .is_ok()
    );
    // The grant is not /operator: the thread's own project stays closed.
    for (request, input) in [
        ("own", json!({})),
        ("own-named", json!({"project":"/work/monocode"})),
    ] {
        assert!(
            call(window, caller, request, "sessions.list", input, cx)
                .unwrap_err()
                .contains("Operator is not enabled")
        );
    }
    // Nor does it reach a session of the thread's own project.
    assert!(
        call(
            window,
            caller,
            "own-session",
            "sessions.read",
            json!({"project":OTHER_PROJECT,"sessionId":caller}),
            cx
        )
        .unwrap_err()
        .contains("outside this project")
    );
    for (request, action, input) in [
        (
            "stop",
            "sessions.stop",
            json!({"project":OTHER_PROJECT,"sessionId":other}),
        ),
        (
            "delete",
            "sessions.delete",
            json!({"project":OTHER_PROJECT,"sessionId":other}),
        ),
        (
            "draft",
            "sessions.draft",
            json!({"project":OTHER_PROJECT,"sessionId":other,"prompt":"Hello"}),
        ),
        (
            "start",
            "sessions.start",
            json!({"project":OTHER_PROJECT,"prompt":"Hello"}),
        ),
        ("api", "api.list", json!({"project":OTHER_PROJECT})),
        (
            "worktrees",
            "worktrees.list",
            json!({"project":OTHER_PROJECT}),
        ),
    ] {
        assert!(
            call(window, caller, request, action, input, cx)
                .unwrap_err()
                .contains("allows only"),
            "{action}"
        );
    }
    // A project that was closed since is out of reach.
    window
        .update(cx, |shell, _, _| {
            shell.workspace.projects.retain(|p| p != OTHER_PROJECT)
        })
        .unwrap();
    assert!(
        call(
            window,
            caller,
            "closed",
            "sessions.list",
            json!({"project":OTHER_PROJECT}),
            cx
        )
        .unwrap_err()
        .contains("no longer open")
    );
}

#[gpui::test]
fn operator_alone_still_cannot_name_another_project(cx: &mut TestAppContext) {
    let (window, _, caller) = setup(cx);
    assert!(
        call(
            window,
            caller,
            "other",
            "sessions.list",
            json!({"project":OTHER_PROJECT}),
            cx
        )
        .unwrap_err()
        .contains("only access this thread's project")
    );
}

#[gpui::test]
fn a_messaged_session_answers_the_connected_thread_once_its_turn_ends(cx: &mut TestAppContext) {
    let (window, other, caller) = connected(cx);
    window
        .update(cx, |shell, _, cx| {
            shell.sessions[&other].update(cx, |v, cx| v.load(cx));
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |shell, _, cx| {
            // The caller is mid-turn, so the answer queues instead of starting one.
            shell.sessions[&caller].update(cx, |v, _| v.start_mock_unready_turn());
            let generation = shell.sessions[&other].read(cx).submission_generation;
            let owe = |shell: &mut Shell, generation| {
                shell.connect_sessions.replies.insert(
                    other,
                    super::super::connect_session::ConnectReply { caller, generation },
                );
            };
            // A message that never became a turn has no answer to hand over.
            owe(shell, generation);
            shell.connect_session_changed(other, cx);
            assert!(shell.connect_sessions.replies.is_empty());
            assert!(
                shell.sessions[&caller]
                    .read(cx)
                    .queued_follow_ups()
                    .is_empty()
            );
            // Once its turn is over, the session's last answer goes back once.
            owe(shell, generation.wrapping_sub(1));
            shell.connect_session_changed(other, cx);
            shell.connect_session_changed(other, cx);
            let queued = shell.sessions[&caller].read(cx).queued_follow_ups();
            assert_eq!(queued.len(), 1);
            assert!(queued[0].starts_with(&format!("[Reply from session {other} ")));
            assert!(queued[0].contains(OTHER_PROJECT));
            assert!(queued[0].contains("History loaded when the adjacent tab becomes active"));
        })
        .unwrap();
}

#[gpui::test]
fn connectsession_asks_before_granting_and_only_once_for_a_project(cx: &mut TestAppContext) {
    let (window, _, caller) = crate::shell::tests::window(cx);
    let send = |text: &str, cx: &mut TestAppContext| {
        let text = text.to_owned();
        window
            .update(cx, |shell, _, cx| {
                shell.sessions[&caller].update(cx, |v, cx| {
                    // The turn fails at startup, without launching a provider.
                    v.summary.provider = "fixture".into();
                    v.input.update(cx, |i, cx| i.set_text(text, cx));
                    v.submit_for_test(cx);
                })
            })
            .unwrap();
        cx.run_until_parked();
    };
    let granted = |cx: &mut TestAppContext| {
        window
            .update(cx, |shell, _, cx| {
                shell.sessions[&caller]
                    .read(cx)
                    .settings
                    .connected_project
                    .clone()
            })
            .unwrap()
    };
    let visual = gpui::VisualTestContext::from_window(window.into(), cx);
    send("/connectsession another-project Ask for the schema", cx);
    let (title, detail) = visual.pending_prompt().unwrap();
    assert_eq!(title, "Connect this session to another project?");
    assert!(detail.contains(OTHER_PROJECT));
    visual.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(granted(cx).is_none());
    window
        .update(cx, |shell, _, cx| {
            assert_eq!(
                shell.sessions[&caller].read(cx).input.read(cx).content,
                "/connectsession another-project Ask for the schema"
            );
        })
        .unwrap();
    send("/connectsession another-project Ask for the schema", cx);
    visual.simulate_prompt_answer("Connect");
    cx.run_until_parked();
    assert_eq!(granted(cx).as_deref(), Some(OTHER_PROJECT));
    // The thread is already connected there: its next message goes on.
    send("/connectsession another-project And the routes", cx);
    assert!(!visual.has_pending_prompt());
    // A project that is not open is refused without a question.
    send("/connectsession nowhere Hello", cx);
    assert!(!visual.has_pending_prompt());
    assert_eq!(granted(cx).as_deref(), Some(OTHER_PROJECT));
}
