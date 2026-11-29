//! What the agent tools and the external CDP endpoint need from the app
//! (context.md §6, K21–K42). The native app implements these over its
//! browser pages; the tests over fakes.
//!
//! Main thread only: nothing here is `Send`, and every future runs on the
//! app's foreground executor.

use std::{any::Any, rc::Rc, time::Duration};

use futures_util::future::LocalBoxFuture;

use super::{cdp::CdpClient, control::UserControl, log::PageLog};

/// A page's id: the app's pane id, stable for the page's life and never
/// given to another page during the app's run (context.md §3.1 item 1).
pub type PageId = i64;

/// Whose calls these are: an agent session and its project (K21).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Scope {
    pub session: i64,
    /// The project's folder (the session summary's `cwd`, not a worktree).
    pub project: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PageInfo {
    pub id: PageId,
    pub url: String,
    pub title: String,
    pub loading: bool,
    /// The user can see it now (its tab is the selected one of a shown group).
    pub shown: bool,
    /// An agent opened it (`browser_tab_open`, or `Target.createTarget`).
    pub by_agent: bool,
    /// It browses with a throwaway in-memory profile (K22).
    pub isolated: bool,
    /// Memory Saver closed it to free memory (K64); any command loads it
    /// again first.
    pub discarded: bool,
    /// An agent keeps it visible to itself while it is out of sight
    /// ([`Page::keep_visible`]).
    pub kept_visible: bool,
    /// Where the page sits in Browser mode's sidebar ("Today", "Pinned",
    /// "Pinned › Work › Docs", "Favorites"), with " · split" when it shares
    /// a Split View; `None` outside Browser mode.
    pub place: Option<String>,
}

/// What `browser_tabs_organize` does to Browser mode's sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TabsAction {
    Close,
    Archive,
    Pin,
    Unpin,
    Favorite,
    Unfavorite,
    /// A custom title for the tab.
    Rename(String),
    ResetName,
    /// A pinned folder path, segments separated by "/"; missing folders are created.
    MoveToFolder(String),
    MoveToToday,
    /// Shows the pages side by side in one Split View (2–4 pages).
    Split,
    Unsplit,
    Undo,
    Redo,
}

/// A Layer as agents see it (copilot-and-layers.md §5): CSS, JS and hidden
/// elements the app applies to every page of its site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerInfo {
    pub id: u64,
    pub name: String,
    /// The site's host ("www.youtube.com").
    pub domain: String,
    pub enabled: bool,
    pub css: String,
    pub javascript: String,
    /// CSS selectors of elements the Layer hides.
    pub hide: Vec<String>,
    /// The last error its JavaScript threw on a page since it was last
    /// saved or changed, with the page's address.
    pub last_error: Option<String>,
    /// How many earlier versions it keeps (`LayerChange::Revert`).
    pub versions: u32,
}

/// What an agent proposes for a Layer: a new one (`id` none) or a new
/// version of one (`id`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LayerDraft {
    pub id: Option<u64>,
    pub name: String,
    pub css: String,
    pub javascript: String,
    pub hide: Vec<String>,
}

/// What `browser_layer_change` does to a saved Layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerChange {
    Enable,
    Disable,
    Remove,
    /// Brings back its previous version, as a new version.
    Revert,
}

/// A page watch (`browser_watch`, copilot-and-layers.md §8): an Automation
/// that checks `url` on a schedule and tells the user when `what` changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchSpec {
    /// An http(s) URL.
    pub url: String,
    /// What to look for, in the user's words ("the price drops below 500").
    pub what: String,
    pub every: WatchEvery,
    /// When it checks, local time (hour, minute): for an hourly watch only
    /// the minute counts. `None`: the app picks.
    pub at: Option<(u8, u8)>,
    /// A weekly watch's day, 0 Sunday … 6 Saturday. `None`: the app picks.
    pub day: Option<u8>,
    /// The Automation's name; empty: the app names it after the site.
    pub name: String,
    /// Check once now, so the first scheduled check has a value to compare.
    pub check_now: bool,
}

/// How often a page watch checks: the schedules Automations have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchEvery {
    Hourly,
    Daily,
    Weekdays,
    Weekly,
}

impl WatchEvery {
    /// The Automation schedule kind.
    pub fn id(self) -> &'static str {
        match self {
            WatchEvery::Hourly => "hourly",
            WatchEvery::Daily => "daily",
            WatchEvery::Weekdays => "weekdays",
            WatchEvery::Weekly => "weekly",
        }
    }

    pub fn parse(text: &str) -> Option<WatchEvery> {
        match text.trim().to_ascii_lowercase().as_str() {
            "hourly" | "hour" => Some(WatchEvery::Hourly),
            "daily" | "day" => Some(WatchEvery::Daily),
            "weekdays" | "weekday" => Some(WatchEvery::Weekdays),
            "weekly" | "week" => Some(WatchEvery::Weekly),
            _ => None,
        }
    }
}

/// A saved page watch as agents see it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchInfo {
    /// The Automation's id.
    pub id: String,
    pub name: String,
    pub url: String,
    pub what: String,
    /// When it checks, as the Automations view says it ("Hourly at :05").
    pub schedule: String,
    pub enabled: bool,
    /// Unix ms.
    pub next_run_at: i64,
    /// Unix ms.
    pub last_run_at: Option<i64>,
    /// "succeeded", "failed", "running", …
    pub last_status: Option<String>,
    pub last_error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogKind {
    Alert,
    Confirm,
    Prompt,
    BeforeUnload,
}

/// A JavaScript dialog the page is waiting on.
#[derive(Clone, Debug, PartialEq)]
pub struct DialogInfo {
    pub kind: DialogKind,
    pub message: String,
    /// `prompt`'s default text.
    pub default_text: Option<String>,
}

pub trait Page {
    fn info(&self) -> PageInfo;

    /// The page's CDP multiplexer; `None` while its browser does not exist
    /// yet (a restored tab not shown yet, K20) or is gone.
    fn cdp(&self) -> Option<Rc<CdpClient>>;

    /// The page's console and network log, kept from its first load (K36).
    fn log(&self) -> Option<Rc<PageLog>>;

    /// Makes sure the page's browser exists (a restored tab loads now, in the
    /// background). Resolves once [`Page::cdp`] is `Some`, or with why not.
    fn ensure_loaded(&self) -> LocalBoxFuture<'static, Result<(), String>>;

    /// While the returned lease lives, the page keeps drawing even when the
    /// user does not see it: the app moves its view out of the window instead
    /// of hiding it (K23), so screenshots and layout keep working.
    fn keep_drawn(&self) -> Box<dyn Any>;

    /// While on, the page keeps drawing out of sight between commands too,
    /// as under a [`Page::keep_drawn`] lease: to itself it is visible
    /// (`document.visibilityState` "visible", timers and animation frames
    /// at full speed), so a page that polls or counts keeps doing so. The
    /// app turns it off when the page closes or its agent leaves it unused
    /// for long. False when this page cannot.
    fn keep_visible(&self, keep: bool) -> bool {
        let _ = keep;
        false
    }

    /// An agent gave the page an emulated screen (`browser_resize`), as
    /// "390×844 at 3×, mobile, touch", or took it back (`None`): the app
    /// shows it, so the user knows why the page looks narrow.
    fn viewport_changed(&self, viewport: Option<String>) {
        let _ = viewport;
    }

    /// The app told the page a moment ago that it shows again (it was
    /// hidden, or its window is off screen): the page may not know yet, so
    /// commands wait for `document.visibilityState` to say "visible".
    fn just_shown(&self) -> bool {
        false
    }

    /// The JavaScript dialog the page waits on, if any (K24 `browser_dialog`).
    fn dialog(&self) -> Option<DialogInfo>;

    /// Answers [`Page::dialog`]; false when there is none.
    fn answer_dialog(&self, accept: bool, text: Option<&str>) -> bool;

    /// The user gave the page input in the last 2 seconds (K34). Superseded
    /// by [`Page::user_control`] (K48); kept until the tools move over.
    fn user_active(&self) -> bool;

    /// Whether the user holds control of the page (K48, [`super::ControlState`]);
    /// the agent's input tools then answer `browser_user_control`.
    fn user_control(&self) -> Option<UserControl> {
        None
    }

    /// `scope`'s agent sent the page a command now (K47): the app shows its
    /// badge and label until [`super::control::AGENT_ACTIVE`] after the last.
    fn agent_used(&self, scope: &Scope) {
        let _ = scope;
    }

    /// The next download this page starts goes into `dir` (inside the
    /// project, K51) instead of `~/Downloads`, without the user's download
    /// list asking anything. Resolves with the finished file's path, or why
    /// it failed or was cancelled; waits as long as the download takes, so
    /// callers bound it with a timer (`browser_download`, K50).
    fn expect_download(
        &self,
        dir: std::path::PathBuf,
    ) -> LocalBoxFuture<'static, Result<std::path::PathBuf, String>> {
        let _ = dir;
        Box::pin(async { Err("this page cannot take downloads into a folder".to_owned()) })
    }

    /// What became of the page's recent permission requests, oldest first
    /// (K63). Agents never answer them.
    fn permission_notes(&self) -> Vec<super::sites::PermissionNote> {
        Vec::new()
    }

    /// The permission prompt the page shows the user now, if any.
    fn waiting_permission(&self) -> Option<super::sites::PermissionNote> {
        None
    }

    /// The certificate error that stopped the page's last navigation, while
    /// the page shows its warning (K62).
    fn cert_error(&self) -> Option<super::sites::CertBlock> {
        None
    }

    /// The saved logins of the page's site, with their passwords, for
    /// `browser_fill_login` (K57): the tools fill them and never answer
    /// with a password. `Err` says why there are none to use (a throwaway
    /// profile, the vault locked, the password manager off).
    fn saved_logins(&self) -> Result<Vec<super::passwords::Credential>, String> {
        Err("this page has no saved passwords".to_owned())
    }

    /// The saved login of `username` was filled (its use is counted).
    fn login_used(&self, username: &str) {
        let _ = username;
    }

    /// Passwords no answer about this page may show (K57): the site's
    /// saved ones, and those the user signed in with here. Every tool's
    /// answer has them masked.
    fn secrets(&self) -> Vec<String> {
        Vec::new()
    }
    /// What became of the page's recent passkey requests, oldest first
    /// (K58): each start and end.
    fn passkey_notes(&self) -> Vec<super::passkeys::PasskeyNote> {
        Vec::new()
    }

    /// The passkey request the page waits on now, if any.
    fn pending_passkey(&self) -> Option<super::passkeys::PasskeyNote> {
        None
    }

    /// Cancels the passkey requests the page waits on, as the user's
    /// "cancel" would. Resolves with whether there was one.
    fn cancel_passkey(&self) -> LocalBoxFuture<'static, bool> {
        Box::pin(async { false })
    }
}

pub trait Host {
    /// Whether Chromium runs; tools start it on demand through
    /// [`Host::open`] or [`Page::ensure_loaded`].
    fn engine_started(&self) -> bool;

    /// The pages `scope` may use (K21): browser pages of its project, and
    /// those its session opened.
    fn pages(&self, scope: &Scope) -> Vec<Rc<dyn Page>>;

    fn page(&self, scope: &Scope, id: PageId) -> Option<Rc<dyn Page>> {
        self.pages(scope).into_iter().find(|p| p.info().id == id)
    }

    /// Opens `url` as a new tab for `scope`'s session, in the background
    /// (K39), in the project's profile or a throwaway one (K22). Resolves
    /// once the page's CDP client exists.
    fn open(
        &self,
        scope: &Scope,
        url: &str,
        isolated: bool,
    ) -> LocalBoxFuture<'static, Result<Rc<dyn Page>, String>>;

    /// Closes a page of `scope`; false when it has no such page.
    fn close(&self, scope: &Scope, id: PageId) -> bool;

    /// Shows a page of `scope` to the user (selects its tab).
    fn show(&self, scope: &Scope, id: PageId) -> bool;

    /// A timer on the app's executor.
    fn sleep(&self, duration: Duration) -> LocalBoxFuture<'static, ()>;

    /// Visits of `scope`'s project matching `query`, newest first (K65).
    /// The host fills in the project: an agent never sees another one's.
    fn history(
        &self,
        scope: &Scope,
        query: &super::history::Query,
    ) -> Result<Vec<super::history::Visit>, String> {
        let _ = (scope, query);
        Err("there is no browsing history here".to_owned())
    }

    /// Applies `action` to `pages` (none for Undo/Redo) in Browser mode's
    /// sidebar; answers with what changed, for the agent.
    fn organize(
        &self,
        scope: &Scope,
        action: &TabsAction,
        pages: &[PageId],
    ) -> Result<String, String> {
        let _ = (scope, action, pages);
        Err("there is no Browser mode sidebar here".to_owned())
    }

    /// Whether `scope` may only read: tools that change pages or tabs answer
    /// `browser_read_only`.
    fn read_only(&self, scope: &Scope) -> bool {
        let _ = scope;
        false
    }

    /// The Layers of `domain`'s site, or every Layer when `None`.
    fn layers(&self, scope: &Scope, domain: Option<&str>) -> Result<Vec<LayerInfo>, String> {
        let _ = (scope, domain);
        Err("there are no Layers here".to_owned())
    }

    /// Shows `draft` on page `page` now, without saving it (it replaces the
    /// page's previous preview); `None` takes the preview away. Answers what
    /// happened (e.g. JS errors).
    fn layer_preview(
        &self,
        scope: &Scope,
        page: PageId,
        draft: Option<&LayerDraft>,
    ) -> LocalBoxFuture<'static, Result<String, String>> {
        let _ = (scope, page, draft);
        Box::pin(async { Err("there are no Layers here".to_owned()) })
    }

    /// Saves `draft` as a Layer of page `page`'s site (or a new version of
    /// Layer `draft.id`), on for every page of the site from now on.
    fn layer_save(
        &self,
        scope: &Scope,
        page: PageId,
        draft: &LayerDraft,
    ) -> Result<LayerInfo, String> {
        let _ = (scope, page, draft);
        Err("there are no Layers here".to_owned())
    }

    /// Turns Layer `id` on or off, removes it or brings back its previous
    /// version; answers what changed.
    fn layer_change(&self, scope: &Scope, id: u64, change: LayerChange) -> Result<String, String> {
        let _ = (scope, id, change);
        Err("there are no Layers here".to_owned())
    }

    /// Saves a page watch of `scope`'s project as an Automation (and starts
    /// its first check when `spec.check_now`); answers the saved watch.
    fn watch_create(&self, scope: &Scope, spec: &WatchSpec) -> Result<WatchInfo, String> {
        let _ = (scope, spec);
        Err("page watches are not available here".to_owned())
    }

    /// The page watches of `scope`'s project, newest first.
    fn watches(&self, scope: &Scope) -> Result<Vec<WatchInfo>, String> {
        let _ = scope;
        Err("page watches are not available here".to_owned())
    }

    /// Deletes page watch `id` of `scope`'s project; answers what it removed.
    fn watch_remove(&self, scope: &Scope, id: &str) -> Result<WatchInfo, String> {
        let _ = (scope, id);
        Err("page watches are not available here".to_owned())
    }
}
