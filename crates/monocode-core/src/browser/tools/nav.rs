//! Navigation and waiting, over CDP `Page.*` (the `Page` trait has no
//! navigation on purpose), and the URL policy (K40).

use std::pin::pin;

use futures_util::future::{Either, select};
use serde_json::{Value, json};

use super::{Ctx, MAX_WAIT_MS, Reply, invalid, quote};
use crate::browser::{CdpError, ToolOutput, sites::CertBlock};

/// Polling step of every wait.
const STEP_MS: u64 = 100;

/// Schemes an agent may open. Everything else is refused, `chrome:` and
/// `devtools:` in particular (K40), and `javascript:`, which would run code
/// without the approval `browser_eval` asks for (K25). `file:` opens only
/// inside the project ([`local_file`]).
const ALLOWED: &[&str] = &["http", "https", "about", "data", "blob"];

/// The URL to open for what the agent typed, or `browser_url_refused`.
/// `project` is the scope's folder: `file:` URLs and paths (absolute, `~/`,
/// or relative to the project) open when they name something inside it or
/// its worktrees' folder.
pub fn normalize(raw: &str, project: &str) -> Result<String, ToolOutput> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(invalid("url is empty"));
    }
    let has_scheme = raw.contains("://")
        || raw.split_once(':').is_some_and(|(scheme, rest)| {
            !scheme.is_empty()
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
                && !scheme.contains('.')
                && !rest.chars().next().is_some_and(|c| c.is_ascii_digit())
                && scheme != "localhost"
        });
    if has_scheme
        && raw
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("file:"))
    {
        return file_url(raw, project);
    }
    if !has_scheme {
        if let Some(url) = local_path(raw, project)? {
            return Ok(url);
        }
    }
    let url = if has_scheme {
        raw.to_owned()
    } else {
        let host = raw.split(['/', ':', '?', '#']).next().unwrap_or("");
        let local = host == "localhost"
            || host.ends_with(".localhost")
            || host.ends_with(".local")
            || host.starts_with("127.")
            || host == "0.0.0.0"
            || raw.starts_with('[');
        format!("{}://{raw}", if local { "http" } else { "https" })
    };
    let parsed = url::Url::parse(&url).map_err(|e| invalid(format!("{raw} is not a URL: {e}")))?;
    let scheme = parsed.scheme();
    if !ALLOWED.contains(&scheme) || (scheme == "about" && parsed.path() != "blank") {
        return Err(ToolOutput::error(
            "browser_url_refused",
            format!(
                "{scheme}: URLs are not opened by agents; use http(s), or a file: URL or path inside the project folder"
            ),
        ));
    }
    Ok(parsed.into())
}

/// The folders whose files an agent may open: the project and the folder
/// its worktrees go in by default (`<project>-worktrees`), symlinks
/// resolved. Empty when the project folder cannot be read.
fn file_roots(project: &str) -> Vec<std::path::PathBuf> {
    let Ok(root) = std::fs::canonicalize(project) else {
        return Vec::new();
    };
    let worktrees = crate::worktree_management::default_root(&root);
    let mut roots = vec![root];
    if let Ok(worktrees) = std::fs::canonicalize(worktrees) {
        roots.push(worktrees);
    }
    roots
}

fn file_refused(raw: &str, project: &str) -> ToolOutput {
    ToolOutput::error(
        "browser_url_refused",
        format!(
            "{raw} is outside the project folder {project}; file: URLs open only inside it (and its worktrees)"
        ),
    )
}

/// The `file:` URL of `path` (absolute) with `tail` (`?query#fragment`)
/// kept: its symlinks resolved, refused outside the project's folders.
fn local_file(
    path: &std::path::Path,
    tail: &str,
    raw: &str,
    project: &str,
) -> Result<String, ToolOutput> {
    let real = std::fs::canonicalize(path)
        .map_err(|_| invalid(format!("there is no file or folder {raw}")))?;
    if !file_roots(project)
        .iter()
        .any(|root| real.starts_with(root))
    {
        return Err(file_refused(raw, project));
    }
    let mut url = url::Url::from_file_path(&real)
        .map_err(|()| invalid(format!("{raw} is not a file path")))?;
    // A folder's listing; its relative links need the slash.
    if real.is_dir() && !url.path().ends_with('/') {
        url.set_path(&format!("{}/", url.path()));
    }
    let (query, fragment) = match tail.split_once('#') {
        Some((query, fragment)) => (query, Some(fragment)),
        None => (tail, None),
    };
    if let Some(query) = query.strip_prefix('?') {
        url.set_query(Some(query));
    }
    url.set_fragment(fragment);
    Ok(url.into())
}

/// A `file:` URL the agent gave.
fn file_url(raw: &str, project: &str) -> Result<String, ToolOutput> {
    let parsed = url::Url::parse(raw).map_err(|e| invalid(format!("{raw} is not a URL: {e}")))?;
    // `file://server/share` is another machine's.
    if parsed
        .host_str()
        .is_some_and(|h| !h.is_empty() && h != "localhost")
    {
        return Err(file_refused(raw, project));
    }
    let path = parsed
        .to_file_path()
        .map_err(|()| invalid(format!("{raw} is not a file path")))?;
    let mut tail = String::new();
    if let Some(query) = parsed.query() {
        tail.push('?');
        tail.push_str(query);
    }
    if let Some(fragment) = parsed.fragment() {
        tail.push('#');
        tail.push_str(fragment);
    }
    local_file(&path, &tail, raw, project)
}

/// What the agent typed as a path: absolute, from `~/`, or relative to
/// the project, and there. A query or fragment after it (`?x=1#a`) stays
/// on the URL. `None` when it is not a path that exists, so it is a host.
fn local_path(raw: &str, project: &str) -> Result<Option<String>, ToolOutput> {
    let resolve = |text: &str| -> Option<std::path::PathBuf> {
        let path = if let Some(rest) = text.strip_prefix("~/") {
            std::path::PathBuf::from(std::env::var_os("HOME")?).join(rest)
        } else if text.starts_with('/') {
            std::path::PathBuf::from(text)
        } else {
            std::path::Path::new(project).join(text)
        };
        std::fs::symlink_metadata(&path).is_ok().then_some(path)
    };
    let explicit = raw.starts_with('/')
        || raw.starts_with("~/")
        || raw.starts_with("./")
        || raw.starts_with("../");
    // The whole text first: a file's name may hold `?` or `#`.
    let mut found = resolve(raw).map(|path| (path, ""));
    if found.is_none() {
        if let Some(at) = raw.find(['?', '#']) {
            found = resolve(&raw[..at]).map(|path| (path, &raw[at..]));
        }
    }
    match found {
        Some((path, tail)) => local_file(&path, tail, raw, project).map(Some),
        None if explicit => Err(invalid(format!("there is no file or folder {raw}"))),
        None => Ok(None),
    }
}

/// How long a command waits for a page just shown to know it.
const VISIBLE_MS: u64 = 1_000;

/// Waits (up to [`VISIBLE_MS`]) until the page says it is visible.
pub async fn until_visible(ctx: &Ctx) -> Result<(), ToolOutput> {
    let mut waited = 0;
    loop {
        match probe(ctx, "document.visibilityState").await? {
            Ok(Value::String(state)) if state == "visible" => return Ok(()),
            // Mid-navigation, or a page that cannot answer: no use waiting.
            Err(_) => return Ok(()),
            Ok(_) if waited >= VISIBLE_MS => return Ok(()),
            Ok(_) => {}
        }
        ctx.host.sleep(std::time::Duration::from_millis(50)).await;
        waited += 50;
    }
}

/// `browser_wait`'s time.
pub fn wait_ms(args: &Value) -> u64 {
    args.get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(30_000)
        .clamp(100, MAX_WAIT_MS)
}

/// The main frame's loader id: which document the page shows (K33).
pub async fn loader(ctx: &Ctx) -> Result<Option<String>, ToolOutput> {
    let tree = ctx.call("Page.getFrameTree", json!({})).await?;
    Ok(tree["frameTree"]["frame"]["loaderId"]
        .as_str()
        .map(str::to_owned))
}

pub struct Location {
    pub url: String,
    pub title: String,
    pub ready: String,
}

/// How long `browser_goto` waits for the server's first answer.
const NAVIGATE_MS: u64 = 20_000;

/// The error code on Chromium's error page (e.g. `DNS_PROBE_FINISHED_NXDOMAIN`).
const ERROR_TEXT: &str = "(document.querySelector('.error-code') || {}).textContent || ''";

const LOCATION: &str = "[location.href, document.title, document.readyState]";

/// Where the page is; `None` while it cannot answer (mid-navigation).
pub async fn location(ctx: &Ctx) -> Result<Option<Location>, ToolOutput> {
    let answer = ctx
        .act_raw(
            "Runtime.evaluate",
            json!({"expression": LOCATION, "returnByValue": true}),
        )
        .await?;
    let value = match answer {
        Ok(value) => value,
        Err(CdpError::Gone) => return Err(super::page_gone(ctx.id)),
        Err(_) => return Ok(None),
    };
    let parts = &value["result"]["value"];
    let part = |i: usize| parts[i].as_str().unwrap_or("").to_owned();
    if !parts.is_array() {
        return Ok(None);
    }
    Ok(Some(Location {
        url: part(0),
        title: part(1),
        ready: part(2),
    }))
}

/// Evaluates `expression` by value: `Ok(Err(text))` when it threw or the
/// page could not run it.
pub async fn probe(ctx: &Ctx, expression: &str) -> Result<Result<Value, String>, ToolOutput> {
    let answer = ctx
        .act_raw(
            "Runtime.evaluate",
            json!({"expression": expression, "returnByValue": true}),
        )
        .await?;
    Ok(match answer {
        Ok(value) => match value.get("exceptionDetails") {
            Some(details) => Err(details["exception"]["description"]
                .as_str()
                .or(details["text"].as_str())
                .unwrap_or("exception")
                .to_owned()),
            None => Ok(value["result"]["value"].clone()),
        },
        Err(CdpError::Gone) => return Err(super::page_gone(ctx.id)),
        Err(error) => Err(error.to_string()),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    DomContentLoaded,
    /// The `load` event: everything the document needs.
    Loaded,
    NetworkIdle,
}

/// Waits for the page to reach `load`: first for a new document (the one
/// `expect`ed, or any other than `before`), then for its ready state. False
/// when `budget_ms` ran out first.
pub async fn settle(
    ctx: &Ctx,
    before: Option<String>,
    expect: Option<String>,
    load: Load,
    budget_ms: u64,
) -> Result<bool, ToolOutput> {
    let mut waited = 0;
    if expect.is_some() || before.is_some() {
        // A history step or reload may stay in the same document.
        let switch_ms = if expect.is_some() {
            budget_ms
        } else {
            budget_ms.min(1_500)
        };
        loop {
            let now = loader(ctx).await?;
            let switched = match &expect {
                Some(expect) => now.as_ref() == Some(expect),
                None => now != before,
            };
            if switched {
                break;
            }
            if waited >= switch_ms {
                if expect.is_some() {
                    return Ok(false);
                }
                break;
            }
            ctx.sleep(STEP_MS).await;
            waited += STEP_MS;
        }
    }
    let mut quiet = 0;
    loop {
        let ready = location(ctx).await?.map(|l| l.ready).unwrap_or_default();
        let mut done = match load {
            Load::DomContentLoaded => ready == "interactive" || ready == "complete",
            Load::Loaded | Load::NetworkIdle => ready == "complete",
        };
        if done && load == Load::NetworkIdle {
            let idle = ctx.page.log().is_none_or(|log| log.in_flight() == 0);
            quiet = if idle { quiet + 1 } else { 0 };
            done = quiet >= 5;
        }
        if done {
            return Ok(true);
        }
        if waited >= budget_ms {
            return Ok(false);
        }
        ctx.sleep(STEP_MS).await;
        waited += STEP_MS;
    }
}

/// A new tab: waits for it to leave `about:blank` and load.
pub async fn opened(ctx: &Ctx, url: &str, budget_ms: u64) -> Result<bool, ToolOutput> {
    let mut waited = 0;
    loop {
        if let Some(at) = location(ctx).await? {
            if (at.url != "about:blank" || url == "about:blank") && at.ready == "complete" {
                return Ok(true);
            }
        }
        if waited >= budget_ms {
            return Ok(false);
        }
        ctx.sleep(STEP_MS).await;
        waited += STEP_MS;
    }
}

/// "Page 3 is at URL "Title"." and whether it still loads.
pub async fn report(ctx: &Ctx, done: bool) -> Result<String, ToolOutput> {
    let (url, title) = match location(ctx).await? {
        Some(at) => (at.url, at.title),
        None => {
            let info = ctx.page.info();
            (info.url, info.title)
        }
    };
    if url.starts_with("chrome-error://") {
        if let Some(block) = ctx.page.cert_error() {
            return Ok(cert_refusal(ctx.id, &block));
        }
        // Chromium's own error page: the title names the host, the page the error.
        let error = probe(ctx, ERROR_TEXT).await?.ok();
        let error = error.as_ref().and_then(Value::as_str).unwrap_or("").trim();
        return Ok(format!(
            "Page {} could not load {}: Chromium shows its error page{}.",
            ctx.id,
            quote(&title, 200),
            if error.is_empty() {
                String::new()
            } else {
                format!(" ({error})")
            }
        ));
    }
    let mut out = format!("Page {} is at {url} {}.", ctx.id, quote(&title, 200));
    if !done {
        out.push_str(" It is still loading; browser_wait with load waits for it.");
    }
    Ok(out)
}

pub async fn goto(ctx: &Ctx, args: &Value) -> Reply {
    let Some(raw) = args.get("url").and_then(Value::as_str) else {
        return Err(invalid("url is required"));
    };
    let url = normalize(raw, &ctx.scope.project)?;
    let mark = super::effects::permission_mark(&*ctx.page);
    // `Page.navigate` answers once the server does: a host whose name never
    // resolves keeps it waiting for as long as DNS does.
    let navigate = ctx.act("Page.navigate", json!({"url": url}));
    // A certificate that stops the navigation ends the wait at once:
    // navigating away from an error page, Chromium may never answer.
    let earlier = ctx.page.cert_error().map(|b| b.seq);
    let page = ctx.page.clone();
    let host = ctx.host.clone();
    let stopped = async move {
        loop {
            host.sleep(std::time::Duration::from_millis(STEP_MS)).await;
            if let Some(block) = page.cert_error().filter(|b| Some(b.seq) != earlier) {
                return block;
            }
        }
    };
    let stopped = pin!(stopped);
    let limit = pin!(ctx.sleep(NAVIGATE_MS));
    let result = match select(pin!(navigate), select(stopped, limit)).await {
        Either::Left((result, _)) => result?,
        Either::Right((Either::Left((block, _)), _)) => return Err(cert_error(&block)),
        Either::Right((Either::Right(_), _)) => {
            return Ok(ToolOutput::text(format!(
                "{} {url} has not answered in {} s.",
                report(ctx, false).await?,
                NAVIGATE_MS / 1000
            )));
        }
    };
    if let Some(error) = result["errorText"].as_str().filter(|e| !e.is_empty()) {
        if is_cert_error(error) {
            let block = ctx.page.cert_error().unwrap_or_else(|| CertBlock {
                url: url.clone(),
                host: crate::browser::sites::host_of(&url),
                error: error.trim_start_matches("net::").to_owned(),
                seq: 0,
            });
            return Err(cert_error(&block));
        }
        return Err(invalid(format!("could not open {url}: {error}")));
    }
    let expect = result["loaderId"].as_str().map(str::to_owned);
    let done = settle(ctx, None, expect, Load::Loaded, 20_000).await?;
    if let Some(block) = ctx.page.cert_error() {
        return Err(cert_error(&block));
    }
    let mut out = report(ctx, done).await?;
    out.push_str(&super::effects::permission_facts(&*ctx.page, mark));
    Ok(ToolOutput::text(out))
}

/// Chromium's certificate errors: `net::ERR_CERT_*` and
/// `net::ERR_CERTIFICATE_*`.
fn is_cert_error(error: &str) -> bool {
    error.trim_start_matches("net::").starts_with("ERR_CERT")
}

/// Why an agent cannot go on: a certificate the user did not accept (K62).
/// Only the user may proceed, on the page's warning.
fn cert_message(block: &CertBlock) -> String {
    format!(
        "{} does not have a trusted certificate ({}), so {} did not load. Agents cannot proceed past a certificate error; the page shows a warning where only the user can choose to go on. Local and private addresses (localhost, *.local, 127.0.0.1, 192.168.x.x, …) are accepted without one",
        block.host, block.error, block.url
    )
}

fn cert_error(block: &CertBlock) -> ToolOutput {
    ToolOutput::error("browser_cert_error", cert_message(block))
}

/// [`report`]'s words for a page a certificate stopped.
fn cert_refusal(id: crate::browser::PageId, block: &CertBlock) -> String {
    format!("Page {id}: browser_cert_error: {}.", cert_message(block))
}

pub async fn history(ctx: &Ctx, step: i64) -> Reply {
    let history = ctx.call("Page.getNavigationHistory", json!({})).await?;
    let at = history["currentIndex"].as_i64().unwrap_or(0) + step;
    let entries = history["entries"].as_array().cloned().unwrap_or_default();
    let Some(entry) = usize::try_from(at).ok().and_then(|i| entries.get(i)) else {
        return Err(invalid(format!(
            "page {} has no {} page in its history",
            ctx.id,
            if step < 0 { "earlier" } else { "later" }
        )));
    };
    let before = loader(ctx).await?;
    ctx.act(
        "Page.navigateToHistoryEntry",
        json!({"entryId": entry["id"]}),
    )
    .await?;
    let done = settle(ctx, before, None, Load::Loaded, 20_000).await?;
    landed(ctx, done).await
}

pub async fn reload(ctx: &Ctx) -> Reply {
    let before = loader(ctx).await?;
    ctx.act("Page.reload", json!({})).await?;
    let done = settle(ctx, before, None, Load::Loaded, 20_000).await?;
    landed(ctx, done).await
}

/// Where a history step or reload ended: [`report`], or the certificate
/// error that stopped it.
async fn landed(ctx: &Ctx, done: bool) -> Reply {
    if let Some(block) = ctx.page.cert_error() {
        return Err(cert_error(&block));
    }
    Ok(ToolOutput::text(report(ctx, done).await?))
}

/// A URL pattern: a glob over the whole URL when it has `*`, else a part.
fn url_matches(pattern: &str, url: &str) -> bool {
    if !pattern.contains('*') {
        return url.contains(pattern);
    }
    glob(pattern, url)
}

/// Whether `text` is all of `pattern`, each `*` standing for anything.
pub fn glob(pattern: &str, text: &str) -> bool {
    let glob = pattern
        .split('*')
        .map(regex::escape)
        .collect::<Vec<_>>()
        .join(".*");
    regex::Regex::new(&format!("^{glob}$")).is_ok_and(|re| re.is_match(text))
}

pub async fn wait(ctx: &Ctx, args: &Value) -> Reply {
    let budget = wait_ms(args);
    let text = args.get("text").and_then(Value::as_str);
    let url = args.get("url").and_then(Value::as_str);
    let selector = args.get("selector").and_then(Value::as_str);
    let load = match args.get("load").and_then(Value::as_str) {
        None => None,
        Some("load") => Some(Load::Loaded),
        Some("domcontentloaded") => Some(Load::DomContentLoaded),
        Some("networkidle") => Some(Load::NetworkIdle),
        Some(other) => {
            return Err(invalid(format!(
                "load is load, domcontentloaded or networkidle, not {other}"
            )));
        }
    };
    let what = if let Some(text) = text {
        format!("text {}", quote(text, 100))
    } else if let Some(url) = url {
        format!("a URL like {url}")
    } else if let Some(selector) = selector {
        format!("selector {selector}")
    } else if let Some(load) = load {
        if settle(ctx, None, None, load, budget).await? {
            return Ok(ToolOutput::text(report(ctx, true).await?));
        }
        return Err(waited_out(ctx, budget, "the load state").await);
    } else {
        return Err(invalid("give text, url, selector or load"));
    };
    let check = if let Some(text) = text {
        format!("(d.body ? d.body.innerText : '').includes({})", json!(text))
    } else if let Some(selector) = selector {
        format!("!!d.querySelector({})", json!(selector))
    } else {
        String::new()
    };
    // The document and the frames of its own origin, nested; frames of
    // other origins run in their own processes and are asked one by one.
    let expression = format!(
        "(function find(d, depth) {{ if ({check}) return true; if (depth > 5) return false; \
for (const f of d.querySelectorAll('iframe, frame')) {{ let c = null; try {{ c = f.contentDocument; }} catch (e) {{}} \
if (c && find(c, depth + 1)) return true; }} return false; }})(document, 0)"
    );
    let mut waited = 0;
    let mut worlds = std::collections::HashMap::new();
    loop {
        let met = if let Some(pattern) = url {
            location(ctx)
                .await?
                .is_some_and(|at| url_matches(pattern, &at.url))
        } else {
            match probe(ctx, &expression).await? {
                Ok(value) if value == Value::Bool(true) => true,
                Ok(_) => in_frames(ctx, &expression, &mut worlds).await?,
                Err(error) if error.contains("is not a valid selector") => {
                    return Err(invalid(format!("{selector:?} is not a valid CSS selector")));
                }
                Err(_) => false,
            }
        };
        if met {
            return Ok(ToolOutput::text(format!(
                "Found {what}. {}",
                report(ctx, true).await?
            )));
        }
        if waited >= budget {
            return Err(waited_out(ctx, budget, &what).await);
        }
        ctx.sleep(STEP_MS).await;
        waited += STEP_MS;
    }
}

/// The ids of the frames under `tree` (a `Page.FrameTree`), nested.
fn frame_ids(tree: &Value, out: &mut Vec<String>) {
    for child in tree["childFrames"].as_array().into_iter().flatten() {
        if let Some(id) = child["frame"]["id"].as_str() {
            out.push(id.to_owned());
        }
        frame_ids(child, out);
    }
}

/// Whether `expression` is true in one of the page's frames: those in its
/// process through an isolated world of each (whatever their origin; a
/// `file:` page's frames are each an origin of their own), and those out
/// of it through their sessions. `worlds` keeps each frame's world.
async fn in_frames(
    ctx: &Ctx,
    expression: &str,
    worlds: &mut std::collections::HashMap<String, i64>,
) -> Result<bool, ToolOutput> {
    let soft = |result: Result<Value, CdpError>| match result {
        Ok(value) => Ok(Some(value)),
        Err(CdpError::Gone) => Err(super::page_gone(ctx.id)),
        Err(_) => Ok(None),
    };
    let mut frames = Vec::new();
    if let Some(tree) = soft(ctx.cdp.call("Page.getFrameTree", json!({}), None).await)? {
        frame_ids(&tree["frameTree"], &mut frames);
    }
    worlds.retain(|frame, _| frames.contains(frame));
    for frame in frames.into_iter().take(20) {
        for fresh in [false, true] {
            let context = match worlds.get(&frame) {
                Some(context) if !fresh => *context,
                _ => {
                    let made = soft(
                        ctx.cdp
                            .call(
                                "Page.createIsolatedWorld",
                                json!({"frameId": frame, "worldName": "monocode-wait"}),
                                None,
                            )
                            .await,
                    )?;
                    // An out-of-process frame: asked through its session below.
                    let Some(context) = made.and_then(|m| m["executionContextId"].as_i64()) else {
                        break;
                    };
                    worlds.insert(frame.clone(), context);
                    context
                }
            };
            let answer = soft(
                ctx.cdp
                    .call(
                        "Runtime.evaluate",
                        json!({"expression": expression, "contextId": context, "returnByValue": true}),
                        None,
                    )
                    .await,
            )?;
            match answer {
                Some(answer) if answer["result"]["value"] == Value::Bool(true) => return Ok(true),
                Some(answer) if answer.get("exceptionDetails").is_none() => break,
                // The world went with a navigation of the frame: a new one.
                _ => continue,
            }
        }
    }
    let sessions: Vec<String> = (ctx.state.children.borrow().iter())
        .map(|child| child.session.clone())
        .collect();
    for session in sessions {
        let answer = ctx
            .cdp
            .call(
                "Runtime.evaluate",
                json!({"expression": expression, "returnByValue": true}),
                Some(&session),
            )
            .await;
        match answer {
            Ok(answer) if answer["result"]["value"] == Value::Bool(true) => return Ok(true),
            Err(CdpError::Gone) => return Err(super::page_gone(ctx.id)),
            _ => {}
        }
    }
    Ok(false)
}

async fn waited_out(ctx: &Ctx, budget: u64, what: &str) -> ToolOutput {
    let at = match location(ctx).await {
        Ok(Some(at)) => format!(" The page is at {}.", at.url),
        _ => String::new(),
    };
    ToolOutput::error(
        "browser_timeout",
        format!(
            "waited {:.1} s for {what} on page {}.{at}",
            budget as f64 / 1000.0,
            ctx.id
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No project: every file is outside it.
    const NOWHERE: &str = "/nonexistent-monocode-project";

    fn refused_in(url: &str, project: &str) -> bool {
        super::normalize(url, project)
            .is_err_and(|e| super::super::fake::text(&e).starts_with("browser_url_refused"))
    }

    fn refused(url: &str) -> bool {
        refused_in(url, NOWHERE)
    }

    fn normalize(raw: &str) -> Result<String, ToolOutput> {
        super::normalize(raw, NOWHERE)
    }

    #[test]
    fn urls_get_a_scheme_and_the_policy() {
        assert_eq!(normalize("example.com").unwrap(), "https://example.com/");
        assert_eq!(
            normalize("localhost:3000/a").unwrap(),
            "http://localhost:3000/a"
        );
        assert_eq!(
            normalize("127.0.0.1:8080").unwrap(),
            "http://127.0.0.1:8080/"
        );
        assert_eq!(
            normalize("http://x.test/p?q=1").unwrap(),
            "http://x.test/p?q=1"
        );
        assert_eq!(normalize("about:blank").unwrap(), "about:blank");
        assert!(normalize("data:text/html,<p>hi</p>").is_ok());
        for url in [
            "file:///etc/passwd",
            "FILE:///etc/passwd",
            "chrome://settings",
            "devtools://devtools/bundled/inspector.html",
            "javascript:alert(1)",
            "view-source:file:///etc/passwd",
            "about:settings",
            "chrome-extension://abc/x.html",
        ] {
            assert!(refused(url), "{url} should be refused");
        }
        assert!(normalize("  ").is_err());
    }

    #[test]
    fn files_open_only_inside_the_project_and_its_worktrees() {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let project = base.join("app");
        std::fs::create_dir_all(project.join("dist")).unwrap();
        std::fs::write(project.join("dist/index.html"), "<p>hi</p>").unwrap();
        std::fs::write(project.join("a b#1.html"), "").unwrap();
        let tree = base.join("app-worktrees/feature");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::write(tree.join("index.html"), "").unwrap();
        std::fs::write(base.join("secret.html"), "").unwrap();
        std::os::unix::fs::symlink(base.join("secret.html"), project.join("link.html")).unwrap();
        let root = project.to_str().unwrap();
        let file = |path: &std::path::Path| url::Url::from_file_path(path).unwrap().to_string();
        let index = file(&project.join("dist/index.html"));

        // A file: URL, an absolute path, a relative one, with query and fragment.
        let given = format!("{index}?deneme=1#top");
        assert_eq!(super::normalize(&given, root).unwrap(), given);
        assert_eq!(
            super::normalize(project.join("dist/index.html").to_str().unwrap(), root).unwrap(),
            index
        );
        assert_eq!(super::normalize("dist/index.html", root).unwrap(), index);
        assert_eq!(
            super::normalize("./dist/index.html?x=1", root).unwrap(),
            format!("{index}?x=1")
        );
        // A name with `#` and a space is the file's, not a fragment.
        assert_eq!(
            super::normalize("a b#1.html", root).unwrap(),
            file(&project.join("a b#1.html"))
        );
        // A folder lists its files.
        assert_eq!(
            super::normalize("dist", root).unwrap(),
            format!("{}/", file(&project.join("dist")))
        );
        // The project's worktrees.
        assert_eq!(
            super::normalize(tree.join("index.html").to_str().unwrap(), root).unwrap(),
            file(&tree.join("index.html"))
        );
        // Outside: up the tree, through a link, another machine, elsewhere.
        for url in [
            file(&base.join("secret.html")),
            "../secret.html".to_owned(),
            "link.html".to_owned(),
            "file://server/share/index.html".to_owned(),
            "file:///etc/hosts".to_owned(),
            "/etc/hosts".to_owned(),
            format!("view-source:{index}"),
        ] {
            assert!(refused_in(&url, root), "{url} should be refused");
        }
        // A path that is not there is an error, not a host.
        let missing = super::normalize("./missing.html", root).unwrap_err();
        assert!(super::super::fake::text(&missing).contains("there is no file"));
        // A bare host stays a host.
        assert_eq!(
            super::normalize("example.com", root).unwrap(),
            "https://example.com/"
        );
    }

    #[test]
    fn url_patterns() {
        assert!(url_matches("/done", "https://a.test/done?x"));
        assert!(url_matches(
            "https://a.test/*/done",
            "https://a.test/x/y/done"
        ));
        assert!(!url_matches(
            "https://a.test/*/done",
            "https://a.test/x/done?y"
        ));
    }
}
