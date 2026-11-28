//! Reading a page: snapshots (K31–K33, K42), screenshots (K37), eval, the
//! console and network log (K36), and answering dialogs.

use std::{collections::HashSet, io::Cursor};

use base64::Engine as _;
use serde_json::{Value, json};

use super::{
    Ctx, Reply, cap, invalid, quote,
    snapshot::{self, AxTree, Frame, Mode, Options},
    state::Shot,
};
use crate::browser::{CdpError, Content, Page, ToolOutput, log::Level};

/// Child frames a snapshot walks at most.
const MAX_FRAMES: usize = 20;
/// The longest edge of a screenshot (K37).
const MAX_EDGE: f64 = 1568.0;
/// A full-page screenshot covers at most this many CSS pixels down.
const MAX_FULL_HEIGHT: f64 = 16_384.0;
const JPEG_QUALITY: u8 = 80;

/// Elements the accessibility tree misses: styled `div` buttons and the
/// like (after Orca's `snapshot-cursor-interactive-elements.ts`). At most
/// 50, none inside a real control.
const SWEEP: &str = r#"(() => {
  const ROLES = new Set(['button', 'link', 'textbox', 'checkbox', 'radio', 'tab', 'menuitem',
    'option', 'switch', 'slider', 'combobox', 'searchbox', 'spinbutton', 'treeitem',
    'menuitemcheckbox', 'menuitemradio', 'listbox']);
  const TAGS = new Set(['INPUT', 'BUTTON', 'SELECT', 'TEXTAREA', 'A', 'OPTION']);
  const INSIDE = 'a[href], button, input, select, textarea, [role=button], [role=link]';
  const found = [];
  const seen = new Set();
  const pointer = el => { try { return getComputedStyle(el).cursor === 'pointer'; } catch (e) { return false; } };
  const check = el => {
    if (found.length >= 50 || seen.has(el)) return;
    seen.add(el);
    if (TAGS.has(el.tagName)) return;
    const role = el.getAttribute('role');
    if (role && ROLES.has(role)) return;
    if (el.parentElement && el.parentElement.closest(INSIDE)) return;
    const rect = el.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return;
    const text = (el.getAttribute('aria-label') || el.getAttribute('alt') || el.getAttribute('title') || el.textContent || '').trim();
    if (text) found.push(el);
  };
  document.querySelectorAll('[onclick], [tabindex]:not([tabindex="-1"]), [contenteditable="true"], [contenteditable=""]').forEach(check);
  let looked = 0;
  for (const el of document.querySelectorAll('div, span, li, td, img, svg, label')) {
    if (found.length >= 50 || ++looked > 5000) break;
    if (pointer(el) && !(el.parentElement && pointer(el.parentElement))) check(el);
  }
  return found;
})()"#;

const SWEEP_TEXT: &str = "function() { return this.map(el => (el.getAttribute('aria-label') || \
el.getAttribute('alt') || el.getAttribute('title') || el.textContent || '').trim().replace(/\\s+/g, ' ').slice(0, 80)); }";

/// A soft CDP answer: `None` on a protocol error, `Err` when the page went.
async fn soft(
    ctx: &Ctx,
    session: Option<&str>,
    method: &str,
    params: Value,
) -> Result<Option<Value>, ToolOutput> {
    match ctx.cdp.call(method, params, session).await {
        Ok(value) => Ok(Some(value)),
        Err(CdpError::Gone) => Err(super::page_gone(ctx.id)),
        Err(_) => Ok(None),
    }
}

/// `(frame id, url)` of every frame under `tree` (a `Page.FrameTree`).
fn child_frames(tree: &Value, out: &mut Vec<(String, String)>) {
    for child in tree["childFrames"].as_array().into_iter().flatten() {
        let frame = &child["frame"];
        out.push((
            frame["id"].as_str().unwrap_or("").to_owned(),
            frame["url"].as_str().unwrap_or("").to_owned(),
        ));
        child_frames(child, out);
    }
}

async fn frame_owner(ctx: &Ctx, frame_id: &str) -> Result<Option<i64>, ToolOutput> {
    Ok(
        soft(ctx, None, "DOM.getFrameOwner", json!({"frameId": frame_id}))
            .await?
            .and_then(|o| o["backendNodeId"].as_i64()),
    )
}

/// The page's frames: the main one, same-process iframes (fetched by frame
/// id), out-of-process ones (in their own sessions, K42).
async fn frames(ctx: &Ctx, frame_tree: &Value) -> Result<Vec<Frame>, ToolOutput> {
    let _ = soft(ctx, None, "Accessibility.enable", json!({})).await?;
    let main = ctx.call("Accessibility.getFullAXTree", json!({})).await?;
    let main = AxTree::parse(&main);
    let known: HashSet<i64> = main.nodes.iter().filter_map(|n| n.backend).collect();
    let mut frames = vec![Frame {
        tree: main,
        url: frame_tree["frame"]["url"].as_str().unwrap_or("").to_owned(),
        ..Frame::default()
    }];
    let mut listed = Vec::new();
    child_frames(frame_tree, &mut listed);
    let children = ctx.state.children.borrow().clone();
    let mut done = HashSet::new();
    for (id, url) in listed.into_iter().take(MAX_FRAMES) {
        if let Some(child) = children.iter().find(|c| c.target_id == id) {
            done.insert(child.session.clone());
            if let Some(frame) = remote_frame(ctx, &child.session, &id, &child.url).await? {
                frames.push(frame);
            }
            continue;
        }
        let Some(tree) = soft(
            ctx,
            None,
            "Accessibility.getFullAXTree",
            json!({"frameId": id}),
        )
        .await?
        else {
            continue;
        };
        let tree = AxTree::parse(&tree);
        // Already part of the main tree.
        if tree
            .root()
            .and_then(|r| r.backend)
            .is_some_and(|b| known.contains(&b))
        {
            continue;
        }
        let owner = frame_owner(ctx, &id).await?;
        frames.push(Frame {
            tree,
            session: None,
            frame_id: Some(id),
            owner,
            url,
        });
    }
    for child in children.iter().filter(|c| !done.contains(&c.session)) {
        if frames.len() > MAX_FRAMES {
            break;
        }
        if let Some(frame) = remote_frame(ctx, &child.session, &child.target_id, &child.url).await?
        {
            frames.push(frame);
        }
    }
    Ok(frames)
}

async fn remote_frame(
    ctx: &Ctx,
    session: &str,
    frame_id: &str,
    url: &str,
) -> Result<Option<Frame>, ToolOutput> {
    let _ = soft(ctx, Some(session), "Accessibility.enable", json!({})).await?;
    let Some(tree) = soft(ctx, Some(session), "Accessibility.getFullAXTree", json!({})).await?
    else {
        return Ok(None);
    };
    Ok(Some(Frame {
        tree: AxTree::parse(&tree),
        session: Some(session.to_owned()),
        frame_id: Some(frame_id.to_owned()),
        owner: frame_owner(ctx, frame_id).await?,
        url: url.to_owned(),
    }))
}

/// The backend id of the first element `selector` matches.
async fn select_root(ctx: &Ctx, selector: &str) -> Result<i64, ToolOutput> {
    let found = ctx
        .call(
            "Runtime.evaluate",
            json!({"expression": format!("document.querySelector({})", json!(selector)), "objectGroup": "monocode"}),
        )
        .await?;
    if found.get("exceptionDetails").is_some() {
        return Err(invalid(format!("{selector:?} is not a valid CSS selector")));
    }
    let Some(object) = found["result"]["objectId"].as_str() else {
        return Err(invalid(format!("no element matches {selector:?}")));
    };
    let node = ctx
        .call("DOM.describeNode", json!({"objectId": object}))
        .await?;
    node["node"]["backendNodeId"]
        .as_i64()
        .ok_or_else(|| invalid(format!("no element matches {selector:?}")))
}

/// The DOM sweep's finds: backend id and text.
async fn sweep(ctx: &Ctx) -> Result<Vec<(i64, String)>, ToolOutput> {
    let group = json!("monocode-sweep");
    let Some(found) = soft(
        ctx,
        None,
        "Runtime.evaluate",
        json!({"expression": SWEEP, "objectGroup": group}),
    )
    .await?
    else {
        return Ok(Vec::new());
    };
    let Some(array) = found["result"]["objectId"].as_str() else {
        return Ok(Vec::new());
    };
    let texts = soft(
        ctx,
        None,
        "Runtime.callFunctionOn",
        json!({"objectId": array, "functionDeclaration": SWEEP_TEXT, "returnByValue": true}),
    )
    .await?;
    let properties = soft(
        ctx,
        None,
        "Runtime.getProperties",
        json!({"objectId": array, "ownProperties": true}),
    )
    .await?;
    let mut out = Vec::new();
    if let (Some(texts), Some(properties)) = (texts, properties) {
        let texts = texts["result"]["value"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        for property in properties["result"].as_array().into_iter().flatten() {
            let Some(index) = property["name"]
                .as_str()
                .and_then(|n| n.parse::<usize>().ok())
            else {
                continue;
            };
            let Some(object) = property["value"]["objectId"].as_str() else {
                continue;
            };
            let node = soft(ctx, None, "DOM.describeNode", json!({"objectId": object})).await?;
            if let Some(backend) = node.and_then(|n| n["node"]["backendNodeId"].as_i64()) {
                let text = texts
                    .get(index)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                out.push((backend, text));
            }
        }
    }
    let _ = soft(
        ctx,
        None,
        "Runtime.releaseObjectGroup",
        json!({"objectGroup": group}),
    )
    .await?;
    Ok(out)
}

/// The main frame's password fields (backend ids), whose values a snapshot
/// never shows (K57), even after a "show password" toggle made them text.
const PASSWORD_FIELDS: &str = "(() => [...document.querySelectorAll('input')].filter(i => \
i.type === 'password' || /password/i.test(i.autocomplete || '')).slice(0, 50))()";

async fn password_fields(ctx: &Ctx) -> Result<std::collections::HashSet<i64>, ToolOutput> {
    let group = json!("monocode-secret");
    let mut out = std::collections::HashSet::new();
    let found = soft(
        ctx,
        None,
        "Runtime.evaluate",
        json!({"expression": PASSWORD_FIELDS, "objectGroup": group}),
    )
    .await?;
    let array = found
        .as_ref()
        .and_then(|f| f["result"]["objectId"].as_str());
    if let Some(array) = array {
        let properties = soft(
            ctx,
            None,
            "Runtime.getProperties",
            json!({"objectId": array, "ownProperties": true}),
        )
        .await?;
        for property in properties
            .iter()
            .flat_map(|p| p["result"].as_array())
            .flatten()
        {
            if property["name"]
                .as_str()
                .and_then(|n| n.parse::<usize>().ok())
                .is_none()
            {
                continue;
            }
            let Some(object) = property["value"]["objectId"].as_str() else {
                continue;
            };
            let node = soft(ctx, None, "DOM.describeNode", json!({"objectId": object})).await?;
            if let Some(backend) = node.and_then(|n| n["node"]["backendNodeId"].as_i64()) {
                out.insert(backend);
            }
        }
        let _ = soft(
            ctx,
            None,
            "Runtime.releaseObjectGroup",
            json!({"objectGroup": group}),
        )
        .await?;
    }
    Ok(out)
}

/// One reading of a page's accessibility outline.
pub struct Reading {
    pub loader: Option<String>,
    pub title: String,
    pub url: String,
    pub lines: Vec<String>,
}

/// What snapshots are compared by: only those of alike options (see
/// [`Shot::key`]).
pub fn shot_key(mode: Mode, selector: Option<&str>, depth: Option<usize>) -> String {
    format!("{mode:?}|{}|{depth:?}", selector.unwrap_or(""))
}

/// Reads the page's outline; its refs go into the page's table.
pub async fn read(
    ctx: &Ctx,
    mode: Mode,
    selector: Option<&str>,
    max_depth: Option<usize>,
) -> Result<Reading, ToolOutput> {
    let tree = ctx.call("Page.getFrameTree", json!({})).await?;
    let frame_tree = &tree["frameTree"];
    let loader = frame_tree["frame"]["loaderId"].as_str().map(str::to_owned);
    {
        let mut refs = ctx.state.refs.borrow_mut();
        if refs.loader != loader {
            refs.reset(loader.clone());
        }
    }
    let frames = frames(ctx, frame_tree).await?;
    let root = match selector {
        Some(selector) => Some(select_root(ctx, selector).await?),
        None => None,
    };
    let clickables = sweep(ctx).await?;
    let secret = password_fields(ctx).await?;
    let options = Options {
        mode,
        root,
        max_depth,
        secret,
    };
    let lines = snapshot::render(
        &frames,
        &clickables,
        &options,
        &mut ctx.state.refs.borrow_mut(),
    )
    .ok_or_else(|| invalid("the selector's element is not in the accessibility tree"))?;
    let title = frames[0]
        .tree
        .root()
        .map(|r| r.name.clone())
        .unwrap_or_default();
    Ok(Reading {
        loader,
        title,
        url: frames[0].url.clone(),
        lines,
    })
}

pub async fn snapshot(ctx: &Ctx, args: &Value) -> Reply {
    let mode = match args.get("mode").and_then(Value::as_str) {
        None | Some("interactive") => Mode::Interactive,
        Some("full") => Mode::Full,
        Some(other) => return Err(invalid(format!("mode is interactive or full, not {other}"))),
    };
    let max_depth = match args.get("depth") {
        None | Some(Value::Null) => None,
        Some(depth) => Some(
            depth
                .as_u64()
                .ok_or_else(|| invalid("depth must be a whole number"))? as usize,
        ),
    };
    let selector = args
        .get("selector")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let delta = args.get("delta").and_then(Value::as_bool).unwrap_or(false);
    let reading = read(ctx, mode, selector, max_depth).await?;
    let shot = Shot {
        loader: reading.loader.clone(),
        key: shot_key(mode, selector, max_depth),
        lines: reading.lines.clone(),
    };
    let before = ctx.state.seen.replace(Some(shot.clone()));
    let mut out = format!(
        "Page {} {} {}{}",
        ctx.id,
        quote(&reading.title, 200),
        reading.url,
        selector.map(|s| format!(", under {s}")).unwrap_or_default()
    );
    if delta {
        match before {
            Some(before) if before.loader == shot.loader && before.key == shot.key => {
                let changes = snapshot::delta(&before.lines, &shot.lines);
                if changes.is_empty() {
                    out.push_str(": nothing changed since your last snapshot.");
                    return Ok(ToolOutput::text(out));
                }
                // A delta longer than the page says less than the page.
                if changes.len() <= shot.lines.len() {
                    out.push_str(
                        ", what changed since your last snapshot (+ added, - removed, ~ changed):\n",
                    );
                    out.push_str(&changes.join("\n"));
                    return Ok(ToolOutput::text(cap(
                        out,
                        "take a snapshot without delta, narrowed with selector or depth",
                    )));
                }
                out.push_str("\n(Most of it changed since your last snapshot; all of it follows.)");
            }
            Some(before) if before.loader == shot.loader => out.push_str(
                "\n(Your last snapshot of this page had another mode, selector or depth; all of it follows.)",
            ),
            Some(_) => out.push_str(
                "\n(It is a new document since your last snapshot; all of it follows.)",
            ),
            None => out.push_str("\n(There is no earlier snapshot to compare; all of it follows.)"),
        }
    }
    out.push('\n');
    if reading.lines.is_empty() {
        out.push_str(match mode {
            Mode::Interactive => "(nothing interactive here; try mode full)",
            Mode::Full => "(nothing here)",
        });
    } else {
        out.push_str(&reading.lines.join("\n"));
    }
    Ok(ToolOutput::text(cap(
        out,
        "narrow it with selector (a CSS selector of the part you need) or depth",
    )))
}

/// `jpeg` scaled down so its longest edge is at most [`MAX_EDGE`].
fn fit(jpeg: Vec<u8>) -> Result<(Vec<u8>, u32, u32), String> {
    let reader = image::ImageReader::new(Cursor::new(&jpeg))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let (width, height) = reader.into_dimensions().map_err(|e| e.to_string())?;
    let longest = width.max(height) as f64;
    if longest <= MAX_EDGE + 1.0 {
        return Ok((jpeg, width, height));
    }
    let image = image::load_from_memory(&jpeg).map_err(|e| e.to_string())?;
    let factor = MAX_EDGE / longest;
    let (w, h) = (
        ((width as f64 * factor).round() as u32).max(1),
        ((height as f64 * factor).round() as u32).max(1),
    );
    let small = image
        .resize_exact(w, h, image::imageops::FilterType::Triangle)
        .to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
        .encode_image(&small)
        .map_err(|e| e.to_string())?;
    Ok((out, w, h))
}

/// An element's box in the document, scrolled into view first:
/// `[left, top, width, height]` in CSS px.
const BOX: &str = "this.scrollIntoView({block: 'nearest', inline: 'nearest'}); \
const r = this.getBoundingClientRect(); return [r.left + scrollX, r.top + scrollY, r.width, r.height];";

/// The box to picture for `ref` or `selector` (with `padding` around it),
/// and what it is; `None` without either.
async fn element_box(
    ctx: &Ctx,
    args: &Value,
) -> Result<Option<((f64, f64, f64, f64), String)>, ToolOutput> {
    let selector = args
        .get("selector")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let r = super::act::ref_arg(args);
    let (answer, what) = match (r, selector) {
        (None, None) => return Ok(None),
        (Some(_), Some(_)) => return Err(invalid("give ref or selector, not both")),
        (Some(r), None) => {
            let entry = super::act::resolve(ctx, &r).await?;
            if entry.session.is_some() {
                return Err(invalid(format!(
                    "{r} is in an out-of-process frame; picture the visible part instead"
                )));
            }
            let what = super::act::label(&r, &entry);
            let object = soft(
                ctx,
                None,
                "DOM.resolveNode",
                json!({"backendNodeId": entry.backend, "objectGroup": "monocode"}),
            )
            .await?;
            let Some(object) = object
                .as_ref()
                .and_then(|o| o["object"]["objectId"].as_str())
            else {
                return Err(invalid(format!("{what} is no longer on the page")));
            };
            let answer = ctx
                .call(
                    "Runtime.callFunctionOn",
                    json!({"objectId": object, "functionDeclaration": format!("function() {{ {BOX} }}"), "returnByValue": true}),
                )
                .await?;
            (answer, what)
        }
        (None, Some(selector)) => {
            let expression = format!(
                "(function() {{ const e = document.querySelector({}); if (!e) return null; return (function() {{ {BOX} }}).call(e); }})()",
                json!(selector)
            );
            let answer = ctx
                .call(
                    "Runtime.evaluate",
                    json!({"expression": expression, "returnByValue": true}),
                )
                .await?;
            if let Some(error) = answer.get("exceptionDetails") {
                return Err(invalid(format!(
                    "{selector} is not a selector: {}",
                    error["exception"]["description"]
                        .as_str()
                        .unwrap_or("it threw")
                        .lines()
                        .next()
                        .unwrap_or("")
                )));
            }
            (answer, format!("the first {}", quote(selector, 100)))
        }
    };
    let b: Vec<f64> = answer["result"]["value"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    if b.len() < 4 {
        return Err(invalid(format!("{what} is not on the page")));
    }
    if b[2] <= 0.0 || b[3] <= 0.0 {
        return Err(invalid(format!(
            "{what} has no box (it is hidden or empty)"
        )));
    }
    let padding = args
        .get("padding")
        .and_then(Value::as_f64)
        .unwrap_or(0.0)
        .clamp(0.0, 200.0);
    let (x, y) = ((b[0] - padding).max(0.0), (b[1] - padding).max(0.0));
    let (w, h) = (
        b[2] + 2.0 * padding,
        (b[3] + 2.0 * padding).min(MAX_FULL_HEIGHT),
    );
    Ok(Some(((x, y, w, h), what)))
}

pub async fn screenshot(ctx: &Ctx, args: &Value) -> Reply {
    let full = args
        .get("full_page")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // Saved only inside the project (K51).
    let save = match args
        .get("path")
        .and_then(Value::as_str)
        .filter(|p| !p.trim().is_empty())
    {
        Some(raw) => Some(super::files::writable(&ctx.scope.project, raw)?),
        None => None,
    };
    let element = element_box(ctx, args).await?;
    let full = full && element.is_none();
    let metrics = ctx.call("Page.getLayoutMetrics", json!({})).await?;
    let view = &metrics["cssVisualViewport"];
    let number = |v: &Value, key: &str, default: f64| v[key].as_f64().unwrap_or(default);
    let ratio = match soft(
        ctx,
        None,
        "Runtime.evaluate",
        json!({"expression": "devicePixelRatio", "returnByValue": true}),
    )
    .await?
    {
        Some(r) => r["result"]["value"]
            .as_f64()
            .filter(|r| *r > 0.0)
            .unwrap_or(1.0),
        None => 1.0,
    };
    let (x, y, width, height) = if let Some((b, _)) = &element {
        *b
    } else if full {
        let content = &metrics["cssContentSize"];
        (
            0.0,
            0.0,
            number(content, "width", 800.0),
            number(content, "height", 600.0).min(MAX_FULL_HEIGHT),
        )
    } else {
        (
            number(view, "pageX", 0.0),
            number(view, "pageY", 0.0),
            number(view, "clientWidth", 800.0),
            number(view, "clientHeight", 600.0),
        )
    };
    let scale = (MAX_EDGE / (width.max(height).max(1.0) * ratio)).min(1.0);
    // The clip counts CSS pixels unzoomed: at 150% the page's 800 are 1200.
    let zoom = number(view, "zoom", 1.0);
    let zoom = if zoom > 0.0 { zoom } else { 1.0 };
    let (x, y, width, height) = (x * zoom, y * zoom, width * zoom, height * zoom);
    let shot = ctx
        .call(
            "Page.captureScreenshot",
            json!({
                "format": "jpeg",
                "quality": JPEG_QUALITY,
                "clip": {"x": x, "y": y, "width": width, "height": height, "scale": scale},
                "captureBeyondViewport": full,
                "fromSurface": true,
            }),
        )
        .await?;
    let data = shot["data"].as_str().unwrap_or("");
    let jpeg = base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|e| invalid(format!("the screenshot was not readable: {e}")))?;
    let (jpeg, w, h) =
        fit(jpeg).map_err(|e| invalid(format!("the screenshot was not readable: {e}")))?;
    // How the picture's pixels map to the CSS pixels clicks take.
    let per_css = if width > 0.0 {
        f64::from(w) / (width / zoom)
    } else {
        1.0
    };
    let mut said = format!(
        "{} of page {} ({w}×{h} px for {}×{} CSS px: 1 CSS px is {} image px; {}){}.",
        match &element {
            Some((_, what)) => format!(
                "{} (at {}, {} of the document)",
                super::cap_first(what),
                (x / zoom).round(),
                (y / zoom).round()
            ),
            None if full => "The whole page".to_owned(),
            None => "The visible part".to_owned(),
        },
        ctx.id,
        (width / zoom).round(),
        (height / zoom).round(),
        (per_css * 100.0).round() / 100.0,
        if full || element.is_some() {
            "browser_click's x/y count from the viewport's top left, not this picture's"
        } else {
            "browser_click's x/y are these CSS px, from the top left"
        },
        if full && height >= MAX_FULL_HEIGHT {
            format!(", its first {MAX_FULL_HEIGHT} CSS px")
        } else {
            String::new()
        }
    );
    if let Some(path) = save {
        std::fs::write(&path, &jpeg)
            .map_err(|e| invalid(format!("could not write {}: {e}", path.display())))?;
        said.push_str(&format!(" Saved to {}.", path.display()));
    }
    Ok(ToolOutput {
        content: vec![
            Content::Text(said),
            Content::Image {
                mime: "image/jpeg".into(),
                data: base64::engine::general_purpose::STANDARD.encode(&jpeg),
            },
        ],
        is_error: false,
    })
}

/// Elements `browser_query` describes at most.
const MAX_QUERY: usize = 50;

/// `browser_query`'s reader: a fixed function over its JSON arguments, so
/// it runs no code of the agent's and needs no approval (K25).
const QUERY: &str = r#"(function(q) {
  let found;
  try { found = [...document.querySelectorAll(q.selector)]; }
  catch (e) { return {error: 'not a selector'}; }
  const vis = (e) => {
    const s = getComputedStyle(e), r = e.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none' && Number(s.opacity) > 0;
  };
  const describe = (e) => {
    const r = e.getBoundingClientRect();
    const out = {tag: e.tagName.toLowerCase()};
    const text = (e.innerText !== undefined ? e.innerText : e.textContent || '').trim().replace(/\s+/g, ' ');
    if (text) out.text = text.length > 300 ? text.slice(0, 300) + '…' : text;
    if ('value' in e && e.tagName !== 'BUTTON' && e.tagName !== 'LI') {
      out.value = e.type === 'password' ? (e.value ? '••••' : '') : String(e.value).slice(0, 300);
    }
    if ('checked' in e && (e.type === 'checkbox' || e.type === 'radio')) out.checked = e.checked;
    if (e.disabled) out.disabled = true;
    out.visible = vis(e);
    out.box = [Math.round(r.left), Math.round(r.top), Math.round(r.width), Math.round(r.height)];
    if (q.attributes.length) {
      out.attributes = {};
      for (const a of q.attributes) out.attributes[a] = e.getAttribute(a);
    }
    if (q.style.length) {
      const s = getComputedStyle(e);
      out.style = {};
      for (const p of q.style) out.style[p] = s.getPropertyValue(p);
    }
    return out;
  };
  return {count: found.length, elements: found.slice(0, q.limit).map(describe)};
})"#;

/// `browser_query`: what elements matching a selector say and look like.
pub async fn query(ctx: &Ctx, args: &Value) -> Reply {
    let Some(selector) = args
        .get("selector")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(invalid("selector is required"));
    };
    let names = |key: &str| -> Vec<String> {
        args.get(key)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .take(30)
                    .collect()
            })
            .unwrap_or_default()
    };
    let all = args.get("all").and_then(Value::as_bool).unwrap_or(false);
    let q = json!({
        "selector": selector,
        "attributes": names("attributes"),
        "style": names("style"),
        "limit": if all { MAX_QUERY } else { 1 },
    });
    let answer = ctx
        .call(
            "Runtime.evaluate",
            json!({"expression": format!("{QUERY}({q})"), "returnByValue": true}),
        )
        .await?;
    let value = &answer["result"]["value"];
    if value["error"].is_string() {
        return Err(invalid(format!(
            "{} is not a valid CSS selector",
            quote(selector, 100)
        )));
    }
    let count = value["count"].as_u64().unwrap_or(0);
    let mut out = format!(
        "{count} element{} on page {} match {}.",
        if count == 1 { "" } else { "s" },
        ctx.id,
        quote(selector, 100)
    );
    let elements = value["elements"].as_array().cloned().unwrap_or_default();
    if !elements.is_empty() {
        out.push_str(if all || count == 1 {
            " (box is x, y, width, height in CSS px of the viewport)"
        } else {
            " The first (all: true lists up to 50; box is x, y, width, height in CSS px of the viewport):"
        });
        for element in elements {
            out.push('\n');
            out.push_str(&element.to_string());
        }
        if all && count as usize > MAX_QUERY {
            out.push_str(&format!("\n… and {} more", count as usize - MAX_QUERY));
        }
    }
    Ok(ToolOutput::text(cap(out, "narrow the selector")))
}

/// The object group of what `browser_eval` holds on to while it reads it.
const EVAL_GROUP: &str = "monocode-eval";

pub async fn eval(ctx: &Ctx, args: &Value) -> Reply {
    let Some(expression) = args.get("expression").and_then(Value::as_str) else {
        return Err(invalid("expression is required"));
    };
    let await_promise = args
        .get("await_promise")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // Run once, by reference: what cannot be returned as JSON (`window`,
    // a DOM node, a cycle) is then described instead of failing, and the
    // expression's side effects never happen twice.
    let answer = ctx
        .act(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "awaitPromise": await_promise,
                "userGesture": true,
                "objectGroup": EVAL_GROUP,
            }),
        )
        .await?;
    if let Some(details) = answer.get("exceptionDetails") {
        let text = details["exception"]["description"]
            .as_str()
            .or(details["text"].as_str())
            .unwrap_or("exception");
        return Err(invalid(cap(
            format!("The expression threw: {text}"),
            "the exception is long",
        )));
    }
    let mut result = answer["result"].clone();
    if let Some(object) = result["objectId"].as_str() {
        let json = ctx
            .call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object,
                    "functionDeclaration": "function () { return this; }",
                    "returnByValue": true,
                }),
            )
            .await;
        // A node or a function comes back as `{}`: its description says more.
        let opaque = result["subtype"] == "node"
            || result["type"] == "function"
            || (result["className"].as_str()).is_some_and(|class| class != "Object");
        let by_value = json.ok().filter(|json| {
            let value = &json["result"]["value"];
            json.get("exceptionDetails").is_none()
                && !value.is_null()
                && !(opaque && value.as_object().is_some_and(|o| o.is_empty()))
        });
        if let Some(json) = by_value {
            result = json["result"].clone();
        }
        drop(ctx.cdp.call(
            "Runtime.releaseObjectGroup",
            json!({"objectGroup": EVAL_GROUP}),
            None,
        ));
    }
    let text = if let Some(value) = result["unserializableValue"].as_str() {
        value.to_owned()
    } else if result["type"] == "undefined" {
        "undefined".to_owned()
    } else if let Some(value) = result.get("value") {
        serde_json::to_string_pretty(value).unwrap_or_default()
    } else {
        result["description"]
            .as_str()
            .or(result["type"].as_str())
            .unwrap_or("undefined")
            .to_owned()
    };
    Ok(ToolOutput::text(cap(
        text,
        "return less, e.g. pick the fields you need or slice arrays",
    )))
}

fn clock(ms: f64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M:%S%.3f")
                .to_string()
        })
        .unwrap_or_default()
}

fn limit(args: &Value, default: usize, max: usize) -> usize {
    args.get("limit")
        .and_then(Value::as_u64)
        .map_or(default, |l| l as usize)
        .clamp(1, max)
}

fn no_log(page: &dyn Page) -> ToolOutput {
    invalid(format!(
        "page {} has not loaded yet, so it has no log; use it first (browser_snapshot)",
        page.info().id
    ))
}

pub fn console(page: &dyn Page, args: &Value) -> Reply {
    let level = match args.get("level").and_then(Value::as_str) {
        None => None,
        Some(name) => Some(Level::parse(name).ok_or_else(|| {
            invalid(format!("level is debug, log, warning or error, not {name}"))
        })?),
    };
    let log = page.log().ok_or_else(|| no_log(page))?;
    let entries = log.console(limit(args, 50, crate::browser::log::CONSOLE_ENTRIES), level);
    let id = page.info().id;
    if entries.is_empty() {
        return Ok(ToolOutput::text(format!(
            "Page {id} has no console messages{}.",
            if level.is_some() {
                " at that level"
            } else {
                ""
            }
        )));
    }
    let mut out = format!("Console of page {id}, oldest first:\n");
    for entry in entries {
        out.push_str(&format!(
            "{} {:<7} {}",
            clock(entry.time),
            entry.level.name(),
            entry.text
        ));
        if let Some(source) = entry.source {
            out.push_str(&format!("  ({source})"));
        }
        out.push('\n');
    }
    Ok(ToolOutput::text(cap(
        out.trim_end().to_owned(),
        "ask for fewer with limit or level",
    )))
}

/// Which requests `browser_network` lists: each given part must match.
#[derive(Default)]
struct NetworkWanted {
    /// Anywhere in the URL, or the type.
    text: Option<String>,
    /// The host, or a parent domain of it.
    host: Option<String>,
    /// The path's first segments, or a glob over the path with `*`.
    path: Option<String>,
    method: Option<String>,
    /// `404`, `4xx`, or `failed`.
    status: Option<String>,
}

impl NetworkWanted {
    fn from(args: &Value) -> Result<Self, ToolOutput> {
        let text = |key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_lowercase)
        };
        let status = match args.get("status") {
            Some(Value::Number(n)) => Some(n.to_string()),
            _ => text("status"),
        };
        if let Some(status) = &status {
            let ok = status == "failed"
                || (status.len() == 3
                    && status.chars().next().is_some_and(|c| c.is_ascii_digit())
                    && status[1..].chars().all(|c| c.is_ascii_digit() || c == 'x'));
            if !ok {
                return Err(invalid(
                    "status is a code like 404, a class like 4xx, or failed",
                ));
            }
        }
        Ok(NetworkWanted {
            text: text("filter"),
            host: text("host").map(|h| h.trim_start_matches('.').to_owned()),
            path: text("path"),
            method: text("method"),
            status,
        })
    }

    fn any(&self) -> bool {
        self.text.is_some()
            || self.host.is_some()
            || self.path.is_some()
            || self.method.is_some()
            || self.status.is_some()
    }

    fn keeps(&self, e: &crate::browser::log::NetworkEntry) -> bool {
        let url = url::Url::parse(&e.url).ok();
        let lower = e.url.to_lowercase();
        if let Some(text) = &self.text {
            if !lower.contains(text.as_str()) && e.kind.to_lowercase() != *text {
                return false;
            }
        }
        if let Some(host) = &self.host {
            let Some(at) = url
                .as_ref()
                .and_then(|u| u.host_str())
                .map(str::to_lowercase)
            else {
                return false;
            };
            if at != *host && !at.ends_with(&format!(".{host}")) {
                return false;
            }
        }
        if let Some(path) = &self.path {
            let at = url
                .as_ref()
                .map_or(String::new(), |u| u.path().to_lowercase());
            // Whole segments: /api is /api and /api/login, not /apidocs.
            let met = if path.contains('*') {
                super::nav::glob(path, &at)
            } else {
                at == *path
                    || path.ends_with('/') && at.starts_with(path.as_str())
                    || at.starts_with(&format!("{path}/"))
            };
            if !met {
                return false;
            }
        }
        if let Some(method) = &self.method {
            if e.method.to_lowercase() != *method {
                return false;
            }
        }
        if let Some(status) = &self.status {
            let met = match (status.as_str(), e.status) {
                ("failed", _) => e.failed.is_some(),
                (_, Some(code)) => {
                    let code = code.to_string();
                    code.len() == 3
                        && status
                            .chars()
                            .zip(code.chars())
                            .all(|(want, got)| want == 'x' || want == got)
                }
                (_, None) => false,
            };
            if !met {
                return false;
            }
        }
        true
    }
}

pub async fn network(page: &dyn Page, args: &Value) -> Reply {
    let log = page.log().ok_or_else(|| no_log(page))?;
    let id = page.info().id;
    if let Some(request) = args.get("body_of").and_then(Value::as_str) {
        let (body, encoded) = match log.response_body(request).await {
            Ok(body) => body,
            Err(CdpError::Gone) => return Err(super::page_gone(id)),
            Err(error) => {
                return Err(invalid(format!("no body for request {request}: {error}")));
            }
        };
        let text = if encoded {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&body)
                .unwrap_or_default();
            match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(bytes) => {
                    return Ok(ToolOutput::text(format!(
                        "The body of request {request} is binary, {} bytes.",
                        bytes.as_bytes().len()
                    )));
                }
            }
        } else {
            body
        };
        return Ok(ToolOutput::text(cap(
            text,
            "the body is long; browser_eval can fetch and pick parts of it",
        )));
    }
    let wanted = NetworkWanted::from(args)?;
    let entries = log.network_where(limit(args, 50, crate::browser::log::NETWORK_ENTRIES), |e| {
        wanted.keeps(e)
    });
    if entries.is_empty() {
        return Ok(ToolOutput::text(format!(
            "Page {id} has no requests{}.",
            if wanted.any() { " like that" } else { "" }
        )));
    }
    let mut out = format!("Requests of page {id}, oldest first (id method status type url):\n");
    for e in entries {
        let status = match (&e.failed, e.status, e.finished) {
            (Some(failed), _, _) => format!("failed ({failed})"),
            (None, Some(status), _) => status.to_string(),
            (None, None, false) => "pending".into(),
            (None, None, true) => "-".into(),
        };
        out.push_str(&format!(
            "{} {} {} {} {}",
            e.request_id,
            e.method,
            status,
            e.kind.to_lowercase(),
            short_url(&e.url)
        ));
        // A failed request's size is that of Chromium's error page.
        if let Some(size) = e.size.filter(|_| e.failed.is_none()) {
            out.push_str(&format!(" {} B", size as u64));
        }
        out.push('\n');
    }
    Ok(ToolOutput::text(cap(
        out.trim_end().to_owned(),
        "ask for fewer with limit or filter",
    )))
}

/// A URL as the network list shows it: `data:` URLs by their type and
/// length (their payload is often hundreds of KB of base64), others cut at
/// 300 characters.
fn short_url(url: &str) -> String {
    const MAX: usize = 300;
    if let Some(rest) = url.strip_prefix("data:") {
        let kind = rest.split([',', ';']).next().unwrap_or_default();
        let kind = if kind.is_empty() { "text/plain" } else { kind };
        return format!("data:{kind},… ({} characters)", url.chars().count());
    }
    if url.chars().count() <= MAX {
        return url.to_owned();
    }
    let cut: String = url.chars().take(MAX).collect();
    format!("{cut}… ({} characters)", url.chars().count())
}

pub async fn dialog(page: &dyn Page, args: &Value) -> Reply {
    let accept = match args.get("action").and_then(Value::as_str) {
        Some("accept") => true,
        Some("dismiss") => false,
        _ => return Err(invalid("action is accept or dismiss")),
    };
    let id = page.info().id;
    let Some(dialog) = page.dialog() else {
        // A passkey request's dialog is Chromium's: it can only be cancelled.
        if let Some(passkey) = page.pending_passkey() {
            if accept {
                return Err(invalid(format!(
                    "page {id} waits for a passkey ({}): only the user can finish it on their phone; dismiss cancels it",
                    passkey.origin
                )));
            }
            if page.cancel_passkey().await {
                return Ok(ToolOutput::text(format!(
                    "Cancelled the passkey request of {} on page {id}; the page sees it as cancelled by the user.",
                    passkey.origin
                )));
            }
        }
        return Err(invalid(format!("page {id} has no dialog open")));
    };
    let text = args.get("text").and_then(Value::as_str);
    if !page.answer_dialog(accept, text) {
        return Err(invalid(format!("page {id} has no dialog open")));
    }
    Ok(ToolOutput::text(format!(
        "{} {} on page {id}{}.",
        if accept { "Accepted" } else { "Dismissed" },
        super::describe_dialog(&dialog),
        match (accept, text) {
            (true, Some(text)) => format!(" with {}", quote(text, 100)),
            _ => String::new(),
        }
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big_screenshots_are_scaled_to_the_longest_edge() {
        let image = image::RgbImage::from_pixel(3000, 1000, image::Rgb([200, 30, 30]));
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 80)
            .encode_image(&image)
            .unwrap();
        let (small, w, h) = fit(jpeg).unwrap();
        assert_eq!((w, h), (1568, 523));
        let (_, w2, h2) = fit(small).unwrap();
        assert_eq!((w2, h2), (1568, 523));
    }
}
