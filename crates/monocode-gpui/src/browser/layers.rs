//! Layers on pages (copilot-and-layers.md §5): the user's site
//! customizations (`socode_browser::boosts`, "Layers" in the UI), in every
//! browser page's documents.
//!
//! Each page's CDP client gets, in an isolated world of its own
//! ([`WORLD`]), one new-document script with the CSS of every enabled
//! Layer (a map by site) and the runtime that keeps it in place, and one
//! script per Layer with JavaScript, so that a Layer whose code does not
//! parse stops only itself. At document start the top frame of a matching
//! site gets one `<style data-socode-layer>` per Layer, kept as the last
//! children of the root (a page or a single-page app that removes or
//! outruns them gets them back); each Layer's JavaScript runs once after
//! DOMContentLoaded, with `window.socodeLayer.onNavigate`.
//!
//! A page gets the Layers of the profile of its own window's Browser mode
//! (the window whose shell holds it; [`refresh_all`], [`publish`]): each
//! window has its own. When they change, its pages' scripts are registered
//! again and the CSS changes in the documents at once; new or changed
//! JavaScript runs from the next load on. A preview ([`preview`]) shows a
//! draft on one document only.
//!
//! What a saved Layer's JavaScript throws (its body, its `onNavigate`
//! callbacks, and later errors of this world while it is the only Layer
//! that ran) reaches the app through a binding of the world ([`BINDING`]);
//! the last one of each Layer is kept until it is saved or changed
//! ([`last_error`]).

use super::*;
use gpui::EntityId;
use serde::Serialize;
use serde_json::{Value, json};
use socode_browser::boosts::{Boost, Boosts};

/// The Layers' world: apart from the page's own scripts, which can neither
/// see nor change it.
const WORLD: &str = "socode-layers";

/// The runtime, a function of the CSS map (`null`: just the runtime).
/// Installs itself once per document, in the top frame; returns it, or
/// `null` in a frame or a document it has nothing for.
const RUNTIME: &str = r#"((map) => {
  if (window.top !== window) return null;
  const g = globalThis;
  const web = location.protocol === "http:" || location.protocol === "https:";
  const list = map && web ? map[location.hostname] || [] : null;
  if (map && !web) return null;
  if (g.__socodeLayers) {
    if (list) g.__socodeLayers.apply(list);
    return g.__socodeLayers;
  }
  if (list && !list.length) return null;
  const s = { styles: new Map(), order: [], preview: null, hidden: null, navs: [], href: location.href,
    ran: new Set(), versions: new Map(), previewed: false, root: null, budget: 0, reset: 0, watching: false };
  // The app hears a saved Layer's errors (a preview's come back with it).
  const report = (id, error) => {
    if (id === null || id === undefined) return;
    try {
      const bind = g.socodeLayerError;
      if (typeof bind !== "function") return;
      const message = String((error && error.stack) || error).slice(0, 2000);
      bind(JSON.stringify({ id, version: s.versions.get(id) || 0, message, url: location.href,
        domain: location.hostname }));
    } catch (_) {}
  };
  const warn = (id, name, error) => {
    try { console.warn(`SOCode Layer "${name}":`, error); } catch (_) {}
    report(id, error);
  };
  const wanted = () => {
    const out = [];
    for (const id of s.order) if (id !== s.hidden) out.push(s.styles.get(id));
    if (s.preview) out.push(s.preview);
    return out;
  };
  const keep = () => {
    const root = document.documentElement;
    if (!root) return;
    if (s.root !== root) {
      s.root = root;
      observer.observe(root, { childList: true });
    }
    const want = wanted();
    for (const el of s.styles.values()) if (el.isConnected && !want.includes(el)) el.remove();
    let node = root.lastElementChild;
    let placed = true;
    for (let i = want.length - 1; i >= 0; i--) {
      if (node !== want[i]) { placed = false; break; }
      node = node.previousElementSibling;
    }
    if (placed) return;
    // A page that keeps fighting for the last place wins it for a while.
    if (s.budget++ > 200) return;
    if (!s.reset) s.reset = setTimeout(() => { s.budget = 0; s.reset = 0; }, 1000);
    for (const el of want) root.appendChild(el);
  };
  const observer = new MutationObserver(keep);
  observer.observe(document, { childList: true });
  const apply = (layers) => {
    const ids = [];
    for (const layer of layers) {
      let el = s.styles.get(layer.id);
      if (!el) {
        el = document.createElement("style");
        el.setAttribute("data-socode-layer", String(layer.id));
        s.styles.set(layer.id, el);
      }
      if (el.textContent !== layer.css) el.textContent = layer.css;
      ids.push(layer.id);
    }
    for (const [id, el] of s.styles) {
      if (!ids.includes(id)) { el.remove(); s.styles.delete(id); }
    }
    s.order = ids;
    keep();
  };
  const call = (id, name, cb) => {
    try { cb(location.href); } catch (error) { warn(id, name, error); }
  };
  const watch = () => {
    if (s.watching) return;
    s.watching = true;
    s.href = location.href;
    // The page's history.pushState is the main world's: look instead.
    const check = () => {
      if (location.href === s.href) return;
      s.href = location.href;
      for (const nav of s.navs) call(nav.id, nav.name, nav.cb);
    };
    addEventListener("popstate", check);
    addEventListener("hashchange", check);
    setInterval(check, 500);
  };
  const api = (id, name) => ({
    onNavigate(cb) {
      if (typeof cb !== "function") return;
      s.navs.push({ id, name, cb });
      watch();
      call(id, name, cb);
    },
  });
  // `id` null: a preview's run.
  const execute = (id, name, fn) => {
    const layer = api(id, name);
    g.socodeLayer = layer;
    if (id === null) s.previewed = true;
    try { fn.call(g, layer); return ""; } catch (error) { warn(id, name, error); return String((error && error.stack) || error); }
  };
  const run = (id, version, name, domain, fn) => {
    if (!web || location.hostname !== domain || s.ran.has(id)) return;
    s.ran.add(id);
    s.versions.set(id, version);
    const go = () => { execute(id, name, fn); };
    if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", go, { once: true });
    else go();
  };
  const preview = (css, replaces) => {
    if (s.preview) { s.preview.remove(); s.preview = null; }
    s.hidden = replaces;
    if (css) {
      const el = document.createElement("style");
      el.setAttribute("data-socode-layer-preview", "");
      el.textContent = css;
      s.preview = el;
    }
    keep();
    return "";
  };
  // An error out of a later callback (a timer, an event) of this world's
  // code: the Layer's when only one Layer ran here and no preview did.
  const stray = (error) => {
    if (s.ran.size !== 1 || s.previewed) return;
    for (const id of s.ran) report(id, error);
  };
  addEventListener("error", (event) => stray(event.error || event.message));
  addEventListener("unhandledrejection", (event) => stray(event.reason));
  const L = (g.__socodeLayers = { apply, run, preview, execute });
  if (list) apply(list);
  return L;
})"#;

/// One Layer in a page's scripts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Entry {
    id: u64,
    name: String,
    domain: String,
    version: u64,
    css: String,
    #[serde(skip)]
    javascript: String,
}

impl Entry {
    fn of(boost: &Boost) -> Self {
        Entry {
            id: boost.id.get(),
            name: boost.name.clone(),
            domain: boost.domain().to_owned(),
            version: boost.version(),
            css: boost.stylesheet(),
            javascript: boost.javascript.clone(),
        }
    }
}

/// The enabled Layers of a profile, in the order they run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Snapshot(Vec<Entry>);

impl Snapshot {
    pub(crate) fn of(boosts: &Boosts) -> Self {
        Snapshot(boosts.iter().filter(|b| b.enabled).map(Entry::of).collect())
    }

    /// `{site: [{id, name, domain, version, css}]}`, each site's in order.
    fn map(&self) -> Value {
        let mut map = serde_json::Map::new();
        for entry in &self.0 {
            let site = map
                .entry(entry.domain.clone())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Value::Array(list) = site {
                list.push(serde_json::to_value(entry).unwrap_or(Value::Null));
            }
        }
        Value::Object(map)
    }

    /// The CSS script, with the runtime.
    fn main_script(&self) -> String {
        format!("{RUNTIME}({});", self.map())
    }

    /// One script per Layer with JavaScript, in order.
    fn javascript_scripts(&self) -> Vec<String> {
        (self.0.iter())
            .filter(|entry| !entry.javascript.trim().is_empty())
            .map(|entry| {
                format!(
                    "(() => {{\n  if (window.top !== window || location.hostname !== {domain}) return;\n  \
                     const L = globalThis.__socodeLayers;\n  \
                     if (L) L.run({id}, {version}, {name}, {domain}, {function});\n}})();",
                    domain = js_string(&entry.domain),
                    id = entry.id,
                    version = entry.version,
                    name = js_string(&entry.name),
                    function = layer_function(&entry.javascript),
                )
            })
            .collect()
    }
}

/// A JavaScript string literal of `text`.
fn js_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".into())
}

/// A Layer's code as the body of a function of `socodeLayer`. The code is
/// the user's own and runs as code; on its own lines, so that a trailing
/// line comment cannot swallow the closing brace.
fn layer_function(javascript: &str) -> String {
    format!("function (socodeLayer) {{\n{javascript}\n}}")
}

/// A draft shown on one document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Preview {
    /// The saved Layer it is a new version of: hidden while previewed.
    pub replaces: Option<u64>,
    pub name: String,
    /// The draft's whole stylesheet (`Boost::stylesheet`).
    pub css: String,
    pub javascript: String,
}

/// The expression that shows `preview`'s CSS (none: takes the preview away).
fn preview_css_expression(preview: Option<&Preview>) -> String {
    let (css, replaces) = match preview {
        Some(p) => (
            js_string(&p.css),
            p.replaces.map_or("null".into(), |id| id.to_string()),
        ),
        None => ("null".into(), "null".into()),
    };
    format!(
        "(() => {{ const L = {RUNTIME}(null); return L ? L.preview({css}, {replaces}) : \"no document\"; }})()"
    )
}

/// The expression that runs `preview`'s JavaScript once, now.
fn preview_javascript_expression(preview: &Preview) -> String {
    format!(
        "(() => {{ const L = {RUNTIME}(null); return L ? L.execute(null, {name}, {function}) : \"no document\"; }})()",
        name = js_string(&preview.name),
        function = layer_function(&preview.javascript),
    )
}

/// A registered new-document script: its identifier once Chromium gives
/// it; one let go of before that is removed when it comes.
#[derive(Default)]
struct Slot {
    identifier: RefCell<Option<String>>,
    dropped: Cell<bool>,
}

/// The binding a Layer's JavaScript errors reach the app through, in
/// [`WORLD`] only: the page's own scripts cannot call it.
const BINDING: &str = "socodeLayerError";

/// The last error a saved Layer's JavaScript threw on a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LayerError {
    /// What it threw, with its stack when it had one.
    pub message: String,
    /// The page's address.
    pub url: String,
    pub at_ms: u64,
    /// The Layer's version that threw, and its site.
    version: u64,
    domain: String,
}

impl LayerError {
    /// One line for a person or an agent: the error and the page.
    pub(crate) fn summary(&self) -> String {
        let first = self.message.lines().next().unwrap_or("").trim();
        format!("{first} (on {})", self.url)
    }

    /// What the runtime's report says, if it is one.
    fn of_report(payload: &str, at_ms: u64) -> Option<(u64, Self)> {
        let report: Value = serde_json::from_str(payload).ok()?;
        let id = report["id"].as_u64()?;
        let text = |key: &str| report[key].as_str().unwrap_or("").to_owned();
        let error = LayerError {
            message: text("message"),
            url: text("url"),
            at_ms,
            version: report["version"].as_u64().unwrap_or(0),
            domain: text("domain"),
        };
        Some((id, error))
    }
}

/// A page's CDP client and its scripts.
struct Link {
    cdp: Weak<CdpClient>,
    scripts: RefCell<Vec<Rc<Slot>>>,
    registered: Cell<bool>,
    /// The shell of the window that holds the page, once known.
    owner: Cell<Option<EntityId>>,
    /// The Layers its scripts are of.
    shown: RefCell<Rc<Snapshot>>,
    /// Hears the Layers' errors.
    _errors: monocode_core::browser::Subscription,
}

impl Link {
    fn alive(&self) -> bool {
        self.cdp.upgrade().is_some_and(|cdp| !cdp.is_gone())
    }
}

#[derive(Default)]
struct State {
    executor: Option<ForegroundExecutor>,
    /// The app, for work that needs it later.
    app: Option<gpui::AsyncApp>,
    /// Work that came before the executor did.
    waiting: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = ()>>>>,
    /// Whether the windows were asked for their Layers.
    asked: bool,
    /// Whether a look at the windows is coming.
    resolving: bool,
    /// The front window's shell: its Layers go to pages no window holds.
    front: Option<EntityId>,
    /// Each window's Layers (its Browser mode profile's), by its shell.
    windows: HashMap<EntityId, Rc<Snapshot>>,
    /// The windows read last; a page of another one waits for a look.
    seen: Vec<WindowId>,
    pages: Vec<Rc<Link>>,
    /// The last error of each Layer, by its window's shell and its id.
    errors: HashMap<(EntityId, u64), LayerError>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

fn spawn(work: impl std::future::Future<Output = ()> + 'static) {
    let executor = STATE.with(|state| state.borrow().executor.clone());
    match executor {
        Some(executor) => executor.spawn(work).detach(),
        None => STATE.with(|state| state.borrow_mut().waiting.push(Box::pin(work))),
    }
}

/// The app's executor from now on (the latest app's, in tests that run one
/// after another on a thread).
fn take_executor(cx: &App) {
    let waiting = STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.executor = Some(cx.foreground_executor().clone());
        state.app = Some(cx.to_async());
        std::mem::take(&mut state.waiting)
    });
    for work in waiting {
        cx.foreground_executor().spawn(work).detach();
    }
}

/// Registers `source` on `cdp`'s documents from now on (and on the current
/// one when `now`).
fn add(cdp: &Rc<CdpClient>, source: String, now: bool) -> Rc<Slot> {
    let call = cdp.call(
        "Page.addScriptToEvaluateOnNewDocument",
        json!({"source": source, "worldName": WORLD, "runImmediately": now}),
        None,
    );
    let slot = Rc::new(Slot::default());
    let (kept, client) = (slot.clone(), Rc::downgrade(cdp));
    spawn(async move {
        let Ok(answer) = call.await else { return };
        let Some(identifier) = answer["identifier"].as_str() else {
            return;
        };
        if kept.dropped.get() {
            if let Some(cdp) = client.upgrade() {
                remove_script(&cdp, identifier);
            }
        } else {
            *kept.identifier.borrow_mut() = Some(identifier.to_owned());
        }
    });
    slot
}

fn remove_script(cdp: &CdpClient, identifier: &str) {
    drop(cdp.call(
        "Page.removeScriptToEvaluateOnNewDocument",
        json!({"identifier": identifier}),
        None,
    ));
}

/// Gives `link`'s page `layers`' scripts in place of the ones it had. The
/// first time, the current document runs them too; after that it changes
/// only its CSS, and new JavaScript waits for the next load.
fn register(link: &Link, layers: &Rc<Snapshot>) {
    let Some(cdp) = link.cdp.upgrade().filter(|cdp| !cdp.is_gone()) else {
        return;
    };
    let first = !link.registered.replace(true);
    *link.shown.borrow_mut() = layers.clone();
    for slot in link.scripts.take() {
        slot.dropped.set(true);
        if let Some(identifier) = slot.identifier.take() {
            remove_script(&cdp, &identifier);
        }
    }
    let mut scripts = vec![add(&cdp, layers.main_script(), true)];
    for source in layers.javascript_scripts() {
        scripts.push(add(&cdp, source, first));
    }
    *link.scripts.borrow_mut() = scripts;
}

/// The Layers `link`'s page should have: its window's, else the front
/// window's; `None` before any window was read.
fn wanted(state: &State, link: &Link) -> Option<Rc<Snapshot>> {
    (link.owner.get().and_then(|owner| state.windows.get(&owner)))
        .or_else(|| state.front.and_then(|front| state.windows.get(&front)))
        .or_else(|| state.windows.values().next())
        .cloned()
}

/// Gives every page whose Layers changed (or that has none yet) its own.
fn settle() {
    let work: Vec<(Rc<Link>, Rc<Snapshot>)> = STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.pages.retain(|link| link.alive());
        let state = &*state;
        (state.pages.iter())
            .filter_map(|link| {
                let want = wanted(state, link)?;
                let same = {
                    let shown = link.shown.borrow();
                    Rc::ptr_eq(&*shown, &want) || **shown == *want
                };
                (!link.registered.get() || !same).then(|| (link.clone(), want))
            })
            .collect()
    });
    for (link, layers) in work {
        register(&link, &layers);
    }
}

/// `window` holds the pages of `cdps` (and no other).
fn own(pages: &[Rc<Link>], window: EntityId, cdps: &[Rc<CdpClient>]) {
    for link in pages {
        let held = (link.cdp.upgrade()).is_some_and(|cdp| cdps.iter().any(|c| Rc::ptr_eq(c, &cdp)));
        if held {
            link.owner.set(Some(window));
        } else if link.owner.get() == Some(window) {
            link.owner.set(None);
        }
    }
}

/// Puts the Layers in `cdp`'s documents from now on, and reports their
/// JavaScript errors. Once per CDP client (`Host::attach_agent`).
pub(super) fn attach(cdp: &Rc<CdpClient>) {
    drop(cdp.call(
        "Runtime.addBinding",
        json!({"name": BINDING, "executionContextName": WORLD}),
        None,
    ));
    let link = Rc::new_cyclic(|weak: &Weak<Link>| {
        let weak = weak.clone();
        Link {
            cdp: Rc::downgrade(cdp),
            scripts: RefCell::default(),
            registered: Cell::new(false),
            owner: Cell::new(None),
            shown: RefCell::default(),
            _errors: cdp.subscribe(move |event| heard(&weak, event)),
        }
    });
    let now = STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.pages.retain(|link| link.alive());
        state.pages.push(link.clone());
        // One window, and no other came since it was read: the page is
        // its own. Else a look finds the page's window first.
        (state.windows.len() == 1 && !state.resolving)
            .then(|| state.windows.values().next().cloned())
            .flatten()
    });
    match now {
        Some(layers) => register(&link, &layers),
        None => resolve_soon(),
    }
}

/// An event of a page's client: a Layer's error, kept for its window.
fn heard(link: &Weak<Link>, event: &monocode_core::browser::CdpEvent) {
    if event.method != "Runtime.bindingCalled"
        || event.session_id.is_some()
        || event.params["name"].as_str() != Some(BINDING)
    {
        return;
    }
    let Some(link) = link.upgrade() else { return };
    let Some(payload) = event.params["payload"].as_str() else {
        return;
    };
    let Some((id, error)) = LayerError::of_report(payload, monocode_core::time::now_ms()) else {
        return;
    };
    let app = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let window = link.owner.get().or(state.front)?;
        let old = state.errors.insert((window, id), error.clone());
        // The badge shows a new error (one that comes again changes nothing).
        let new = old.is_none_or(|old| {
            (&old.message, &old.url, old.version) != (&error.message, &error.url, error.version)
        });
        new.then(|| state.app.clone()).flatten()
    });
    if let Some(app) = app {
        spawn(async move {
            app.update(|cx| cx.refresh_windows());
        });
    }
}

/// The last error Layer `boost` of the window of shell `window` threw on a
/// page since it was last saved or changed.
pub(crate) fn last_error(window: EntityId, boost: &Boost) -> Option<LayerError> {
    STATE.with(|state| {
        (state.borrow().errors.get(&(window, boost.id.get())))
            .filter(|error| error.version == boost.version() && error.domain == boost.domain())
            .cloned()
    })
}

/// Forgets Layer `id`'s error in the window of shell `window`.
pub(crate) fn clear_error(window: EntityId, id: u64) {
    STATE.with(|state| state.borrow_mut().errors.remove(&(window, id)));
}

/// The first page view of the run reads the Layers, and so does the first
/// of a window that was not read yet (from the windows, once the current
/// update is over).
pub(super) fn ensure_published(cx: &mut App) {
    take_executor(cx);
    let unseen = STATE.with(|state| {
        let state = state.borrow();
        (cx.windows().iter())
            .filter(|window| window.downcast::<crate::shell::Shell>().is_some())
            .any(|window| !state.seen.contains(&window.window_id()))
    });
    let ask = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let ask = !state.asked || (unseen && !state.resolving);
        state.asked = true;
        if unseen {
            // Until the look: the pages coming wait for it.
            state.resolving = true;
        }
        ask
    });
    if ask {
        cx.defer(|cx| {
            STATE.with(|state| state.borrow_mut().resolving = false);
            if !read_windows(cx) {
                STATE.with(|state| state.borrow_mut().asked = false);
            }
        });
    }
}

/// A look at the windows soon: which holds which page, and their Layers.
fn resolve_soon() {
    let app = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let app = state.app.clone()?;
        (!std::mem::replace(&mut state.resolving, true)).then_some(app)
    });
    let Some(app) = app else { return };
    spawn(async move {
        STATE.with(|state| state.borrow_mut().resolving = false);
        app.update(|cx| {
            read_windows(cx);
        });
    });
}

/// The pages of the window of shell `window` get `boosts`' Layers (its
/// Browser mode profile's), if they changed; `pages` are the CDP clients
/// of its pages. Safe inside the shell's update.
pub(crate) fn publish(window: EntityId, boosts: &Boosts, pages: &[Rc<CdpClient>], cx: &App) {
    take_executor(cx);
    publish_window(window, boosts, pages);
}

fn publish_window(window: EntityId, boosts: &Boosts, pages: &[Rc<CdpClient>]) {
    let layers = Snapshot::of(boosts);
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.asked = true;
        if state.front.is_none() {
            state.front = Some(window);
        }
        if state.windows.get(&window).is_none_or(|old| **old != layers) {
            state.windows.insert(window, Rc::new(layers));
        }
        own(&state.pages, window, pages);
        // A saved or changed Layer has a new version: its old error goes.
        state.errors.retain(|(shell, id), error| {
            *shell != window
                || boosts
                    .get(socode_browser::boosts::BoostId::new(*id))
                    .is_some_and(|boost| boost.version() == error.version)
        });
    });
    settle();
}

/// Every page gets the Layers of its window's Browser mode profile, once
/// the current update is over (so it is safe to call from anywhere, e.g.
/// after a toggle in the UI).
pub(crate) fn refresh_all(cx: &mut App) {
    take_executor(cx);
    cx.defer(|cx| {
        read_windows(cx);
    });
}

/// Reads every window's Layers and pages, then gives each page its own
/// window's; false when there is no window to read.
fn read_windows(cx: &App) -> bool {
    let front = cx.active_window().map(|window| window.window_id());
    let mut windows: Vec<_> = (cx.windows().into_iter())
        .filter_map(|window| window.downcast::<crate::shell::Shell>())
        .collect();
    windows.sort_by_key(|window| Some(window.window_id()) != front);
    let mut read = Vec::new();
    for window in &windows {
        // A window in the middle of an update cannot be read.
        let Ok(shell) = window.read(cx) else { continue };
        let Ok(entity) = window.entity(cx) else {
            continue;
        };
        let boosts = &shell.workspace.browse.model.active_user_profile().boosts;
        read.push((
            entity.entity_id(),
            Snapshot::of(boosts),
            shell.layer_pages(cx),
        ));
    }
    if read.is_empty() {
        return false;
    }
    take_executor(cx);
    STATE.with(|state| {
        let mut guard = state.borrow_mut();
        let state = &mut *guard;
        state.asked = true;
        state.seen = windows.iter().map(|window| window.window_id()).collect();
        state.front = read.first().map(|(shell, ..)| *shell);
        state
            .windows
            .retain(|shell, _| read.iter().any(|(id, ..)| id == shell));
        for link in &state.pages {
            link.owner.set(None);
        }
        for (shell, layers, pages) in read {
            if state.windows.get(&shell).is_none_or(|old| **old != layers) {
                state.windows.insert(shell, Rc::new(layers));
            }
            own(&state.pages, shell, &pages);
        }
        let windows = &state.windows;
        (state.errors).retain(|(shell, _), _| windows.contains_key(shell));
    });
    settle();
    true
}

/// Evaluates `expression` in the Layers' world of `cdp`'s top document.
async fn evaluate(cdp: &CdpClient, expression: String) -> Result<Value, String> {
    let tree = (cdp.call("Page.getFrameTree", json!({}), None).await)
        .map_err(|e| format!("the page did not answer: {e}"))?;
    let frame = tree["frameTree"]["frame"]["id"]
        .as_str()
        .ok_or("the page has no document")?
        .to_owned();
    // A world's name gives the same one back: the scripts' own.
    let world = cdp
        .call(
            "Page.createIsolatedWorld",
            json!({"frameId": frame, "worldName": WORLD, "grantUniveralAccess": false}),
            None,
        )
        .await
        .map_err(|e| format!("the page did not answer: {e}"))?;
    let context = world["executionContextId"]
        .as_i64()
        .ok_or("the page has no document")?;
    let answer = cdp
        .call(
            "Runtime.evaluate",
            json!({"expression": expression, "contextId": context, "returnByValue": true}),
            None,
        )
        .await
        .map_err(|e| format!("the page did not answer: {e}"))?;
    if let Some(details) = answer.get("exceptionDetails") {
        let text = (details["exception"]["description"].as_str())
            .or(details["text"].as_str())
            .unwrap_or("it threw");
        return Err(text.lines().next().unwrap_or(text).to_owned());
    }
    Ok(answer["result"]["value"].clone())
}

/// Shows `preview` on `cdp`'s current document in place of its previous
/// preview (none: takes the preview's CSS away), and runs its JavaScript
/// once. Answers what happened, for the agent.
pub(crate) async fn preview(
    cdp: Rc<CdpClient>,
    preview: Option<Preview>,
) -> Result<String, String> {
    evaluate(&cdp, preview_css_expression(preview.as_ref())).await?;
    let Some(preview) = preview else {
        return Ok(
            "The preview's CSS is gone; reload the page to undo any JavaScript it ran.".into(),
        );
    };
    let mut answer = if preview.css.trim().is_empty() {
        "Previewing (no CSS).".to_owned()
    } else {
        "Previewing: the CSS is on the page.".to_owned()
    };
    if !preview.javascript.trim().is_empty() {
        match evaluate(&cdp, preview_javascript_expression(&preview)).await {
            Ok(Value::String(error)) if !error.is_empty() => {
                answer.push_str(&format!(" The JavaScript threw: {error}"));
            }
            Ok(_) => {
                answer.push_str(" The JavaScript ran once; reload the page to undo what it did.")
            }
            Err(error) => {
                answer.push_str(&format!(" The JavaScript did not run: {error}"));
            }
        }
    }
    Ok(answer)
}

/// Takes `cdp`'s preview CSS away, in the background (after a save).
pub(crate) fn clear_preview(cdp: Rc<CdpClient>) {
    spawn(async move {
        let _ = evaluate(&cdp, preview_css_expression(None)).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boosts() -> Boosts {
        let mut boosts = Boosts::default();
        let draft = |css: &str, javascript: &str| socode_browser::boosts::BoostDraft {
            name: Some("A \"quoted\" </script> name".into()),
            css: css.into(),
            javascript: javascript.into(),
            zap_selectors: vec![".ad".into()],
        };
        boosts
            .save(
                None,
                "https://example.com/",
                draft("body { color: red }", ""),
            )
            .unwrap();
        let second = boosts
            .save(
                None,
                "https://example.com/x",
                draft("p::after { content: \"\\\"`${x}\" }", "// trailing comment"),
            )
            .unwrap();
        boosts
            .save(None, "https://other.test/", draft("", ""))
            .unwrap();
        let off = boosts
            .save(None, "https://example.com/", draft("off {}", "off()"))
            .unwrap();
        boosts.set_enabled(off, false);
        let _ = second;
        boosts
    }

    #[test]
    fn the_map_holds_each_sites_enabled_layers_in_order() {
        let snapshot = Snapshot::of(&boosts());
        let map = snapshot.map();
        let site = map["example.com"].as_array().unwrap();
        assert_eq!(site.len(), 2);
        assert_eq!(
            (site[0]["id"].as_u64(), site[1]["id"].as_u64()),
            (Some(1), Some(2))
        );
        assert!(
            site[0]["css"]
                .as_str()
                .unwrap()
                .contains("body { color: red }")
        );
        assert!(
            site[0]["css"]
                .as_str()
                .unwrap()
                .contains(".ad { display: none !important; }")
        );
        assert!(site[0].get("javascript").is_none());
        assert_eq!(map["other.test"].as_array().unwrap().len(), 1);
        assert!(!map.to_string().contains("off {}"));
    }

    #[test]
    fn user_text_reaches_the_scripts_as_json() {
        let snapshot = Snapshot::of(&boosts());
        let main = snapshot.main_script();
        assert!(main.starts_with(RUNTIME));
        // The map is one JSON literal: parsing it back gives the CSS as written.
        let literal = &main[RUNTIME.len() + 1..main.len() - 2];
        let map: Value = serde_json::from_str(literal).unwrap();
        assert_eq!(map, snapshot.map());
        assert_eq!(
            map["example.com"][1]["css"]
                .as_str()
                .unwrap()
                .lines()
                .next(),
            Some("p::after { content: \"\\\"`${x}\" }")
        );
        // Only the Layer with JavaScript gets a script; its name and site are
        // string literals, its code a function body of its own lines.
        let scripts = snapshot.javascript_scripts();
        assert_eq!(scripts.len(), 1);
        assert!(scripts[0].contains(
            r#"L.run(2, 1, "A \"quoted\" </script> name", "example.com", function (socodeLayer) {"#
        ));
        assert!(scripts[0].contains("{\n// trailing comment\n}"));
        assert!(scripts[0].contains(r#"location.hostname !== "example.com""#));
    }

    #[test]
    fn a_preview_replaces_its_saved_layer_and_none_clears_it() {
        let preview = Preview {
            replaces: Some(7),
            name: "N".into(),
            css: "a { color: \"x\" }\n".into(),
            javascript: "go()".into(),
        };
        let shown = preview_css_expression(Some(&preview));
        assert!(shown.contains(r#"L.preview("a { color: \"x\" }\n", 7)"#));
        assert!(preview_css_expression(None).contains("L.preview(null, null)"));
        let run = preview_javascript_expression(&preview);
        assert!(run.contains("L.execute(null, \"N\", function (socodeLayer) {\ngo()\n})"));
    }

    /// A page's client that keeps what it is sent.
    fn client() -> (Rc<CdpClient>, Rc<RefCell<Vec<Value>>>) {
        let sent = Rc::new(RefCell::new(Vec::new()));
        let kept = sent.clone();
        let cdp = CdpClient::new(Box::new(move |bytes: &[u8]| {
            kept.borrow_mut()
                .push(serde_json::from_slice(bytes).unwrap_or(Value::Null));
            true
        }));
        (cdp, sent)
    }

    /// The CSS scripts `sent` registered, in order.
    fn css_scripts(sent: &RefCell<Vec<Value>>) -> Vec<String> {
        (sent.borrow().iter())
            .filter(|m| m["method"] == "Page.addScriptToEvaluateOnNewDocument")
            .filter_map(|m| m["params"]["source"].as_str().map(str::to_owned))
            .filter(|source| source.starts_with(RUNTIME))
            .collect()
    }

    fn site_layer(css: &str) -> Boosts {
        let mut boosts = Boosts::default();
        let draft = socode_browser::boosts::BoostDraft {
            css: css.into(),
            ..Default::default()
        };
        boosts.save(None, "https://example.com/", draft).unwrap();
        boosts
    }

    #[test]
    fn each_window_gives_its_own_pages_its_own_layers() {
        let (one, one_sent) = client();
        let (two, two_sent) = client();
        attach(&one);
        attach(&two);
        // Every page asks for the error binding in the Layers' world.
        assert!(one_sent.borrow().iter().any(|m| {
            m["method"] == "Runtime.addBinding"
                && m["params"] == json!({"name": BINDING, "executionContextName": WORLD})
        }));
        // Before a window says which pages it holds, nothing is registered.
        assert!(css_scripts(&one_sent).is_empty());
        let (a, b) = (EntityId::from(1), EntityId::from(2));
        publish_window(a, &site_layer(".from-a {}"), &[one.clone()]);
        // A page no window holds yet gets the front window's.
        assert!(css_scripts(&one_sent).last().unwrap().contains(".from-a"));
        assert!(css_scripts(&two_sent).last().unwrap().contains(".from-a"));
        publish_window(b, &site_layer(".from-b {}"), &[two.clone()]);
        assert_eq!(
            css_scripts(&one_sent).len(),
            1,
            "window a's page keeps its own"
        );
        let two_scripts = css_scripts(&two_sent);
        assert!(two_scripts.last().unwrap().contains(".from-b"));
        // A change in one window reaches its pages only.
        publish_window(a, &site_layer(".from-a2 {}"), &[one.clone()]);
        assert!(css_scripts(&one_sent).last().unwrap().contains(".from-a2"));
        assert_eq!(css_scripts(&two_sent), two_scripts);
    }

    #[test]
    fn a_layers_error_is_kept_for_its_window_until_it_changes() {
        let payload = json!({
            "id": 1, "version": 1, "url": "https://example.com/a", "domain": "example.com",
            "message": "ReferenceError: boom is not defined\n    at <anonymous>:2:1",
        })
        .to_string();
        let (id, error) = LayerError::of_report(&payload, 5).unwrap();
        assert_eq!((id, error.at_ms), (1, 5));
        assert_eq!(
            error.summary(),
            "ReferenceError: boom is not defined (on https://example.com/a)"
        );
        assert!(LayerError::of_report("{\"message\": \"x\"}", 0).is_none());
        assert!(LayerError::of_report("not json", 0).is_none());

        // The binding's call on a page of window `a` is that window's.
        let (cdp, _) = client();
        attach(&cdp);
        let (a, b) = (EntityId::from(1), EntityId::from(2));
        let mut boosts = site_layer("p {}");
        publish_window(a, &boosts, &[cdp.clone()]);
        let call = |payload: &str| {
            let event = json!({"method": "Runtime.bindingCalled",
                "params": {"name": BINDING, "payload": payload, "executionContextId": 3}});
            cdp.on_message(Some(event.to_string().as_bytes()));
        };
        call(&payload);
        let boost = boosts
            .get(socode_browser::boosts::BoostId::new(1))
            .unwrap()
            .clone();
        assert_eq!(
            last_error(a, &boost).map(|e| e.url),
            Some("https://example.com/a".into())
        );
        assert!(last_error(b, &boost).is_none());
        // Another binding's call, or one of a child target, is not a Layer's.
        let other = json!({"method": "Runtime.bindingCalled", "sessionId": "s",
            "params": {"name": BINDING, "payload": payload.replace("boom", "other")}});
        cdp.on_message(Some(other.to_string().as_bytes()));
        assert!(last_error(a, &boost).unwrap().message.contains("boom"));
        // A changed Layer has a new version: the old error is gone.
        boosts.rename(boost.id, "Renamed".into());
        assert!(last_error(a, boosts.get(boost.id).unwrap()).is_none());
        publish_window(a, &boosts, &[cdp.clone()]);
        assert!(STATE.with(|state| state.borrow().errors.is_empty()));
        call(&payload);
        clear_error(a, 1);
        assert!(STATE.with(|state| state.borrow().errors.is_empty()));
    }

    #[test]
    fn a_changed_layer_changes_the_snapshot() {
        let mut boosts = boosts();
        let before = Snapshot::of(&boosts);
        boosts.rename(socode_browser::boosts::BoostId::new(1), "Other".into());
        assert_ne!(Snapshot::of(&boosts), before);
        assert_eq!(Snapshot::of(&boosts), Snapshot::of(&boosts.clone()));
    }
}
