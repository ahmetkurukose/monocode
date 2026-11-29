//! The Layer tools (copilot-and-layers.md §5, Faz C): reading the user's
//! Layers, previewing a draft on a page, saving it (the user approves each
//! save, K76), turning Layers on, off or away and bringing back an earlier
//! version. The app keeps and applies them; these tools only check the
//! arguments and say what it answered.

use std::rc::Rc;

use serde_json::Value;

use super::{Ctx, Reply, invalid, page_list, quote};
use crate::browser::{Host, LayerChange, LayerDraft, LayerInfo, Page, Scope, ToolOutput};

/// The most CSS or JavaScript a draft may carry, in bytes.
const MAX_CODE: usize = 256 * 1024;
/// The most selectors a draft may hide.
const MAX_HIDE: usize = 200;

/// A Layer id: a number, or a number in a string.
fn layer_id(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
}

/// The host of `url` ("www.youtube.com"), lower case.
fn host_of(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    parsed
        .host_str()
        .filter(|h| !h.is_empty())
        .map(str::to_ascii_lowercase)
}

/// The site `domain` names: a host, or the host of a URL.
fn site(domain: &str) -> Option<String> {
    let domain = domain.trim().trim_end_matches('/');
    if domain.is_empty() {
        return None;
    }
    if domain.contains("://") {
        return host_of(domain);
    }
    host_of(&format!("https://{domain}"))
}

/// `browser_layers`: the Layers of a site, or all; one in full with `id`.
pub fn list(host: &dyn Host, scope: &Scope, args: &Value) -> Reply {
    let id = match args.get("id").filter(|v| !v.is_null()) {
        None => None,
        Some(value) => Some(
            layer_id(value).ok_or_else(|| invalid("id must be a Layer id from browser_layers"))?,
        ),
    };
    let domain = match (
        args.get("domain").filter(|v| !v.is_null()),
        args.get("page").filter(|v| !v.is_null()),
    ) {
        (Some(_), Some(_)) => return Err(invalid("give domain or page, not both")),
        (Some(domain), None) => {
            let named = domain
                .as_str()
                .ok_or_else(|| invalid("domain must be a site's host, e.g. www.youtube.com"))?;
            Some(site(named).ok_or_else(|| {
                invalid(format!(
                    "{} is not a site's host, e.g. www.youtube.com",
                    quote(named, 100)
                ))
            })?)
        }
        (None, Some(page)) => {
            let page = page_of(host, scope, page)?;
            let info = page.info();
            Some(host_of(&info.url).ok_or_else(|| {
                ToolOutput::error(
                    "browser_no_site",
                    format!(
                        "page {} is at {}, which is no site's page; Layers belong to http(s) sites",
                        info.id, info.url
                    ),
                )
            })?)
        }
        (None, None) => None,
    };
    let layers = host
        .layers(scope, domain.as_deref())
        .map_err(|e| ToolOutput::error("browser_layers_unavailable", e))?;
    if let Some(id) = id {
        let Some(layer) = layers.iter().find(|l| l.id == id) else {
            return Err(ToolOutput::error(
                "browser_no_layer",
                format!(
                    "there is no Layer {id}{}; browser_layers lists them",
                    domain
                        .as_deref()
                        .map(|d| format!(" for {d}"))
                        .unwrap_or_default()
                ),
            ));
        };
        return Ok(ToolOutput::text(super::cap(
            full(layer),
            "the Layer is long",
        )));
    }
    if layers.is_empty() {
        return Ok(ToolOutput::text(match &domain {
            Some(domain) => format!(
                "There are no Layers for {domain} yet. Make one with browser_layer_preview, then browser_layer_save."
            ),
            None => "There are no Layers yet. Make one with browser_layer_preview, then browser_layer_save.".to_owned(),
        }));
    }
    let mut out = match &domain {
        Some(domain) => format!("Layers of {domain} (browser_layers id shows one in full):\n"),
        None => "Layers (browser_layers id shows one in full):\n".to_owned(),
    };
    for layer in &layers {
        out.push_str(&format!("{}\n", summary(layer)));
    }
    Ok(ToolOutput::text(super::cap(
        out.trim_end().to_owned(),
        "give domain",
    )))
}

/// One line about `layer`: id, name, site, on or off, its size, its
/// earlier versions and its last JavaScript error.
fn summary(layer: &LayerInfo) -> String {
    let mut out = format!(
        "{} {} {} {} (CSS {}, JavaScript {}, hides {}{})",
        layer.id,
        quote(&layer.name, 80),
        layer.domain,
        if layer.enabled { "on" } else { "off" },
        size(&layer.css),
        size(&layer.javascript),
        layer.hide.len(),
        versions(layer)
    );
    if let Some(error) = &layer.last_error {
        out.push_str(&format!(" JavaScript error: {}", quote(error, 200)));
    }
    out
}

/// ", 2 earlier versions", or nothing.
fn versions(layer: &LayerInfo) -> String {
    match layer.versions {
        0 => String::new(),
        1 => ", 1 earlier version".to_owned(),
        n => format!(", {n} earlier versions"),
    }
}

fn size(code: &str) -> String {
    match code.trim().len() {
        0 => "none".to_owned(),
        n if n < 1024 => format!("{n} B"),
        n => format!("{:.1} KB", n as f64 / 1024.0),
    }
}

/// `layer` in full, as an agent rewrites it.
fn full(layer: &LayerInfo) -> String {
    let mut out = format!(
        "Layer {} {} for {}, {}.\n",
        layer.id,
        quote(&layer.name, 80),
        layer.domain,
        if layer.enabled { "on" } else { "off" }
    );
    if layer.versions > 0 {
        out.push_str(&format!(
            "It keeps {}; browser_layer_change revert brings back the previous one.\n",
            versions(layer).trim_start_matches(", ")
        ));
    }
    if let Some(error) = &layer.last_error {
        out.push_str(&format!(
            "Its JavaScript last threw: {}\n",
            quote(error, 500)
        ));
    }
    if layer.hide.is_empty() {
        out.push_str("Hides nothing.\n");
    } else {
        out.push_str("Hides:\n");
        for selector in &layer.hide {
            out.push_str(&format!("- {selector}\n"));
        }
    }
    for (title, lang, code) in [
        ("CSS", "css", &layer.css),
        ("JavaScript", "js", &layer.javascript),
    ] {
        if code.trim().is_empty() {
            out.push_str(&format!("{title}: none.\n"));
        } else {
            let fence = if code.contains("```") { "~~~~" } else { "```" };
            out.push_str(&format!(
                "{title}:\n{fence}{lang}\n{}\n{fence}\n",
                code.trim_end()
            ));
        }
    }
    out.trim_end().to_owned()
}

/// A page of `scope` named by `value`.
fn page_of(host: &dyn Host, scope: &Scope, value: &Value) -> Result<Rc<dyn Page>, ToolOutput> {
    let id =
        super::page_id(value).ok_or_else(|| invalid("page must be a page id from browser_tabs"))?;
    host.page(scope, id).ok_or_else(|| {
        ToolOutput::error(
            "browser_no_page",
            format!(
                "there is no page {id} here. {}",
                page_list(&host.pages(scope))
            ),
        )
    })
}

/// The draft in `args`; it must change something.
fn draft(args: &Value) -> Result<LayerDraft, ToolOutput> {
    let text = |key: &str| -> Result<String, ToolOutput> {
        match args.get(key) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(Value::String(s)) => Ok(s.clone()),
            Some(_) => Err(invalid(format!("{key} must be a string"))),
        }
    };
    let css = text("css")?;
    let javascript = text("javascript")?;
    for (key, code) in [("css", &css), ("javascript", &javascript)] {
        if code.len() > MAX_CODE {
            return Err(invalid(format!(
                "{key} is too long: at most {} KB",
                MAX_CODE / 1024
            )));
        }
    }
    let mut hide: Vec<String> = Vec::new();
    match args.get("hide") {
        None | Some(Value::Null) => {}
        Some(Value::Array(items)) => {
            for item in items {
                let selector = item
                    .as_str()
                    .ok_or_else(|| invalid("hide must be an array of CSS selectors"))?
                    .trim();
                if !selector.is_empty() && !hide.iter().any(|s| s == selector) {
                    hide.push(selector.to_owned());
                }
            }
        }
        Some(_) => return Err(invalid("hide must be an array of CSS selectors")),
    }
    if hide.len() > MAX_HIDE {
        return Err(invalid(format!("hide takes at most {MAX_HIDE} selectors")));
    }
    let id = match args.get("id").filter(|v| !v.is_null()) {
        None => None,
        Some(value) => Some(
            layer_id(value).ok_or_else(|| invalid("id must be a Layer id from browser_layers"))?,
        ),
    };
    let name = text("name")?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if name.chars().count() > 80 {
        return Err(invalid("name is too long: at most 80 characters"));
    }
    if css.trim().is_empty() && javascript.trim().is_empty() && hide.is_empty() {
        return Err(invalid(
            "give at least one of css, javascript and hide (clear: true takes a preview away)",
        ));
    }
    Ok(LayerDraft {
        id,
        name,
        css,
        javascript,
        hide,
    })
}

/// `browser_layer_preview`: shows a draft on the page, or takes it away.
pub async fn preview(ctx: &Ctx, args: &Value) -> Reply {
    let clear = args.get("clear").and_then(Value::as_bool).unwrap_or(false);
    let draft = if clear { None } else { Some(draft(args)?) };
    let answer = ctx
        .host
        .layer_preview(&ctx.scope, ctx.id, draft.as_ref())
        .await
        .map_err(|e| ToolOutput::error("browser_layer_failed", e))?;
    let mut out = if clear {
        format!("Took the Layer preview away from page {}.", ctx.id)
    } else {
        format!(
            "Previewing the Layer on page {} (not saved; a reload takes it away).",
            ctx.id
        )
    };
    let answer = answer.trim();
    if !answer.is_empty() {
        out.push(' ');
        out.push_str(answer);
    }
    Ok(ToolOutput::text(out))
}

/// `browser_layer_save`: saves a draft for the page's site.
pub fn save(host: &dyn Host, scope: &Scope, args: &Value) -> Reply {
    let Some(value) = args.get("page").filter(|v| !v.is_null()) else {
        return Err(invalid(
            "page is required: the Layer is saved for that page's site",
        ));
    };
    let page = page_of(host, scope, value)?;
    super::expect_url(&*page, args)?;
    let info = page.info();
    if host_of(&info.url).is_none() {
        return Err(ToolOutput::error(
            "browser_no_site",
            format!(
                "page {} is at {}, which is no site's page; Layers belong to http(s) sites",
                info.id, info.url
            ),
        ));
    }
    let draft = draft(args)?;
    let saved = host
        .layer_save(scope, info.id, &draft)
        .map_err(|e| ToolOutput::error("browser_layer_failed", e))?;
    Ok(ToolOutput::text(format!(
        "Saved{} Layer {} {}: it is {} for every page of {} from now on.\n{}",
        if draft.id.is_some() {
            " a new version of"
        } else {
            ""
        },
        saved.id,
        quote(&saved.name, 80),
        if saved.enabled { "on" } else { "off" },
        saved.domain,
        summary(&saved)
    )))
}

/// `browser_layer_change`: turns a Layer on or off, removes it or brings
/// back its previous version.
pub fn change(host: &dyn Host, scope: &Scope, args: &Value) -> Reply {
    let id = args
        .get("id")
        .filter(|v| !v.is_null())
        .ok_or_else(|| invalid("id is required: a Layer id from browser_layers"))
        .and_then(|v| {
            layer_id(v).ok_or_else(|| invalid("id must be a Layer id from browser_layers"))
        })?;
    let change = match args.get("change").and_then(Value::as_str) {
        Some("enable") => LayerChange::Enable,
        Some("disable") => LayerChange::Disable,
        Some("remove") => LayerChange::Remove,
        Some("revert") => LayerChange::Revert,
        Some(other) => {
            return Err(invalid(format!(
                "there is no change {}; give enable, disable, remove or revert",
                quote(other, 40)
            )));
        }
        None => {
            return Err(invalid(
                "change is required: enable, disable, remove or revert",
            ));
        }
    };
    let answer = host
        .layer_change(scope, id, change)
        .map_err(|e| ToolOutput::error("browser_layer_failed", e))?;
    Ok(ToolOutput::text(answer))
}
