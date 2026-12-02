//! Where plugin views live (ui.md §1, contribution-points.md §12–§13):
//! modes (`AppMode::Plugin`), right-panel tabs, dock tabs and title tabs.
//!
//! - The modes and panels of every loaded plugin are interned in a
//!   process-wide registry, so `AppMode` stays a small `Copy` enum
//!   ([`PluginModeId`] indexes the registry). What is saved is always the
//!   string `plugin:<key>/<id>`, never the index.
//! - Each placed view is wrapped in a [`view::SurfaceView`]: its key context
//!   `plugin:<key>/<contribution>`, its focus, and the plugin commands its
//!   keys run ([`keys`]).
//! - The shell calls [`frame`] once a frame. Right after the frame, every
//!   placed view is shown or hidden by whether it was drawn, so a mode
//!   switched away from, a panel tab behind another and a title tab in the
//!   back of its group are all hidden the same way.
//! - Records ([`store`]): `plugins.modePins` (pinned modes and their slots),
//!   `plugins.keepWarm.<key>` ("stop when hidden") and
//!   `plugins.viewState.<key>/<contribution>` (what modes and panels saved).
//!   Title tabs keep theirs in `Workspace::plugin_tabs`.

pub(crate) mod keys;
mod modes;
pub(crate) mod settings;
mod store;
mod view;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{LazyLock, Mutex, RwLock};

use gpui::{
    AnyElement, App, AppContext, Context, Entity, Global, IntoElement, ParentElement, Styled,
    Window, div, px,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use socode_plugins::contributions::PanelArea;

use super::Area;
use super::render::style::{FALLBACK_ICON, icon_path};
use crate::code_shell::dock::DockTabHandle;
use crate::modes::{AppMode, ModeBar};
use crate::shell::Shell;
use crate::theme::content;
use crate::workspace::{TitleTab, Workspace};

pub(crate) use modes::{
    mode_body, mode_tip, overflow_items, overflow_pick, rail_body, unavailable,
};
pub(crate) use store::Pin;
use view::SurfaceView;

/// How every contribution id is written: `plugin:<key>/<id>`.
const PREFIX: &str = "plugin:";

// ---------------------------------------------------------------------------
// The registry

/// What a contribution is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Mode,
    Right,
    Dock,
    Tab,
}

impl Kind {
    fn area(self) -> Area {
        match self {
            Kind::Mode => Area::Mode,
            Kind::Right => Area::Right,
            Kind::Dock => Area::Dock,
            Kind::Tab => Area::Tab,
        }
    }
}

/// One mode or panel of a plugin, as last loaded. Strings are interned for
/// the life of the process; there are few of them.
#[derive(Clone, Copy, Debug)]
struct Entry {
    /// `plugin:<key>/<contribution>`.
    id: &'static str,
    key: &'static str,
    contribution: &'static str,
    kind: Kind,
    title: &'static str,
    /// An icon path of the app's set.
    icon: &'static str,
    /// The plugin's name.
    plugin: &'static str,
    /// Its plugin is loaded, on, and runs a worker.
    available: bool,
    /// A mode that draws its own rail (`modes[].sidebar`).
    sidebar: bool,
    /// Its plugin is in the list at all (on or off).
    installed: bool,
}

static REGISTRY: LazyLock<RwLock<Vec<Entry>>> = LazyLock::new(Default::default);

fn leak(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

/// `plugin:<key>/<contribution>` as its key and contribution id.
fn split(id: &str) -> Option<(&str, &str)> {
    let rest = id.strip_prefix(PREFIX)?;
    let (key, contribution) = rest.rsplit_once('/')?;
    (!key.is_empty() && !contribution.is_empty()).then_some((key, contribution))
}

/// The registry index of `id`, added (unavailable, titled by its id) when
/// it is new. `None` for a string that is not a contribution id.
fn intern(id: &str, kind: Kind) -> Option<u32> {
    split(id)?;
    let mut registry = REGISTRY.write().unwrap_or_else(|e| e.into_inner());
    if let Some(ix) = registry.iter().position(|e| e.id == id) {
        return Some(ix as u32);
    }
    let id: &'static str = leak(id);
    let (key, contribution) = split(id)?;
    registry.push(Entry {
        id,
        key,
        contribution,
        kind,
        title: contribution,
        icon: FALLBACK_ICON,
        plugin: key,
        available: false,
        installed: false,
        sidebar: false,
    });
    Some((registry.len() - 1) as u32)
}

fn entry(ix: u32) -> Option<Entry> {
    let registry = REGISTRY.read().unwrap_or_else(|e| e.into_inner());
    registry.get(ix as usize).copied()
}

fn find(id: &str) -> Option<(u32, Entry)> {
    let registry = REGISTRY.read().unwrap_or_else(|e| e.into_inner());
    let ix = registry.iter().position(|e| e.id == id)?;
    Some((ix as u32, registry[ix]))
}

fn entries() -> Vec<(u32, Entry)> {
    let registry = REGISTRY.read().unwrap_or_else(|e| e.into_inner());
    registry
        .iter()
        .enumerate()
        .map(|(ix, e)| (ix as u32, *e))
        .collect()
}

/// A plugin's mode in `AppMode`: an index into the registry, `Copy` like
/// the built-in modes. Saved as its `plugin:<key>/<id>` string.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PluginModeId(u32);

impl PluginModeId {
    /// The mode `plugin:<key>/<id>`, known or not.
    pub(crate) fn intern(id: &str) -> Option<Self> {
        intern(id, Kind::Mode).map(Self)
    }

    fn entry(self) -> Option<Entry> {
        entry(self.0)
    }

    /// `plugin:<key>/<id>`.
    pub(crate) fn id(self) -> &'static str {
        self.entry().map_or(PREFIX, |e| e.id)
    }

    pub(crate) fn title(self) -> &'static str {
        self.entry().map_or("Plugin", |e| e.title)
    }

    pub(crate) fn icon(self) -> &'static str {
        self.entry().map_or(FALLBACK_ICON, |e| e.icon)
    }

    pub(crate) fn key(self) -> &'static str {
        self.entry().map_or("", |e| e.key)
    }

    /// Its plugin is on and can draw it.
    pub(crate) fn available(self) -> bool {
        self.entry().is_some_and(|e| e.available)
    }

    /// Why it cannot be shown, when it cannot.
    pub(crate) fn missing(self) -> Option<&'static str> {
        match self.entry() {
            Some(e) if e.available => None,
            Some(e) if e.installed => Some("Turned off"),
            _ => Some("Not installed"),
        }
    }
}

impl Serialize for PluginModeId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.id())
    }
}

impl<'de> Deserialize<'de> for PluginModeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::intern(&text).ok_or_else(|| serde::de::Error::custom("not a plugin mode"))
    }
}

// ---------------------------------------------------------------------------
// Modes, as the shell asks

/// Plugin modes the mode bar can show (their plugin is on).
pub(crate) fn available_modes() -> Vec<AppMode> {
    entries()
        .into_iter()
        .filter(|(_, e)| e.kind == Kind::Mode && e.available)
        .map(|(ix, _)| AppMode::Plugin(PluginModeId(ix)))
        .collect()
}

/// `plugin:<key>/<id>` as a mode, if it is one the registry knows.
pub(crate) fn mode_from_id(id: &str) -> Option<AppMode> {
    let (ix, entry) = find(id)?;
    (entry.kind == Kind::Mode).then_some(AppMode::Plugin(PluginModeId(ix)))
}

/// Whether the window may switch to `mode`: a plugin's mode only while its
/// plugin is on.
pub(crate) fn can_enter(mode: AppMode) -> bool {
    match mode {
        AppMode::Plugin(id) => id.available(),
        _ => true,
    }
}

/// The window switched to plugin mode `id`: its view opens (once) and
/// takes the keyboard.
pub(crate) fn entered(id: PluginModeId, window: &mut Window, cx: &mut App) {
    if let Some(surface) = ensure_mode(id, cx) {
        let focus = surface.read(cx).focus.clone();
        window.focus(&focus, cx);
    }
}

/// Switches the window to `id` (pinned or not).
fn open_mode(id: PluginModeId, window: &mut Window, cx: &mut App) {
    if !id.available() {
        crate::code_shell::context::notice(
            format!("{} is not available: its plugin is off.", id.title()),
            window,
            cx,
        );
        return;
    }
    crate::code_shell::with_shell(window, cx, |shell, window, cx| {
        shell.plugin_set_mode(AppMode::Plugin(id), window, cx)
    });
}

// ---------------------------------------------------------------------------
// Placed views

/// Whether a plugin's worker stays running because one of its modes was
/// opened (see `plugin_workers::is_resident`).
pub(crate) fn keeps_running(key: &str) -> bool {
    WARM.lock().is_ok_and(|warm| warm.contains(key))
}

/// Plugins whose worker stays: a mode of theirs was opened, and they keep
/// running when hidden (or the mode is on screen).
static WARM: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

thread_local! {
    /// The views drawn since the shell's last frame began, by view id.
    static DRAWN: RefCell<HashSet<String>> = RefCell::new(HashSet::new());
}

#[derive(Default)]
struct Surfaces {
    modes: HashMap<PluginModeId, Entity<SurfaceView>>,
    /// The rails of modes that draw their own.
    sidebars: HashMap<PluginModeId, Entity<SurfaceView>>,
    right: HashMap<&'static str, Entity<SurfaceView>>,
    dock: HashMap<&'static str, (Entity<SurfaceView>, DockTabHandle)>,
    /// Title tabs, by pane.
    tabs: HashMap<i64, Entity<SurfaceView>>,
    records: store::Records,
    /// The palette's commands are registered.
    registered: bool,
}
impl Global for Surfaces {}

impl Surfaces {
    fn all(&self) -> Vec<Entity<SurfaceView>> {
        (self.modes.values().cloned())
            .chain(self.sidebars.values().cloned())
            .chain(self.right.values().cloned())
            .chain(self.dock.values().map(|(view, _)| view.clone()))
            .chain(self.tabs.values().cloned())
            .collect()
    }

    fn any(&self) -> bool {
        !(self.modes.is_empty()
            && self.sidebars.is_empty()
            && self.right.is_empty()
            && self.dock.is_empty())
            || !self.tabs.is_empty()
    }
}

/// A new view of `entry` in its area, wrapped for its surface.
fn new_surface(entry: &Entry, cx: &mut App) -> Entity<SurfaceView> {
    new_surface_in(entry, entry.kind.area(), cx)
}

fn new_surface_in(entry: &Entry, area: Area, cx: &mut App) -> Entity<SurfaceView> {
    let view = super::open(entry.key, entry.contribution, area, cx);
    let surface = entry.id;
    cx.new(|cx| SurfaceView::new(view, surface, cx))
}

/// Closes the view inside `surface` (`view.close`).
fn close_surface(surface: &Entity<SurfaceView>, cx: &mut App) {
    let view = surface.read(cx).view.clone();
    super::close(&view, cx);
}

/// Plugin mode `id`'s view, opened the first time; `None` while its plugin
/// is off.
/// The rail view of mode `id`, opened once, if the mode draws its own.
pub(crate) fn ensure_sidebar(id: PluginModeId, cx: &mut App) -> Option<Entity<SurfaceView>> {
    let entry = id.entry().filter(|e| e.available && e.sidebar)?;
    if let Some(surface) = cx.try_global::<Surfaces>().and_then(|s| s.sidebars.get(&id)) {
        return Some(surface.clone());
    }
    let surface = new_surface_in(&entry, Area::Sidebar, cx);
    cx.default_global::<Surfaces>()
        .sidebars
        .insert(id, surface.clone());
    Some(surface)
}

fn ensure_mode(id: PluginModeId, cx: &mut App) -> Option<Entity<SurfaceView>> {
    let entry = id.entry().filter(|e| e.available)?;
    if let Some(surface) = cx.try_global::<Surfaces>().and_then(|s| s.modes.get(&id)) {
        return Some(surface.clone());
    }
    let surface = new_surface(&entry, cx);
    cx.default_global::<Surfaces>()
        .modes
        .insert(id, surface.clone());
    update_warm(cx);
    Some(surface)
}

/// What a surface shows when its plugin cannot draw it.
fn placeholder(text: String) -> AnyElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .p_4()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(content(0.5))
        .child(text)
        .into_any_element()
}

/// "Launchpad is not installed", for a contribution whose plugin is gone.
fn missing_text(title: &str, installed: bool) -> String {
    if installed {
        format!("{title} is not available: its plugin is turned off.")
    } else {
        format!("{title} is not installed.")
    }
}

// ---------------------------------------------------------------------------
// Panels

/// Opens (or shows again) the panel or mode at registry index `ix`.
/// Opens `key`'s mode or panel `contribution` as the user would from the
/// palette (`plugin open`).
pub(crate) fn open_contribution(
    key: &str,
    contribution: &str,
    window: &mut Window,
    cx: &mut App,
) -> Result<&'static str, String> {
    let Some((ix, entry)) = entries()
        .into_iter()
        .find(|(_, e)| e.key == key && e.contribution == contribution)
    else {
        return Err(format!("{key} has no mode or panel \"{contribution}\""));
    };
    if !entry.available {
        return Err(missing_text(entry.title, entry.installed));
    }
    open_entry(ix, window, cx);
    Ok(match entry.kind {
        Kind::Mode => "mode",
        Kind::Right => "right",
        Kind::Dock => "dock",
        Kind::Tab => "tab",
    })
}

fn open_entry(ix: u32, window: &mut Window, cx: &mut App) {
    let Some(entry) = entry(ix) else {
        return;
    };
    if !entry.available {
        crate::code_shell::context::notice(missing_text(entry.title, entry.installed), window, cx);
        return;
    }
    match entry.kind {
        Kind::Mode => open_mode(PluginModeId(ix), window, cx),
        Kind::Right => open_right(&entry, window, cx),
        Kind::Dock => open_dock(&entry, window, cx),
        Kind::Tab => {
            let id = entry.id.to_owned();
            crate::code_shell::with_shell(window, cx, move |shell, window, cx| {
                shell.plugin_open_tab(id, window, cx)
            });
        }
    }
}

fn open_right(entry: &Entry, window: &mut Window, cx: &mut App) {
    use crate::code_shell::panel_tabs::{self, PanelTab};
    let id = entry.id;
    let open = cx
        .try_global::<Surfaces>()
        .is_some_and(|s| s.right.contains_key(id))
        && panel_tabs::is_shown(id, cx);
    if !open {
        let surface = new_surface(entry, cx);
        let focus = surface.read(cx).focus.clone();
        cx.default_global::<Surfaces>()
            .right
            .insert(id, surface.clone());
        panel_tabs::show(
            PanelTab {
                id,
                title: entry.title,
                icon: entry.icon,
                view: surface.into(),
                focus: Some(focus),
                closable: true,
                on_close: Some(Rc::new(move |cx: &mut App| panel_closed(id, cx))),
            },
            cx,
        );
    }
    panel_tabs::reveal(id, window, cx);
}

fn open_dock(entry: &Entry, window: &mut Window, cx: &mut App) {
    use crate::code_shell::dock::{self, DockTab};
    let id = entry.id;
    let open = cx
        .try_global::<Surfaces>()
        .and_then(|s| s.dock.get(id))
        .map(|(_, handle)| handle.clone())
        .filter(DockTabHandle::is_open);
    if let Some(handle) = open {
        handle.reveal(window, cx);
        return;
    }
    let surface = new_surface(entry, cx);
    let focus = surface.read(cx).focus.clone();
    let tab = DockTab {
        id: id.into(),
        title: entry.title.into(),
        icon: entry.icon,
        view: surface.clone().into(),
        focus: Some(focus),
        controls: None,
        checkout: crate::code_shell::context::focused_checkout(cx).unwrap_or_default(),
        on_close: Some(Box::new(move |cx: &mut App| panel_closed(id, cx))),
        on_placement: None,
        reveal: true,
    };
    match dock::add_tab(tab, window, cx) {
        Ok(handle) => {
            cx.default_global::<Surfaces>()
                .dock
                .insert(id, (surface, handle));
        }
        Err(error) => {
            close_surface(&surface, cx);
            crate::code_shell::context::notice(error, window, cx);
        }
    }
}

/// A right-panel or dock tab of a plugin closed: so does its view.
fn panel_closed(id: &'static str, cx: &mut App) {
    if !cx.has_global::<Surfaces>() {
        return;
    }
    let surfaces = cx.global_mut::<Surfaces>();
    let surface = (surfaces.right.remove(id)).or_else(|| surfaces.dock.remove(id).map(|(s, _)| s));
    if let Some(surface) = surface {
        close_surface(&surface, cx);
    }
}

// ---------------------------------------------------------------------------
// Title tabs

/// A plugin title tab as saved apart from the layout
/// (`Workspace::plugin_tabs`, by pane id): the workspace file never holds a
/// `TitleTab::Plugin`, so a build without plugin tabs still reads it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PluginTabRecord {
    /// `plugin:<key>/<panel id>`.
    pub mode: String,
    /// The scope (project and checkout) the tab opened in.
    pub scope: String,
    /// What the view last saved with `view.saveState`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<Value>,
}

/// After loading: plugin tabs go back among the view panes, before the
/// layout drops panes it does not know.
pub(crate) fn restore_tabs(workspace: &mut Workspace) {
    let records: Vec<(i64, PluginTabRecord)> = (workspace.plugin_tabs.iter())
        .map(|(pane, record)| (*pane, record.clone()))
        .collect();
    for (pane, record) in records {
        if pane >= 0 || split(&record.mode).is_none() || workspace.view_panes.contains_key(&pane) {
            workspace.plugin_tabs.remove(&pane);
            continue;
        }
        workspace
            .view_panes
            .insert(pane, TitleTab::Plugin(record.mode.clone()));
        if !record.scope.is_empty() {
            workspace.view_scopes.entry(pane).or_insert(record.scope);
        }
    }
}

/// Before writing the workspace: plugin tabs leave the view panes (their
/// records stay in `plugin_tabs`). Give the result to [`unstash_tabs`].
pub(crate) fn stash_tabs(workspace: &mut Workspace) -> Vec<(i64, TitleTab)> {
    let panes: Vec<(i64, String)> = (workspace.view_panes.iter())
        .filter_map(|(pane, tab)| match tab {
            TitleTab::Plugin(mode) => Some((*pane, mode.clone())),
            _ => None,
        })
        .collect();
    for (pane, mode) in &panes {
        let scope = workspace.view_scopes.get(pane).cloned().unwrap_or_default();
        let record = workspace.plugin_tabs.entry(*pane).or_default();
        record.mode = mode.clone();
        record.scope = scope;
    }
    workspace
        .plugin_tabs
        .retain(|pane, _| panes.iter().any(|(p, _)| p == pane));
    panes
        .into_iter()
        .filter_map(|(pane, _)| Some((pane, workspace.view_panes.remove(&pane)?)))
        .collect()
}

/// Puts back what [`stash_tabs`] took.
pub(crate) fn unstash_tabs(workspace: &mut Workspace, stashed: Vec<(i64, TitleTab)>) {
    workspace.view_panes.extend(stashed);
}

/// A plugin title tab's title and icon.
pub(crate) fn tab_face(mode: &str) -> (String, &'static str) {
    match find(mode) {
        Some((_, entry)) => (entry.title.to_owned(), entry.icon),
        None => (
            split(mode)
                .map_or("Plugin", |(_, contribution)| contribution)
                .to_owned(),
            FALLBACK_ICON,
        ),
    }
}

/// A plugin title tab's body: its view, or a placeholder when its plugin
/// is missing.
pub(crate) fn tab_body(pane: i64, mode: &str, workspace: &Workspace, cx: &mut App) -> AnyElement {
    let Some((_, entry)) = find(mode) else {
        let (title, _) = tab_face(mode);
        return placeholder(missing_text(&title, false));
    };
    if !entry.available {
        return placeholder(missing_text(entry.title, entry.installed));
    }
    let open = cx
        .try_global::<Surfaces>()
        .and_then(|s| s.tabs.get(&pane).cloned())
        .filter(|s| s.read(cx).surface == entry.id);
    let surface = match open {
        Some(surface) => surface,
        None => {
            // What the tab saved before the restart, unless a view of the
            // same panel saved something newer since.
            if let Some(state) = (workspace.plugin_tabs.get(&pane)).and_then(|r| r.state.clone()) {
                cx.default_global::<super::Views>()
                    .saved
                    .entry((entry.key.to_owned(), entry.contribution.to_owned()))
                    .or_insert(state);
            }
            // A mode shown in a tab is a tab to its plugin too.
            let surface = new_surface_in(&entry, Area::Tab, cx);
            cx.default_global::<Surfaces>()
                .tabs
                .insert(pane, surface.clone());
            surface
        }
    };
    surface.into_any_element()
}

/// Gives the keyboard to the plugin tab in `pane`. False when it has no
/// view (yet).
pub(crate) fn focus_tab(pane: i64, window: &mut Window, cx: &mut App) -> bool {
    let Some(surface) = cx
        .try_global::<Surfaces>()
        .and_then(|s| s.tabs.get(&pane).cloned())
    else {
        return false;
    };
    let focus = surface.read(cx).focus.clone();
    window.focus(&focus, cx);
    true
}

// ---------------------------------------------------------------------------
// Each frame

/// The shell's hook, once a frame (from `code_shell::frame`): the pinned
/// modes' record, the title tabs' records, and after the frame which views
/// are on screen.
pub(crate) fn frame(shell: &mut Shell, window: &mut Window, cx: &mut Context<Shell>) {
    DRAWN.with(|drawn| drawn.borrow_mut().clear());
    sync_pins(&mut shell.workspace.mode_bar, cx);
    sync_tabs(&mut shell.workspace, cx);
    if cx.try_global::<Surfaces>().is_some_and(Surfaces::any) {
        window.on_next_frame(|_, cx| after_frame(cx));
    }
}

/// The plugin modes the bar shows, with their 1-based slots.
fn pins_of(bar: &ModeBar) -> Vec<Pin> {
    (bar.shown.iter().enumerate())
        .filter_map(|(ix, mode)| match mode {
            AppMode::Plugin(id) => Some(Pin {
                slot: ix + 1,
                mode: id.id().to_owned(),
            }),
            _ => None,
        })
        .collect()
}

/// Puts the pinned modes of `pins` in their slots, and no other plugin
/// mode.
fn apply_pins(bar: &mut ModeBar, pins: &[Pin]) {
    bar.shown.retain(|mode| !matches!(mode, AppMode::Plugin(_)));
    let mut pins: Vec<&Pin> = pins.iter().collect();
    pins.sort_by_key(|pin| pin.slot);
    for pin in pins {
        let Some(id) = PluginModeId::intern(&pin.mode) else {
            continue;
        };
        let mode = AppMode::Plugin(id);
        if bar.shown.contains(&mode) || bar.shown.len() >= crate::modes::MAX_MODES {
            continue;
        }
        let at = pin.slot.saturating_sub(1).min(bar.shown.len());
        bar.shown.insert(at, mode);
    }
    bar.normalize();
}

/// Once the records are read, `plugins.modePins` sets the bar's plugin
/// modes; from then on the record follows the bar.
fn sync_pins(bar: &mut ModeBar, cx: &mut App) {
    let Some(surfaces) = cx.try_global::<Surfaces>() else {
        return;
    };
    let records = &surfaces.records;
    if !records.loaded {
        return;
    }
    if !records.pins_applied {
        let read = records.pins_read.clone();
        if let Some(pins) = read {
            apply_pins(bar, &pins);
        }
        let now = pins_of(bar);
        let surfaces = cx.global_mut::<Surfaces>();
        surfaces.records.pins_applied = true;
        surfaces.records.pins = now;
        return;
    }
    let now = pins_of(bar);
    if now != records.pins {
        cx.global_mut::<Surfaces>().records.pins = now.clone();
        store::write_pins(&now, cx);
    }
}

/// Title tabs: views of closed tabs close, and each tab's record follows
/// what its view saved.
fn sync_tabs(workspace: &mut Workspace, cx: &mut App) {
    let panes: Vec<(i64, String)> = (workspace.view_panes.iter())
        .filter_map(|(pane, tab)| match tab {
            TitleTab::Plugin(mode) => Some((*pane, mode.clone())),
            _ => None,
        })
        .collect();
    let gone: Vec<i64> = cx
        .try_global::<Surfaces>()
        .map(|s| {
            (s.tabs.iter())
                .filter(|(pane, surface)| {
                    let surface = surface.read(cx).surface;
                    !panes.iter().any(|(p, m)| p == *pane && m == surface)
                })
                .map(|(pane, _)| *pane)
                .collect()
        })
        .unwrap_or_default();
    for pane in gone {
        if let Some(surface) = cx.global_mut::<Surfaces>().tabs.remove(&pane) {
            close_surface(&surface, cx);
        }
    }
    let saved = cx.try_global::<super::Views>().map(|v| &v.saved);
    for (pane, mode) in &panes {
        let scope = workspace.view_scopes.get(pane).cloned().unwrap_or_default();
        let record = workspace.plugin_tabs.entry(*pane).or_default();
        if record.mode != *mode {
            record.mode = mode.clone();
        }
        if record.scope != scope {
            record.scope = scope;
        }
        let state = split(mode)
            .and_then(|(key, contribution)| saved?.get(&(key.to_owned(), contribution.to_owned())));
        if let Some(state) = state
            && record.state.as_ref() != Some(state)
        {
            record.state = Some(state.clone());
        }
    }
}

/// Right after a frame: each view is shown when it was drawn and hidden
/// when it was not; a shown view's stopped worker starts again.
fn after_frame(cx: &mut App) {
    let drawn = DRAWN.with(|drawn| drawn.borrow().clone());
    let all = cx
        .try_global::<Surfaces>()
        .map(Surfaces::all)
        .unwrap_or_default();
    for surface in all {
        let view = surface.read(cx).view.clone();
        let (id, key, visible) = {
            let v = view.read(cx);
            (v.id.clone(), v.key.clone(), v.visible)
        };
        let shown = drawn.contains(&id);
        if shown != visible {
            super::set_visible(&view, shown, cx);
            if shown && !crate::plugin_workers::running(&key, cx) {
                crate::plugin_workers::ensure(key, cx, |_, _| {});
            }
        }
    }
    update_warm(cx);
    store::save_view_states(cx);
}

/// Recomputes which plugins keep their worker for their modes.
fn update_warm(cx: &App) {
    let Some(surfaces) = cx.try_global::<Surfaces>() else {
        return;
    };
    let warm: HashSet<String> = (surfaces.modes.iter())
        .filter(|(id, surface)| {
            !surfaces.records.stop_when_hidden.contains(id.key())
                || surface.read(cx).view.read(cx).visible
        })
        .map(|(id, _)| id.key().to_owned())
        .collect();
    if let Ok(mut current) = WARM.lock()
        && *current != warm
    {
        *current = warm;
    }
}

// ---------------------------------------------------------------------------
// Plugins loaded

/// Registers the surfaces of loaded plugins (called after plugins load):
/// their modes and panels join the registry and the palette, and views of
/// plugins that went away close.
pub(crate) fn reconcile(cx: &mut App) {
    let Some(plugins) = cx.try_global::<crate::plugins::Plugins>() else {
        return;
    };
    struct Seen {
        id: String,
        kind: Kind,
        title: String,
        icon: String,
        plugin: String,
        available: bool,
        sidebar: bool,
    }
    let mut seen = Vec::new();
    for plugin in &plugins.list {
        let Some(manifest) = plugin.manifest() else {
            continue;
        };
        let available = plugin.active() && manifest.execution.has_worker();
        let key = plugin.key();
        for mode in &manifest.contributes.modes {
            seen.push(Seen {
                id: format!("{PREFIX}{key}/{}", mode.id),
                kind: Kind::Mode,
                title: mode.title.clone(),
                icon: mode.icon.clone(),
                plugin: manifest.name.clone(),
                available,
                sidebar: mode.sidebar,
            });
        }
        for panel in &manifest.contributes.panels {
            seen.push(Seen {
                id: format!("{PREFIX}{key}/{}", panel.id),
                kind: match panel.area {
                    PanelArea::Right => Kind::Right,
                    PanelArea::Dock => Kind::Dock,
                    PanelArea::Tab => Kind::Tab,
                },
                title: panel.title.clone(),
                icon: panel.icon.clone(),
                plugin: manifest.name.clone(),
                available,
                sidebar: false,
            });
        }
    }
    for item in &seen {
        let _ = intern(&item.id, item.kind);
    }
    {
        let mut registry = REGISTRY.write().unwrap_or_else(|e| e.into_inner());
        for entry in registry.iter_mut() {
            match seen.iter().find(|s| s.id == entry.id) {
                Some(item) => {
                    entry.kind = item.kind;
                    entry.available = item.available;
                    entry.sidebar = item.sidebar;
                    entry.installed = true;
                    if entry.title != item.title {
                        entry.title = leak(&item.title);
                    }
                    let icon = icon_path(&item.icon);
                    if entry.icon != icon {
                        entry.icon = icon;
                    }
                    if entry.plugin != item.plugin {
                        entry.plugin = leak(&item.plugin);
                    }
                }
                None => {
                    entry.available = false;
                    entry.installed = false;
                }
            }
        }
    }
    close_unavailable(cx);
    let first = !cx.try_global::<Surfaces>().is_some_and(|s| s.registered);
    if first {
        cx.default_global::<Surfaces>().registered = true;
        crate::code_shell::commands::register_commands("plugin-surfaces", |_, _| commands(), cx);
        store::load(cx);
    }
    update_warm(cx);
}

/// Views whose plugin went away or was turned off close; their surfaces
/// show placeholders (modes, title tabs) or go (panel tabs).
fn close_unavailable(cx: &mut App) {
    let Some(surfaces) = cx.try_global::<Surfaces>() else {
        return;
    };
    let gone = |id: &str| find(id).is_none_or(|(_, e)| !e.available);
    let modes: Vec<PluginModeId> = (surfaces.modes.keys().copied())
        .filter(|id| !id.available())
        .collect();
    let right: Vec<&'static str> = (surfaces.right.keys().copied())
        .filter(|id| gone(id))
        .collect();
    let dock: Vec<DockTabHandle> = (surfaces.dock.iter())
        .filter(|(id, _)| gone(id))
        .map(|(_, (_, handle))| handle.clone())
        .collect();
    let dock_ids: Vec<&'static str> = (surfaces.dock.keys().copied())
        .filter(|id| gone(id))
        .collect();
    let tabs: Vec<i64> = (surfaces.tabs.iter())
        .filter(|(_, surface)| gone(surface.read(cx).surface))
        .map(|(pane, _)| *pane)
        .collect();
    for id in modes {
        if let Some(surface) = cx.global_mut::<Surfaces>().modes.remove(&id) {
            close_surface(&surface, cx);
        }
        if let Some(surface) = cx.global_mut::<Surfaces>().sidebars.remove(&id) {
            close_surface(&surface, cx);
        }
    }
    for pane in tabs {
        if let Some(surface) = cx.global_mut::<Surfaces>().tabs.remove(&pane) {
            close_surface(&surface, cx);
        }
    }
    for id in right {
        // Its `on_close` closes the view.
        crate::code_shell::panel_tabs::remove(id, cx);
    }
    for handle in dock {
        let closed = crate::code_shell::in_window(cx, |window, cx| handle.close(window, cx));
        if closed.is_none() {
            break;
        }
    }
    // Tabs the dock could not close now still lose their view.
    for id in dock_ids {
        panel_closed(id, cx);
    }
}

/// The palette's entries: "<Plugin>: Open <title>" for every mode and
/// panel of a plugin that is on.
fn commands() -> Vec<crate::code_shell::commands::Command> {
    entries()
        .into_iter()
        .filter(|(_, e)| e.available)
        .map(|(ix, e)| {
            let subtitle = match e.kind {
                Kind::Mode => "Mode",
                Kind::Right => "Right panel",
                Kind::Dock => "Dock",
                Kind::Tab => "Tab",
            };
            crate::code_shell::commands::Command {
                title: format!("{}: Open {}", e.plugin, e.title).into(),
                subtitle: subtitle.into(),
                run: Rc::new(move |window: &mut Window, cx: &mut App| open_entry(ix, window, cx)),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_mode_is_saved_as_its_string_and_read_back() {
        let id = PluginModeId::intern("plugin:someone.launchpad/launchpad").unwrap();
        let mode = AppMode::Plugin(id);
        let text = serde_json::to_string(&mode).unwrap();
        assert_eq!(text, "\"plugin:someone.launchpad/launchpad\"");
        assert_eq!(serde_json::from_str::<AppMode>(&text).unwrap(), mode);
        assert_eq!(
            serde_json::from_str::<AppMode>("\"browser\"").unwrap(),
            AppMode::Browser
        );
        assert!(serde_json::from_str::<AppMode>("\"nothing\"").is_err());
        assert_eq!(id.missing(), Some("Not installed"));
    }

    #[test]
    fn pins_land_in_their_slots() {
        let mut bar = ModeBar::default();
        apply_pins(
            &mut bar,
            &[Pin {
                slot: 1,
                mode: "plugin:someone.ops/pods".into(),
            }],
        );
        assert!(matches!(bar.shown[0], AppMode::Plugin(_)));
        assert_eq!(pins_of(&bar)[0].mode, "plugin:someone.ops/pods");
        apply_pins(&mut bar, &[]);
        assert_eq!(bar.shown, vec![AppMode::Dev, AppMode::Browser]);
    }
}
