//! The browser pane: a Chromium page (CEF, `monocode-cef`) shown as a native
//! child view of the window (docs/native/browser/context.md §4).
//!
//! Chromium ships in the app bundle and starts in this process the first
//! time a page is shown ([`Engine`]).
//!
//! A page's view sits above GPUI's own view, so GPUI cannot draw over it.
//! Each frame every shown page records that it painted; the [`sweep`] element,
//! painted last, hides the pages that did not (their tab is not in front) and
//! moves away the ones a menu, a modal or a notification covers ([`cover`]),
//! drawing their last frame in their place instead (K16). A page's docked
//! DevTools (K18, K28) is a second view, placed and swept the same way: the
//! DevTools frontend as a page of its own, speaking to the page through the
//! app's CDP endpoint (`monocode_core::browser::proxy::devtools_base`).
//!
//! For the agent layer (context.md §6, `shell/browser_agent.rs`) each page
//! with a view keeps a CDP client and a console and network log from its
//! creation, can be made in the background, and keeps drawing out of the
//! window while an agent holds it ([`BrowserPage::keep_drawn`], K23).

use std::{
    any::Any,
    cell::{Cell, RefCell},
    collections::{HashMap, VecDeque},
    path::{Path, PathBuf},
    rc::{Rc, Weak},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, AnyWindowHandle, App, BackgroundExecutor, Bounds, Context, Corners, CursorStyle,
    DispatchPhase, Entity, EventEmitter, FocusHandle, Focusable, ForegroundExecutor, Global, Image,
    ImageFormat, KeyBinding, KeyDownEvent, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels,
    RenderImage, Subscription, WeakEntity, Window, WindowId, actions, canvas, div, prelude::*, px,
};
use monocode_core::browser::{CdpClient, DialogInfo, Scope, log::PageLog};

mod capture;
mod developer_mode;
mod discard;
/// The browser's own extension layer (K69).
#[cfg(target_os = "macos")]
pub(crate) mod extensions;
#[cfg(not(target_os = "macos"))]
#[path = "browser/extensions_stub.rs"]
pub(crate) mod extensions;
mod grab;
/// The user's Layers in every page (copilot-and-layers.md §5).
pub(crate) mod layers;
pub(crate) mod site_controls;
pub(crate) use capture::{CaptureTo, Captured};
pub(crate) use site_controls::{ClearSiteData, SiteAsk};
pub(crate) mod lifecycle;
pub(crate) use grab::ToggleGrab;
pub(crate) mod history;
pub(crate) mod history_view;
pub(crate) mod import;
pub(crate) mod new_tab;
pub(crate) mod passwords;
mod suggest;
/// Protected media sites in WebKit instead of Chromium.
pub(crate) mod webkit;

use crate::{
    input::{self, Input},
    modal,
    popover::{Align, Anchor, AnchorSlot, popover},
    theme::{content, icon, icon_button, icon_button_enabled},
};

#[path = "browser_audio.rs"]
mod audio;
#[path = "browser_download_into.rs"]
mod download_into;
#[path = "browser_passwords.rs"]
mod page_passwords;
pub(crate) use page_passwords::ShowBrowserPasswords;
#[path = "browser_passkeys.rs"]
mod passkeys;
#[path = "browser_playback.rs"]
mod playback;
pub(crate) use playback::MediaReturn;
#[path = "browser_presence.rs"]
mod presence;
#[path = "browser_sites.rs"]
mod sites;
pub(crate) use sites::{all_sites, forget as forget_site_permission};

actions!(
    workspace,
    [
        /// ⌥⌘I, F12: the focused page's DevTools open or close.
        ToggleBrowserDevTools
    ]
);

/// SOCode's DevTools: their commands, sides and frontend
/// (docs/native/modes.md §DevTools).
mod devtools;
use devtools::{
    Answer, FrontendChannel, Operation, Panel, devtools_extent, devtools_frontend_url,
    dragged_extent,
};
pub(crate) use devtools::{
    DevToolsCommand, DockSide, InspectElements, JavaScriptConsole, NetworkInspector, ViewSource,
};

/// What becomes of something the docked DevTools ask for. They are not the
/// page: their links open as ordinary tabs (never as popups that keep a
/// `window.opener` into DevTools), their dialogs say they are DevTools' and
/// are not the agent's to answer, and nothing signs them in anywhere.
#[derive(Debug, PartialEq)]
enum DevToolsAsk {
    /// A web link: a new tab of its own.
    OpenTab {
        url: String,
        foreground: bool,
    },
    /// A JavaScript dialog of the frontend.
    Prompt,
    /// A file DevTools save: it joins the pane's downloads, where the user
    /// sees it.
    Download,
    /// HTTP authentication: refused.
    Refuse,
    /// Their context menu's "Send Selected Element to Agent": the element
    /// selected in their Elements panel (K49).
    GrabSelected,
    Close,
    Focus,
    Ignore,
}

/// Whether a link the DevTools open may become a tab: web pages only, not
/// `devtools://`, `chrome://` or scripts.
fn devtools_link(url: &str) -> bool {
    let lower = url.trim_start().to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn devtools_ask(event: &monocode_cef::BrowserEvent) -> DevToolsAsk {
    use monocode_cef::BrowserEvent;
    match event {
        BrowserEvent::Focused => DevToolsAsk::Focus,
        BrowserEvent::Closed | BrowserEvent::CloseRequested | BrowserEvent::RenderProcessGone => {
            DevToolsAsk::Close
        }
        BrowserEvent::PopupRequested {
            url, foreground, ..
        }
        | BrowserEvent::PopupOpened {
            url, foreground, ..
        } if devtools_link(url) => DevToolsAsk::OpenTab {
            url: url.clone(),
            foreground: *foreground,
        },
        BrowserEvent::Dialog(_) => DevToolsAsk::Prompt,
        BrowserEvent::Download(_) => DevToolsAsk::Download,
        BrowserEvent::Auth(_) => DevToolsAsk::Refuse,
        BrowserEvent::GrabAt { .. } => DevToolsAsk::GrabSelected,
        _ => DevToolsAsk::Ignore,
    }
}

/// Whether Chromium runs, shared by every window.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum EngineState {
    /// No page asked for Chromium yet.
    Idle,
    Ready,
    Failed(String),
}

/// The app's one Chromium runtime.
pub(crate) struct Engine {
    pub state: EngineState,
    /// A start is queued for after the current frame.
    queued: bool,
}

struct GlobalEngine(Entity<Engine>);
impl Global for GlobalEngine {}

impl Engine {
    pub(crate) fn global(cx: &mut App) -> Entity<Engine> {
        if let Some(engine) = cx.try_global::<GlobalEngine>() {
            return engine.0.clone();
        }
        let engine = cx.new(|_| Engine {
            state: EngineState::Idle,
            queued: false,
        });
        cx.set_global(GlobalEngine(engine.clone()));
        engine
    }

    /// Starts Chromium after the current frame, unless it runs. Starting
    /// takes a few hundred milliseconds on the main thread (CEF's UI thread),
    /// so the page shows that it is starting first. `profiles` is the root of
    /// the browser profiles of this data mode.
    pub(crate) fn ensure(&mut self, profiles: PathBuf, cx: &mut Context<Self>) {
        if self.state == EngineState::Ready || std::mem::replace(&mut self.queued, true) {
            return;
        }
        if matches!(self.state, EngineState::Failed(_)) {
            self.state = EngineState::Idle;
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            let _ = this.update(cx, |engine, cx| engine.start_now(&profiles, cx));
        })
        .detach();
    }

    fn start_now(&mut self, profiles: &Path, cx: &mut Context<Self>) {
        self.queued = false;
        let started = std::time::Instant::now();
        self.state = match start(profiles) {
            Ok(()) => {
                let took = started.elapsed();
                if took > std::time::Duration::from_secs(1) {
                    log::warn!("browser: Chromium took {took:?} to start");
                }
                // Before the windows go: the pages close with their views
                // still in place, then CEF shuts down and its helper
                // processes end.
                cx.on_app_quit(|_, _| {
                    monocode_cef::runtime::shutdown(monocode_cef::runtime::CLOSE_TIMEOUT);
                    async {}
                })
                .detach();
                // Saved passwords unlock once per run, now (K56).
                passwords::warm(cx);
                EngineState::Ready
            }
            Err(e) => {
                log::warn!("browser: Chromium is unavailable: {e}");
                EngineState::Failed(e)
            }
        };
        cx.notify();
    }
}

/// Whether Chromium runs in this process.
pub(crate) fn engine_started() -> bool {
    monocode_cef::runtime::is_started()
}

/// The running app's `Contents/Frameworks`.
fn bundle_frameworks() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let contents = exe
        .parent()
        .and_then(Path::parent)
        .ok_or("the app has no bundle")?;
    Ok(contents.join("Frameworks"))
}

/// The one `* Helper.app` in `frameworks` (the GPU, Renderer, … variants
/// carry a suffix after "Helper").
fn find_helper(frameworks: &Path) -> Option<PathBuf> {
    let entries = std::fs::read_dir(frameworks).ok()?;
    entries.flatten().find_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let app = name.strip_suffix(" Helper.app")?;
        let helper = format!("{app} Helper");
        let path = entry.path().join("Contents/MacOS").join(&helper);
        path.is_file().then_some(path)
    })
}

fn start(profiles: &Path) -> Result<(), String> {
    if monocode_cef::runtime::is_started() {
        return Ok(());
    }
    let frameworks = bundle_frameworks()?;
    let framework_dir = frameworks.join("Chromium Embedded Framework.framework");
    let missing = "Chromium is missing from the app: run it from its bundle (npm run native:dev)";
    if !framework_dir.is_dir() {
        return Err(missing.into());
    }
    let config = monocode_cef::RuntimeConfig {
        framework_dir,
        helper: find_helper(&frameworks).ok_or(missing)?,
        cache_root: profiles.to_path_buf(),
        // A development or ad-hoc signed build's signature changes with
        // every build, which would ask for the keychain password each time
        // (and hold the page up until it is answered).
        mock_keychain: cfg!(debug_assertions) || !monocode_cef::runtime::keychain_usable(),
        locale: String::new(),
        log_file: Some(profiles.join("chromium.log")),
    };
    let _ = std::fs::create_dir_all(profiles);
    monocode_cef::runtime::start(&config).map_err(|e| e.to_string())
}

/// What the user typed, as an address to load: a URL as it is, a host or a
/// local address with a scheme added, anything else as a search.
pub(crate) fn address(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() {
        return None;
    }
    let lower = typed.to_ascii_lowercase();
    if [
        "http://",
        "https://",
        "file://",
        "about:",
        "chrome://",
        "data:",
    ]
    .iter()
    .any(|scheme| lower.starts_with(scheme))
    {
        return Some(typed.to_owned());
    }
    if let Some(url) = local_file(typed) {
        return Some(url);
    }
    let host = lower.split(['/', '?', '#']).next().unwrap_or_default();
    let name = host.rsplit_once(':').map_or(host, |(name, port)| {
        if port.chars().all(|c| c.is_ascii_digit()) {
            name
        } else {
            host
        }
    });
    let local = name == "localhost"
        || name.ends_with(".localhost")
        || name.ends_with(".local")
        || name.parse::<std::net::Ipv4Addr>().is_ok();
    if !typed.contains(char::is_whitespace) {
        if local {
            return Some(format!("http://{typed}"));
        }
        if name.contains('.') && !name.starts_with('.') && !name.ends_with('.') {
            return Some(format!("https://{typed}"));
        }
    }
    let query: String = typed
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    Some(format!("https://www.google.com/search?q={query}"))
}

/// The `file:` URL of a file or folder on this machine the user typed as a
/// path (absolute or from `~/`); `None` when it is not one that exists.
pub(crate) fn local_file(typed: &str) -> Option<String> {
    let path = if let Some(rest) = typed.strip_prefix("~/") {
        PathBuf::from(std::env::var_os("HOME")?).join(rest)
    } else if typed.starts_with('/') {
        PathBuf::from(typed)
    } else {
        return None;
    };
    let path = std::fs::canonicalize(path).ok()?;
    let mut url = url::Url::from_file_path(&path).ok()?;
    // A folder's listing; its relative links need the slash.
    if path.is_dir() && !url.path().ends_with('/') {
        url.set_path(&format!("{}/", url.path()));
    }
    Some(url.into())
}

/// A page's tab title: its own, else its host (a file's name for a local
/// file), else "Browser".
pub(crate) fn page_title(url: &str, title: &str) -> String {
    if !title.trim().is_empty() {
        return title.to_owned();
    }
    if let Some(name) = (url::Url::parse(url).ok())
        .filter(|url| url.scheme() == "file")
        .and_then(|url| url.to_file_path().ok())
        .and_then(|path| Some(path.file_name()?.to_string_lossy().into_owned()))
    {
        return name;
    }
    let host = url
        .split("://")
        .nth(1)
        .and_then(|rest| rest.split(['/', '?', '#']).next())
        .filter(|host| !host.is_empty());
    host.unwrap_or("Browser").to_owned()
}

/// A page's address, title or zoom changed; the pane saves them.
pub(crate) struct PageChanged;

// ---- Shortcuts (context.md K17) ----

/// A browser page's key context. Its bindings outrank the workspace's, so
/// ⌘+ zooms the page rather than the interface while a page is focused; the
/// shell's shortcut forwarding adds it while Chromium has the keyboard.
pub(crate) const KEY_CONTEXT: &str = "BrowserPage";
/// The docked DevTools' key context, inside the page's. While they have the
/// keyboard, only a few app shortcuts take keys from them (shell/shortcuts.rs).
pub(crate) const DEVTOOLS_KEY_CONTEXT: &str = "BrowserDevTools";
const FIND_CONTEXT: &str = "BrowserFind";

actions!(
    browser,
    [
        FocusAddress,
        Reload,
        ReloadIgnoringCache,
        Find,
        FindNext,
        FindPrevious,
        CloseFind,
        ZoomIn,
        ZoomOut,
        ResetZoom,
        /// ⌘P: Chromium's print, the system's print panel.
        Print,
    ]
);

/// ⌘[ and ⌘] stay the workspace's Back and Forward (visited places), so
/// page history has only the toolbar buttons.
pub(crate) fn bind(cx: &mut App) {
    let m = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let page = Some(KEY_CONTEXT);
    cx.bind_keys([
        KeyBinding::new(&format!("{m}-l"), FocusAddress, page),
        KeyBinding::new(&format!("{m}-r"), Reload, page),
        // Over the workspace's ⇧⌘R (restart the app) while a page is focused.
        KeyBinding::new(&format!("{m}-shift-r"), ReloadIgnoringCache, page),
        KeyBinding::new(&format!("{m}-f"), Find, page),
        KeyBinding::new(&format!("{m}-g"), FindNext, page),
        KeyBinding::new(&format!("{m}-shift-g"), FindPrevious, page),
        KeyBinding::new(&format!("{m}-="), ZoomIn, page),
        KeyBinding::new(&format!("{m}-+"), ZoomIn, page),
        KeyBinding::new(&format!("{m}--"), ZoomOut, page),
        KeyBinding::new(&format!("{m}-0"), ResetZoom, page),
        // Over the workspace's ⌘P (the command palette; ⇧⌘P still opens it)
        // while a page is focused, as in Chrome.
        KeyBinding::new(&format!("{m}-p"), Print, page),
        // Not ⇧⌘G, which is Find Previous.
        KeyBinding::new(&format!("{m}-alt-g"), ToggleGrab, page),
        // Capture, as SOCode's (browser/capture.rs).
        KeyBinding::new(&format!("{m}-shift-2"), capture::CapturePage, page),
        // DevTools (devtools.rs). ⌥⌘U is over the workspace's Git Update
        // while a page is focused.
        KeyBinding::new("f12", ToggleBrowserDevTools, page),
        KeyBinding::new(&format!("{m}-alt-c"), InspectElements, page),
        KeyBinding::new(&format!("{m}-alt-j"), JavaScriptConsole, page),
        KeyBinding::new(&format!("{m}-alt-u"), ViewSource, page),
        // The find field is a Composer, whose ⇧Enter would add a newline.
        KeyBinding::new("shift-enter", FindPrevious, Some("BrowserFind > Composer")),
        KeyBinding::new("escape", CloseFind, Some(FIND_CONTEXT)),
    ]);
}

// ---- Zoom ----

/// Chrome's zoom steps, in percent.
const ZOOM_PRESETS: [u16; 17] = [
    25, 33, 50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500,
];

/// The next preset above `percent` (`step` > 0) or below it (< 0); 0 resets.
fn zoom_step(percent: u16, step: i32) -> u16 {
    match step.signum() {
        0 => 100,
        1 => ZOOM_PRESETS
            .iter()
            .copied()
            .find(|p| *p > percent)
            .unwrap_or(ZOOM_PRESETS[ZOOM_PRESETS.len() - 1]),
        _ => ZOOM_PRESETS
            .iter()
            .rev()
            .copied()
            .find(|p| *p < percent)
            .unwrap_or(ZOOM_PRESETS[0]),
    }
}

/// Chromium's zoom level for a percentage: 0 is 100%, each level ×1.2.
fn zoom_level(percent: u16) -> f64 {
    (f64::from(percent) / 100.).ln() / 1.2f64.ln()
}

fn zoom_percent(level: f64) -> u16 {
    (1.2f64.powf(level) * 100.)
        .round()
        .clamp(1., f64::from(u16::MAX)) as u16
}

// ---- Find in page ----

/// The find bar under the toolbar (⌘F).
struct FindBar {
    field: Entity<Input>,
    /// Matches, and the selected one counting from 1; `None` until the page
    /// answers.
    result: Option<(i32, i32)>,
    _subscriptions: Vec<Subscription>,
}

/// "3 of 12", or nothing to say yet.
fn find_status(text: &str, result: Option<(i32, i32)>) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    match result? {
        (0, _) => Some("No results".into()),
        (count, active) => Some(format!("{} of {count}", active.clamp(1, count))),
    }
}

/// The profile a page browses with; Chromium's own type, or its stand-in
/// where Chromium is not available yet.
pub(crate) type Profile = monocode_cef::Profile;

/// A page's docked DevTools: the frontend's view, made once its address is
/// known (the page's target id comes from Chromium).
struct DockedDevTools {
    host: Rc<Host<monocode_cef::BrowserView>>,
    url: Option<String>,
    /// Where they are: beside the page or below it.
    side: DockSide,
    /// Their own channel, once their frontend has loaded.
    channel: Option<FrontendChannel<monocode_cef::DevToolsAttachment>>,
    /// Asked to pick an element once loaded (Inspect Elements).
    inspect: bool,
    /// They take the keyboard once loaded (the user opened them).
    focus: bool,
}

/// What a page asks of the pane around it.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum PageRequest {
    /// A new page beside this one (a popup, `target=_blank`, a middle
    /// click). `popup` is a created popup the new page adopts
    /// ([`BrowserPage::adopt_popup`]); without it the page loads `url`.
    Open {
        url: String,
        foreground: bool,
        popup: Option<u64>,
    },
    /// The page closed itself (`window.close()`).
    Close,
    /// An element the user grabbed for an agent (K49), or why it failed.
    Grab(grab::GrabResult),
    /// The address bar's "Switch to tab": show the tab of this pane.
    ShowTab(i64),
    /// A click to another site in a page that peeks (Browser mode's pinned
    /// tabs and favourites): the shell shows it in Peek.
    Peek(String),
    /// The Site Control Center or Capture asks for the shell's part: a
    /// capture to save or send, Settings.
    SiteControls(SiteAsk),
}

/// Something the page waits on the user for, shown as a modal over it.
enum PagePrompt {
    Auth(monocode_cef::AuthRequest),
    Dialog(monocode_cef::JsDialog),
    /// The docked DevTools' own dialog: not the page's, so agents neither
    /// see nor answer it.
    DevTools(monocode_cef::JsDialog),
}

/// One browser page in a pane: its toolbar, and the Chromium view below.
pub(crate) struct BrowserPage {
    pub url: String,
    /// `url` came from the app, not a page: a restored tab, the address
    /// bar, or an address Chromium already committed. An extension's page
    /// at such an address loads as from Chrome's own UI.
    pub(crate) url_from_app: bool,
    pub title: String,
    /// The address of the page's icon, as Chromium last reported it.
    pub(crate) favicon: Option<String>,
    loading: bool,
    can_go_back: bool,
    can_go_forward: bool,
    progress: f64,
    failure: Option<String>,
    address: Entity<Input>,
    /// Page zoom in percent; Chromium keeps it per host ([`Self::sync_zoom`]).
    pub zoom: u16,
    /// The saved zoom has yet to reach Chromium: it applies to the host of
    /// the first committed address.
    zoom_pending: bool,
    find: Option<FindBar>,
    /// Takes the keyboard from Chromium whenever the address field gets the
    /// focus (a click, ⌘L, a new blank page); made at the first render,
    /// which has the window.
    address_keyboard: Option<Subscription>,
    /// Gives the keyboard back to GPUI when its focus leaves the page for a
    /// field elsewhere, such as a chat's input; made with
    /// [`Self::address_keyboard`].
    keyboard_out: Option<Subscription>,
    /// Where the page last drew, to take GPUI focus when Chromium gets it.
    window: Option<AnyWindowHandle>,
    engine: Entity<Engine>,
    profiles: PathBuf,
    host: Rc<Host<monocode_cef::BrowserView>>,
    /// Whose pages this page's docked DevTools may reach through the app's
    /// endpoint: its pane's owner session and project. The shell sets it.
    pub(crate) devtools_scope: Option<Scope>,
    /// The docked DevTools, while open.
    devtools: Option<DockedDevTools>,
    /// DevTools' size along their side in points, a width beside the page
    /// and a height below it (0: a third of the body); the pane saves it.
    devtools_height: u32,
    /// The user keeps the docked DevTools open; the pane saves it.
    devtools_wanted: bool,
    /// Saved open: they open once the page can be inspected.
    devtools_restore: bool,
    /// GPUI focus while the DevTools have the keyboard, under
    /// [`DEVTOOLS_KEY_CONTEXT`].
    devtools_focus: FocusHandle,
    /// The divider being dragged: where the drag started along its axis,
    /// and the DevTools' size then.
    devtools_drag: Option<(f32, f32)>,
    /// The body under the toolbar, as last laid out.
    body_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
    // Downloads and the dialogs the page asks for.
    downloads: Vec<monocode_cef::Download>,
    downloads_open: bool,
    downloads_anchor: AnchorSlot,
    /// The first one shows; the rest wait their turn.
    prompts: VecDeque<PagePrompt>,
    /// The shown prompt's fields: user name and password, or a prompt's text.
    prompt_fields: Vec<Entity<Input>>,
    prompt_focus: FocusHandle,
    /// The shown prompt takes the keyboard on the next frame.
    focus_prompt: bool,
    _prompt_subscriptions: Vec<Subscription>,
    /// Repaints the agent's badge and label when they change on their own
    /// (K47): the next expiry or countdown step.
    presence_timer: Option<gpui::Task<()>>,
    /// An agent waits for the page's next download (K50).
    download_wait: Option<download_into::DownloadWait>,
    /// The lease of an agent keeping the page visible out of sight
    /// ([`Self::keep_visible`]), and the timer that ends it when unused.
    kept_visible: Option<Box<dyn Any>>,
    kept_visible_watch: Option<gpui::Task<()>>,
    /// The screen an agent gave the page (`browser_resize`), as its pane's
    /// page id and "390×844 at 3×, mobile, touch"; the toolbar shows it.
    agent_viewport: Option<(i64, String)>,
    grab: grab::GrabMode,
    /// Site permissions and certificate errors (K62, K63).
    sites: sites::PageSites,
    /// Memory Saver and Battery Saver's bookkeeping (K64, K52).
    life: lifecycle::Life,
    /// Discarded to save memory: it loads again when shown or used.
    discarded: Option<discard::Discarded>,
    /// Where the page's visits go (K55).
    history: history::Recorder,
    /// Saving and filling the site's passwords (K56, K57).
    passwords: page_passwords::PagePasswords,
    /// The shell's other tabs and the project's processes; the shell sets it.
    pub(crate) links: Option<new_tab::ShellLinks>,
    /// A blank tab's page (K66).
    new_tab: new_tab::NewTab,
    suggest: suggest::Suggestions,
    /// Back, forward and reload live in Browser mode's sidebar while the
    /// page shows there: the toolbar leaves them out. The shell sets it.
    pub(crate) nav_in_sidebar: bool,
    /// The shell draws the page's popovers (Browser mode's child window):
    /// the page leaves them out. The shell sets it.
    pub(crate) popovers_elsewhere: bool,
    /// Browser mode's Site Control Center.
    site_controls: site_controls::SiteControls,
    /// A capture under way.
    capture: Option<capture::Capture>,
    /// The site a Browser mode pinned tab keeps to: clicks elsewhere open
    /// in Peek ([`Self::set_peek_host`]).
    peek_host: Option<String>,
    /// The page shows in WebKit instead of Chromium (`browser/webkit.rs`);
    /// [`Self::host`] then has no view.
    webkit: Option<Rc<Host<webkit::WebKitView>>>,
    /// Reads the WebKit page's state while it lives.
    webkit_watch: Option<gpui::Task<()>>,
    /// The protected media site the page offers to open in WebKit.
    webkit_offer: Option<&'static str>,
}

impl EventEmitter<PageChanged> for BrowserPage {}
impl EventEmitter<PageRequest> for BrowserPage {}

impl Focusable for BrowserPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl BrowserPage {
    pub(crate) fn new(
        url: String,
        title: String,
        zoom: u16,
        profiles: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        let engine = Engine::global(cx);
        let field = cx.new(|cx| {
            let mut field =
                Input::field("Address", "Search or enter an address", content(0.35), cx);
            field.set_text(url.clone(), cx);
            field
        });
        let subscriptions = vec![
            cx.observe(&engine, |_, _, cx| cx.notify()),
            cx.subscribe(&field, |this, field, _: &input::Submitted, cx| {
                let typed = field.read(cx).content.to_string();
                if let Some(url) = address(&typed) {
                    this.load(url, cx);
                }
            }),
            cx.subscribe(&field, |this, _, _: &input::Changed, cx| {
                this.address_changed(cx)
            }),
            // Snapshots sit in GPU atlases until given back.
            cx.on_release(|page, cx| {
                page.sites_released();
                page.passwords_released();
                page.host.release(cx);
                if let Some(webkit) = &page.webkit {
                    webkit.release(cx);
                }
                if let Some(docked) = &page.devtools {
                    docked.host.release(cx);
                }
                monocode_cef::forget_profile(&page.host.options.borrow().profile);
            }),
        ];
        Self {
            url,
            url_from_app: false,
            title,
            favicon: None,
            loading: false,
            can_go_back: false,
            can_go_forward: false,
            progress: 0.,
            failure: None,
            address: field,
            zoom,
            zoom_pending: zoom != 100,
            find: None,
            address_keyboard: None,
            keyboard_out: None,
            window: None,
            engine,
            profiles,
            host: Host::with_shared(Rc::default()),
            devtools_scope: None,
            devtools: None,
            devtools_height: 0,
            devtools_wanted: false,
            devtools_restore: false,
            devtools_focus: cx.focus_handle(),
            devtools_drag: None,
            body_bounds: Rc::default(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
            downloads: Vec::new(),
            downloads_open: false,
            downloads_anchor: AnchorSlot::default(),
            prompts: VecDeque::new(),
            prompt_fields: Vec::new(),
            prompt_focus: cx.focus_handle(),
            focus_prompt: false,
            _prompt_subscriptions: Vec::new(),
            presence_timer: None,
            download_wait: None,
            kept_visible: None,
            kept_visible_watch: None,
            agent_viewport: None,
            grab: Default::default(),
            sites: Default::default(),
            life: Default::default(),
            discarded: None,
            history: Default::default(),
            passwords: Default::default(),
            links: None,
            new_tab: Default::default(),
            suggest: Default::default(),
            nav_in_sidebar: false,
            popovers_elsewhere: false,
            site_controls: Default::default(),
            capture: None,
            peek_host: None,
            webkit: None,
            webkit_watch: None,
            webkit_offer: None,
        }
        .watch_presence(cx)
        .listen_passwords(cx)
        .watch_media_asks(cx)
        .listen_playback(cx)
    }

    pub(crate) fn display_title(&self) -> String {
        page_title(&self.url, &self.title)
    }

    /// Page history, as the toolbar's Back and Forward buttons.
    pub(crate) fn go_back(&mut self) {
        if self.can_go_back {
            self.next_transition(history::Transition::BackForward);
            self.host.with_view(|view| view.go_back());
            self.with_webkit(|view| view.go_back());
        }
    }

    pub(crate) fn go_forward(&mut self) {
        if self.can_go_forward {
            self.next_transition(history::Transition::BackForward);
            self.host.with_view(|view| view.go_forward());
            self.with_webkit(|view| view.go_forward());
        }
    }

    /// Clicks to sites other than `host` open in Peek; `None`: they load.
    pub(crate) fn set_peek_host(&mut self, host: Option<String>) {
        if self.peek_host != host {
            self.peek_host = host.clone();
            self.host.with_view(|view| view.set_peek_host(host));
        }
    }

    pub(crate) fn can_go_back(&self) -> bool {
        self.can_go_back
    }

    pub(crate) fn can_go_forward(&self) -> bool {
        self.can_go_forward
    }

    /// Reload, or Stop while the page loads, as the toolbar's button.
    pub(crate) fn reload_or_stop(&mut self) {
        if self.loading {
            self.host.with_view(|view| view.stop());
            self.with_webkit(|view| view.stop());
        } else {
            self.reload(false);
        }
    }

    /// The address field takes the keyboard while there is nothing to show;
    /// otherwise the page does, or the dialog it waits on. A field of the
    /// page that has it (the address, find, a prompt) keeps it.
    pub(crate) fn focus(&self, window: &mut Window, cx: &mut App) {
        if self.focus.contains_focused(window, cx) && !self.focus.is_focused(window) {
            return;
        }
        if !self.prompts.is_empty() {
            self.take_keyboard(window);
            match self.prompt_fields.first() {
                Some(field) => window.focus(&field.focus_handle(cx), cx),
                None => window.focus(&self.prompt_focus, cx),
            }
        } else if self.url.is_empty() {
            window.focus(&self.address.focus_handle(cx), cx);
        } else {
            window.focus(&self.focus, cx);
            self.host.with_view(|view| view.set_focus(true));
            self.with_webkit(|view| view.focus());
        }
    }

    /// The page's tab id for extensions (K69).
    pub(crate) fn extension_tab_id(&self) -> i64 {
        self.host.shared.tab_id.0
    }

    /// The profile the page browses with.
    pub(crate) fn profile(&self) -> monocode_cef::Profile {
        self.host.options.borrow().profile.clone()
    }

    /// The user's last mouse or key input in the page.
    pub(crate) fn last_input(&self) -> Option<Instant> {
        self.host.shared.last_input.get()
    }

    /// The page's browser id while it has a view.
    pub(crate) fn browser_id(&self) -> Option<i32> {
        #[cfg(target_os = "macos")]
        return (self.host.view.borrow().as_ref()).map(|hosted| hosted.view.browser_id());
        #[cfg(not(target_os = "macos"))]
        None
    }

    /// `chrome.tabs.update({url})`: loads `url`, like a link.
    pub(crate) fn navigate_for_extension(&mut self, url: String, cx: &mut Context<Self>) {
        self.next_transition(history::Transition::Link);
        self.url = url.clone();
        self.url_from_app = false;
        self.failure = None;
        if !self.host.with_view(|view| view.load_url(&url)) {
            cx.notify();
        }
        cx.emit(PageChanged);
    }

    /// Opens what the user typed or picked (the address bar, its
    /// suggestions, the new tab page).
    fn load(&mut self, url: String, cx: &mut Context<Self>) {
        self.next_transition(history::Transition::Typed);
        self.close_suggestions(cx);
        self.url = url.clone();
        self.url_from_app = true;
        self.failure = None;
        if self.route_load(&url, cx) {
            cx.emit(PageChanged);
            return;
        }
        extensions::app_loads(&url);
        if !self.host.with_view(|view| view.load_url(&url)) {
            cx.notify();
        }
        cx.emit(PageChanged);
    }

    fn on_event(&mut self, event: monocode_cef::BrowserEvent, cx: &mut Context<Self>) {
        use monocode_cef::BrowserEvent;
        if let BrowserEvent::Address(url) = &event
            && self.follow_webkit_sites(url, cx)
        {
            return;
        }
        match event {
            BrowserEvent::Address(url) => {
                // A page made again (after a discard) learns its Peek site.
                let peek = self.peek_host.clone();
                self.host.with_view(|view| view.set_peek_host(peek));
                self.sync_zoom(cx);
                self.sites_follow_address(&url);
                self.passwords_follow_address(&url);
                self.record_visit(&url, cx);
                // Chromium committed it: it was allowed to load.
                self.url_from_app = true;
                if url != self.url {
                    self.url = url.clone();
                    self.address.update(cx, |field, cx| field.set_text(url, cx));
                    cx.emit(PageChanged);
                }
            }
            BrowserEvent::Title(title) => {
                if title != self.title {
                    self.title = title;
                    self.record_title(cx);
                    cx.emit(PageChanged);
                }
            }
            BrowserEvent::Favicon(favicon) => {
                self.record_favicon(&favicon, cx);
                if self.favicon.as_deref() != Some(favicon.as_str()) {
                    self.favicon = Some(favicon);
                    cx.emit(PageChanged);
                }
            }
            BrowserEvent::Loading {
                loading,
                can_go_back,
                can_go_forward,
            } => {
                // Browser mode's sidebar draws the history buttons and the
                // loading state.
                let changed = (self.loading, self.can_go_back, self.can_go_forward)
                    != (loading, can_go_back, can_go_forward);
                self.loading = loading;
                self.can_go_back = can_go_back;
                self.can_go_forward = can_go_forward;
                if changed {
                    cx.emit(PageChanged);
                }
                if loading {
                    self.failure = None;
                    // A page that loads again after its renderer went has
                    // a DevTools agent again.
                    self.host.attach_agent();
                } else {
                    self.sync_zoom(cx);
                    self.snapshot_when_settled(cx);
                    self.restore_scroll();
                    self.load_ended(cx);
                }
            }
            BrowserEvent::Progress(progress) => self.progress = progress,
            BrowserEvent::LoadFailed { url, text, code } => {
                // The certificate warning says it instead.
                if !self.failure_is_cert(code) {
                    self.failure = Some(format!("{url} could not be loaded: {text}"));
                }
            }
            BrowserEvent::Closed => self.host.end_agent(),
            BrowserEvent::RenderProcessGone => {
                // Waiting CDP calls learn it now (K35).
                self.host.end_agent();
                self.loading = false;
                self.failure =
                    Some("The page stopped unexpectedly. Reload it to try again.".into());
            }
            BrowserEvent::FindResult {
                count,
                active_ordinal,
                final_update,
            } => {
                if let Some(find) = &mut self.find
                    && (final_update || count > 0)
                {
                    find.result = Some((count, active_ordinal));
                }
            }
            BrowserEvent::GrabAt { x, y } => self.grab_at(x, y, cx),
            BrowserEvent::Focused if self.out_of_sight() => self.decline_focus(),
            BrowserEvent::Focused => self.follow_page_focus(cx),
            other => self.on_page_event(other, cx),
        }
        cx.notify();
    }

    /// Whether the find bar is open, and whether the address field or the
    /// find field has GPUI focus.
    #[cfg(test)]
    pub(crate) fn keyboard_state(&self, window: &Window, cx: &App) -> (bool, bool, bool) {
        let find = self.find.as_ref();
        (
            find.is_some(),
            self.address.focus_handle(cx).is_focused(window),
            find.is_some_and(|f| f.field.focus_handle(cx).is_focused(window)),
        )
    }

    /// No tab shows the page: an agent's background tab, or one parked
    /// before its tab was ever selected.
    fn out_of_sight(&self) -> bool {
        matches!(self.host.shown.get(), Placement::Hidden | Placement::Away)
    }

    /// Chromium focuses a page it loads, shown or not. A page out of sight
    /// (an agent's new tab) gives the keyboard straight back, and GPUI focus
    /// stays where the user is typing (a chat's input in another session).
    fn decline_focus(&self) {
        self.host.release_keyboard();
        self.host.with_view(|view| view.set_focus(false));
    }

    /// A click in the page gives Chromium the keyboard without GPUI seeing
    /// it; GPUI focus follows, so the page's shortcuts apply.
    fn follow_page_focus(&self, cx: &mut Context<Self>) {
        let Some(handle) = self.window else { return };
        let focus = self.focus.clone();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                if !focus.is_focused(window) {
                    window.focus(&focus, cx);
                }
            });
        });
    }

    /// Keeps [`Self::zoom`] in step with Chromium, which keeps one level per
    /// host: shared by the pages of a profile on that host and kept across
    /// navigations within it. Following it, rather than forcing a level per
    /// page, avoids rewriting the host's level under every other page on it.
    /// The saved zoom applies once, to the first host the page commits.
    fn sync_zoom(&mut self, cx: &mut Context<Self>) {
        let pending = std::mem::take(&mut self.zoom_pending);
        let wanted = self.zoom;
        let level = self.host.view.borrow().as_ref().map(|hosted| {
            if pending {
                hosted.view.set_zoom_level(zoom_level(wanted));
            }
            hosted.view.zoom_level()
        });
        let Some(level) = level else {
            self.zoom_pending = pending;
            return;
        };
        let percent = zoom_percent(level);
        if !pending && percent != self.zoom {
            self.zoom = percent;
            cx.emit(PageChanged);
            cx.notify();
        }
    }

    pub(crate) fn set_zoom(&mut self, percent: u16, cx: &mut Context<Self>) {
        if percent == self.zoom {
            return;
        }
        self.zoom = percent;
        // Before the page exists, its first address takes it.
        let applied = self.with_webkit(|view| view.set_zoom(percent))
            || (self.host).with_view(|view| view.set_zoom_level(zoom_level(percent)));
        if !applied {
            self.zoom_pending = true;
        }
        cx.emit(PageChanged);
        cx.notify();
    }

    /// The Edit menu's Undo … Select All, for the page (or its docked
    /// DevTools): Chromium hands the keys it leaves alone to the menu.
    fn edit_actions(d: gpui::Div, devtools: bool, cx: &mut Context<Self>) -> gpui::Div {
        use monocode_cef::EditCommand as E;
        d.on_action(cx.listener(move |this, _: &input::Undo, _, _| this.edit(E::Undo, devtools)))
            .on_action(cx.listener(move |this, _: &input::Redo, _, _| this.edit(E::Redo, devtools)))
            .on_action(cx.listener(move |this, _: &input::Cut, _, _| this.edit(E::Cut, devtools)))
            .on_action(cx.listener(move |this, _: &input::Copy, _, _| this.edit(E::Copy, devtools)))
            .on_action(
                cx.listener(move |this, _: &input::Paste, _, _| this.edit(E::Paste, devtools)),
            )
            .on_action(cx.listener(move |this, _: &input::SelectAll, _, _| {
                this.edit(E::SelectAll, devtools)
            }))
    }

    /// An Edit menu command (⌘C/V/X/A/Z, ⇧⌘Z, K17) for the page, or for its
    /// docked DevTools when `devtools`.
    fn edit(&self, command: monocode_cef::EditCommand, devtools: bool) {
        match (devtools, &self.devtools) {
            (true, Some(docked)) => docked.host.with_view(|view| view.edit(command)),
            _ if self.webkit.is_some() => self.with_webkit(|view| view.edit(command)),
            _ => self.host.with_view(|view| view.edit(command)),
        };
    }

    /// ⌘P: Chromium prints the page, with the system's print panel.
    pub(crate) fn print(&self) {
        self.host.with_view(|view| view.print());
    }

    /// Loads the page again, as its reload button does.
    pub(crate) fn reload_page(&mut self) {
        self.reload(false);
    }

    fn reload(&mut self, ignore_cache: bool) {
        self.next_transition(history::Transition::Reload);
        if self.url_from_app {
            extensions::app_loads(&self.url);
        }
        self.with_webkit(|view| view.reload(ignore_cache));
        self.host.with_view(|view| {
            if ignore_cache {
                view.reload_ignore_cache();
            } else {
                view.reload();
            }
        });
    }

    /// ⌘L: the address field, all of it selected.
    fn focus_address(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.take_keyboard(window);
        window.focus(&self.address.focus_handle(cx), cx);
        self.address.update(cx, |field, cx| {
            let len = field.content.len();
            field.select_range(0..len, cx);
        });
    }

    /// GPUI focus left the page: the page, or its docked DevTools, gives
    /// the keyboard back if it has it.
    fn release_keyboard(&self) {
        let hosts = std::iter::once(&self.host).chain(self.devtools.as_ref().map(|d| &d.host));
        for host in hosts {
            if host.release_keyboard() {
                host.with_view(|view| view.set_focus(false));
            }
        }
        if let Some(webkit) = &self.webkit {
            webkit.release_keyboard();
        }
    }

    /// Takes the keyboard back from Chromium for a GPUI field.
    fn take_keyboard(&self, window: &mut Window) {
        self.host.with_view(|view| view.set_focus(false));
        #[cfg(target_os = "macos")]
        mac::make_gpui_first_responder(window);
        #[cfg(not(target_os = "macos"))]
        let _ = window;
    }

    /// ⌘F: opens the find bar, or selects its text when it is open.
    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.is_none() {
            let field = cx.new(|cx| Input::field("Find in page", "Find", content(0.35), cx));
            let subscriptions = vec![
                // A click into the field after the page had the keyboard.
                cx.on_focus_in(&field.focus_handle(cx), window, |this, window, _| {
                    this.take_keyboard(window)
                }),
                cx.subscribe(&field, |this, _, _: &input::Changed, cx| {
                    this.search(true, false, cx)
                }),
                cx.subscribe(&field, |this, _, _: &input::Submitted, cx| {
                    this.search(true, true, cx)
                }),
            ];
            self.find = Some(FindBar {
                field,
                result: None,
                _subscriptions: subscriptions,
            });
        }
        let Some(field) = self.find.as_ref().map(|find| find.field.clone()) else {
            return;
        };
        self.take_keyboard(window);
        window.focus(&field.focus_handle(cx), cx);
        field.update(cx, |field, cx| {
            let len = field.content.len();
            field.select_range(0..len, cx);
        });
        self.search(true, false, cx);
    }

    /// Searches the page for the find field's text: a new search while it
    /// is typed, else the next or previous match.
    fn search(&mut self, forward: bool, next: bool, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let text = find.field.read(cx).content.to_string();
        if text.is_empty() {
            find.result = None;
            self.host.with_view(|view| view.stop_finding(true));
        } else {
            if !next {
                find.result = None;
            }
            self.host
                .with_view(|view| view.find(&text, forward, false, next));
        }
        cx.notify();
    }

    /// Esc: closes the find bar, clears its highlights and gives the page
    /// the keyboard back.
    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_none() {
            return;
        }
        self.host.with_view(|view| view.stop_finding(true));
        self.focus(window, cx);
        cx.notify();
    }

    fn find_bar(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let find = self.find.as_ref()?;
        let text = find.field.read(cx).content.to_string();
        let status = find_status(&text, find.result);
        let can_step = find.result.is_some_and(|(count, _)| count > 0);
        Some(
            div()
                .key_context(FIND_CONTEXT)
                .flex()
                .items_center()
                .gap_1()
                .px_2()
                .h(px(30.))
                .flex_shrink_0()
                .border_b_1()
                .border_color(content(0.08))
                .child(
                    div()
                        .w(px(260.))
                        .min_w_0()
                        .h(px(22.))
                        .px_2()
                        .flex()
                        .items_center()
                        .rounded_md()
                        .bg(content(0.05))
                        .child(find.field.clone()),
                )
                .child(
                    div()
                        .min_w(px(64.))
                        .px_1()
                        .text_size(px(11.))
                        .text_color(content(0.5))
                        .children(status),
                )
                .child(
                    icon_button_enabled(
                        "browser-find-previous",
                        "Previous Match",
                        "chevron-up",
                        can_step,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.search(false, true, cx))),
                )
                .child(
                    icon_button_enabled(
                        "browser-find-next",
                        "Next Match",
                        "chevron-down",
                        can_step,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.search(true, true, cx))),
                )
                .child(div().flex_1())
                .child(
                    icon_button_enabled("browser-find-close", "Close", "x", true)
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                ),
        )
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ready = self.host.view.borrow().is_some();
        let nav = !self.nav_in_sidebar;
        div()
            .flex()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(34.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(content(0.08))
            .when(nav, |d| {
                d.child(
                    icon_button_enabled("browser-back", "Back", "arrow-left-2", self.can_go_back)
                        .on_click(cx.listener(|this, _, _, _| {
                            this.next_transition(history::Transition::BackForward);
                            this.host.with_view(|view| view.go_back());
                        })),
                )
                .child(
                    icon_button_enabled(
                        "browser-forward",
                        "Forward",
                        "arrow-right-2",
                        self.can_go_forward,
                    )
                    .on_click(cx.listener(|this, _, _, _| {
                        this.next_transition(history::Transition::BackForward);
                        this.host.with_view(|view| view.go_forward());
                    })),
                )
                .child(
                    icon_button_enabled(
                        "browser-reload",
                        if self.loading { "Stop" } else { "Reload" },
                        if self.loading { "x" } else { "refresh-cw" },
                        ready,
                    )
                    .on_click(cx.listener(|this, _, _, _| {
                        if this.loading {
                            this.host.with_view(|view| view.stop());
                        } else {
                            this.reload(false);
                        }
                    })),
                )
            })
            .when(nav, |d| {
                d.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h(px(24.))
                        .px_2()
                        .flex()
                        .items_center()
                        .gap_1()
                        .rounded_md()
                        .bg(content(0.05))
                        .children(self.site_button(cx))
                        .child(self.suggest.anchor.probe())
                        .capture_action(cx.listener(|this, _: &input::Up, _, cx| {
                            if this.step_address(-1, cx) {
                                cx.stop_propagation();
                            }
                        }))
                        .capture_action(cx.listener(|this, _: &input::Down, _, cx| {
                            if this.step_address(1, cx) {
                                cx.stop_propagation();
                            }
                        }))
                        .capture_action(cx.listener(|this, _: &input::Submit, _, cx| {
                            if this.submit_address(cx) {
                                cx.stop_propagation();
                            }
                        }))
                        .capture_action(cx.listener(
                            |this, _: &crate::shell::DismissMenu, _, cx| {
                                if this.close_suggestions(cx) {
                                    cx.stop_propagation();
                                }
                            },
                        ))
                        .child(self.address.clone())
                        .children(self.password_key_button(cx)),
                )
            })
            .children(self.tools(ready, true, cx))
    }

    /// The toolbar's buttons after the address: saved passwords, history,
    /// the agent's presence, zoom, extensions, Grab, DevTools, downloads.
    fn tools(&self, ready: bool, presence: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        vec![
            div()
                .flex()
                .items_center()
                .gap_1()
                .children(self.password_fill_button(cx))
                .child(
                    icon_button("browser-history", "History", "clock").on_click(cx.listener(
                        |_, _, window, cx| {
                            window.dispatch_action(Box::new(history_view::ShowBrowserHistory), cx)
                        },
                    )),
                )
                .when(presence, |d| d.children(self.presence_bar(cx)))
                .when_some(self.agent_viewport.clone(), |d, (_, viewport)| {
                    d.child(
                        div()
                            .id("browser-agent-viewport")
                            .debug_selector(|| "browser-agent-viewport".into())
                            .role(gpui::Role::Button)
                            .aria_label("Reset Screen Size")
                            .aria_description(format!(
                                "An agent shows this page as a {viewport} screen. Click to give it the tab's own size."
                            ))
                            .flex_shrink_0()
                            .px_2()
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .gap_1()
                            .rounded_md()
                            .cursor_pointer()
                            .text_size(px(11.))
                            .text_color(content(0.6))
                            .hover(|s| s.bg(content(0.1)).text_color(content(1.)))
                            .child(icon("smart-phone", 12.))
                            .child(viewport.split(',').next().unwrap_or_default().to_owned())
                            .child(icon("x", 10.))
                            .on_click(cx.listener(|this, _, _, cx| this.reset_agent_viewport(cx))),
                    )
                })
                .when(self.zoom != 100, |d| {
                    d.child(
                        div()
                            .id("browser-zoom")
                            .role(gpui::Role::Button)
                            .aria_label("Reset Zoom")
                            .flex_shrink_0()
                            .px_2()
                            .h(px(24.))
                            .flex()
                            .items_center()
                            .rounded_md()
                            .cursor_pointer()
                            .text_size(px(11.))
                            .text_color(content(0.6))
                            .hover(|s| s.bg(content(0.1)).text_color(content(1.)))
                            .child(format!("{}%", self.zoom))
                            .on_click(cx.listener(|this, _, _, cx| this.set_zoom(100, cx))),
                    )
                })
                .children(extensions::toolbar::buttons(
                    &self.host.options.borrow().profile,
                    self.host.shared.tab_id.0,
                ))
                .child(self.grab_button(ready, cx))
                .child(
                    icon_button_enabled("browser-devtools", "DevTools", "code", ready)
                        .when(self.devtools.is_some(), |b| b.bg(content(0.1)))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_dev_tools(cx))),
                )
                .children(self.downloads_button(cx))
                .into_any_element(),
        ]
    }

    /// Browser mode draws no toolbar: under the pointer the sidebar's
    /// address field shows Copy URL (the shell's) and the Site Controls
    /// button, as SOCode's; the toolbar's other buttons are in the Site
    /// Control Center (`browser/site_controls.rs`).
    pub(crate) fn address_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(self.site_controls_button(cx))
            .into_any_element()
    }

    /// What the sidebar's address field always shows: the agent using the
    /// page (context.md K47), "Not secure" (K62), "Fill as …" while a
    /// sign-in field has the focus (K56), the picker while it is up, and
    /// the downloads while one is coming.
    pub(crate) fn address_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let presence = self.presence_bar(cx);
        let unsafe_ = matches!(
            self.site_security(),
            Some(sites::SiteSecurity::NotSecure | sites::SiteSecurity::Untrusted)
        )
        .then(|| self.site_button(cx))
        .flatten();
        let fill = self.password_fill_button(cx);
        let ready = self.host.view.borrow().is_some();
        let grab = self
            .picking()
            .then(|| self.grab_button(ready, cx).into_any_element());
        let downloads = (self.downloads_shown_in_field())
            .then(|| self.downloads_button(cx))
            .flatten();
        if presence.is_none()
            && unsafe_.is_none()
            && fill.is_none()
            && grab.is_none()
            && downloads.is_none()
        {
            return None;
        }
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(2.))
                .children(unsafe_)
                .children(fill)
                .children(grab)
                .children(downloads)
                .children(presence)
                .into_any_element(),
        )
    }

    /// ⌥⌘U: the page's source in a new tab beside it, which takes the
    /// screen; the page stays. Web, file and data pages only.
    pub(crate) fn view_source(&mut self, cx: &mut Context<Self>) {
        if let Some(url) = devtools::view_source_url(&self.url) {
            cx.emit(PageRequest::Open {
                url,
                foreground: true,
                popup: None,
            });
        }
    }

    /// ⌥⌘I: the page's DevTools open on Elements, or close.
    pub(crate) fn toggle_dev_tools(&mut self, cx: &mut Context<Self>) {
        self.run_dev_tools(DevToolsCommand::Toggle, cx);
    }

    /// Runs a DevTools command as SOCode's (devtools.rs): Developer Tools
    /// toggle, Inspect Elements opens on Elements picking an element,
    /// JavaScript Console and Network Inspector open on their panel or
    /// close when it shows. They open where the last were put
    /// ([`devtools::last_side`]); where they cannot dock, in a window of
    /// their own.
    pub(crate) fn run_dev_tools(&mut self, command: DevToolsCommand, cx: &mut Context<Self>) {
        let detached = self
            .host
            .view
            .borrow()
            .as_ref()
            .map(|h| h.view.has_dev_tools());
        // No page yet (or any more): only docked DevTools can be told.
        if detached.is_none() && self.devtools.is_none() {
            return;
        }
        let detached = detached == Some(true);
        self.devtools_restore = false;
        if detached {
            // Chromium's window: closed by the toggle, else to the front.
            match command {
                DevToolsCommand::Toggle => {
                    self.host.with_view(|view| view.close_dev_tools());
                }
                _ => self.open_detached_dev_tools(),
            }
        } else if self.devtools.is_some() {
            match devtools::on_open(command) {
                None => self.close_dev_tools_for_user(cx),
                Some((panel, inspect, closes)) => {
                    self.show_dev_tools_panel(panel, inspect, closes, cx)
                }
            }
        } else if devtools::last_side() == DockSide::Undocked {
            self.open_detached_dev_tools();
        } else if let Operation::Open(panel, inspect) = devtools::operation(command, false, None) {
            self.open_docked_dev_tools(true, panel, inspect, true, cx);
            self.set_devtools_wanted(self.devtools.is_some(), cx);
        }
        cx.notify();
    }

    /// Moves the page's DevTools to `side` (the Command Bar's Dock DevTools
    /// commands), where the next DevTools open too, opening them when
    /// closed. A side across from the last starts at its default size.
    pub(crate) fn dock_dev_tools(&mut self, side: DockSide, cx: &mut Context<Self>) {
        let detached = (self.host.view.borrow().as_ref()).map(|h| h.view.has_dev_tools());
        if detached.is_none() && self.devtools.is_none() {
            return;
        }
        let detached = detached == Some(true);
        let was = (self.devtools.as_ref()).map_or(devtools::last_side(), |d| d.side);
        devtools::set_last_side(side);
        self.devtools_restore = false;
        if side == DockSide::Undocked {
            if self.devtools.is_some() {
                self.close_dev_tools_for_user(cx);
            }
            self.open_detached_dev_tools();
            cx.notify();
            return;
        }
        if detached {
            self.host.with_view(|view| view.close_dev_tools());
        }
        if was.beside() != side.beside() && self.devtools_height != 0 {
            self.devtools_height = 0;
            cx.emit(PageChanged);
        }
        match &mut self.devtools {
            Some(docked) => docked.side = side,
            None => {
                self.open_docked_dev_tools(true, Panel::Elements, false, true, cx);
                self.set_devtools_wanted(self.devtools.is_some(), cx);
            }
        }
        cx.notify();
    }

    /// Where the page's DevTools are: docked, in Chromium's window, or
    /// closed (`None`).
    #[cfg(test)]
    pub(crate) fn dev_tools_side(&self) -> Option<DockSide> {
        if let Some(docked) = &self.devtools {
            return Some(docked.side);
        }
        let detached = (self.host.view.borrow().as_ref()).is_some_and(|h| h.view.has_dev_tools());
        detached.then_some(DockSide::Undocked)
    }

    /// The docked DevTools show `panel` (and pick an element when
    /// `inspect`), or close when `closes` and it shows already. Their
    /// frontend answers which it shows.
    fn show_dev_tools_panel(
        &mut self,
        panel: Panel,
        inspect: bool,
        closes: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(docked) = &self.devtools else {
            return;
        };
        let Some(channel) = &docked.channel else {
            // Still loading: it opens at its panel; picking waits for it.
            if let Some(docked) = &mut self.devtools {
                docked.inspect |= inspect;
                docked.focus = true;
            }
            return;
        };
        let script = devtools::command_script(panel, inspect, closes);
        let mut answer = None;
        docked.host.with_view(|view| {
            answer = Some(channel.evaluate(&script, |message| view.devtools_send(message)));
        });
        let Some(answer) = answer else {
            return;
        };
        let opened = Rc::downgrade(&docked.host);
        cx.spawn(async move |this, cx| {
            let answer = Answer::parse(answer.recv().await.ok().flatten().as_deref());
            let _ = this.update(cx, |page, cx| {
                let current = (page.devtools.as_ref())
                    .is_some_and(|d| std::ptr::eq(opened.as_ptr(), Rc::as_ptr(&d.host)));
                if !current {
                    return;
                }
                match answer {
                    Answer::Close => page.close_dev_tools_for_user(cx),
                    Answer::Shown | Answer::Unready => page.focus_dev_tools(cx),
                }
            });
        })
        .detach();
    }

    /// The user closes the docked DevTools: closed for the pane too, and
    /// the page takes the keyboard back when they had it.
    fn close_dev_tools_for_user(&mut self, cx: &mut Context<Self>) {
        let had_keyboard = self.devtools_focus.clone();
        self.close_docked_dev_tools(cx);
        self.set_devtools_wanted(false, cx);
        let Some(handle) = self.window else { return };
        let page = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                if had_keyboard.is_focused(window) {
                    let _ = page.update(cx, |page, cx| page.focus(window, cx));
                }
            });
        });
    }

    /// The docked DevTools take the keyboard, Chromium's and GPUI's.
    fn focus_dev_tools(&self, cx: &mut Context<Self>) {
        let Some(docked) = &self.devtools else {
            return;
        };
        self.host.with_view(|view| view.set_focus(false));
        docked.host.with_view(|view| view.set_focus(true));
        self.follow_dev_tools_focus(cx);
    }

    /// The docked frontend loaded: its channel attaches, and what waited
    /// for it runs (picking an element, the keyboard).
    fn dev_tools_loaded(&mut self, cx: &mut Context<Self>) {
        let Some(docked) = &mut self.devtools else {
            return;
        };
        if docked.channel.is_none() {
            let mut channel = None;
            docked.host.with_view(|view| {
                channel = FrontendChannel::attach(|sink| view.devtools_attach(sink));
            });
            docked.channel = channel;
        }
        let (inspect, focus) = (docked.inspect, docked.focus);
        docked.inspect = false;
        docked.focus = false;
        if inspect {
            self.show_dev_tools_panel(Panel::Elements, true, false, cx);
        } else if focus {
            self.focus_dev_tools(cx);
        }
    }

    fn set_devtools_wanted(&mut self, wanted: bool, cx: &mut Context<Self>) {
        if self.devtools_wanted != wanted {
            self.devtools_wanted = wanted;
            cx.emit(PageChanged);
        }
    }

    /// Whether the docked DevTools are open by the user's choice (or wait to
    /// open again), and their size (0: the default), as the pane saves
    /// them.
    pub(crate) fn dev_tools_saved(&self) -> (bool, u32) {
        (
            self.devtools_wanted || self.devtools_restore,
            self.devtools_height,
        )
    }

    /// The saved docked DevTools: their size now, and, when `open`, they
    /// open once the page shows and can be inspected.
    pub(crate) fn restore_dev_tools(&mut self, open: bool, height: u32) {
        self.devtools_height = height;
        self.devtools_restore = open && self.devtools.is_none();
    }

    /// Opens the saved DevTools once the page has its DevTools agent.
    fn restore_dev_tools_now(&mut self, cx: &mut Context<Self>) {
        if !self.devtools_restore || self.cdp().is_none() || self.devtools_scope.is_none() {
            return;
        }
        self.devtools_restore = false;
        if self.devtools.is_none() {
            // Where they cannot dock, they stay closed: no window of their
            // own opens unasked. They do not take the keyboard.
            self.open_docked_dev_tools(false, Panel::Elements, false, false, cx);
            self.devtools_wanted = self.devtools.is_some();
        }
    }

    /// DevTools in a window of their own (CEF's, Chrome style): undocked,
    /// or when they cannot dock.
    fn open_detached_dev_tools(&self) {
        self.host.with_view(|view| view.show_dev_tools());
    }

    /// Docks the DevTools frontend beside the page, on `panel`, at the last
    /// side (right unless moved; a window of their own counts as right
    /// here). Its address needs the page's target id, which Chromium tells.
    /// Where they cannot dock, they open in a window of their own when
    /// `detached`. Once loaded they pick an element when `inspect`, and
    /// take the keyboard when `focus`.
    fn open_docked_dev_tools(
        &mut self,
        detached: bool,
        panel: Panel,
        inspect: bool,
        focus: bool,
        cx: &mut Context<Self>,
    ) {
        let base = (self.devtools_scope.as_ref())
            .ok_or_else(|| "the page has no project".to_owned())
            .and_then(monocode_core::browser::proxy::devtools_base);
        let (base, cdp) = match (base, self.cdp()) {
            (Ok(base), Some(cdp)) => (base, cdp),
            (base, _) => {
                log::debug!("browser: DevTools cannot dock: {:?}", base.err());
                if detached {
                    self.open_detached_dev_tools();
                }
                return;
            }
        };
        let host = Host::with_shared(Rc::default());
        let opened = Rc::downgrade(&host);
        let side = match devtools::last_side() {
            DockSide::Undocked => DockSide::Right,
            side => side,
        };
        self.devtools = Some(DockedDevTools {
            host,
            url: None,
            side,
            channel: None,
            inspect,
            focus,
        });
        let info = cdp.call("Target.getTargetInfo", serde_json::json!({}), None);
        cx.spawn(async move |this, cx| {
            let target = info
                .await
                .ok()
                .and_then(|info| info["targetInfo"]["targetId"].as_str().map(str::to_owned));
            let _ = this.update(cx, |page, cx| {
                let Some(docked) = page
                    .devtools
                    .as_mut()
                    .filter(|d| std::ptr::eq(opened.as_ptr(), Rc::as_ptr(&d.host)))
                else {
                    return;
                };
                match target {
                    Some(target) => docked.url = Some(devtools_frontend_url(&base, &target, panel)),
                    None => {
                        page.close_docked_dev_tools(cx);
                        page.set_devtools_wanted(false, cx);
                        if detached {
                            page.open_detached_dev_tools();
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn close_docked_dev_tools(&mut self, cx: &mut Context<Self>) {
        self.devtools_drag = None;
        if let Some(docked) = self.devtools.take() {
            docked.host.release(cx);
            docked.host.close();
        }
        // Their dialogs go with them.
        let shown = matches!(self.prompts.front(), Some(PagePrompt::DevTools(_)));
        self.prompts
            .retain(|p| !matches!(p, PagePrompt::DevTools(_)));
        if shown {
            self.show_prompt_then(false, cx);
        }
        cx.notify();
    }

    /// The docked DevTools' own events ([`devtools_ask`]).
    fn on_dev_tools_event(
        &mut self,
        event: monocode_cef::BrowserEvent,
        host: &Weak<Host<monocode_cef::BrowserView>>,
        cx: &mut Context<Self>,
    ) {
        use monocode_cef::BrowserEvent;
        let current = (self.devtools.as_ref())
            .is_some_and(|d| std::ptr::eq(host.as_ptr(), Rc::as_ptr(&d.host)));
        if !current {
            return;
        }
        if let BrowserEvent::Loading { loading: false, .. } = event {
            self.dev_tools_loaded(cx);
            return;
        }
        match (devtools_ask(&event), event) {
            (DevToolsAsk::Focus, _) => self.follow_dev_tools_focus(cx),
            (DevToolsAsk::Close, _) => self.close_docked_dev_tools(cx),
            (DevToolsAsk::OpenTab { url, foreground }, event) => {
                // A popup that would keep DevTools as its opener closes.
                if let BrowserEvent::PopupOpened { id, .. } = event {
                    drop(monocode_cef::take_popup(id));
                }
                cx.emit(PageRequest::Open {
                    url,
                    foreground,
                    popup: None,
                });
            }
            (DevToolsAsk::Prompt, BrowserEvent::Dialog(dialog)) => {
                self.push_prompt(PagePrompt::DevTools(dialog), cx)
            }
            (DevToolsAsk::Download, event) => self.on_page_event(event, cx),
            (DevToolsAsk::Refuse, BrowserEvent::Auth(request)) => request.cancel(),
            (DevToolsAsk::GrabSelected, _) => self.grab_selected(cx),
            (_, BrowserEvent::PopupOpened { id, .. }) => drop(monocode_cef::take_popup(id)),
            _ => {}
        }
    }

    /// A click in the docked DevTools gives them the keyboard without GPUI
    /// seeing it; GPUI focus follows, so the app's shortcuts leave their
    /// keys to them.
    fn follow_dev_tools_focus(&self, cx: &mut Context<Self>) {
        let Some(handle) = self.window else { return };
        let focus = self.devtools_focus.clone();
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                if !focus.is_focused(window) {
                    window.focus(&focus, cx);
                }
            });
        });
    }

    /// A snapshot once a load has had a moment to paint, so an overlay has
    /// a recent frame to show at once.
    fn snapshot_when_settled(&self, cx: &mut Context<Self>) {
        let host = Rc::downgrade(&self.host);
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            cx.update(|cx| {
                if let Some(host) = host.upgrade()
                    && host.shown.get() == Placement::Shown
                {
                    host.refresh_snapshot(cx);
                }
            });
        })
        .detach();
    }

    /// Instead of the page while Chromium is not running yet.
    fn status(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let (headline, detail, retry) = match &self.engine.read(cx).state {
            EngineState::Ready => return None,
            EngineState::Idle => ("Starting Chromium…".to_owned(), String::new(), false),
            EngineState::Failed(error) => {
                ("Chromium could not start".to_owned(), error.clone(), true)
            }
        };
        Some(
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(icon("globe", 28.).text_color(content(0.3)))
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(content(0.8))
                        .child(headline),
                )
                .when(!detail.is_empty(), |d| {
                    d.child(
                        div()
                            .max_w(px(420.))
                            .text_size(px(12.))
                            .text_color(content(0.5))
                            .child(detail),
                    )
                })
                .when(retry, |d| {
                    d.child(
                        div()
                            .id("browser-retry")
                            .mt_2()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(content(0.08))
                            .hover(|s| s.bg(content(0.14)))
                            .text_size(px(12.))
                            .child("Try again")
                            .on_click(cx.listener(|this, _, _, cx| this.start_engine(cx))),
                    )
                })
                .into_any_element(),
        )
    }

    fn start_engine(&mut self, cx: &mut Context<Self>) {
        let profiles = self.profiles.clone();
        self.engine
            .update(cx, |engine, cx| engine.ensure(profiles, cx));
    }

    /// Where Chromium draws: a canvas that places the native view each frame.
    fn surface(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let host = self.host.clone();
        let url = if self.url.is_empty() {
            "about:blank".to_owned()
        } else {
            self.url.clone()
        };
        let page = cx.weak_entity();
        let from_app = self.url_from_app;
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let options = host.options.borrow().clone();
                let made = host.clone();
                let generation = host.shared.generation.get();
                host.paint(bounds, window, cx, |parent, frame, cx| {
                    if from_app {
                        extensions::app_loads(&url);
                    }
                    match make_view(page.clone(), generation, parent, frame, &url, &options, cx) {
                        Ok(view) => {
                            // Once the view is in its slot, which paint holds.
                            cx.defer(move |_| made.attach_agent());
                            Some(view)
                        }
                        Err(error) => {
                            let page = page.clone();
                            cx.defer(move |cx| {
                                let _ = page.update(cx, |page, cx| {
                                    page.failure = Some(error);
                                    cx.notify();
                                });
                            });
                            None
                        }
                    }
                })
            },
        )
        .size_full()
        .into_any_element()
    }

    /// Where the docked DevTools draw, under the page.
    fn devtools_surface(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(docked) = &self.devtools else {
            return div().into_any_element();
        };
        let Some(url) = docked.url.clone() else {
            // Their address is on its way.
            return div().size_full().into_any_element();
        };
        let host = docked.host.clone();
        let options = self.host.options.borrow().clone();
        let page = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let weak = Rc::downgrade(&host);
                host.paint(bounds, window, cx, |parent, frame, cx| {
                    let made =
                        monocode_cef::BrowserView::create_with(parent, frame, &url, &options);
                    match made {
                        Ok((view, events)) => {
                            let page = page.clone();
                            cx.spawn(async move |cx| {
                                while let Ok(event) = events.recv().await {
                                    let handled = page.update(cx, |page, cx| {
                                        page.on_dev_tools_event(event, &weak, cx)
                                    });
                                    if handled.is_err() {
                                        break;
                                    }
                                }
                            })
                            .detach();
                            Some(view)
                        }
                        Err(error) => {
                            log::debug!("browser: docked DevTools did not open: {error}");
                            None
                        }
                    }
                })
            },
        )
        .size_full()
        .into_any_element()
    }

    /// The page, with the docked DevTools beside it (right or left) or below
    /// it, past a draggable divider.
    fn body(
        &mut self,
        page: gpui::AnyElement,
        docked: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let side = (self.devtools.as_ref()).map(|d| d.side);
        let (true, Some(side)) = (docked, side) else {
            return div()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(page)
                .into_any_element();
        };
        let beside = side.beside();
        let available = (self.body_bounds.get()).map_or(0., |b| {
            f32::from(if beside { b.size.width } else { b.size.height })
        });
        let size = devtools_extent(self.devtools_height, available);
        let slot = self.body_bounds.clone();
        // The next render clamps to a new size, so a resize asks for it.
        let probe = canvas(
            move |bounds, window, _| {
                if (slot.replace(Some(bounds))).is_none_or(|old| old.size != bounds.size) {
                    window.on_next_frame(|window, _| window.refresh());
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let line = div().bg(content(0.12));
        let divider = div()
            .id("browser-devtools-divider")
            .role(gpui::Role::Splitter)
            .aria_label("Resize DevTools")
            // Real space, not an overlap: Chromium's views would take the
            // pointer over any part of it they cover.
            .flex_shrink_0()
            .flex()
            .map(|d| {
                if beside {
                    d.w(px(5.))
                        .h_full()
                        .justify_center()
                        .cursor(CursorStyle::ResizeLeftRight)
                        .child(line.w(px(1.)).h_full())
                } else {
                    d.h(px(5.))
                        .w_full()
                        .items_center()
                        .cursor(CursorStyle::ResizeUpDown)
                        .child(line.h(px(1.)).w_full())
                }
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    let at = if beside {
                        event.position.x
                    } else {
                        event.position.y
                    };
                    this.devtools_drag = Some((f32::from(at), size));
                    cx.stop_propagation();
                }),
            );
        let devtools = Self::edit_actions(div(), true, cx)
            .key_context(DEVTOOLS_KEY_CONTEXT)
            .track_focus(&self.devtools_focus)
            .flex_shrink_0()
            .min_w_0()
            .min_h_0()
            .map(|d| if beside { d.w(px(size)) } else { d.h(px(size)) })
            .child(self.devtools_surface(cx));
        let page = div().flex_1().min_h_0().min_w_0().child(page);
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .map(|d| if beside { d.flex_row() } else { d.flex_col() })
            .child(probe)
            .map(|d| match side {
                DockSide::Left => d.child(devtools).child(divider).child(page),
                _ => d.child(page).child(divider).child(devtools),
            })
            .when(self.devtools_drag.is_some(), |d| {
                d.child(self.drag_listener(cx))
            })
            .into_any_element()
    }

    /// While the divider drags: window-wide, since the pointer passes over
    /// Chromium's views, whose drags AppKit still sends to GPUI's view.
    fn drag_listener(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let page = cx.weak_entity();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moved = page.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let _ = moved.update(cx, |page, cx| page.drag_divider(event, cx));
                });
                let released = page.clone();
                window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let _ = released.update(cx, |page, cx| page.end_divider_drag(cx));
                });
            },
        )
        .absolute()
        .size_0()
    }

    fn drag_divider(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let (Some(start), Some(side)) =
            (self.devtools_drag, self.devtools.as_ref().map(|d| d.side))
        else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.end_divider_drag(cx);
            return;
        }
        let beside = side.beside();
        let (available, at) = match self.body_bounds.get() {
            Some(b) if beside => (f32::from(b.size.width), event.position.x),
            Some(b) => (f32::from(b.size.height), event.position.y),
            None => (
                0.,
                if beside {
                    event.position.x
                } else {
                    event.position.y
                },
            ),
        };
        let wanted = dragged_extent(side, start, f32::from(at));
        let size = devtools_extent(wanted.round() as u32, available).round() as u32;
        if size != self.devtools_height {
            self.devtools_height = size;
            cx.notify();
        }
    }

    fn end_divider_drag(&mut self, cx: &mut Context<Self>) {
        if self.devtools_drag.take().is_some() {
            // The pane saves the new size.
            cx.emit(PageChanged);
            cx.notify();
        }
    }
}

impl Render for BrowserPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window = Some(window.window_handle());
        if self.address_keyboard.is_none() {
            let address = self.address.focus_handle(cx);
            self.address_keyboard = Some(cx.on_focus_in(&address, window, |this, window, _| {
                this.suggest.focused = true;
                this.take_keyboard(window)
            }));
            self.suggest._focus_out = Some(cx.on_focus_out(&address, window, |this, _, _, cx| {
                this.suggest.focused = false;
                this.close_suggestions(cx);
            }));
        }
        if self.keyboard_out.is_none() {
            self.keyboard_out = Some(cx.on_focus_out(&self.focus, window, |this, _, window, _| {
                // A window going to the back keeps its page's keyboard.
                if window.is_window_active() {
                    this.release_keyboard();
                }
            }));
        }
        // A blank tab is GPUI's new tab page: Chromium waits for a navigation.
        let new_tab = self.showing_new_tab();
        if !new_tab {
            self.choose_engine(cx);
        }
        let webkit = self.webkit.is_some();
        if !new_tab && !webkit && self.engine.read(cx).state == EngineState::Idle {
            self.start_engine(cx);
        }
        self.focus_prompt_now(window, cx);
        self.restore_dev_tools_now(cx);
        let (body, docked) = match self.status(cx) {
            _ if new_tab => (self.new_tab_page(cx), false),
            _ if webkit => (self.webkit_surface(cx), false),
            Some(status) => (status, false),
            // Instead of the page, which is not drawn meanwhile (K62).
            None => match self.cert_interstitial(cx) {
                Some(warning) => (warning, false),
                None => (self.surface(cx), self.devtools.is_some()),
            },
        };
        Self::edit_actions(div(), false, cx)
            .id("browser-page")
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|this, _: &FocusAddress, window, cx| this.focus_address(window, cx)),
            )
            .on_action(cx.listener(|this, _: &Reload, _, _| this.reload(false)))
            .on_action(cx.listener(|this, _: &ReloadIgnoringCache, _, _| this.reload(true)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &FindNext, _, cx| this.search(true, true, cx)))
            .on_action(cx.listener(|this, _: &FindPrevious, _, cx| this.search(false, true, cx)))
            .on_action(cx.listener(|this, _: &CloseFind, window, cx| this.close_find(window, cx)))
            .on_action(
                cx.listener(|this, _: &ZoomIn, _, cx| this.set_zoom(zoom_step(this.zoom, 1), cx)),
            )
            .on_action(
                cx.listener(|this, _: &ZoomOut, _, cx| this.set_zoom(zoom_step(this.zoom, -1), cx)),
            )
            .on_action(cx.listener(|this, _: &ResetZoom, _, cx| this.set_zoom(100, cx)))
            .on_action(cx.listener(|this, _: &Print, _, _| this.print()))
            .on_action(cx.listener(|this, _: &InspectElements, _, cx| {
                this.run_dev_tools(DevToolsCommand::Elements, cx)
            }))
            .on_action(cx.listener(|this, _: &JavaScriptConsole, _, cx| {
                this.run_dev_tools(DevToolsCommand::Console, cx)
            }))
            .on_action(cx.listener(|this, _: &NetworkInspector, _, cx| {
                this.run_dev_tools(DevToolsCommand::Network, cx)
            }))
            .on_action(cx.listener(|this, _: &ViewSource, _, cx| this.view_source(cx)))
            .on_action(cx.listener(|this, _: &ToggleGrab, window, cx| this.toggle_grab(window, cx)))
            .on_action(cx.listener(|this, _: &capture::CapturePage, _, cx| {
                this.start_capture(cx);
            }))
            .on_key_down(cx.listener(|this, event, _, cx| this.grab_key(event, cx)))
            .size_full()
            .flex()
            .flex_col()
            // In Browser mode the sidebar holds the toolbar's address and
            // buttons (`address_actions`).
            .when(!self.nav_in_sidebar, |d| d.child(self.toolbar(cx)))
            .children(self.developer_bar(cx))
            .children(self.find_bar(cx))
            .children(self.permission_bar(cx))
            .children(self.webkit_bar(cx))
            .children(self.password_bar(cx))
            .children(self.passkey_bar(cx))
            .when_some(self.failure.clone(), |d, failure| {
                d.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_size(px(12.))
                        .text_color(content(0.6))
                        .child(failure),
                )
            })
            .when(self.loading && self.progress < 1., |d| {
                d.child(
                    div().h(px(2.)).w_full().child(
                        div()
                            .h_full()
                            .w(gpui::relative(self.progress.clamp(0.05, 1.) as f32))
                            .bg(crate::theme::accent_color()),
                    ),
                )
            })
            .child(self.body(body, docked, cx))
            .relative()
            // Browser mode's child window draws them over the live page.
            .when(!self.popovers_elsewhere, |d| {
                d.children(self.page_popovers(cx))
            })
            .children(self.suggestions_popover(cx))
            .children(self.prompt_overlay(cx))
    }
}

/// Makes a page's view inside `parent` and hands its events to `page`.
fn make_view(
    page: WeakEntity<BrowserPage>,
    generation: u64,
    parent: *mut std::ffi::c_void,
    frame: monocode_cef::Frame,
    url: &str,
    options: &monocode_cef::CreateOptions,
    cx: &mut App,
) -> Result<monocode_cef::BrowserView, String> {
    let (view, events) = monocode_cef::BrowserView::create_with(parent, frame, url, options)
        .map_err(|e| e.to_string())?;
    listen(page, generation, events, cx);
    #[cfg(target_os = "macos")]
    mac::watch_input();
    Ok(view)
}

/// Hands a view's events to its page for as long as both live. A view the
/// page let go of (discarded, or of another profile) still reports while
/// it closes; only its downloads still count.
fn listen(
    page: WeakEntity<BrowserPage>,
    generation: u64,
    events: async_channel::Receiver<monocode_cef::BrowserEvent>,
    cx: &mut App,
) {
    // The first page of the run reads the Layers.
    layers::ensure_published(cx);
    cx.spawn(async move |cx| {
        while let Ok(event) = events.recv().await {
            if page
                .update(cx, |page, cx| {
                    let current = page.host.shared.generation.get() == generation;
                    if current || matches!(event, monocode_cef::BrowserEvent::Download(_)) {
                        page.on_event(event, cx);
                    }
                })
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
}

// ---- The agent layer (context.md §6) ----

/// Input the user gave a page this recently makes the agent's input wait
/// (K34).
const USER_ACTIVE: Duration = Duration::from_secs(2);

/// After the last [`BrowserPage::keep_drawn`] lease goes, a page out of
/// sight keeps drawing this long, so that tool calls in a row do not hide
/// and show it each time, and a page an agent just used keeps running
/// (counting, polling) while the agent thinks about its next command. As
/// long as the agent counts as active (`control::AGENT_ACTIVE`).
const KEEP_DRAWN_GRACE: Duration = Duration::from_secs(20);

/// While a page is leased, this often it checks it is still where it keeps
/// drawing: a page its tab shows moves out of the window when the window
/// stops being on screen, where Chromium would count it hidden.
const KEEP_DRAWN_RECHECK: Duration = Duration::from_secs(1);

/// How long after being told it shows a page may still think it hidden.
const JUST_SHOWN: Duration = Duration::from_secs(2);

/// A page an agent keeps visible ([`BrowserPage::keep_visible`]) stops
/// being kept after this long without the agent using it.
const KEPT_VISIBLE_IDLE: Duration = Duration::from_secs(30 * 60);
/// How often a kept page checks that.
const KEPT_VISIBLE_CHECK: Duration = Duration::from_secs(60);

/// Whether a page kept visible since `since`, last used by its agent at
/// `used`, has been left unused for [`KEPT_VISIBLE_IDLE`] at `now`.
fn kept_visible_idle(since: Instant, used: Option<Instant>, now: Instant) -> bool {
    let last = used.map_or(since, |used| used.max(since));
    now.saturating_duration_since(last) >= KEPT_VISIBLE_IDLE
}

/// Re-places a leased page each [`KEEP_DRAWN_RECHECK`] until its last
/// lease goes; one watcher per page.
fn watch_kept(shared: Rc<Shared>, background: BackgroundExecutor, foreground: &ForegroundExecutor) {
    if shared.watching.replace(true) {
        return;
    }
    foreground
        .spawn(async move {
            loop {
                background.timer(KEEP_DRAWN_RECHECK).await;
                if shared.leases.get() == 0 {
                    break;
                }
                if let Some(host) = shared.host() {
                    host.keep(true);
                }
            }
            shared.watching.set(false);
        })
        .detach();
}

/// Whether input at `last` is recent at `now` (K34).
fn recent_input(last: Option<Instant>, now: Instant) -> bool {
    last.is_some_and(|last| now.saturating_duration_since(last) < USER_ACTIVE)
}

/// A JavaScript dialog as the agent tools see it.
fn dialog_info(dialog: &monocode_cef::JsDialog) -> DialogInfo {
    use monocode_cef::DialogKind as Cef;
    use monocode_core::browser::DialogKind;
    let (kind, default_text) = match &dialog.kind {
        Cef::Alert => (DialogKind::Alert, None),
        Cef::Confirm => (DialogKind::Confirm, None),
        Cef::Prompt(text) => (DialogKind::Prompt, Some(text.clone())),
        Cef::BeforeUnload { .. } => (DialogKind::BeforeUnload, None),
    };
    DialogInfo {
        kind,
        message: dialog.message.clone(),
        default_text,
    }
}

/// A [`BrowserPage::keep_drawn`] lease.
struct KeepDrawn {
    shared: Rc<Shared>,
    background: BackgroundExecutor,
    foreground: ForegroundExecutor,
}

impl Drop for KeepDrawn {
    fn drop(&mut self) {
        let shared = self.shared.clone();
        shared.leases.set(shared.leases.get().saturating_sub(1));
        if shared.leases.get() > 0 {
            return;
        }
        let grace = self.background.timer(KEEP_DRAWN_GRACE);
        self.foreground
            .spawn(async move {
                grace.await;
                if shared.leases.get() == 0
                    && let Some(host) = shared.host()
                {
                    host.keep(false);
                }
            })
            .detach();
    }
}

impl BrowserPage {
    pub(crate) fn loading(&self) -> bool {
        self.loading
    }

    /// The page has its Chromium view.
    pub(crate) fn has_view(&self) -> bool {
        self.host.view.borrow().is_some()
    }

    /// The page's CDP client while its DevTools agent lives.
    pub(crate) fn cdp(&self) -> Option<Rc<CdpClient>> {
        let link = self.host.agent.borrow();
        let link = link.as_ref().filter(|link| !link.cdp.is_gone())?;
        Some(link.cdp.clone())
    }

    /// The page's console and network log (K36).
    pub(crate) fn log(&self) -> Option<Rc<PageLog>> {
        Some(self.host.agent.borrow().as_ref()?.log.clone())
    }

    /// Starts Chromium unless it runs or is starting; false when it failed.
    pub(crate) fn start_engine_for_agent(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<bool, String> {
        match &self.engine.read(cx).state {
            EngineState::Ready => Ok(true),
            EngineState::Failed(error) => Err(format!("Chromium could not start: {error}")),
            EngineState::Idle => {
                self.start_engine(cx);
                Ok(false)
            }
        }
    }

    /// Loads the page again: a page whose renderer went comes back.
    pub(crate) fn reload_for_agent(&self) {
        self.host.with_view(|view| view.reload());
    }

    /// Makes the page's view now, out of sight in `window`, for a tab that
    /// was never shown (K20 restore, an agent's background tab). Its tab
    /// shows it in place when it is selected.
    pub(crate) fn load_in_background(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.has_view() {
            return Ok(());
        }
        self.window = Some(window.window_handle());
        self.park(window, cx)
    }

    #[cfg(not(target_os = "macos"))]
    fn park(&mut self, _: &mut Window, _: &mut Context<Self>) -> Result<(), String> {
        Err("the browser is not available on this platform yet".into())
    }

    #[cfg(target_os = "macos")]
    fn park(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        use objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained};
        use objc2_app_kit::{NSView, NSWindowOrderingMode};
        use objc2_foundation::{NSPoint, NSRect, NSSize};
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};

        let mtm = MainThreadMarker::new().ok_or("not on the main thread")?;
        let handle = HasWindowHandle::window_handle(window).map_err(|e| e.to_string())?;
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return Err("the window has no AppKit view".into());
        };
        // SAFETY: GPUI keeps its content view alive with the window.
        let parent = unsafe { &*handle.ns_view.as_ptr().cast::<NSView>() };
        // The size the page would have in the window, near enough for
        // layout and screenshots until its tab shows it.
        let size = window
            .viewport_size()
            .map(|v| f64::from(v * window.content_zoom()));
        let (width, height) = (size.width.max(320.), size.height.max(240.));
        let rect = NSRect::new(NSPoint::new(AWAY, AWAY), NSSize::new(width, height));
        let clip: Retained<mac::BrowserClip> = unsafe {
            let clip = mac::BrowserClip::alloc(mtm).set_ivars(());
            msg_send![super(clip), initWithFrame: rect]
        };
        let clip: Retained<NSView> = Retained::into_super(clip);
        clip.setWantsLayer(true);
        clip.setClipsToBounds(true);
        clip.setHidden(true);
        parent.addSubview_positioned_relativeTo(&clip, NSWindowOrderingMode::Above, None);
        let url = if self.url.is_empty() {
            "about:blank".to_owned()
        } else {
            self.url.clone()
        };
        let options = self.host.options.borrow().clone();
        let frame = monocode_cef::Frame {
            x: 0.,
            y: 0.,
            width,
            height,
        };
        let raw = Retained::as_ptr(&clip) as *mut std::ffi::c_void;
        let generation = self.host.shared.generation.get();
        if self.url_from_app {
            extensions::app_loads(&url);
        }
        let view = match make_view(cx.weak_entity(), generation, raw, frame, &url, &options, cx) {
            Ok(view) => view,
            Err(error) => {
                clip.removeFromSuperview();
                return Err(error);
            }
        };
        view.set_visible(false);
        *self.host.view.borrow_mut() = Some(Hosted { clip, view });
        self.host.shown.set(Placement::Hidden);
        self.host.register();
        self.host.attach_agent();
        if self.host.shared.leases.get() > 0 {
            self.host.keep(true);
        }
        Ok(())
    }

    /// While the lease lives, the page keeps drawing when its tab is not
    /// shown: its view moves out of the window instead of hiding (K23).
    pub(crate) fn keep_drawn(&self, cx: &App) -> Box<dyn Any> {
        let shared = self.host.shared.clone();
        shared.leases.set(shared.leases.get() + 1);
        if shared.leases.get() == 1 {
            self.host.keep(true);
            watch_kept(
                shared.clone(),
                cx.background_executor().clone(),
                cx.foreground_executor(),
            );
        }
        Box::new(KeepDrawn {
            shared,
            background: cx.background_executor().clone(),
            foreground: cx.foreground_executor().clone(),
        })
    }

    /// An agent keeps the page visible to itself out of sight
    /// (`browser_tab_keep_visible`): it holds a [`Self::keep_drawn`] lease
    /// until turned off, until the page goes, or until its agent leaves it
    /// unused for [`KEPT_VISIBLE_IDLE`].
    pub(crate) fn keep_visible(&mut self, keep: bool, cx: &mut Context<Self>) {
        if !keep {
            self.kept_visible = None;
            self.kept_visible_watch = None;
            cx.notify();
            return;
        }
        if self.kept_visible.is_some() {
            return;
        }
        self.kept_visible = Some(self.keep_drawn(cx));
        let since = Instant::now();
        self.kept_visible_watch = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(KEPT_VISIBLE_CHECK).await;
                let idle = this.update(cx, |page, cx| {
                    let idle = kept_visible_idle(since, page.agent_last_used(), Instant::now());
                    if idle {
                        log::info!(
                            "browser: page {} is no longer kept visible: unused",
                            page.url
                        );
                        page.kept_visible = None;
                        cx.notify();
                    }
                    idle
                });
                if idle.unwrap_or(true) {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// The page was told it shows again less than [`JUST_SHOWN`] ago: it
    /// may still think it is hidden.
    pub(crate) fn just_shown(&self) -> bool {
        (self.host.shared.shown_at.get()).is_some_and(|at| at.elapsed() < JUST_SHOWN)
    }

    /// An agent gave the page of pane `pane` an emulated screen, or took
    /// it back.
    pub(crate) fn set_agent_viewport(
        &mut self,
        pane: i64,
        viewport: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.agent_viewport = viewport.map(|v| (pane, v));
        cx.notify();
    }

    /// The user takes the page's own size back from an agent's emulated
    /// screen: cleared on the page, and the agent tools forget it.
    fn reset_agent_viewport(&mut self, cx: &mut Context<Self>) {
        let Some((pane, _)) = self.agent_viewport.take() else {
            return;
        };
        monocode_core::browser::tools::forget_viewport(pane);
        if let Some(cdp) = self.cdp() {
            for (method, params) in [
                (
                    "Emulation.clearDeviceMetricsOverride",
                    serde_json::json!({}),
                ),
                (
                    "Emulation.setTouchEmulationEnabled",
                    serde_json::json!({"enabled": false}),
                ),
                (
                    "Emulation.setUserAgentOverride",
                    serde_json::json!({"userAgent": ""}),
                ),
            ] {
                let call = cdp.call(method, params, None);
                cx.background_executor()
                    .spawn(async move {
                        let _ = call.await;
                    })
                    .detach();
            }
        }
        cx.notify();
    }

    /// Whether an agent keeps the page visible ([`Self::keep_visible`]).
    pub(crate) fn kept_visible(&self) -> bool {
        self.kept_visible.is_some()
    }

    /// The user gave the page input in the last 2 seconds (K34).
    pub(crate) fn user_active(&self) -> bool {
        recent_input(self.host.shared.last_input.get(), Instant::now())
    }

    #[cfg(test)]
    pub(crate) fn note_user_input(&self, at: Instant) {
        self.host.shared.last_input.set(Some(at));
    }

    /// The JavaScript dialog the page waits on, if any.
    pub(crate) fn js_dialog(&self) -> Option<DialogInfo> {
        self.prompts.iter().find_map(|prompt| match prompt {
            PagePrompt::Dialog(dialog) => Some(dialog_info(dialog)),
            PagePrompt::Auth(_) | PagePrompt::DevTools(_) => None,
        })
    }

    /// Answers [`Self::js_dialog`] for an agent; its modal goes with it.
    /// `text` answers a prompt; without it the prompt's default text does.
    pub(crate) fn answer_js_dialog(
        &mut self,
        accept: bool,
        text: Option<&str>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(ix) = (self.prompts.iter()).position(|p| matches!(p, PagePrompt::Dialog(_)))
        else {
            return false;
        };
        let Some(PagePrompt::Dialog(dialog)) = self.prompts.remove(ix) else {
            return false;
        };
        if accept {
            let answer = match &dialog.kind {
                monocode_cef::DialogKind::Prompt(default) => {
                    Some(text.map_or_else(|| default.clone(), str::to_owned))
                }
                _ => None,
            };
            dialog.accept(answer.as_deref());
        } else {
            dialog.decline();
        }
        if ix == 0 {
            // The page does not take the keyboard: the user may be elsewhere.
            self.show_prompt_then(false, cx);
        }
        cx.notify();
        true
    }

    /// Whether the shown prompt (its first field, or the modal) has GPUI
    /// focus.
    #[cfg(test)]
    pub(crate) fn prompt_focused(&self, window: &Window, cx: &App) -> bool {
        match self.prompt_fields.first() {
            Some(field) => field.focus_handle(cx).is_focused(window),
            None => self.prompt_focus.is_focused(window),
        }
    }

    #[cfg(test)]
    pub(crate) fn push_dialog_for_test(
        &mut self,
        dialog: monocode_cef::JsDialog,
        cx: &mut Context<Self>,
    ) {
        self.push_prompt(PagePrompt::Dialog(dialog), cx);
    }
}

// ---- Popups, downloads, dialogs and profiles ----

/// A size for people: `512 B`, `3.4 MB`.
pub(crate) fn human_bytes(bytes: i64) -> String {
    let bytes = bytes.max(0) as f64;
    let units = ["KB", "MB", "GB", "TB"];
    if bytes < 1000. {
        return format!("{bytes} B");
    }
    let mut value = bytes / 1000.;
    let mut unit = 0;
    while value >= 1000. && unit + 1 < units.len() {
        value /= 1000.;
        unit += 1;
    }
    if value < 10. {
        format!("{value:.1} {}", units[unit])
    } else {
        format!("{value:.0} {}", units[unit])
    }
}

/// A download's line under its name.
pub(crate) fn download_status(download: &monocode_cef::Download) -> String {
    use monocode_cef::DownloadState;
    match download.state {
        DownloadState::InProgress => match download.total {
            Some(total) => format!(
                "{} of {}",
                human_bytes(download.received),
                human_bytes(total)
            ),
            None => human_bytes(download.received),
        },
        DownloadState::Complete => match download.total {
            Some(total) => human_bytes(total),
            None => human_bytes(download.received),
        },
        DownloadState::Canceled => "Canceled".into(),
        DownloadState::Failed => "Failed".into(),
    }
}

/// A host for a dialog's title: `example.com says`.
fn origin_host(origin: &str) -> String {
    let rest = origin.split("://").nth(1).unwrap_or(origin);
    rest.split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

impl BrowserPage {
    /// The events beyond the toolbar's: new pages, downloads and dialogs.
    fn on_page_event(&mut self, event: monocode_cef::BrowserEvent, cx: &mut Context<Self>) {
        use monocode_cef::BrowserEvent;
        match event {
            BrowserEvent::PopupRequested {
                url, foreground, ..
            } => cx.emit(PageRequest::Open {
                url,
                foreground: self.popup_foreground(foreground),
                popup: None,
            }),
            BrowserEvent::PopupOpened {
                id,
                url,
                foreground,
            } => cx.emit(PageRequest::Open {
                url,
                foreground: self.popup_foreground(foreground),
                popup: Some(id),
            }),
            BrowserEvent::CloseRequested => cx.emit(PageRequest::Close),
            BrowserEvent::PeekRequested(url) => cx.emit(PageRequest::Peek(url)),
            BrowserEvent::Download(download) => {
                // The toolbar's indicator shows it; opening the list on its
                // own would hide the page, which no overlay may cover.
                self.route_download(&download);
                match self.downloads.iter_mut().find(|d| d.id == download.id) {
                    Some(known) => *known = download,
                    None => self.downloads.push(download),
                }
            }
            BrowserEvent::Auth(request) => self.push_prompt(PagePrompt::Auth(request), cx),
            BrowserEvent::Dialog(dialog) => self.push_prompt(PagePrompt::Dialog(dialog), cx),
            BrowserEvent::PermissionRequested(request) => self.on_permission_request(request, cx),
            BrowserEvent::PermissionGone(id) => self.permission_gone(id, cx),
            BrowserEvent::CertificateError(request) => self.on_certificate_error(request, cx),
            BrowserEvent::DialogsReset => {
                let shown = matches!(self.prompts.front(), Some(PagePrompt::Dialog(_)));
                self.prompts.retain(|p| !matches!(p, PagePrompt::Dialog(_)));
                if shown {
                    self.show_prompt(cx);
                }
            }
            _ => {}
        }
    }

    /// The profile the page browses with. A page that exists already opens
    /// again in the new profile, at the same address.
    pub(crate) fn set_profile(&mut self, profile: monocode_cef::Profile, cx: &mut Context<Self>) {
        if self.host.options.borrow().profile == profile {
            return;
        }
        if self.host.view.borrow().is_some() {
            self.host = Host::with_shared(self.host.shared.clone());
            // They inspect the page that goes.
            self.close_docked_dev_tools(cx);
            cx.notify();
        }
        self.host.options.borrow_mut().profile = profile;
    }

    /// Takes over a popup this page's opener created (crate::popup in
    /// monocode-cef), so that it keeps `window.opener`. False when it is gone;
    /// the page then loads its address afresh.
    pub(crate) fn adopt_popup(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        #[cfg(target_os = "macos")]
        {
            use objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained};
            use objc2_app_kit::NSView;
            use objc2_foundation::NSRect;

            if self.host.view.borrow().is_some() {
                return false;
            }
            let Some(mtm) = MainThreadMarker::new() else {
                return false;
            };
            let Some((view, events)) = monocode_cef::take_popup(id) else {
                return false;
            };
            let clip: Retained<mac::BrowserClip> = unsafe {
                let clip = mac::BrowserClip::alloc(mtm).set_ivars(());
                msg_send![super(clip), initWithFrame: NSRect::ZERO]
            };
            let clip: Retained<NSView> = Retained::into_super(clip);
            clip.setWantsLayer(true);
            clip.setClipsToBounds(true);
            view.reparent(Retained::as_ptr(&clip) as *mut std::ffi::c_void);
            // Hidden until its tab paints it.
            view.set_visible(false);
            *self.host.view.borrow_mut() = Some(Hosted { clip, view });
            listen(
                cx.weak_entity(),
                self.host.shared.generation.get(),
                events,
                cx,
            );
            self.host.attach_agent();
            true
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (id, cx);
            false
        }
    }

    fn downloads_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use monocode_cef::DownloadState;
        if self.downloads.is_empty() {
            return None;
        }
        // Overall progress of what is still coming, when sizes are known.
        let active: Vec<_> = self
            .downloads
            .iter()
            .filter(|d| d.state == DownloadState::InProgress)
            .collect();
        let progress = (!active.is_empty()).then(|| {
            let fractions: Vec<f64> = active.iter().filter_map(|d| d.fraction()).collect();
            if fractions.is_empty() {
                0.
            } else {
                fractions.iter().sum::<f64>() / fractions.len() as f64
            }
        });
        Some(
            div()
                .relative()
                .flex_shrink_0()
                .child(self.downloads_anchor.probe())
                .child(
                    icon_button("browser-downloads", "Downloads", "arrow-down-circle").on_click(
                        cx.listener(|this, _, _, cx| {
                            this.downloads_open = !this.downloads_open;
                            cx.notify();
                        }),
                    ),
                )
                .when_some(progress, |d, progress| {
                    d.child(
                        div()
                            .absolute()
                            .bottom(px(1.))
                            .left(px(5.))
                            .right(px(5.))
                            .h(px(2.))
                            .rounded_full()
                            .bg(content(0.12))
                            .child(
                                div()
                                    .h_full()
                                    .rounded_full()
                                    .w(gpui::relative(progress.clamp(0.08, 1.) as f32))
                                    .bg(crate::theme::accent_color()),
                            ),
                    )
                })
                .into_any_element(),
        )
    }

    fn downloads_popover(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.downloads_open || self.downloads.is_empty() {
            return None;
        }
        let weak = cx.weak_entity();
        let rows: Vec<AnyElement> = self
            .downloads
            .iter()
            .rev()
            .map(|download| self.download_row(download, cx))
            .collect();
        Some(
            popover(
                "browser-downloads-popover",
                Anchor::Slot(self.downloads_anchor.clone()),
            )
            .align(Align::End)
            .width(320.)
            .max_height(360.)
            .padding(6.)
            .on_dismiss(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.downloads_open = false;
                    cx.notify();
                });
            })
            .child(
                div()
                    .id("browser-downloads-list")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .into_any_element(),
        )
    }

    fn download_row(
        &self,
        download: &monocode_cef::Download,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use monocode_cef::DownloadState;
        let id = download.id;
        let running = download.state == DownloadState::InProgress;
        let path = download.path.clone();
        div()
            .id(("browser-download", id as usize))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .hover(|s| s.bg(content(0.05)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(content(
                                if download.state == DownloadState::Complete || running {
                                    0.9
                                } else {
                                    0.5
                                },
                            ))
                            .child(download.name()),
                    )
                    .when(running, |d| {
                        d.child(
                            div()
                                .h(px(3.))
                                .w_full()
                                .rounded_full()
                                .bg(content(0.08))
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .w(gpui::relative(
                                            download.fraction().unwrap_or(0.).clamp(0.03, 1.)
                                                as f32,
                                        ))
                                        .bg(crate::theme::accent_color()),
                                ),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.45))
                            .child(download_status(download)),
                    ),
            )
            .when(download.state != DownloadState::Canceled, |d| {
                d.child(
                    icon_button("browser-download-reveal", "Show in Finder", "folder-open")
                        .on_click(move |_, _, cx| cx.reveal_path(&path)),
                )
            })
            .when(running, |d| {
                d.child(
                    icon_button("browser-download-cancel", "Cancel download", "x")
                        .on_click(cx.listener(move |_, _, _, _| monocode_cef::cancel_download(id))),
                )
            })
            .into_any_element()
    }

    fn push_prompt(&mut self, prompt: PagePrompt, cx: &mut Context<Self>) {
        self.prompts.push_back(prompt);
        if self.prompts.len() == 1 {
            self.show_prompt(cx);
        }
    }

    /// Makes the fields of the prompt in front, and gives it the keyboard.
    fn show_prompt(&mut self, cx: &mut Context<Self>) {
        self.show_prompt_then(true, cx);
    }

    /// [`Self::show_prompt`]; with none left, the page gets the keyboard back
    /// when `give_back`.
    fn show_prompt_then(&mut self, give_back: bool, cx: &mut Context<Self>) {
        let field = |label: &str, cx: &mut Context<Self>| {
            let label = label.to_owned();
            cx.new(|cx| {
                let mut input = Input::field(label.clone(), label, content(0.35), cx);
                input.set_font_size(13.);
                input
            })
        };
        let fields = match self.prompts.front() {
            Some(PagePrompt::Auth(_)) => {
                let user = field("User name", cx);
                let password = field("Password", cx);
                password.update(cx, |input, _| input.set_secret(true));
                vec![user, password]
            }
            Some(PagePrompt::Dialog(dialog) | PagePrompt::DevTools(dialog)) => match &dialog.kind {
                monocode_cef::DialogKind::Prompt(text) => {
                    let input = field("Answer", cx);
                    let text = text.clone();
                    input.update(cx, |input, cx| input.set_text(text, cx));
                    vec![input]
                }
                _ => Vec::new(),
            },
            None => Vec::new(),
        };
        self._prompt_subscriptions = fields
            .iter()
            .map(|field| {
                cx.subscribe(field, |this, _, _: &input::Submitted, cx| {
                    this.answer_prompt(true, cx)
                })
            })
            .collect();
        self.prompt_fields = fields;
        self.focus_prompt = !self.prompts.is_empty();
        if self.prompts.is_empty() && give_back {
            // The page takes the keyboard back on the next click into it.
            self.host.with_view(|view| view.set_focus(true));
        }
        cx.notify();
    }

    fn focus_prompt_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.focus_prompt) {
            return;
        }
        self.host.with_view(|view| view.set_focus(false));
        match self.prompt_fields.first() {
            Some(field) => window.focus(&field.focus_handle(cx), cx),
            None => window.focus(&self.prompt_focus, cx),
        }
    }

    /// Answers the prompt in front: OK / Sign In, or Cancel.
    fn answer_prompt(&mut self, accept: bool, cx: &mut Context<Self>) {
        let Some(prompt) = self.prompts.pop_front() else {
            return;
        };
        let text = |ix: usize, cx: &Context<Self>| {
            self.prompt_fields
                .get(ix)
                .map(|f| f.read(cx).content.to_string())
                .unwrap_or_default()
        };
        match &prompt {
            PagePrompt::Auth(request) if accept => {
                request.sign_in(text(0, cx).trim(), &text(1, cx));
            }
            PagePrompt::Auth(request) => request.cancel(),
            PagePrompt::Dialog(dialog) | PagePrompt::DevTools(dialog) if accept => {
                let answer =
                    matches!(dialog.kind, monocode_cef::DialogKind::Prompt(_)).then(|| text(0, cx));
                dialog.accept(answer.as_deref());
            }
            PagePrompt::Dialog(dialog) | PagePrompt::DevTools(dialog) => dialog.decline(),
        }
        self.show_prompt(cx);
    }

    fn prompt_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use monocode_cef::DialogKind;
        let prompt = self.prompts.front()?;
        let (title, detail, accept, cancel) = match prompt {
            PagePrompt::Auth(request) => {
                let c = &request.challenge;
                let place = if c.port == 0 || c.port == 80 || c.port == 443 {
                    c.host.clone()
                } else {
                    format!("{}:{}", c.host, c.port)
                };
                let what = if c.proxy { "The proxy" } else { "The site" };
                let mut detail = format!("{what} {place} asks for a user name and password.");
                if !c.realm.is_empty() {
                    detail.push_str(&format!(" It says: “{}”", c.realm));
                }
                (
                    format!("Sign in to {}", c.host),
                    detail,
                    "Sign In",
                    Some("Cancel"),
                )
            }
            PagePrompt::Dialog(dialog) | PagePrompt::DevTools(dialog) => {
                let says = match origin_host(&dialog.origin) {
                    _ if matches!(prompt, PagePrompt::DevTools(_)) => "DevTools says".to_owned(),
                    host if host.is_empty() => "This page says".to_owned(),
                    host => format!("{host} says"),
                };
                match &dialog.kind {
                    DialogKind::Alert => (says, dialog.message.clone(), "OK", None),
                    DialogKind::Confirm | DialogKind::Prompt(_) => {
                        (says, dialog.message.clone(), "OK", Some("Cancel"))
                    }
                    DialogKind::BeforeUnload { reload } => (
                        if *reload {
                            "Reload this page?"
                        } else {
                            "Leave this page?"
                        }
                        .to_owned(),
                        "Changes you made may not be saved.".to_owned(),
                        if *reload { "Reload" } else { "Leave" },
                        Some("Stay"),
                    ),
                }
            }
        };
        let labels: &[&str] = match prompt {
            PagePrompt::Auth(_) => &["User name", "Password"],
            PagePrompt::Dialog(_) | PagePrompt::DevTools(_) => &[""],
        };
        let fields = self.prompt_fields.iter().zip(labels).map(|(field, label)| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .when(!label.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(content(0.5))
                            .child(*label),
                    )
                })
                .child(
                    div()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(content(0.12))
                        .bg(content(0.04))
                        .px_2()
                        .py(px(6.))
                        .child(field.clone()),
                )
        });
        let card = modal::card().w(px(380.)).child(
            modal::card_body()
                .child(modal::title(title))
                .when(!detail.is_empty(), |d| {
                    d.child(
                        modal::body(detail)
                            .mt(px(6.))
                            .max_h(px(240.))
                            .overflow_hidden(),
                    )
                })
                .child(
                    div()
                        .mt(px(14.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .children(fields),
                )
                .child(
                    modal::actions()
                        .when_some(cancel, |d, cancel| {
                            d.child(
                                modal::ghost_button("browser-prompt-cancel", cancel)
                                    .cursor_pointer()
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.answer_prompt(false, cx)),
                                    ),
                            )
                        })
                        .child(
                            modal::primary_button("browser-prompt-accept", accept)
                                .cursor_pointer()
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.answer_prompt(true, cx)),
                                ),
                        ),
                ),
        );
        let has_fields = !self.prompt_fields.is_empty();
        let dismissible = cancel.is_some();
        Some(
            div()
                .absolute()
                .inset_0()
                .track_focus(&self.prompt_focus)
                .key_context("BrowserPrompt")
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    match event.keystroke.key.as_str() {
                        "escape" => this.answer_prompt(!dismissible, cx),
                        // Fields submit on Return themselves.
                        "enter" if !has_fields => this.answer_prompt(true, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .child(modal::overlay("browser-prompt", card, {
                    let weak = cx.weak_entity();
                    move |_, cx| {
                        let _ = weak.update(cx, |this, cx| this.answer_prompt(!dismissible, cx));
                    }
                }))
                .into_any_element(),
        )
    }
}

// ---- The native view and its visibility ----

thread_local! {
    /// Every page's and DevTools' host, for [`sweep`].
    static HOSTS: RefCell<Vec<Weak<dyn Swept>>> = const { RefCell::new(Vec::new()) };
    /// Per window: the frame being painted, and what overlays covered in it.
    static FRAMES: RefCell<HashMap<WindowId, Frame>> = RefCell::new(HashMap::new());
}

/// What overlays covered since the last sweep, taken; tests read it with
/// no page open, when no sweep runs.
#[cfg(test)]
pub(crate) fn take_covers() -> Vec<Bounds<Pixels>> {
    FRAMES.with(|f| {
        (f.borrow_mut().values_mut())
            .flat_map(|frame| std::mem::take(&mut frame.covers))
            .collect()
    })
}

#[derive(Default)]
struct Frame {
    epoch: u64,
    covers: Vec<Bounds<Pixels>>,
}

/// A Chromium view a [`Host`] places.
trait NativeView: 'static {
    fn set_frame(&self, frame: monocode_cef::Frame);
    fn set_visible(&self, visible: bool);
    fn capture(&self, done: Box<dyn FnOnce(Result<Vec<u8>, String>)>);
}

impl NativeView for monocode_cef::BrowserView {
    fn set_frame(&self, frame: monocode_cef::Frame) {
        self.set_frame(frame);
    }
    fn set_visible(&self, visible: bool) {
        self.set_visible(visible);
    }
    fn capture(&self, done: Box<dyn FnOnce(Result<Vec<u8>, String>)>) {
        self.capture(done);
    }
}

/// How a host's view shows, as the last sweep decided.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Placement {
    /// Not painted (its tab is not in front): hidden from Chromium too, which
    /// throttles it.
    #[default]
    Hidden,
    /// Under an overlay: moved out of the window but still live for
    /// Chromium, so it can be captured; its snapshot is drawn in its place.
    Covered,
    Shown,
    /// Not painted, but an agent keeps it drawing (K23): out of the window
    /// like a covered one, with nothing drawn in its place.
    Away,
}

/// What a host painted in this frame at `bounds` becomes, under `covers`;
/// `kept` while an agent holds it ([`BrowserPage::keep_drawn`]).
fn shown(
    painted: bool,
    bounds: Bounds<Pixels>,
    covers: &[Bounds<Pixels>],
    kept: bool,
) -> Placement {
    if !painted || bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
        if kept {
            Placement::Away
        } else {
            Placement::Hidden
        }
    } else if covers.iter().any(|cover| cover.intersects(&bounds)) {
        Placement::Covered
    } else {
        Placement::Shown
    }
}

/// Where a page out of sight goes when an agent starts (`kept`) or stops
/// keeping it drawn, between sweeps; `None` leaves it be. A page its tab
/// shows is the sweep's business while its window is on screen (`seen`).
/// In a window that is not (minimized, on another Space, behind others)
/// Chromium stops drawing the shown page and pauses its animation frames,
/// which agents wait on; out of the window it keeps drawing, and the next
/// sweep puts it back.
fn kept_placement(now: Placement, kept: bool, seen: bool) -> Option<Placement> {
    match (now, kept) {
        (Placement::Hidden, true) => Some(Placement::Away),
        (Placement::Shown, true) if !seen => Some(Placement::Away),
        (Placement::Away, false) => Some(Placement::Hidden),
        _ => None,
    }
}

/// A capture asked for longer ago than this is given up: a page Chromium
/// does not draw may never answer.
const CAPTURE_PATIENCE: Duration = Duration::from_secs(3);

/// A Chromium view inside a clipping view of the window, and the last frame
/// captured from it.
struct Host<V> {
    view: RefCell<Option<Hosted<V>>>,
    /// The window and frame it was last painted in, and where.
    painted: Cell<Option<(WindowId, u64, Bounds<Pixels>)>>,
    shown: Cell<Placement>,
    registered: Cell<bool>,
    /// One recent frame, at the screen's scale. Given back to the GPU atlas
    /// when replaced, when the view hides, and with the page.
    snapshot: RefCell<Option<Arc<RenderImage>>>,
    /// When the capture on its way was asked for.
    capturing: Cell<Option<Instant>>,
    /// The page is gone: captures still on their way are dropped.
    released: Cell<bool>,
    /// The profile the page is created in ([`BrowserPage::set_profile`]).
    options: RefCell<monocode_cef::CreateOptions>,
    /// The page's CDP client and log while its view has a DevTools agent.
    agent: RefCell<Option<AgentLink>>,
    shared: Rc<Shared>,
}

/// A page's CDP client, its log, and the channel feeding them; dropping it
/// detaches.
struct AgentLink {
    cdp: Rc<CdpClient>,
    log: Rc<PageLog>,
    _attachment: Box<dyn Any>,
}

/// What a page's hosts share: a profile change gives the page a new host.
#[derive(Default)]
struct Shared {
    /// Live [`BrowserPage::keep_drawn`] leases.
    leases: Cell<usize>,
    /// A [`watch_kept`] runs for the leases.
    watching: Cell<bool>,
    /// When the page was last told it shows again ([`BrowserPage::just_shown`]).
    shown_at: Cell<Option<Instant>>,
    /// The page's host now.
    host: RefCell<Option<Weak<dyn Swept>>>,
    /// The user's last mouse or key input in the page (K34).
    last_input: Cell<Option<Instant>>,
    /// Who drives the page, and the agent last using it (K47, K48).
    presence: presence::Presence,
    /// Battery Saver froze the page (K52); it thaws when it shows.
    frozen: Cell<bool>,
    /// Counts the page's hosts: events of an earlier host's view are stale.
    generation: Cell<u64>,
    /// The page's sound, and whether the user muted it (`browser_audio.rs`).
    audio: audio::Audio,
    /// What the page plays, and its PiP (`browser_playback.rs`).
    playback: playback::Media,
    /// Where the password watcher's reports go (`browser_passwords.rs`).
    passwords:
        RefCell<Option<async_channel::Sender<monocode_core::browser::passwords::watch::Report>>>,
    /// The page's passkey requests (`browser_passkeys.rs`).
    passkeys: passkeys::Passkeys,
    /// The page's held camera and microphone requests (`browser_sites.rs`).
    media: sites::MediaAsks,
    /// The page's id as extensions' tab (K69): stays with the page across
    /// its views and discards, never reused in the run.
    tab_id: TabId,
}

/// A page's tab id for extensions.
pub(crate) struct TabId(pub(crate) i64);

impl Default for TabId {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
        TabId(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

impl Shared {
    fn host(&self) -> Option<Rc<dyn Swept>> {
        self.host.borrow().as_ref()?.upgrade()
    }
}

impl<V> Default for Host<V> {
    fn default() -> Self {
        Self {
            view: RefCell::default(),
            options: RefCell::default(),
            painted: Cell::default(),
            shown: Cell::default(),
            registered: Cell::default(),
            snapshot: RefCell::default(),
            capturing: Cell::default(),
            released: Cell::default(),
            agent: RefCell::default(),
            shared: Rc::default(),
        }
    }
}

impl<V: NativeView> Host<V> {
    /// A host for a page whose earlier hosts shared `shared`.
    fn with_shared(shared: Rc<Shared>) -> Rc<Self> {
        let mut host = Host::default();
        shared.generation.set(shared.generation.get() + 1);
        host.shared = shared.clone();
        let host = Rc::new(host);
        let swept: Weak<dyn Swept> = Rc::downgrade(&host) as Weak<dyn Swept>;
        *shared.host.borrow_mut() = Some(swept);
        host
    }

    /// From now on [`sweep`] settles it.
    fn register(self: &Rc<Self>) {
        if !self.registered.replace(true) {
            let swept: Weak<dyn Swept> = Rc::downgrade(self) as Weak<dyn Swept>;
            HOSTS.with(|hosts| hosts.borrow_mut().push(swept));
        }
    }
}

impl Host<monocode_cef::BrowserView> {
    /// Closes the view now, rather than when the last frame lets go of it.
    fn close(&self) {
        if let Some(hosted) = self.view.borrow_mut().take() {
            // A page that is closed while it has the keyboard would leave it
            // with the window: the chat or terminal that gets GPUI's focus
            // next shows its caret and hears no key until it is clicked.
            hosted.release_keyboard();
            hosted.view.close();
            #[cfg(target_os = "macos")]
            hosted.clip.removeFromSuperview();
        }
    }

    /// Gives the page's view a CDP client and starts its log (K36), unless
    /// it has a live one.
    fn attach_agent(self: &Rc<Self>) {
        if (self.agent.borrow().as_ref()).is_some_and(|link| !link.cdp.is_gone()) {
            return;
        }
        let host = Rc::downgrade(self);
        let cdp = CdpClient::new(Box::new(move |message: &[u8]| {
            let Some(host) = host.upgrade() else {
                return false;
            };
            // Not while the view is being made or dropped.
            let Ok(slot) = host.view.try_borrow() else {
                return false;
            };
            (slot.as_ref()).is_some_and(|hosted| hosted.view.devtools_send(message))
        }));
        let sink = Rc::downgrade(&cdp);
        let attachment = self.view.borrow().as_ref().and_then(|hosted| {
            hosted.view.devtools_attach(Box::new(move |message| {
                if let Some(cdp) = sink.upgrade() {
                    cdp.on_message(message);
                }
            }))
        });
        let Some(attachment) = attachment else {
            return;
        };
        // The old client, if any, is gone already.
        let log = PageLog::start(&cdp);
        discard::watch_edits(&cdp);
        layers::attach(&cdp);
        let audio = (self.watch_audio(&cdp), self.watch_playback(&cdp));
        let passwords = self.watch_passwords(&cdp);
        let passkeys = self.watch_passkeys(&cdp);
        let media = self.watch_media(&cdp);
        // After the passkey watcher (K58): an extension's own WebAuthn
        // wrapper sits over it, so what the extension declines still
        // reaches Chromium's QR sign-in.
        #[cfg(target_os = "macos")]
        let extensions = extensions::attach(self, &cdp);
        #[cfg(not(target_os = "macos"))]
        let extensions: Option<Box<dyn Any>> = None;
        *self.agent.borrow_mut() = Some(AgentLink {
            cdp,
            log,
            _attachment: Box::new((attachment, audio, passwords, passkeys, media, extensions)),
        });
    }
}

impl<V> Host<V> {
    /// The page's DevTools agent is gone (closed, crashed): calls waiting on
    /// it fail at once with "page gone", and no other is sent.
    fn end_agent(&self) {
        // A page that went plays nothing.
        self.shared.audio.set_audible(false, &self.shared);
        self.shared.playback.gone(&self.shared);
        self.shared.passkeys.clear();
        let link = self.agent.borrow_mut().take();
        if let Some(link) = link {
            link.cdp.on_message(None);
        }
    }

    /// Gives the keyboard back to GPUI's view if the page has it. True when
    /// it did.
    fn release_keyboard(&self) -> bool {
        self.view
            .borrow()
            .as_ref()
            .is_some_and(Hosted::release_keyboard)
    }
}

struct Hosted<V> {
    #[cfg(target_os = "macos")]
    clip: objc2::rc::Retained<objc2_app_kit::NSView>,
    view: V,
}

impl<V> Hosted<V> {
    /// A page that has AppKit's first responder keeps it when GPUI focuses
    /// a field elsewhere (a chat's input), and hands it to the window, not
    /// to GPUI's view, when it is hidden. Either way the field shows its
    /// caret and hears no key until it is clicked. The keyboard goes to the
    /// view the page sits in: GPUI's. True when the page had it.
    fn release_keyboard(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::NSView;
            let Some(window) = self.clip.window() else {
                return false;
            };
            let held = (window.firstResponder())
                .and_then(|responder| responder.downcast::<NSView>().ok())
                .is_some_and(|view| view.isDescendantOf(&self.clip));
            if !held {
                return false;
            }
            // SAFETY: main thread; the clip is ours.
            if let Some(parent) = unsafe { self.clip.superview() } {
                window.makeFirstResponder(Some(&parent));
            }
            true
        }
        #[cfg(not(target_os = "macos"))]
        false
    }
}

/// Covered views wait this far outside the window (points).
#[cfg(target_os = "macos")]
const AWAY: f64 = -100_000.;

/// How long a page leaving at a tab switch stays up over the page taking
/// its place: Chromium shows a page it hid with the frame it had then, or
/// none (it may have let it go), until it draws again a frame or two
/// later. Hidden at once, the switch flashed that frame or the bare card.
const SWITCH_HOLD: Duration = Duration::from_millis(60);

/// Page bounds leaving sight and page bounds coming into it.
type Sweep = (Vec<Bounds<Pixels>>, Vec<Bounds<Pixels>>);

thread_local! {
    /// In the sweep under way: where pages leave sight (shown to hidden)
    /// and where pages come into it (hidden to shown).
    static SWITCHING: RefCell<Sweep> =
        const { RefCell::new((Vec::new(), Vec::new())) };
}

/// Painted last in a window, it settles each host painted there.
trait Swept {
    /// What the sweep will make of it: where it was painted, and its
    /// placement before and after; `None` if it is not this window's.
    fn plan(
        &self,
        window_id: WindowId,
        epoch: u64,
        covers: &[Bounds<Pixels>],
    ) -> Option<(Placement, Placement, Bounds<Pixels>)>;

    fn sweep(
        self: Rc<Self>,
        window_id: WindowId,
        epoch: u64,
        covers: &[Bounds<Pixels>],
        window: &mut Window,
        cx: &mut App,
    );

    /// An agent starts (`true`) or stops keeping the page drawn while it is
    /// not shown (K23).
    fn keep(&self, kept: bool);

    /// The page's picture is drawn in its place, under an overlay.
    fn stands_in(&self) -> bool;

    /// Notes the user's input if `event` went to this page (K34).
    #[cfg(target_os = "macos")]
    fn note_input(&self, event: &objc2_app_kit::NSEvent, now: Instant);
}

impl<V: NativeView> Swept for Host<V> {
    fn plan(
        &self,
        window_id: WindowId,
        epoch: u64,
        covers: &[Bounds<Pixels>],
    ) -> Option<(Placement, Placement, Bounds<Pixels>)> {
        let (painted_in, painted, bounds) = self.painted.get()?;
        if painted_in != window_id || self.view.borrow().is_none() {
            return None;
        }
        let kept = self.shared.leases.get() > 0;
        let next = shown(painted == epoch, bounds, covers, kept);
        Some((self.shown.get(), next, bounds))
    }

    fn stands_in(&self) -> bool {
        self.shown.get() == Placement::Covered && self.snapshot.borrow().is_some()
    }

    fn keep(&self, kept: bool) {
        if self.view.borrow().is_none() {
            return;
        }
        let prev = self.shown.get();
        let seen = self.window_seen();
        if let Some(next) = kept_placement(prev, kept, seen) {
            self.shown.set(next);
            self.apply(prev, next);
        }
        // Chromium counts a page occluded, so hidden to itself, when its
        // window is not on screen or other windows cover the page's part of
        // it (its own check, stricter than the window's occlusion state),
        // and says so only when that changes. A kept page is told again
        // that it shows ([`watch_kept`] asks each second), and its timers,
        // animation frames and input (a hidden page never answers touches)
        // go on.
        if kept && self.shown.get() != Placement::Hidden {
            self.with_view(|view| view.set_visible(true));
            self.shared.shown_at.set(Some(Instant::now()));
        }
    }

    #[cfg(target_os = "macos")]
    fn note_input(&self, event: &objc2_app_kit::NSEvent, now: Instant) {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSEventType, NSView};

        let slot = self.view.borrow();
        let Some(hosted) = slot.as_ref() else { return };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let (Some(window), Some(home)) = (event.window(mtm), hosted.clip.window()) else {
            return;
        };
        if !std::ptr::eq(&*window, &*home) {
            return;
        }
        let Some(input) = presence::input_of(event.r#type()) else {
            return;
        };
        let hit = if event.r#type() == NSEventType::KeyDown {
            window
                .firstResponder()
                .and_then(|responder| responder.downcast::<NSView>().ok())
                .is_some_and(|view| view.isDescendantOf(&hosted.clip))
        } else {
            let rect = hosted.clip.convertRect_toView(hosted.clip.bounds(), None);
            let at = event.locationInWindow();
            !hosted.clip.isHiddenOrHasHiddenAncestor()
                && at.x >= rect.origin.x
                && at.x < rect.origin.x + rect.size.width
                && at.y >= rect.origin.y
                && at.y < rect.origin.y + rect.size.height
        };
        if hit {
            self.shared.user_input(input, now);
        }
    }

    fn sweep(
        self: Rc<Self>,
        window_id: WindowId,
        epoch: u64,
        covers: &[Bounds<Pixels>],
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some((painted_in, painted, bounds)) = self.painted.get() else {
            return;
        };
        if painted_in != window_id {
            return;
        }
        let kept = self.shared.leases.get() > 0;
        let next = shown(painted == epoch, bounds, covers, kept);
        let prev = self.shown.replace(next);
        // A tab switch: the page leaving stays up a moment over the one
        // taking its place, which draws under it meanwhile.
        let (held, lowered) = SWITCHING.with(|s| {
            let (leaving, revealed) = &*s.borrow();
            let meets = |all: &[Bounds<Pixels>]| all.iter().any(|b| b.intersects(&bounds));
            (
                prev == Placement::Shown && next == Placement::Hidden && meets(revealed),
                matches!(prev, Placement::Hidden | Placement::Away)
                    && next == Placement::Shown
                    && meets(leaving),
            )
        });
        if held {
            self.follow_playback(prev, next, cx);
            self.hold_then_hide(cx);
            return;
        }
        self.apply(prev, next);
        if lowered {
            self.lower_for(SWITCH_HOLD, cx);
        }
        self.follow_playback(prev, next, cx);
        let unseen = |p: Placement| matches!(p, Placement::Hidden | Placement::Away);
        match next {
            Placement::Hidden | Placement::Away if !unseen(prev) => {
                self.set_snapshot(None, Some(window), cx)
            }
            Placement::Covered if prev != Placement::Covered => {
                // Live while covered, so this capture is of the frame just
                // left; until it comes, the last one shows, if any.
                self.refresh_snapshot(cx);
                if self.snapshot.borrow().is_some() {
                    window.on_next_frame(|window, _| window.refresh());
                }
            }
            _ => {}
        }
    }
}

impl<V: NativeView> Host<V> {
    /// At a tab switch: the view stays as it is for [`SWITCH_HOLD`], over
    /// the page coming in, then hides, unless it was shown again meanwhile.
    fn hold_then_hide(self: &Rc<Self>, cx: &mut App) {
        let host = Rc::downgrade(self);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(SWITCH_HOLD).await;
            cx.update(|cx| {
                let Some(host) = host.upgrade() else { return };
                if host.shown.get() == Placement::Hidden {
                    host.apply(Placement::Shown, Placement::Hidden);
                    host.set_snapshot(None, None, cx);
                }
            });
        })
        .detach();
    }

    /// At a tab switch: the view goes under the page leaving for `hold`,
    /// so that one covers it until it drew a frame.
    fn lower_for(self: &Rc<Self>, hold: Duration, cx: &mut App) {
        self.set_depth(-1.);
        let host = Rc::downgrade(self);
        cx.spawn(async move |cx| {
            cx.background_executor().timer(hold).await;
            cx.update(|_| {
                if let Some(host) = host.upgrade() {
                    host.set_depth(0.);
                }
            });
        })
        .detach();
    }

    /// The clip's layer's place among the window's other pages.
    fn set_depth(&self, depth: f64) {
        #[cfg(target_os = "macos")]
        if let Some(hosted) = self.view.borrow().as_ref() {
            use objc2::{msg_send, runtime::AnyObject};
            // SAFETY: main thread; the clip is ours and layer-backed.
            unsafe {
                let layer: *mut AnyObject = msg_send![&*hosted.clip, layer];
                if !layer.is_null() {
                    let _: () = msg_send![layer, setZPosition: depth];
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = depth;
    }

    /// Whether the window holding the page's view is on screen, at least in
    /// part. True when it cannot tell.
    fn window_seen(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            use objc2_app_kit::NSWindowOcclusionState;
            let slot = self.view.borrow();
            if let Some(window) = slot.as_ref().and_then(|hosted| hosted.clip.window()) {
                return window
                    .occlusionState()
                    .contains(NSWindowOcclusionState::Visible);
            }
        }
        true
    }

    /// Runs `f` on the view, if it exists yet.
    fn with_view(&self, f: impl FnOnce(&V)) -> bool {
        match self.view.borrow().as_ref() {
            Some(hosted) => {
                f(&hosted.view);
                true
            }
            None => false,
        }
    }

    /// Carries the sweep's decision to the native views.
    fn apply(&self, prev: Placement, next: Placement) {
        let slot = self.view.borrow();
        let Some(hosted) = slot.as_ref() else { return };
        match next {
            Placement::Hidden => {
                if prev != Placement::Hidden {
                    hosted.release_keyboard();
                    #[cfg(target_os = "macos")]
                    hosted.clip.setHidden(true);
                    hosted.view.set_visible(false);
                }
            }
            Placement::Covered | Placement::Shown | Placement::Away => {
                if prev == Placement::Hidden {
                    self.thaw();
                    #[cfg(target_os = "macos")]
                    hosted.clip.setHidden(false);
                    hosted.view.set_visible(true);
                    self.shared.shown_at.set(Some(Instant::now()));
                }
                // Paint put the clip in place this frame; a covered one moves
                // out of the window instead of hiding, which would stop
                // Chromium drawing and so capturing it. So does one an agent
                // keeps drawing; that one, off screen, is not the user's to
                // type into.
                if next == Placement::Away {
                    hosted.release_keyboard();
                }
                #[cfg(target_os = "macos")]
                if next != Placement::Shown {
                    hosted
                        .clip
                        .setFrameOrigin(objc2_foundation::NSPoint::new(AWAY, AWAY));
                }
            }
        }
    }

    /// Replaces the snapshot, giving the old one's texture back.
    fn set_snapshot(
        &self,
        image: Option<Arc<RenderImage>>,
        window: Option<&mut Window>,
        cx: &mut App,
    ) {
        if self.released.get() && image.is_some() {
            return;
        }
        if let Some(old) = self.snapshot.replace(image) {
            cx.drop_image(old, window);
        }
    }

    /// The page is gone: its snapshot goes, and no other comes.
    fn release(&self, cx: &mut App) {
        self.set_snapshot(None, None, cx);
        self.released.set(true);
    }

    /// Asks Chromium for the view's current frame, unless a capture is on
    /// its way. PNG decoding runs off the main thread.
    fn refresh_snapshot(self: &Rc<Self>, cx: &mut App) {
        if self.released.get()
            || self
                .capturing
                .get()
                .is_some_and(|asked| asked.elapsed() < CAPTURE_PATIENCE)
        {
            return;
        }
        let (tx, rx) = async_channel::bounded(1);
        let asked = self.with_view(|view| {
            view.capture(Box::new(move |result| {
                let _ = tx.try_send(result);
            }))
        });
        if !asked {
            return;
        }
        self.capturing.set(Some(Instant::now()));
        let host = Rc::downgrade(self);
        let renderer = cx.svg_renderer();
        cx.spawn(async move |cx| {
            // Closed without a result when the view closes first.
            let png = match rx.recv().await {
                Ok(Ok(png)) => Some(png),
                Ok(Err(e)) => {
                    log::debug!("browser: no snapshot: {e}");
                    None
                }
                Err(_) => None,
            };
            let image = match png {
                Some(png) => cx
                    .background_spawn(async move {
                        Image::from_bytes(ImageFormat::Png, png).to_image_data(renderer)
                    })
                    .await
                    .map_err(|e| log::debug!("browser: snapshot did not decode: {e}"))
                    .ok(),
                None => None,
            };
            cx.update(|cx| {
                let Some(host) = host.upgrade() else { return };
                host.capturing.set(None);
                // A view out of sight keeps no snapshot: it would only hold
                // memory.
                let unseen = matches!(host.shown.get(), Placement::Hidden | Placement::Away);
                let Some(image) = image.filter(|_| !unseen) else {
                    return;
                };
                host.set_snapshot(Some(image), None, cx);
                if host.shown.get() == Placement::Covered
                    && let Some((window_id, ..)) = host.painted.get()
                    && let Some(window) = cx
                        .windows()
                        .into_iter()
                        .find(|w| w.window_id() == window_id)
                {
                    let _ = window.update(cx, |_, window, _| window.refresh());
                }
            });
        })
        .detach();
    }

    /// Under an overlay, the snapshot stands in for the view.
    fn paint_snapshot(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        if self.shown.get() != Placement::Covered {
            return;
        }
        if let Some(image) = self.snapshot.borrow().clone() {
            let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn paint(
        self: &Rc<Self>,
        _: Bounds<Pixels>,
        _: &mut Window,
        _: &mut App,
        _: impl FnOnce(*mut std::ffi::c_void, monocode_cef::Frame, &mut App) -> Option<V>,
    ) {
    }

    /// Places the view at `bounds` this frame, making it with `create` (in
    /// a parent view and at a frame) the first time.
    #[cfg(target_os = "macos")]
    fn paint(
        self: &Rc<Self>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
        create: impl FnOnce(*mut std::ffi::c_void, monocode_cef::Frame, &mut App) -> Option<V>,
    ) {
        use objc2::{MainThreadMarker, MainThreadOnly, msg_send, rc::Retained};
        use objc2_app_kit::{NSView, NSWindowOrderingMode};
        use objc2_foundation::{NSPoint, NSRect, NSSize};
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};

        self.register();
        self.paint_snapshot(bounds, window);
        let id = Window::window_handle(window).window_id();
        let epoch = FRAMES.with(|f| f.borrow().get(&id).map_or(0, |f| f.epoch));
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        // GPUI keeps its AppKit content view alive throughout paint.
        let parent = unsafe { &*handle.ns_view.as_ptr().cast::<NSView>() };
        let clipped = bounds.intersect(&window.content_mask().bounds);
        // An empty place hides it in the sweep.
        self.painted.set(Some((id, epoch, clipped)));
        if clipped.size.width <= px(0.) || clipped.size.height <= px(0.) {
            return;
        }
        let (outer, frame) = native_frame(bounds, clipped, window.content_zoom());
        let y = f64::from(outer.origin.y);
        let (width, height) = (f64::from(outer.size.width), f64::from(outer.size.height));
        let y = if parent.isFlipped() {
            y
        } else {
            parent.bounds().size.height - y - height
        };
        let rect = NSRect::new(
            NSPoint::new(f64::from(outer.origin.x), y),
            NSSize::new(width, height),
        );

        let mut slot = self.view.borrow_mut();
        if slot.is_none() {
            let clip: Retained<mac::BrowserClip> = unsafe {
                let clip = mac::BrowserClip::alloc(mtm).set_ivars(());
                msg_send![super(clip), initWithFrame: rect]
            };
            let clip: Retained<NSView> = Retained::into_super(clip);
            clip.setWantsLayer(true);
            clip.setClipsToBounds(true);
            parent.addSubview_positioned_relativeTo(&clip, NSWindowOrderingMode::Above, None);
            let raw = Retained::as_ptr(&clip) as *mut std::ffi::c_void;
            match create(raw, frame, cx) {
                Some(view) => {
                    *slot = Some(Hosted { clip, view });
                    // Chromium makes its view shown.
                    self.shown.set(Placement::Shown);
                }
                None => {
                    clip.removeFromSuperview();
                    return;
                }
            }
        }
        let Some(hosted) = slot.as_ref() else { return };
        // SAFETY: main thread, during paint; the clip is ours.
        let attached = unsafe { hosted.clip.superview() };
        if !attached.is_some_and(|s| std::ptr::eq(&*s, parent)) {
            parent.addSubview_positioned_relativeTo(
                &hosted.clip,
                NSWindowOrderingMode::Above,
                None,
            );
        }
        // Shown or not is the sweep's to say, after the overlays painted.
        hosted.clip.setFrame(rect);
        hosted.view.set_frame(frame);
    }
}

/// Where a page laid out at `bounds`, shown within `clipped`, goes in
/// AppKit: its clip in window points, and the page's frame inside the clip.
/// AppKit counts points, GPUI's pixels are points divided by the interface
/// scale (`content_zoom`, 90% by default): a page 482 px tall in GPUI's
/// layout is 434 points, which Chromium takes as 434 CSS pixels at 100%
/// page zoom. The page keeps its full size while the clip follows GPUI's
/// mask.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn native_frame(
    bounds: Bounds<Pixels>,
    clipped: Bounds<Pixels>,
    zoom: f32,
) -> (Bounds<Pixels>, monocode_cef::Frame) {
    let (outer, inner) = (clipped.map(|v| v * zoom), bounds.map(|v| v * zoom));
    let frame = monocode_cef::Frame {
        x: f64::from(inner.left() - outer.left()),
        y: f64::from(inner.top() - outer.top()),
        width: f64::from(inner.size.width),
        height: f64::from(inner.size.height),
    };
    (outer, frame)
}

impl<V> Drop for Host<V> {
    fn drop(&mut self) {
        // The snapshot's texture went back with the page (`release`).
        // Calls waiting on the page learn first that it is gone.
        self.end_agent();
        if let Some(hosted) = self.view.get_mut().take() {
            // As in `close`: the keyboard goes back before the view goes.
            hosted.release_keyboard();
            drop(hosted.view);
            #[cfg(target_os = "macos")]
            hosted.clip.removeFromSuperview();
        }
    }
}

/// Marks `bounds` (window coordinates) as drawn over by an overlay this
/// frame: a page under it gives way to its snapshot, since GPUI cannot draw
/// above the page.
pub(crate) fn cover(bounds: Bounds<Pixels>, window: &Window) {
    // With no page there is no sweep to take the covers, so they would pile
    // up frame after frame; tests read them without a page.
    if !cfg!(test) && HOSTS.with(|hosts| hosts.borrow().is_empty()) {
        return;
    }
    let id = window.window_handle().window_id();
    FRAMES.with(|f| f.borrow_mut().entry(id).or_default().covers.push(bounds));
}

/// For a window with no pages of its own (Browser mode's child window):
/// what its overlays [`cover`]ed is dropped, as no sweep takes it.
pub(crate) fn forget_covers(window: &Window) {
    let id = window.window_handle().window_id();
    FRAMES.with(|f| {
        f.borrow_mut().remove(&id);
    });
}

/// An invisible element that [`cover`]s its own bounds.
pub(crate) fn cover_element() -> impl IntoElement {
    canvas(|_, _, _| {}, |bounds, _, window, _| cover(bounds, window))
        .absolute()
        .inset_0()
}

#[cfg(test)]
thread_local! {
    /// What the last sweep took as covered, for tests.
    static SWEPT: RefCell<Vec<Bounds<Pixels>>> = const { RefCell::new(Vec::new()) };
}

/// What the last sweep took as covered, taken.
#[cfg(test)]
pub(crate) fn take_swept() -> Vec<Bounds<Pixels>> {
    SWEPT.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

/// Where an embedded page's events go, on the main thread.
pub(crate) type PageEvents = Rc<dyn Fn(monocode_cef::BrowserEvent, &mut App)>;

/// A bare Chromium page drawn in a GPUI element, for plugin editors
/// (docs/native/plugins/ui.md §10): no address bar and no agent tools. It
/// shows and hides with the frames that paint it, like a browser tab, and
/// closes when dropped.
pub(crate) struct EmbeddedPage {
    host: Rc<Host<monocode_cef::BrowserView>>,
}

impl EmbeddedPage {
    pub(crate) fn new(profile: monocode_cef::Profile) -> Self {
        let host = Host::with_shared(Rc::default());
        *host.options.borrow_mut() = monocode_cef::CreateOptions {
            profile,
            clipboard: true,
        };
        Self { host }
    }

    /// The element that places the page. The first paint makes it: blank,
    /// then `ready` (to seal it, say) before `url` loads; its events go to
    /// `events` on the main thread.
    pub(crate) fn element(
        &self,
        url: String,
        ready: Rc<dyn Fn(&monocode_cef::BrowserView)>,
        events: PageEvents,
    ) -> gpui::AnyElement {
        let host = self.host.clone();
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                let options = host.options.borrow().clone();
                let (ready, events, url) = (ready.clone(), events.clone(), url.clone());
                host.paint(bounds, window, cx, move |parent, frame, cx| {
                    match monocode_cef::BrowserView::create_with(
                        parent,
                        frame,
                        "about:blank",
                        &options,
                    ) {
                        Ok((view, receiver)) => {
                            ready(&view);
                            view.load_url(&url);
                            cx.spawn(async move |cx| {
                                while let Ok(event) = receiver.recv().await {
                                    cx.update(|cx| events(event, cx));
                                }
                            })
                            .detach();
                            Some(view)
                        }
                        Err(error) => {
                            log::warn!("plugins: an editor page did not open: {error}");
                            None
                        }
                    }
                })
            },
        )
        .size_full()
        .into_any_element()
    }

    /// Gives the keyboard back to GPUI if the page has it.
    pub(crate) fn release_keyboard(&self) {
        self.host.release_keyboard();
    }
}

impl Drop for EmbeddedPage {
    fn drop(&mut self) {
        self.host.close();
    }
}

/// Painted after everything else in a window: hides the views that were not
/// painted in this frame, moves away the ones an overlay covers, and starts
/// the next frame. Overlays are what called [`cover`], and every deferred
/// draw (menus, popovers, modals) and tooltip GPUI painted in this frame
/// (`Window::overlay_bounds`, K44).
/// Whether any Chromium view lives in this process (a browser tab, or an
/// embedded page such as a plugin editor): then windows paint [`sweep`].
pub(crate) fn has_pages() -> bool {
    HOSTS.with(|hosts| hosts.borrow().iter().any(|host| host.strong_count() > 0))
}

pub(crate) fn sweep() -> impl IntoElement {
    gpui::deferred(
        canvas(
            |_, _, _| {},
            |_, _, window, cx| {
                let id = window.window_handle().window_id();
                let (epoch, mut covers) = FRAMES.with(|f| {
                    let mut frames = f.borrow_mut();
                    let frame = frames.entry(id).or_default();
                    let covers = std::mem::take(&mut frame.covers);
                    let epoch = frame.epoch;
                    frame.epoch += 1;
                    (epoch, covers)
                });
                covers.extend_from_slice(window.overlay_bounds());
                #[cfg(test)]
                SWEPT.with(|s| s.borrow_mut().clone_from(&covers));
                let live: Vec<Rc<dyn Swept>> = HOSTS.with(|hosts| {
                    let mut hosts = hosts.borrow_mut();
                    hosts.retain(|host| host.strong_count() > 0);
                    hosts.iter().filter_map(Weak::upgrade).collect()
                });
                // Pages leaving sight and coming into it in this frame: a
                // tab switch, which `Host::sweep` makes without a flash.
                let mut switching = (Vec::new(), Vec::new());
                for (prev, next, bounds) in live.iter().filter_map(|h| h.plan(id, epoch, &covers)) {
                    match (prev, next) {
                        (Placement::Shown, Placement::Hidden) => switching.0.push(bounds),
                        (Placement::Hidden | Placement::Away, Placement::Shown) => {
                            switching.1.push(bounds)
                        }
                        _ => {}
                    }
                }
                SWITCHING.with(|s| *s.borrow_mut() = switching);
                let mut stands_in = false;
                for host in live {
                    host.clone().sweep(id, epoch, &covers, window, cx);
                    stands_in |= host.stands_in();
                }
                SWITCHING.with(|s| *s.borrow_mut() = Default::default());
                // What floats in the next frame is drawn over a page's
                // picture, and so over the page's colours, not the app's.
                crate::popover::set_over_page(stands_in);
            },
        )
        .size_0(),
    )
    .with_priority(usize::MAX)
}

/// Gives `event` to the page it went to, if any (K34).
#[cfg(target_os = "macos")]
fn note_input(event: &objc2_app_kit::NSEvent) {
    let now = Instant::now();
    let live: Vec<Rc<dyn Swept>> =
        HOSTS.with(|hosts| hosts.borrow().iter().filter_map(Weak::upgrade).collect());
    for host in live {
        host.note_input(event, now);
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::{MainThreadOnly, define_class, runtime::NSObjectProtocol};
    use objc2_app_kit::NSView;

    /// Makes GPUI's own view AppKit's first responder, so typed keys reach a
    /// GPUI field instead of the Chromium page that had them.
    pub(super) fn make_gpui_first_responder(window: &gpui::Window) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::AppKit(handle) = handle.as_raw() else {
            return;
        };
        // SAFETY: GPUI keeps its content view alive with the window.
        let view = unsafe { &*handle.ns_view.as_ptr().cast::<NSView>() };
        if let Some(native) = view.window() {
            native.makeFirstResponder(Some(view));
        }
    }

    thread_local! {
        static INPUT_MONITOR: std::cell::RefCell<Option<objc2::rc::Retained<objc2::runtime::AnyObject>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// Watches the app's key, click and scroll events for the page each one
    /// goes to (K34), from the first page on. The events pass unchanged.
    pub(super) fn watch_input() {
        use objc2_app_kit::{NSEvent, NSEventMask};
        use std::ptr::NonNull;
        if INPUT_MONITOR.with(|m| m.borrow().is_some()) {
            return;
        }
        let block = block2::RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
            // SAFETY: AppKit hands the monitor a live event.
            super::note_input(unsafe { event.as_ref() });
            event.as_ptr()
        });
        let mask = NSEventMask::KeyDown
            | NSEventMask::LeftMouseDown
            | NSEventMask::RightMouseDown
            | NSEventMask::OtherMouseDown
            | NSEventMask::ScrollWheel;
        let monitor =
            unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &block) };
        INPUT_MONITOR.with(|m| *m.borrow_mut() = monitor);
    }

    define_class!(
        /// Clips a page to its pane. Flipped, so the page's frame is top-left
        /// based like GPUI's.
        #[unsafe(super(NSView))]
        #[name = "MonocodeBrowserClip"]
        #[thread_kind = MainThreadOnly]
        pub(super) struct BrowserClip;
        unsafe impl NSObjectProtocol for BrowserClip {}
        impl BrowserClip {
            #[unsafe(method(isFlipped))]
            fn flipped(&self) -> bool {
                true
            }
        }
    );
}

/// Windows and Linux get Chromium in phase 6 (context.md §12); until then
/// the pane says so instead of loading.
#[cfg(not(target_os = "macos"))]
mod monocode_cef {
    pub mod runtime {
        pub fn is_started() -> bool {
            false
        }
        pub fn start(_: &super::RuntimeConfig) -> Result<(), &'static str> {
            Err("the browser is not available on this platform yet")
        }
        pub const CLOSE_TIMEOUT: std::time::Duration = std::time::Duration::ZERO;
        pub fn keychain_usable() -> bool {
            true
        }
        pub fn shutdown(_: std::time::Duration) -> bool {
            false
        }
    }

    pub struct RuntimeConfig {
        pub framework_dir: std::path::PathBuf,
        pub helper: std::path::PathBuf,
        pub cache_root: std::path::PathBuf,
        pub mock_keychain: bool,
        pub locale: String,
        pub log_file: Option<std::path::PathBuf>,
    }

    #[allow(dead_code)]
    pub enum BrowserEvent {
        Address(String),
        PeekRequested(String),
        Title(String),
        Favicon(String),
        Loading {
            loading: bool,
            can_go_back: bool,
            can_go_forward: bool,
        },
        Progress(f64),
        LoadFailed {
            url: String,
            code: i32,
            text: String,
        },
        PopupRequested {
            url: String,
            user_gesture: bool,
            foreground: bool,
        },
        PopupOpened {
            id: u64,
            url: String,
            foreground: bool,
        },
        CloseRequested,
        Download(Download),
        Auth(AuthRequest),
        Dialog(JsDialog),
        DialogsReset,
        Closed,
        RenderProcessGone,
        FindResult {
            count: i32,
            active_ordinal: i32,
            final_update: bool,
        },
        Focused,
        GrabAt {
            x: i32,
            y: i32,
        },
        PermissionRequested(PermissionRequest),
        PermissionGone(u64),
        CertificateError(CertificateRequest),
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PermissionAnswer {
        Allow,
        Block,
        Dismiss,
    }
    pub struct PermissionRequest {
        pub id: u64,
        pub origin: String,
        pub permissions: Vec<&'static str>,
    }
    impl PermissionRequest {
        pub fn answer(&self, _: PermissionAnswer) {}
        pub fn detached(id: u64, origin: &str, permissions: Vec<&'static str>) -> Self {
            PermissionRequest {
                id,
                origin: origin.to_owned(),
                permissions,
            }
        }
    }
    pub struct CertificateRequest {
        pub url: String,
        pub code: i32,
        pub fingerprint: String,
    }
    impl CertificateRequest {
        pub fn proceed(&self) {}
        pub fn cancel(&self) {}
        pub fn detached(url: &str, code: i32, fingerprint: &str) -> Self {
            CertificateRequest {
                url: url.to_owned(),
                code,
                fingerprint: fingerprint.to_owned(),
            }
        }
    }
    pub fn reset_site_permission(_: &Profile, _: &str, _: &str) {}

    #[derive(Clone, Copy, Debug, Default, PartialEq)]
    pub struct Frame {
        pub x: f64,
        pub y: f64,
        pub width: f64,
        pub height: f64,
    }

    const UNAVAILABLE: &str = "the browser is not available on this platform yet";

    #[derive(Clone, Debug, Default, PartialEq)]
    pub enum Profile {
        #[default]
        Default,
        Isolated(String),
        Ephemeral(String),
    }
    impl Profile {
        pub fn for_project(path: &str) -> Self {
            Profile::Isolated(path.to_owned())
        }
    }
    pub fn forget_profile(_: &Profile) {}

    pub type DevToolsSink = Box<dyn Fn(Option<&[u8]>)>;
    pub struct DevToolsAttachment;

    #[derive(Clone, Debug, Default, PartialEq)]
    pub struct CreateOptions {
        pub profile: Profile,
    }

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum DownloadState {
        InProgress,
        Complete,
        Canceled,
        Failed,
    }

    #[derive(Clone, Debug, PartialEq)]
    pub struct Download {
        pub id: u32,
        pub path: std::path::PathBuf,
        pub received: i64,
        pub total: Option<i64>,
        pub state: DownloadState,
    }
    impl Download {
        pub fn name(&self) -> String {
            String::new()
        }
        pub fn fraction(&self) -> Option<f64> {
            None
        }
    }
    pub fn cancel_download(_: u32) {}
    pub fn take_popup(_: u64) -> Option<()> {
        None
    }
    pub struct DownloadInto;

    pub struct AuthChallenge {
        pub host: String,
        pub port: u16,
        pub realm: String,
        pub proxy: bool,
    }
    pub struct AuthRequest {
        pub challenge: AuthChallenge,
    }
    impl AuthRequest {
        pub fn sign_in(&self, _: &str, _: &str) {}
        pub fn cancel(&self) {}
    }

    pub enum DialogKind {
        Alert,
        Confirm,
        Prompt(String),
        BeforeUnload { reload: bool },
    }
    pub struct JsDialog {
        pub kind: DialogKind,
        pub origin: String,
        pub message: String,
    }
    impl JsDialog {
        pub fn detached(kind: DialogKind, origin: &str, message: &str) -> Self {
            JsDialog {
                kind,
                origin: origin.to_owned(),
                message: message.to_owned(),
            }
        }
        pub fn accept(&self, _: Option<&str>) {}
        pub fn decline(&self) {}
    }

    /// Never created: [`runtime::start`] always fails here.
    pub struct BrowserView;
    impl BrowserView {
        pub fn create(
            _: *mut std::ffi::c_void,
            _: Frame,
            _: &str,
        ) -> Result<(Self, async_channel::Receiver<BrowserEvent>), &'static str> {
            Err(UNAVAILABLE)
        }
        pub fn create_with(
            parent: *mut std::ffi::c_void,
            frame: Frame,
            url: &str,
            _: &CreateOptions,
        ) -> Result<(Self, async_channel::Receiver<BrowserEvent>), &'static str> {
            Self::create(parent, frame, url)
        }
        pub fn download_next_into(&self, _: std::path::PathBuf) -> DownloadInto {
            DownloadInto
        }
        pub fn devtools_attach(&self, _: DevToolsSink) -> Option<DevToolsAttachment> {
            None
        }
        pub fn devtools_send(&self, _: &[u8]) -> bool {
            false
        }
        pub fn show_dev_tools(&self) {}
        pub fn close_dev_tools(&self) {}
        pub fn has_dev_tools(&self) -> bool {
            false
        }
        pub fn capture(&self, _: impl FnOnce(Result<Vec<u8>, String>) + 'static) {}
        pub fn set_frame(&self, _: Frame) {}
        pub fn set_visible(&self, _: bool) {}
        pub fn load_url(&self, _: &str) {}
        pub fn go_back(&self) {}
        pub fn go_forward(&self) {}
        pub fn reload(&self) {}
        pub fn stop(&self) {}
        pub fn set_focus(&self, _: bool) {}
        pub fn reload_ignore_cache(&self) {}
        pub fn find(&self, _: &str, _: bool, _: bool, _: bool) {}
        pub fn stop_finding(&self, _: bool) {}
        pub fn set_zoom_level(&self, _: f64) {}
        pub fn zoom_level(&self) -> f64 {
            0.
        }
        pub fn set_audio_muted(&self, _: bool) {}
        pub fn set_peek_host(&self, _: Option<String>) {}
        pub fn is_audio_muted(&self) -> bool {
            false
        }
        pub fn print(&self) {}
        pub fn edit(&self, _: EditCommand) {}
        pub fn close(&self) {}
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum EditCommand {
        Undo,
        Redo,
        Cut,
        Copy,
        Paste,
        SelectAll,
    }
}

#[cfg(test)]
mod overlay_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_placed_in_points_the_interface_scale_makes_of_its_layout() {
        let at = |x: f32, y: f32, w: f32, h: f32| Bounds {
            origin: gpui::point(px(x), px(y)),
            size: gpui::size(px(w), px(h)),
        };
        // Docked DevTools' page, 482 px tall in GPUI's layout at the default
        // 90% interface scale: 433.8 points, which is the 434 CSS pixels its
        // `innerHeight` says. Not a gap (phase-3-done.md).
        let page = at(200., 100., 1000., 482.);
        let (clip, frame) = native_frame(page, page, 0.9);
        assert!((f32::from(clip.size.height) - 433.8).abs() < 0.01);
        assert!((frame.height - 433.8).abs() < 0.01);
        assert_eq!((frame.x, frame.y), (0., 0.));
        // Cut by a mask from above, the page keeps its size inside its clip.
        let (clip, frame) = native_frame(page, at(200., 150., 1000., 432.), 1.);
        assert_eq!(f32::from(clip.size.height), 432.);
        assert_eq!((frame.y, frame.height), (-50., 482.));
    }

    #[test]
    fn typed_text_becomes_an_address_or_a_search() {
        let a = |s| address(s).unwrap();
        assert_eq!(a("https://example.com/x"), "https://example.com/x");
        assert_eq!(a("  example.com "), "https://example.com");
        assert_eq!(a("docs.rs/gpui?x=1"), "https://docs.rs/gpui?x=1");
        assert_eq!(a("localhost:5173"), "http://localhost:5173");
        assert_eq!(a("127.0.0.1:8080/api"), "http://127.0.0.1:8080/api");
        assert_eq!(a("app.localhost"), "http://app.localhost");
        assert_eq!(a("about:blank"), "about:blank");
        assert_eq!(a("rust gpui"), "https://www.google.com/search?q=rust+gpui");
        assert_eq!(a("hello"), "https://www.google.com/search?q=hello");
        assert_eq!(a("a&b"), "https://www.google.com/search?q=a%26b");
        assert_eq!(address("   "), None);
        // A path on this machine opens as a file: URL; one not there is a search.
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        std::fs::write(base.join("my page.html"), "").unwrap();
        let typed = format!("{}/my page.html", base.display());
        let url = url::Url::from_file_path(base.join("my page.html")).unwrap();
        assert_eq!(address(&typed).as_deref(), Some(url.as_str()));
        assert_eq!(
            address(base.to_str().unwrap()),
            Some(format!("{}/", url::Url::from_file_path(&base).unwrap()))
        );
        assert!(
            address("/no/such/monocode/file.html")
                .unwrap()
                .starts_with("https://www.google.com/search?q=")
        );
        assert_eq!(page_title(url.as_str(), ""), "my page.html");
    }

    #[test]
    fn the_helper_is_the_bundle_without_a_suffix() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["X Helper (GPU)", "X Helper (Renderer)", "X Helper"] {
            let macos = dir.path().join(format!("{name}.app/Contents/MacOS"));
            std::fs::create_dir_all(&macos).unwrap();
            std::fs::write(macos.join(name), "").unwrap();
        }
        assert_eq!(
            find_helper(dir.path()),
            Some(dir.path().join("X Helper.app/Contents/MacOS/X Helper"))
        );
        assert_eq!(find_helper(&dir.path().join("missing")), None);
    }

    #[gpui::test]
    fn popups_ask_for_pages_and_downloads_are_listed_once(cx: &mut gpui::TestAppContext) {
        use monocode_cef::{BrowserEvent, Download, DownloadState};
        let page =
            cx.new(|cx| BrowserPage::new(String::new(), String::new(), 100, "/tmp".into(), cx));
        let asked = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            let asked = asked.clone();
            cx.subscribe(&page, move |_, request: &PageRequest, _| {
                asked.borrow_mut().push(request.clone())
            })
            .detach();
        });
        let download = |received, state| Download {
            id: 3,
            path: "/d/a.zip".into(),
            received,
            total: Some(10),
            state,
        };
        page.update(cx, |page, cx| {
            page.on_event(
                BrowserEvent::PopupRequested {
                    url: "https://a.test/".into(),
                    user_gesture: false,
                    foreground: false,
                },
                cx,
            );
            page.on_event(BrowserEvent::CloseRequested, cx);
            page.on_event(
                BrowserEvent::Download(download(0, DownloadState::InProgress)),
                cx,
            );
            page.on_event(
                BrowserEvent::Download(download(10, DownloadState::Complete)),
                cx,
            );
            assert_eq!(page.downloads, [download(10, DownloadState::Complete)]);
            assert_eq!(download_status(&page.downloads[0]), "10 B");
        });
        cx.run_until_parked();
        assert_eq!(
            *asked.borrow(),
            [
                PageRequest::Open {
                    url: "https://a.test/".into(),
                    foreground: false,
                    popup: None,
                },
                PageRequest::Close,
            ]
        );
    }

    #[test]
    fn download_sizes_read_like_a_browsers() {
        assert_eq!(human_bytes(0), "0 B");
        assert_eq!(human_bytes(999), "999 B");
        assert_eq!(human_bytes(1_500), "1.5 KB");
        assert_eq!(human_bytes(34_000_000), "34 MB");
        assert_eq!(human_bytes(2_100_000_000), "2.1 GB");
        assert_eq!(
            origin_host("https://example.com:8080/a?b"),
            "example.com:8080"
        );
        assert_eq!(origin_host(""), "");
    }

    #[test]
    fn zoom_steps_through_chromes_presets() {
        assert_eq!(zoom_step(100, 1), 110);
        assert_eq!(zoom_step(100, -1), 90);
        assert_eq!(zoom_step(150, 0), 100);
        assert_eq!(zoom_step(500, 1), 500);
        assert_eq!(zoom_step(25, -1), 25);
        // Between presets: another page set the host's level some other way.
        assert_eq!(zoom_step(120, 1), 125);
        assert_eq!(zoom_step(120, -1), 110);
        for percent in ZOOM_PRESETS {
            assert_eq!(zoom_percent(zoom_level(percent)), percent);
        }
        assert_eq!(zoom_level(100), 0.);
        assert!((zoom_level(120) - 1.).abs() < 1e-9);
    }

    #[test]
    fn the_find_bar_counts_matches_once_the_page_answers() {
        assert_eq!(find_status("", Some((3, 1))), None);
        assert_eq!(find_status("rust", None), None);
        assert_eq!(
            find_status("rust", Some((0, 0))).as_deref(),
            Some("No results")
        );
        assert_eq!(
            find_status("rust", Some((12, 3))).as_deref(),
            Some("3 of 12")
        );
        assert_eq!(
            find_status("rust", Some((12, 0))).as_deref(),
            Some("1 of 12")
        );
    }

    #[test]
    fn a_view_hides_unpainted_and_gives_way_under_an_overlay() {
        let at = |x: f32, y: f32, w: f32, h: f32| Bounds {
            origin: gpui::point(px(x), px(y)),
            size: gpui::size(px(w), px(h)),
        };
        let page = at(0., 40., 800., 600.);
        let menu = at(700., 30., 200., 100.);
        let elsewhere = at(900., 0., 50., 50.);
        assert_eq!(shown(true, page, &[], false), Placement::Shown);
        assert_eq!(shown(true, page, &[elsewhere], false), Placement::Shown);
        assert_eq!(
            shown(true, page, &[elsewhere, menu], false),
            Placement::Covered
        );
        assert_eq!(shown(false, page, &[], false), Placement::Hidden);
        assert_eq!(shown(false, page, &[menu], false), Placement::Hidden);
        assert_eq!(
            shown(true, at(0., 0., 0., 100.), &[], false),
            Placement::Hidden
        );
    }

    #[test]
    fn a_page_an_agent_holds_draws_out_of_the_window_instead_of_hiding() {
        let page = Bounds {
            origin: gpui::point(px(0.), px(40.)),
            size: gpui::size(px(800.), px(600.)),
        };
        // Not painted (its tab is not in front): away, but drawing.
        assert_eq!(shown(false, page, &[], true), Placement::Away);
        assert_eq!(shown(true, Bounds::default(), &[], true), Placement::Away);
        // Shown or covered as before while its tab is in front.
        assert_eq!(shown(true, page, &[], true), Placement::Shown);
        assert_eq!(shown(true, page, &[page], true), Placement::Covered);
    }

    #[test]
    fn keeping_a_page_drawn_moves_only_a_hidden_one_and_lets_go_of_it() {
        use Placement::*;
        for seen in [true, false] {
            assert_eq!(kept_placement(Hidden, true, seen), Some(Away));
            assert_eq!(kept_placement(Away, false, seen), Some(Hidden));
            assert_eq!(kept_placement(Covered, true, seen), None);
            assert_eq!(kept_placement(Away, true, seen), None);
            assert_eq!(kept_placement(Hidden, false, seen), None);
            for placement in [Shown, Covered] {
                assert_eq!(kept_placement(placement, false, seen), None);
            }
        }
        // A page its tab shows stays where the tab draws it, unless its
        // window is off screen: Chromium would pause it there.
        assert_eq!(kept_placement(Shown, true, true), None);
        assert_eq!(kept_placement(Shown, true, false), Some(Away));
        // Without a view there is nothing to move.
        let host = Host::<NoView>::with_shared(Rc::default());
        host.keep(true);
        assert_eq!(host.shown.get(), Hidden);
    }

    #[gpui::test]
    fn a_lease_keeps_the_page_drawn_until_a_grace_after_the_last_goes(
        cx: &mut gpui::TestAppContext,
    ) {
        let page =
            cx.new(|cx| BrowserPage::new(String::new(), String::new(), 100, "/tmp".into(), cx));
        let leases = page.read_with(cx, |page, _| page.host.shared.clone());
        let (first, second) = cx.update(|cx| {
            let page = page.read(cx);
            (page.keep_drawn(cx), page.keep_drawn(cx))
        });
        assert_eq!(leases.leases.get(), 2);
        drop(first);
        drop(second);
        assert_eq!(leases.leases.get(), 0);
        // The host learns it after the grace; a new lease in between wins.
        let again = cx.update(|cx| page.read(cx).keep_drawn(cx));
        cx.executor().advance_clock(KEEP_DRAWN_GRACE * 2);
        cx.run_until_parked();
        assert_eq!(leases.leases.get(), 1);
        drop(again);
    }

    #[gpui::test]
    fn the_toolbar_shows_an_agents_screen_size_and_resets_it(cx: &mut gpui::TestAppContext) {
        let (page, cx) = cx.add_window_view(|_, cx| {
            BrowserPage::new(
                "https://a.test/".into(),
                String::new(),
                100,
                "/tmp".into(),
                cx,
            )
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("browser-agent-viewport").is_none());
        page.update(cx, |page, cx| {
            page.set_agent_viewport(-7, Some("390×844 at 3×, mobile, touch".into()), cx)
        });
        cx.run_until_parked();
        let badge = cx
            .debug_bounds("browser-agent-viewport")
            .expect("the screen size shows");
        cx.simulate_click(badge.center(), Default::default());
        cx.run_until_parked();
        assert!(page.read_with(cx, |page, _| page.agent_viewport.is_none()));
        assert!(cx.debug_bounds("browser-agent-viewport").is_none());
    }

    #[test]
    fn a_kept_page_ends_after_its_agent_leaves_it_unused() {
        let since = Instant::now();
        let half = since + KEPT_VISIBLE_IDLE / 2;
        let full = since + KEPT_VISIBLE_IDLE;
        assert!(!kept_visible_idle(since, None, half));
        assert!(kept_visible_idle(since, None, full));
        // Each use counts from then; one from before it was kept does not.
        assert!(!kept_visible_idle(since, Some(half), full));
        let later = half + KEPT_VISIBLE_IDLE;
        assert!(kept_visible_idle(since, Some(half), later));
        let before = since - Duration::from_secs(1);
        assert!(kept_visible_idle(since, Some(before), full));
    }

    #[gpui::test]
    fn an_agent_keeps_a_page_visible_until_it_lets_go(cx: &mut gpui::TestAppContext) {
        let page =
            cx.new(|cx| BrowserPage::new(String::new(), String::new(), 100, "/tmp".into(), cx));
        let shared = page.read_with(cx, |page, _| page.host.shared.clone());
        page.update(cx, |page, cx| page.keep_visible(true, cx));
        page.update(cx, |page, cx| page.keep_visible(true, cx));
        assert_eq!(shared.leases.get(), 1);
        assert!(page.read_with(cx, |page, _| page.kept_visible()));
        // Command leases come and go on top of it.
        let command = cx.update(|cx| page.read(cx).keep_drawn(cx));
        drop(command);
        cx.executor().advance_clock(KEEP_DRAWN_GRACE * 2);
        cx.run_until_parked();
        assert_eq!(shared.leases.get(), 1);
        page.update(cx, |page, cx| page.keep_visible(false, cx));
        assert_eq!(shared.leases.get(), 0);
        assert!(!page.read_with(cx, |page, _| page.kept_visible()));
    }

    #[test]
    fn the_user_is_active_for_two_seconds_after_input() {
        let now = Instant::now();
        assert!(!recent_input(None, now));
        assert!(recent_input(Some(now), now));
        assert!(recent_input(Some(now), now + Duration::from_millis(1_999)));
        assert!(!recent_input(Some(now), now + USER_ACTIVE));
        // A clock read before the input is no later than it.
        assert!(recent_input(Some(now + Duration::from_secs(1)), now));
    }

    #[gpui::test]
    fn a_page_reports_the_users_recent_input(cx: &mut gpui::TestAppContext) {
        let page =
            cx.new(|cx| BrowserPage::new(String::new(), String::new(), 100, "/tmp".into(), cx));
        page.read_with(cx, |page, _| {
            assert!(!page.user_active());
            page.note_user_input(Instant::now());
            assert!(page.user_active());
            if let Some(earlier) = Instant::now().checked_sub(USER_ACTIVE * 2) {
                page.note_user_input(earlier);
                assert!(!page.user_active());
            }
        });
    }

    #[gpui::test]
    fn an_agent_answers_a_dialog_and_its_modal_goes(cx: &mut gpui::TestAppContext) {
        use monocode_cef::{DialogKind, JsDialog};
        use monocode_core::browser::DialogKind as Kind;
        let page = cx.new(|cx| {
            BrowserPage::new(
                "https://a.test/".into(),
                String::new(),
                100,
                "/tmp".into(),
                cx,
            )
        });
        page.update(cx, |page, cx| {
            assert_eq!(page.js_dialog(), None);
            assert!(!page.answer_js_dialog(true, None, cx));
            page.push_dialog_for_test(
                JsDialog::detached(DialogKind::Prompt("x".into()), "https://a.test", "Name?"),
                cx,
            );
            page.push_dialog_for_test(
                JsDialog::detached(DialogKind::Confirm, "https://a.test", "Sure?"),
                cx,
            );
            assert_eq!(
                page.js_dialog(),
                Some(DialogInfo {
                    kind: Kind::Prompt,
                    message: "Name?".into(),
                    default_text: Some("x".into()),
                })
            );
            assert_eq!(page.prompt_fields.len(), 1);
            assert!(page.answer_js_dialog(true, Some("y"), cx));
            // The next one is in front, without a field.
            assert_eq!(page.js_dialog().unwrap().kind, Kind::Confirm);
            assert!(page.prompt_fields.is_empty());
            assert!(page.answer_js_dialog(false, None, cx));
            assert_eq!(page.js_dialog(), None);
            assert!(page.prompts.is_empty());
        });
    }

    #[test]
    fn what_the_docked_devtools_ask_for_is_not_the_pages() {
        use monocode_cef::{BrowserEvent, DialogKind, JsDialog};
        let popup = |url: &str, opened: bool| {
            let (url, foreground) = (url.to_owned(), true);
            if opened {
                BrowserEvent::PopupOpened {
                    id: 7,
                    url,
                    foreground,
                }
            } else {
                BrowserEvent::PopupRequested {
                    url,
                    user_gesture: true,
                    foreground,
                }
            }
        };
        // Links open as tabs of their own, without the popup's opener.
        for opened in [false, true] {
            assert_eq!(
                devtools_ask(&popup("https://developer.chrome.com/docs", opened)),
                DevToolsAsk::OpenTab {
                    url: "https://developer.chrome.com/docs".into(),
                    foreground: true,
                }
            );
            for url in [
                "devtools://devtools/x",
                "chrome://inspect",
                "javascript:1",
                "",
            ] {
                assert_eq!(
                    devtools_ask(&popup(url, opened)),
                    DevToolsAsk::Ignore,
                    "{url}"
                );
            }
        }
        let dialog = JsDialog::detached(DialogKind::Confirm, "devtools://devtools", "Sure?");
        assert_eq!(
            devtools_ask(&BrowserEvent::Dialog(dialog)),
            DevToolsAsk::Prompt
        );
        assert_eq!(devtools_ask(&BrowserEvent::Focused), DevToolsAsk::Focus);
        for event in [
            BrowserEvent::Closed,
            BrowserEvent::CloseRequested,
            BrowserEvent::RenderProcessGone,
        ] {
            assert_eq!(devtools_ask(&event), DevToolsAsk::Close);
        }
        assert_eq!(
            devtools_ask(&BrowserEvent::Title("DevTools".into())),
            DevToolsAsk::Ignore
        );
        // "Send to Agent" there sends what their Elements panel selected,
        // not what is under the pointer in them.
        assert_eq!(
            devtools_ask(&BrowserEvent::GrabAt { x: 4, y: 9 }),
            DevToolsAsk::GrabSelected
        );
        // No dock-side menu: the frontend is not told it can dock.
        assert!(!devtools_frontend_url("127.0.0.1:1/t", "A", Panel::Elements).contains("can_dock"));
    }

    #[gpui::test]
    fn devtools_dialogs_are_neither_the_pages_nor_the_agents(cx: &mut gpui::TestAppContext) {
        use monocode_cef::{DialogKind, JsDialog};
        let page = cx.new(|cx| {
            BrowserPage::new(
                "https://a.test/".into(),
                String::new(),
                100,
                "/tmp".into(),
                cx,
            )
        });
        page.update(cx, |page, cx| {
            let dialog = JsDialog::detached(DialogKind::Confirm, "devtools://devtools", "Clear?");
            page.push_prompt(PagePrompt::DevTools(dialog), cx);
            assert_eq!(page.js_dialog(), None);
            assert!(!page.answer_js_dialog(true, None, cx));
            // The page navigating leaves them; DevTools closing takes them.
            page.on_page_event(monocode_cef::BrowserEvent::DialogsReset, cx);
            assert_eq!(page.prompts.len(), 1);
            page.close_docked_dev_tools(cx);
            assert!(page.prompts.is_empty());
        });
    }

    #[gpui::test]
    fn the_docked_devtools_state_is_kept_for_the_pane(cx: &mut gpui::TestAppContext) {
        let page = cx.new(|cx| {
            BrowserPage::new(
                "https://a.test/".into(),
                String::new(),
                100,
                "/tmp".into(),
                cx,
            )
        });
        let changes = Rc::new(Cell::new(0));
        let counted = changes.clone();
        cx.update(|cx| {
            cx.subscribe(&page, move |_, _: &PageChanged, _| {
                counted.set(counted.get() + 1)
            })
            .detach()
        });
        page.update(cx, |page, cx| {
            assert_eq!(page.dev_tools_saved(), (false, 0));
            // Restored open: kept open until they can open, even before.
            page.restore_dev_tools(true, 320);
            assert_eq!(page.dev_tools_saved(), (true, 320));
            // No DevTools agent yet: they wait.
            page.restore_dev_tools_now(cx);
            assert!(page.devtools.is_none());
            assert_eq!(page.dev_tools_saved(), (true, 320));
            // The user's toggle decides from then on, and is saved.
            page.set_devtools_wanted(true, cx);
            page.devtools_restore = false;
            page.set_devtools_wanted(false, cx);
            assert_eq!(page.dev_tools_saved(), (false, 320));
            // A drag's end saves the height.
            page.devtools_drag = Some((0., 320.));
            page.end_divider_drag(cx);
        });
        cx.run_until_parked();
        assert_eq!(changes.get(), 3);
    }

    /// Docked DevTools still loading (no view, no channel), at `side`.
    fn docked_at(side: DockSide) -> DockedDevTools {
        DockedDevTools {
            host: Host::with_shared(Rc::default()),
            url: None,
            side,
            channel: None,
            inspect: false,
            focus: false,
        }
    }

    #[gpui::test]
    fn devtools_commands_toggle_and_wait_for_the_frontend(cx: &mut gpui::TestAppContext) {
        let page = cx.new(|cx| {
            BrowserPage::new(
                "https://a.test/".into(),
                String::new(),
                100,
                "/tmp".into(),
                cx,
            )
        });
        page.update(cx, |page, cx| {
            // No page view yet: nothing opens, nothing is saved.
            for command in [
                DevToolsCommand::Toggle,
                DevToolsCommand::Elements,
                DevToolsCommand::Console,
                DevToolsCommand::Network,
            ] {
                page.run_dev_tools(command, cx);
                assert!(page.devtools.is_none());
            }
            page.dock_dev_tools(DockSide::Left, cx);
            assert!(page.devtools.is_none());
            assert_eq!(page.dev_tools_saved(), (false, 0));
            assert_eq!(page.dev_tools_side(), None);
            // Open and loading: a panel command waits for the frontend,
            // which then takes the keyboard (and picks for Inspect).
            page.devtools = Some(docked_at(DockSide::Right));
            page.devtools_wanted = true;
            page.run_dev_tools(DevToolsCommand::Console, cx);
            let docked = page.devtools.as_ref().unwrap();
            assert!(docked.focus && !docked.inspect);
            page.run_dev_tools(DevToolsCommand::Elements, cx);
            assert!(page.devtools.as_ref().unwrap().inspect);
            assert_eq!(page.dev_tools_side(), Some(DockSide::Right));
            // The toggle closes them, for the pane too.
            page.run_dev_tools(DevToolsCommand::Toggle, cx);
            assert!(page.devtools.is_none());
            assert_eq!(page.dev_tools_saved(), (false, 0));
        });
    }

    #[gpui::test]
    fn devtools_move_sides_and_the_next_open_where_they_were_put(cx: &mut gpui::TestAppContext) {
        let page = cx.new(|cx| {
            BrowserPage::new(
                "https://a.test/".into(),
                String::new(),
                100,
                "/tmp".into(),
                cx,
            )
        });
        let changes = Rc::new(Cell::new(0));
        let counted = changes.clone();
        cx.update(|cx| {
            cx.subscribe(&page, move |_, _: &PageChanged, _| {
                counted.set(counted.get() + 1)
            })
            .detach()
        });
        page.update(cx, |page, cx| {
            assert_eq!(devtools::last_side(), DockSide::Right);
            page.devtools = Some(docked_at(DockSide::Right));
            page.devtools_height = 300;
            // Right to left: still a width, kept.
            page.dock_dev_tools(DockSide::Left, cx);
            assert_eq!(page.dev_tools_side(), Some(DockSide::Left));
            assert_eq!(page.devtools_height, 300);
            assert_eq!(devtools::last_side(), DockSide::Left);
            // Below: a height now, from the default third.
            page.dock_dev_tools(DockSide::Bottom, cx);
            assert_eq!(page.dev_tools_side(), Some(DockSide::Bottom));
            assert_eq!(page.devtools_height, 0);
            assert_eq!(devtools::last_side(), DockSide::Bottom);
            // A window of their own: the docked ones close.
            page.devtools_wanted = true;
            page.dock_dev_tools(DockSide::Undocked, cx);
            assert!(page.devtools.is_none());
            assert_eq!(page.dev_tools_saved(), (false, 0));
            assert_eq!(devtools::last_side(), DockSide::Undocked);
            devtools::set_last_side(DockSide::Right);
        });
        cx.run_until_parked();
        // The reset size, and closing for the pane.
        assert_eq!(changes.get(), 2);
    }

    #[gpui::test]
    fn view_source_opens_the_pages_source_in_a_new_tab(cx: &mut gpui::TestAppContext) {
        let page = cx.new(|cx| {
            BrowserPage::new(
                "https://a.test/x".into(),
                String::new(),
                100,
                "/tmp".into(),
                cx,
            )
        });
        let asked = Rc::new(RefCell::new(Vec::new()));
        let kept = asked.clone();
        cx.update(|cx| {
            cx.subscribe(&page, move |_, request: &PageRequest, _| {
                kept.borrow_mut().push(request.clone())
            })
            .detach()
        });
        page.update(cx, |page, cx| {
            page.view_source(cx);
            page.url = "about:blank".into();
            page.view_source(cx);
        });
        cx.run_until_parked();
        assert_eq!(
            *asked.borrow(),
            vec![PageRequest::Open {
                url: "view-source:https://a.test/x".into(),
                foreground: true,
                popup: None,
            }]
        );
    }

    struct NoView;
    impl NativeView for NoView {
        fn set_frame(&self, _: monocode_cef::Frame) {}
        fn set_visible(&self, _: bool) {}
        fn capture(&self, _: Box<dyn FnOnce(Result<Vec<u8>, String>)>) {}
    }

    #[gpui::test]
    fn a_snapshot_gives_its_texture_back_when_replaced_or_released(cx: &mut gpui::TestAppContext) {
        let image = || {
            let frame = image::Frame::new(image::RgbaImage::from_pixel(2, 2, image::Rgba([9; 4])));
            Arc::new(RenderImage::new(vec![frame]))
        };
        let (first, second) = (image(), image());
        let host = Host::<NoView>::with_shared(Rc::default());
        host.shown.set(Placement::Covered);
        let window = cx.add_empty_window();
        let draw = |window: &mut gpui::VisualTestContext| {
            let host = host.clone();
            window.draw(
                gpui::point(px(0.), px(0.)),
                gpui::size(px(20.), px(20.)),
                |_, _| {
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| host.paint_snapshot(bounds, window),
                    )
                    .size_full()
                    .into_any_element()
                },
            );
        };
        // Outside any window's update, as captures land and pages go.
        let app = |window: &mut gpui::VisualTestContext, f: &dyn Fn(&mut App)| {
            let app: &gpui::TestAppContext = window;
            app.update(f);
        };
        let in_atlas = |window: &mut gpui::VisualTestContext, image: &Arc<RenderImage>| {
            window.update(|window, _| window.has_image_atlas_entry(image))
        };

        app(window, &|cx| {
            host.set_snapshot(Some(first.clone()), None, cx)
        });
        draw(window);
        assert!(in_atlas(window, &first));
        // Painting it again reuses the texture.
        draw(window);
        assert!(in_atlas(window, &first));

        app(window, &|cx| {
            host.set_snapshot(Some(second.clone()), None, cx)
        });
        assert!(!in_atlas(window, &first));
        draw(window);
        assert!(in_atlas(window, &second));

        app(window, &|cx| host.release(cx));
        assert!(!in_atlas(window, &second));
        // A capture that lands after the page went is dropped.
        app(window, &|cx| host.set_snapshot(Some(image()), None, cx));
        assert!(host.snapshot.borrow().is_none());
    }

    #[test]
    fn a_page_is_titled_by_its_title_then_its_host() {
        assert_eq!(page_title("https://example.com/a", "Example"), "Example");
        assert_eq!(page_title("https://example.com/a", " "), "example.com");
        assert_eq!(page_title("http://localhost:5173/", ""), "localhost:5173");
        assert_eq!(page_title("", ""), "Browser");
    }
}
