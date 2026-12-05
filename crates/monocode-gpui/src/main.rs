#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod accounts;
mod activity;
mod api;
mod app_log;
mod app_menu;
mod arcade;
mod archive_view;
mod assets;
mod automations;
mod branch_popup;
mod browse_command;
mod browser;
mod change_tree;
mod changes;
mod chats;
mod code_agent;
mod code_editor;
mod code_insight;
mod code_shell;
mod command_palette;
mod commit_dialog;
mod commit_form;
mod conflict_dialog;
mod composer_completion;
mod composer_motion;
mod composer_runner;
mod context_meter;
mod conversation;
mod cross_changes;
mod database;
mod debug_ui;
#[cfg(debug_assertions)]
mod dev_reload;
mod dialog_resize;
mod diff_view;
mod editor_analysis;
mod editor_scrollbar;
mod editor_syntax;
mod everywhere;
mod explorer;
mod favicons;
mod file_editor;
mod file_history;
mod file_icons;
mod fixtures;
mod fonts;
mod frame_log;
mod fs_watch;
mod git_cache;
mod git_graph;
mod git_picker;
mod git_status;
mod gpu_trim;
#[cfg(target_os = "macos")]
mod hang_watchdog;
mod history;
mod image_lightbox;
mod image_memory;
mod inbox;
mod ink_field;
mod input;
mod keep_awake;
mod markdown;
mod markdown_model;
mod mcp_sign_in;
#[cfg(target_os = "macos")]
mod memory_log;
#[cfg(all(test, target_os = "macos"))]
mod metal_tests;
mod modal;
mod modes;
mod monos;
mod notes;
mod notifications;
mod open_projects;
mod pane_layout;
mod pane_motion;
mod particle_text;
mod phase_tile;
mod pickers;
mod plugin_editors;
mod plugin_api;
mod plugin_dev;
mod plugin_views;
mod plugin_workers;
mod plugins;
mod popover;
mod pr_dialog;
mod pr_metadata;
mod project_background;
mod project_search;
mod project_settings;
mod project_tabs;
mod project_theme;
mod prompt_history;
mod pulse;
mod questions;
mod quick_composer;
mod redis_view;
mod reflow_motion;
mod resource_pressure;
mod response_actions;
mod reveal;
mod review;
mod right_panel;
mod run_ui;
mod runtime;
mod search;
mod send_morph;
mod session_mark;
mod session_review;
mod settings;
mod shell;
mod sound;
mod stash_dialog;
mod subagent_dot;
mod syntax;
mod tab_label;
mod tab_motion;
mod tab_tile;
mod terminal;
mod terminal_setup;
mod theme;
#[cfg(target_os = "macos")]
mod traffic_lights;
mod transcript;
mod update_dialog;
mod merge_dialog;
mod merge_view;
mod usage_footer;
mod visuals;
#[cfg(test)]
mod wheel_glide_tests;
mod window_state;
mod workspace;
mod worktree_dialog;
mod worktree_switcher;
mod worktrees_pane;

use gpui::{App, KeyBinding, TitlebarOptions, WindowOptions, actions, point, prelude::*, px, size};
use monocode_core::{store::Store, transcript::Transcript};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Instant,
};
/// libmalloc keeps freed large spans dirty, so startup decodes and image churn
/// stayed in the footprint. mimalloc 2 returns them; 3 retains churn too.
#[cfg(target_os = "macos")]
#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The app's version, as shown in About and Settings.
pub(crate) fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

actions!(application, [Quit]);
fn quit(cx: &mut App) {
    hide_while_shutting_down(cx);
    let shutdown = cx
        .background_executor()
        .spawn(async { monocode_core::process::shutdown_all() });
    // The language servers and debug sessions are waited for too: the quit
    // hooks of the framework are given too little time to do it.
    let services = code_agent::shutdown(cx);
    cx.spawn(async move |cx| {
        shutdown.await;
        services.await;
        cx.update(|cx| cx.quit());
    })
    .detach();
}

/// Shutdown gives running turns a moment to stop and save. Get out of the way
/// at once so the quit feels immediate. Only macOS can hide an application;
/// elsewhere minimize its windows.
fn hide_while_shutting_down(cx: &mut App) {
    if cfg!(target_os = "macos") {
        cx.hide();
        return;
    }
    for window in cx.windows() {
        let _ = window.update(cx, |_, window, _| window.minimize_window());
    }
}

/// Quit, then relaunch the same app once this process has exited.
fn restart(cx: &mut App) {
    hide_while_shutting_down(cx);
    let shutdown = cx
        .background_executor()
        .spawn(async { monocode_core::process::shutdown_all() });
    let services = code_agent::shutdown(cx);
    cx.spawn(async move |cx| {
        shutdown.await;
        services.await;
        cx.update(|cx| cx.restart());
    })
    .detach();
}

fn data_dir() -> PathBuf {
    if let Some(path) = std::env::var_os("MONOCODE_NATIVE_DATA_DIR") {
        return path.into();
    }
    #[cfg(target_os = "macos")]
    let base = PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join("Library/Application Support");
    #[cfg(windows)]
    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default());
    #[cfg(not(any(target_os = "macos", windows)))]
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
        });
    base.join("Monocode Development")
}
/// The database the `plugin` commands and the plugin MCP server work on:
/// `<--data-dir>/monocode.db`, else the one the app would open.
fn plugin_database(args: &[String]) -> PathBuf {
    match args.iter().position(|a| a == "--data-dir") {
        Some(i) => args
            .get(i + 1)
            .map(|dir| PathBuf::from(dir).join("monocode.db"))
            .unwrap_or_default(),
        None if bundle_uses_monocode_data().unwrap_or(!cfg!(debug_assertions)) => {
            monocode_core::store::monocode_database()
        }
        None => data_dir().join("monocode.db"),
    }
}

// The packaged app runs this binary directly: a launcher that execs it changes the
// process's pid version, and macOS then refuses its menu bar item. The bundle
// records its data mode in Info.plist instead of passing a flag.
fn bundle_uses_monocode_data() -> Option<bool> {
    let exe = std::env::current_exe().ok()?;
    let plist = std::fs::read_to_string(exe.parent()?.parent()?.join("Info.plist")).ok()?;
    plist_data_mode(&plist)
}
fn plist_data_mode(plist: &str) -> Option<bool> {
    let rest = plist.split("<key>MonocodeDataMode</key>").nth(1)?;
    let mode = rest
        .trim_start()
        .strip_prefix("<string>")?
        .split('<')
        .next()?;
    match mode {
        "monocode-data" => Some(true),
        "dev-data" => Some(false),
        _ => None,
    }
}
fn main() {
    // A SOCode started from another one's agent or terminal inherits that
    // app's marker. Anything this app starts without `process::isolate`
    // (terminals, runs, a CLI typed by hand) would otherwise carry it and
    // look like the other app's orphan to the launch reaper once that app
    // quits. `isolate` sets this app's own id on the processes it owns.
    // SAFETY: first statement of `main`; no other thread exists yet.
    unsafe { std::env::remove_var("MONOCODE_HARNESS_PARENT") };
    // Before any thread: Chromium's start would set it later, and could
    // hang against a fork in another thread then.
    monocode_cef::runtime::prepare_process();
    let cli_args: Vec<_> = std::env::args().skip(1).collect();
    if cli_args
        .first()
        .is_some_and(|arg| arg == "--version" || arg == "-V")
    {
        println!("SOCode {}", version());
        return;
    }
    if cli_args.first().is_some_and(|a| a == "visual-mcp") {
        if let Err(error) = monocode_core::visual_bridge::mcp_stdio() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    if cli_args.first().is_some_and(|a| a == "db-mcp") {
        if let Err(error) = monocode_core::db_bridge::mcp_stdio() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    // The process that runs `script` plugins (QuickJS), started by the app.
    if cli_args.first().is_some_and(|a| a == "plugin-host") {
        if let Err(error) = monocode_core::plugin_script::serve_stdio() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    if cli_args.first().is_some_and(|a| a == "code-mcp") {
        if let Err(error) = monocode_core::code::bridge::mcp_stdio() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    if cli_args.first().is_some_and(|a| a == "browser-mcp") {
        if let Err(error) = monocode_core::browser::bridge::mcp_stdio() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    if cli_args.first().is_some_and(|a| a == "app-mcp") {
        if let Err(error) = monocode_core::mono::bridge::mcp_stdio() {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    if cli_args.first().is_some_and(|a| a == "visual") {
        match monocode_core::visual_bridge::client(&cli_args[1..]) {
            Ok(value) => {
                println!("{value}");
                if value.get("ok") == Some(&serde_json::Value::Bool(false)) {
                    std::process::exit(1);
                }
            }
            Err(error) => {
                println!("{}", serde_json::json!({"ok":false,"error":error}));
                std::process::exit(1);
            }
        }
        return;
    }
    if cli_args.first().is_some_and(|a| a == "app") {
        match monocode_core::mono::bridge::client(&cli_args[1..]) {
            Ok(value) => {
                println!("{value}");
                if value.get("ok") == Some(&serde_json::Value::Bool(false)) {
                    std::process::exit(1);
                }
            }
            Err(error) => {
                println!("{}", serde_json::json!({"ok":false,"error":error}));
                std::process::exit(1);
            }
        }
        return;
    }
    // The plugin authoring MCP server agents get (`monocode_plugins`). The
    // app passes its data folder; without one it finds the folder as
    // `plugin` does.
    if cli_args.first().is_some_and(|a| a == monocode_core::plugin_mcp::SUBCOMMAND) {
        let database = plugin_database(&cli_args[1..]);
        if let Err(error) = monocode_core::plugin_mcp::mcp_stdio(&database) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    if cli_args.first().is_some_and(|a| a == "plugin") {
        let rest = &cli_args[1..];
        let database = plugin_database(rest);
        let value = monocode_core::plugins_cli::run(rest, &database);
        // A streaming command printed its lines already.
        if value.is_null() {
            return;
        }
        println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
        if value.get("ok") != Some(&serde_json::Value::Bool(true)) {
            std::process::exit(1);
        }
        return;
    }
    let mut args = std::env::args().skip(1);
    let mut fixture = false;
    let mut chat_fixture = false;
    let mut visual_fixture = false;
    // Development stays separate; release builds use the installed app's data.
    let mut use_monocode = bundle_uses_monocode_data().unwrap_or(!cfg!(debug_assertions));
    let mut monocode_db = monocode_core::store::monocode_database();
    let mut check_data = false;
    let mut explicit_cwd = false;
    let mut cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--fixture" => fixture = true,
            "--chat-fixture" => chat_fixture = true,
            "--visual-fixture" => visual_fixture = true,
            "--dev-data" => use_monocode = false,
            "--monocode-data" => use_monocode = true,
            "--monocode-db" => {
                use_monocode = true;
                monocode_db = PathBuf::from(args.next().expect("--monocode-db needs a path"));
            }
            "--check-data" => check_data = true,
            "--cwd" => {
                explicit_cwd = true;
                cwd = PathBuf::from(args.next().expect("--cwd needs a path"));
            }
            "--help" | "-h" => {
                println!(
                    "monocode-gpui [--cwd PATH] [--dev-data | --monocode-data | --monocode-db PATH]\nDevelopment builds use a separate database; release builds use the installed SOCode database.\n--dev-data opens an isolated development database using SOCode's existing schema.\n--monocode-data opens the existing desktop monocode.db directly.\n--monocode-db PATH opens a specific desktop database.\n--fixture, --chat-fixture and --visual-fixture add local samples to isolated development data only.\nvisual docs prints the native visual SDK reference.\nvisual check/show --input FILE validates or publishes native session visuals.\nvisual-mcp runs the session visual tool server over standard input/output.\n--check-data validates and lists the selected store read-only, then exits."
                );
                return;
            }
            _ => {
                eprintln!("Unknown option: {arg}");
                std::process::exit(2);
            }
        }
    }
    if use_monocode && (fixture || chat_fixture || visual_fixture) {
        eprintln!("Fixtures require --dev-data; they cannot be written into your SOCode database.");
        std::process::exit(2);
    }
    let cwd = cwd
        .canonicalize()
        .unwrap_or(cwd)
        .to_string_lossy()
        .to_string();
    let database = if use_monocode {
        monocode_db
    } else {
        data_dir().join("monocode.db")
    };
    if !use_monocode
        && database
            .canonicalize()
            .ok()
            .zip(
                monocode_core::store::monocode_database()
                    .canonicalize()
                    .ok(),
            )
            .is_some_and(|(development, desktop)| development == desktop)
    {
        eprintln!(
            "The isolated development directory points at the desktop database. Choose a separate MONOCODE_NATIVE_DATA_DIR."
        );
        std::process::exit(2);
    }
    let mut db = if check_data {
        Store::read_monocode(&database)
    } else {
        Store::open_monocode(&database)
    }
    .unwrap_or_else(|error| {
        eprintln!("Cannot open {}: {error}", database.display());
        std::process::exit(1);
    });
    if check_data {
        match db.sessions() {
            Ok(sessions) => eprintln!(
                "Database: {}\n{} saved sessions; existing SOCode schema; no import or migration.",
                database.display(),
                sessions.len()
            ),
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
        return;
    }
    // Agents reach the Database view's data sources through this directory.
    monocode_core::db_bridge::configure(data_dir().join("db"));
    monocode_core::checkpoint::init(
        database
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .join("checkpoints"),
    );
    let saved = match db.ui_state() {
        Ok(saved) => Some(saved.unwrap_or_else(workspace::Workspace::fresh_install_json)),
        Err(e) => {
            eprintln!("Cannot read workspace settings: {e}");
            None
        }
    };
    let existing_project = if use_monocode {
        saved
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .and_then(|state| {
                state["project"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
            })
            .or_else(|| {
                db.sessions()
                    .ok()
                    .and_then(|sessions| sessions.into_iter().find(|s| !s.archived).map(|s| s.cwd))
            })
    } else {
        None
    };
    // Opened from the Dock or Finder, macOS starts the app in `/`. Resume the
    // saved project instead of deriving a project from an internal chat path.
    let cwd = if let Some(project) = existing_project.filter(|_| !explicit_cwd) {
        project
    } else if explicit_cwd || std::path::Path::new(&cwd).parent().is_some() {
        cwd
    } else {
        db.sessions()
            .ok()
            .and_then(|sessions| sessions.into_iter().map(|s| s.cwd).find(|c| c != &cwd))
            .unwrap_or_else(|| std::env::var("HOME").unwrap_or(cwd))
    };
    if fixture {
        let s = db.create("codex", &cwd).expect("create fixture");
        db.title(s.id, "Scroll lab · 10,000 messages").unwrap();
        let mut t = Transcript::default();
        let started = Instant::now();
        for i in 0..10_000 {
            t.begin(if i % 2 == 0 { "user" } else { "assistant" });
            t.append(&format!("Message {i:05} · Native transcript stress fixture.\nUnicode stays intact: 🙂 漢字 café. Scroll up while another session streams.\nThis message is local fixture data; sending resumes a new real provider conversation."));
        }
        db.write_rows(s.id, 0, &t.rows).unwrap();
        eprintln!("Seeded {} rows in {:?}", t.rows.len(), started.elapsed());
    }
    if chat_fixture {
        let s = db.create("codex", &cwd).expect("create chat fixture");
        db.title(s.id, "Native chat · Markdown and tools").unwrap();
        db.write_rows(s.id, 0, &fixtures::chat().rows).unwrap();
    }
    if visual_fixture {
        let s = db.create("codex", &cwd).expect("create visual fixture");
        db.title(s.id, "Native visuals · Controls, charts and 3D")
            .unwrap();
        db.write_rows(s.id, 0, &fixtures::visuals().rows).unwrap();
        let s = db
            .create("claude", &cwd)
            .expect("create visual story fixture");
        db.title(s.id, "Native visuals · Charts inside an answer")
            .unwrap();
        db.write_rows(s.id, 0, &fixtures::visual_story().rows)
            .unwrap();
    }
    // A crash, force-quit or kill leaves provider processes running. Stop them
    // off the launch path.
    std::thread::spawn(|| {
        let reaped = monocode_core::orphans::reap();
        if reaped > 0 {
            eprintln!("Stopped {reaped} provider processes left by the previous run");
        }
    });
    let mut sessions = db.sessions().expect("read native sessions");
    if sessions.is_empty() {
        sessions.push(db.create("codex", &cwd).expect("create initial session"));
    }
    // Gather compact sidebar state before entering the platform event loop.
    // The shell does not query thousands of saved agents on the UI thread.
    let metadata = sessions
        .iter()
        .map(|s| (s.id, s.cwd.clone()))
        .collect::<Vec<_>>();
    let workspace = workspace::Workspace::restore(saved.as_deref(), &metadata, &cwd);
    let mut projects = workspace.projects;
    if !projects.contains(&workspace.project) {
        projects.push(workspace.project);
    }
    let sidebar_metadata = db.session_sidebar_metadata(&projects);
    let db = Arc::new(Mutex::new(db));
    app_log::init();
    let platform = gpui_platform::current_platform(false);
    let title_raster = particle_text::GlyphRaster(platform.text_system());
    let app = gpui::Application::with_platform(platform).with_assets(assets::Assets);
    // Web links other apps hand to SOCode, as their browser (link routing,
    // docs/native/modes.md): they may come before the first window.
    let (opened_urls, urls) = async_channel::unbounded::<Vec<String>>();
    app.on_open_urls(move |list| {
        let _ = opened_urls.try_send(list);
    });
    app.run(move |cx: &mut App| {
        cx.spawn(async move |cx| {
            while let Ok(list) = urls.recv().await {
                cx.update(|cx| shell::browser_links::open_external(list, cx));
            }
        })
        .detach();
        #[cfg(debug_assertions)]
        dev_reload::install(cx);
        cx.set_global(title_raster);
        image_memory::init(cx);
        chats::install(
            database.parent().unwrap_or(std::path::Path::new(".")),
            cx,
        );
        #[cfg(target_os = "macos")]
        memory_log::start(cx);
        frame_log::start(cx);
        gpu_trim::start(cx);
        #[cfg(target_os = "macos")]
        hang_watchdog::start(database.with_file_name("gpui-hangs"), cx);
        input::bind(cx);
        image_lightbox::bind(cx);
        composer_completion::bind(cx);
        file_editor::bind(cx);
        popover::bind(cx);
        cx.set_prompt_builder(modal::prompt_builder);
        explorer::bind(cx);
        history::bind(cx);
        diff_view::bind(cx);
        fonts::init(cx);
        terminal::bind(cx);
        code_shell::register(cx);
        plugins::init(db.clone(), cx);
        let modifier = if cfg!(target_os = "macos") {
            "cmd"
        } else {
            "ctrl"
        };
        cx.bind_keys([KeyBinding::new(&format!("{modifier}-q"), Quit, None)]);
        shell::bind_keys(cx);
        app_menu::bind(cx);
        usage_footer::bind(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                quit(cx)
            }
        })
        .detach();
        let bounds = workspace.window.bounds(cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(bounds),
                window_min_size: Some(size(px(820.), px(520.))),
                window_decorations: workspace
                    .preferences
                    .wayland_decorations(cx.compositor_name()),
                // Linux desktops match this to the .desktop file's
                // StartupWMClass to show the app icon.
                app_id: Some("dev.usemono.gpui".into()),
                window_background: theme::window_backdrop(true),
                // GPUI owns the custom chrome. AppKit must not reinterpret
                // its controls as native titlebar double-click/drag gestures.
                app_owns_titlebar_drag: cfg!(target_os = "macos"),
                titlebar: Some(TitlebarOptions {
                    title: Some("SOCode".into()),
                    // Windows also drops its caption: the app's drag areas
                    // hit-test as the caption and the frame still resizes.
                    appears_transparent: cfg!(any(target_os = "macos", target_os = "windows")),
                    traffic_light_position: if cfg!(target_os = "macos") {
                        // Original macOS chrome: 12 pt left inset, with
                        // 14 pt native buttons centered in the 40 pt bar.
                        Some(point(px(12.), px((theme::TITLE_BAR_HEIGHT - 14.) / 2.)))
                    } else {
                        None
                    },
                }),
                ..Default::default()
            },
            |window, cx| {
                // Install the menu one frame later, after the first frame presents.
                window.on_next_frame(|window, _| {
                    window.on_next_frame(|_, cx| app_menu::ready(cx));
                });
                // Off the launch path: it lists every conversation folder.
                let cleanup = db.clone();
                window.on_next_frame(move |_, cx| {
                    cx.background_executor()
                        .spawn(async move {
                            let result = cleanup
                                .lock()
                                .map_err(|error| error.to_string())
                                .and_then(|store| store.sweep_thread_dirs());
                            if let Err(error) = result {
                                eprintln!("Cannot clean up deleted conversations' files: {error}");
                            }
                        })
                        .detach();
                });
                let shell = cx.new(|cx| {
                    shell::Shell::new_with_metadata(db, sessions, cwd, saved, sidebar_metadata, cx)
                });
                code_agent::install(&shell, cx);
                shell::browser_agent::start(cx);
                shell.update(cx, |shell, cx| shell.focus_active(window, cx));
                #[cfg(target_os = "macos")]
                {
                    traffic_lights::pin(window, theme::TITLE_BAR_HEIGHT);
                    // AppKit rebuilds the buttons on some titlebar changes.
                    shell.update(cx, |_, cx| {
                        cx.observe_window_activation(window, |_, window, _| {
                            traffic_lights::pin(window, theme::TITLE_BAR_HEIGHT)
                        })
                        .detach();
                    });
                }
                window.activate_window();
                shell
            },
        )
        .expect("open GPUI window");
        cx.activate(true);
    });
}

#[cfg(test)]
mod native_tests {
    use super::*;
    use crate::{input, transcript::TranscriptView};
    use gpui::{Bounds, Context, Entity, Render, StyleRefinement, Window, WindowBounds, div};
    use gpui::{EntityInputHandler, ListOffset, TestAppContext, point};
    use monocode_core::transcript::Row;
    struct Surface {
        transcript: Entity<TranscriptView>,
        input: Entity<input::Input>,
    }
    impl Render for Surface {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .flex()
                .flex_col()
                .size_full()
                .child(
                    div().flex_1().min_h_0().child(
                        self.transcript
                            .clone()
                            .cached(StyleRefinement::default().size_full()),
                    ),
                )
                .child(
                    self.input
                        .clone()
                        .cached(StyleRefinement::default().w_full().h(px(76.))),
                )
        }
    }
    #[test]
    fn bundle_plist_selects_the_data_mode() {
        let plist = |mode: &str| {
            format!("<dict>\n<key>MonocodeDataMode</key><string>{mode}</string>\n</dict>")
        };
        assert_eq!(plist_data_mode(&plist("monocode-data")), Some(true));
        assert_eq!(plist_data_mode(&plist("dev-data")), Some(false));
        assert_eq!(plist_data_mode(&plist("other")), None);
        assert_eq!(plist_data_mode("<dict></dict>"), None);
    }
    #[gpui::test]
    fn long_history_virtualizes_and_typing_does_not_rebuild_it(cx: &mut TestAppContext) {
        let window = cx.update(|cx| {
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        point(px(0.), px(0.)),
                        size(px(900.), px(700.)),
                    ))),
                    ..Default::default()
                },
                |_, cx| {
                    cx.new(|cx| {
                        let transcript = cx.new(|_| TranscriptView::new());
                        let mut history = Transcript::default();
                        for _ in 0..10_000 {
                            history.begin("assistant");
                            history.append("A bounded block of text.\nA second line.");
                        }
                        transcript.update(cx, |v, cx| v.patch(0, history.rows, cx));
                        Surface {
                            transcript,
                            input: cx.new(input::Input::new),
                        }
                    })
                },
            )
            .unwrap()
        });
        cx.refresh().unwrap();
        cx.run_until_parked();
        let root = window.root(cx).unwrap();
        let transcript = root.read_with(cx, |v, _| v.transcript.clone());
        let (passes, rendered) = transcript.read_with(cx, |t, _| (t.render_passes, t.rendered));
        assert!(
            rendered > 0 && rendered < 100,
            "expected viewport-sized work, rendered {rendered} rows"
        );
        window
            .update(cx, |v, w, cx| {
                v.input.update(cx, |i, cx| {
                    i.replace_text_in_range(None, "Typing 🙂 stays local", w, cx)
                })
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(
            transcript.read_with(cx, |t, _| t.render_passes),
            passes,
            "typing must not rerender the transcript entity"
        );
        window
            .update(cx, |v, _, cx| {
                v.transcript.update(cx, |t, cx| {
                    t.list.pause_following_tail();
                    t.list.scroll_to(ListOffset {
                        item_ix: 5000,
                        offset_in_item: px(7.),
                    });
                    let anchor = t.list.logical_scroll_top();
                    t.patch(
                        9999,
                        vec![Row {
                            role: "assistant".into(),
                            text: "Changed streaming tail".into(),
                            first: true,
                            sent_at: None,
                        }],
                        cx,
                    );
                    assert_eq!(t.list.logical_scroll_top().item_ix, anchor.item_ix);
                    assert_eq!(
                        t.list.logical_scroll_top().offset_in_item,
                        anchor.offset_in_item
                    );
                });
            })
            .unwrap();
    }
}
