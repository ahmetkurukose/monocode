//! Reading a page as Markdown (`browser_page_read`) and showing the user
//! where a quote is (`browser_highlight`), copilot-and-layers.md Faz B.
//!
//! Both are fixed scripts over JSON arguments, as `browser_query`'s reader:
//! they run no code of the agent's and need no approval (K25).

use serde_json::{Value, json};

use super::{Ctx, Reply, cap, invalid, quote};
use crate::browser::ToolOutput;

/// `max_chars` by default, and its bounds.
const DEFAULT_CHARS: usize = 20_000;
const MIN_CHARS: usize = 500;
const MAX_CHARS: usize = 28_000;
/// The reader returns at most this much; the rest it only counts.
const READER_LIMIT: usize = 200_000;

/// `browser_page_read`'s reader: the page's (or one element's) content as
/// Markdown. Hidden elements, scripts and form controls are left out, so
/// no input's value is ever read. Answers `{title, url, markdown, more,
/// partial}` (`partial`: it stopped walking a huge page) or `{error}`.
const READER: &str = r#"(function(o) {
  try {
    const SKIP = new Set(['script', 'style', 'noscript', 'template', 'svg', 'canvas', 'iframe',
      'frame', 'object', 'embed', 'video', 'audio', 'map', 'input', 'textarea', 'select',
      'option', 'button', 'datalist', 'head', 'link', 'meta']);
    const CHROME = new Set(['nav', 'aside']);
    const CHROME_ROLES = new Set(['navigation', 'complementary', 'banner', 'contentinfo', 'search']);
    const BLOCK = new Set(['address', 'article', 'aside', 'body', 'center', 'details', 'dir', 'div',
      'dl', 'fieldset', 'figure', 'footer', 'form', 'header', 'hgroup', 'main', 'menu', 'nav',
      'p', 'section', 'summary', 'figcaption', 'caption', 'html', 'legend', 'tr', 'tbody',
      'thead', 'tfoot']);
    // Indentation and code blocks travel as placeholders, so that tidying
    // the text around them never touches them.
    const PAD = '\u0001';
    const codes = [];
    let budget = 100000;
    let root = null;
    let auto = false;
    if (o.selector) {
      try { root = document.querySelector(o.selector); } catch (e) { return {error: 'selector'}; }
      if (!root) return {error: 'no_match'};
    } else {
      const body = document.body || document.documentElement;
      const size = (el) => { try { return (el.innerText || '').length; } catch (e) { return 0; } };
      const total = size(body);
      let best = null, bestSize = 0;
      for (const el of document.querySelectorAll('main, article, [role=main]')) {
        const n = size(el);
        if (n > bestSize) { best = el; bestSize = n; }
      }
      if (best && bestSize >= total * 0.5) root = best;
      else { root = body; auto = true; }
    }
    const hidden = (el) => {
      if (el.hidden || el.getAttribute('aria-hidden') === 'true') return true;
      const s = getComputedStyle(el);
      return s.display === 'none' || s.visibility === 'hidden' || s.visibility === 'collapse';
    };
    const chrome = (el, name) => {
      if (!auto) return false;
      if (CHROME.has(name) || CHROME_ROLES.has(el.getAttribute('role') || '')) return true;
      return (name === 'header' || name === 'footer') && !el.closest('article, main, [role=main]');
    };
    const tidy = (text) => text
      .split('\n')
      .map((line) => line.replace(/^[ \t]+|[ \t]+$/g, '').replace(/ {2,}/g, ' '))
      .join('\n')
      .replace(/\n{3,}/g, '\n\n')
      .trim();
    const oneLine = (text) => tidy(text).replace(/\s*\n\s*/g, ' ');
    const esc = (url) => url.replace(/[()\s]/g, (c) => '%' + c.charCodeAt(0).toString(16).toUpperCase().padStart(2, '0'));
    const wrap = (text, mark) => {
      const m = /^(\s*)([\s\S]*?)(\s*)$/.exec(text);
      return m[2] ? m[1] + mark + m[2] + mark + m[3] : text;
    };
    // Open shadow roots read as the page shows them, slots with what they show.
    const kids = (el) => {
      let nodes = el.childNodes;
      if (el.shadowRoot) nodes = el.shadowRoot.childNodes;
      else if (el.localName === 'slot' && el.assignedNodes().length) nodes = el.assignedNodes();
      let out = '';
      for (const child of nodes) out += render(child);
      return out;
    };
    const list = (el, ordered) => {
      let n = ordered ? (parseInt(el.getAttribute('start'), 10) || 1) : 1;
      const items = [];
      for (const child of el.children) {
        if (SKIP.has(child.localName) || hidden(child)) continue;
        const body = tidy(child.localName === 'li' ? kids(child) : render(child)).replace(/\n{2,}/g, '\n');
        if (!body) continue;
        const marker = ordered ? (n++) + '. ' : '- ';
        const pad = PAD.repeat(marker.length);
        items.push(marker + body.split('\n').map((line, i) => (i ? pad + line : line)).join('\n'));
      }
      return items.length ? '\n\n' + items.join('\n') + '\n\n' : '';
    };
    const table = (el) => {
      const rows = [];
      for (const tr of el.rows) {
        if (hidden(tr)) continue;
        const cells = [...tr.cells].filter((c) => !hidden(c))
          .map((c) => oneLine(kids(c)).replace(/\|/g, '\\|'));
        if (cells.some((c) => c)) rows.push(cells);
      }
      const width = Math.max(0, ...rows.map((r) => r.length));
      // A one-column table is layout: its cells read as blocks.
      if (width < 2) return '\n\n' + rows.map((r) => r.join(' ')).join('\n\n') + '\n\n';
      const line = (cells) => {
        const full = cells.slice();
        while (full.length < width) full.push('');
        return '| ' + full.join(' | ') + ' |';
      };
      const out = [line(rows[0]), line(new Array(width).fill('---'))];
      for (const r of rows.slice(1)) out.push(line(r));
      return '\n\n' + out.join('\n') + '\n\n';
    };
    const render = (node) => {
      if (budget-- <= 0) return '';
      if (node.nodeType === 3) return node.data.replace(/\s+/g, ' ');
      if (node.nodeType !== 1) return '';
      const el = node;
      const name = el.localName;
      if (SKIP.has(name) || hidden(el) || chrome(el, name)) return '';
      switch (name) {
        case 'h1': case 'h2': case 'h3': case 'h4': case 'h5': case 'h6': {
          const text = oneLine(kids(el));
          return text ? '\n\n' + '#'.repeat(Number(name[1])) + ' ' + text + '\n\n' : '';
        }
        case 'br': return '\n';
        case 'hr': return '\n\n---\n\n';
        case 'strong': case 'b': return wrap(kids(el), '**');
        case 'em': case 'i': return wrap(kids(el), '*');
        case 'code': {
          const text = el.textContent.replace(/\s+/g, ' ');
          if (!text.trim()) return '';
          const tick = text.includes('`') ? '``' : '`';
          return tick + text + tick;
        }
        case 'pre': {
          const code = el.textContent.replace(/\n+$/, '');
          if (!code.trim()) return '';
          const of = el.querySelector('code') || el;
          const lang = /(?:lang|language)-([\w+#.-]+)/.exec((of.getAttribute('class') || '') + ' ' + (el.getAttribute('class') || ''));
          const fence = code.includes('```') ? '~~~~' : '```';
          codes.push(fence + (lang ? lang[1] : '') + '\n' + code + '\n' + fence);
          return '\n\n\u0002' + (codes.length - 1) + '\u0002\n\n';
        }
        case 'a': {
          const text = oneLine(kids(el));
          const href = typeof el.href === 'string' ? el.href : '';
          if (!text || !o.links || !/^(https?|mailto|ftp|file):/i.test(href)) return text;
          return '[' + text.replace(/([\[\]])/g, '\\$1') + '](' + esc(href) + ')';
        }
        case 'img': {
          const alt = (el.getAttribute('alt') || '').replace(/\s+/g, ' ').trim();
          const src = el.currentSrc || el.src || '';
          if (!alt || !/^https?:/i.test(src)) return alt ? ' ' + alt + ' ' : '';
          return '![' + alt.replace(/([\[\]])/g, '\\$1') + '](' + esc(src) + ')';
        }
        case 'ul': case 'menu': return list(el, false);
        case 'ol': return list(el, true);
        case 'li': return list({children: [el], getAttribute: () => null}, false);
        case 'blockquote': {
          const text = tidy(kids(el));
          return text ? '\n\n' + text.split('\n').map((l) => (l ? '> ' + l : '>')).join('\n') + '\n\n' : '';
        }
        case 'table': return table(el);
        case 'dt': { const text = oneLine(kids(el)); return text ? '\n\n**' + text + '**\n' : ''; }
        case 'dd': return '\n' + kids(el) + '\n\n';
        case 'td': case 'th': return ' ' + kids(el) + ' ';
        default: {
          const text = kids(el);
          return BLOCK.has(name) ? '\n\n' + text + '\n\n' : text;
        }
      }
    };
    let markdown = tidy(render(root))
      .replace(/\u0001/g, ' ')
      .replace(/\u0002(\d+)\u0002/g, (_, i) => codes[Number(i)]);
    let more = 0;
    if (markdown.length > o.limit) {
      more = markdown.length - o.limit;
      markdown = markdown.slice(0, o.limit);
    }
    return {title: document.title || '', url: location.href, markdown, more, partial: budget <= 0};
  } catch (e) {
    return {error: 'failed', message: String(e && e.message || e)};
  }
})"#;

/// `browser_page_read`: the page's readable content as Markdown.
pub async fn page_read(ctx: &Ctx, args: &Value) -> Reply {
    let selector = match args.get("selector") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => Some(s.trim().to_owned()),
        Some(_) => return Err(invalid("selector must be a CSS selector")),
    };
    let links = match args.get("links") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(invalid("links must be true or false")),
    };
    let max_chars = match args.get("max_chars") {
        None | Some(Value::Null) => DEFAULT_CHARS,
        Some(v) => {
            let n = v
                .as_u64()
                .or_else(|| v.as_f64().filter(|f| *f >= 1.0).map(|f| f as u64))
                .filter(|n| *n >= 1)
                .ok_or_else(|| invalid("max_chars must be a positive integer"))?;
            (n as usize).clamp(MIN_CHARS, MAX_CHARS)
        }
    };
    let o = json!({"selector": selector, "links": links, "limit": READER_LIMIT});
    let answer = ctx
        .call(
            "Runtime.evaluate",
            json!({"expression": format!("{READER}({o})"), "returnByValue": true}),
        )
        .await?;
    let value = &answer["result"]["value"];
    let selector_name = || quote(selector.as_deref().unwrap_or(""), 100);
    match value["error"].as_str() {
        Some("selector") => {
            return Err(invalid(format!(
                "{} is not a valid CSS selector",
                selector_name()
            )));
        }
        Some("no_match") => {
            return Err(ToolOutput::error(
                "browser_not_found",
                format!("no element on page {} matches {}", ctx.id, selector_name()),
            ));
        }
        Some(_) => {
            return Err(ToolOutput::error(
                "browser_read_failed",
                format!(
                    "page {} could not be read: {}",
                    ctx.id,
                    value["message"].as_str().unwrap_or("the reader failed")
                ),
            ));
        }
        None => {}
    }
    let Some(markdown) = value["markdown"].as_str() else {
        return Err(ToolOutput::error(
            "browser_read_failed",
            format!("page {} did not answer the reader; try again", ctx.id),
        ));
    };
    let mut out = document(
        value["title"].as_str().unwrap_or(""),
        value["url"].as_str().unwrap_or(""),
        markdown,
        value["more"].as_u64().unwrap_or(0) as usize,
        max_chars,
        selector.is_some(),
    );
    if value["partial"].as_bool() == Some(true) {
        out.push_str("\n\n…(the page is too big to read whole: this is its start; read a part with selector)");
    }
    Ok(ToolOutput::text(cap(out, "read a part with selector")))
}

/// The answer: `# title`, `URL: url`, then `markdown` cut to `max_chars`
/// (at a line end when one is near), saying how much was left out
/// (`more` the reader already left out besides).
fn document(
    title: &str,
    url: &str,
    markdown: &str,
    more: usize,
    max_chars: usize,
    part: bool,
) -> String {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = format!(
        "# {}\nURL: {url}\n\n",
        if title.is_empty() {
            "(untitled)"
        } else {
            title.as_str()
        }
    );
    let markdown = markdown.trim();
    if markdown.is_empty() {
        out.push_str(if part {
            "(no readable text in that element)"
        } else {
            "(the page has no readable text)"
        });
        return out;
    }
    let total = markdown.chars().count();
    let (kept, left) = if total > max_chars {
        let mut end = markdown
            .char_indices()
            .nth(max_chars)
            .map_or(markdown.len(), |(at, _)| at);
        if let Some(line_end) = markdown[..end].rfind('\n').filter(|&n| n > end / 2) {
            end = line_end;
        }
        let kept = markdown[..end].trim_end();
        (kept, total - kept.chars().count())
    } else {
        (markdown, 0)
    };
    out.push_str(kept);
    let left = left + more;
    if left > 0 {
        out.push_str(&format!(
            "\n\n…(truncated: {left} more characters; read a part with selector)"
        ));
    }
    out
}

/// The longest quote `browser_highlight` looks for.
const MAX_QUOTE: usize = 2_000;

/// `browser_highlight`'s finder: the first place the page's visible text
/// has the quote (case and spacing aside), scrolled to the middle and
/// highlighted. Answers `{found, context, method}`, `{found: false}`,
/// `{cleared}` or `{error}`.
const HIGHLIGHT: &str = r#"(function(o) {
  try {
    const NAME = 'socode-quote';
    const MARK = 'data-socode-quote';
    const clear = () => {
      try { if (window.CSS && CSS.highlights) CSS.highlights.delete(NAME); } catch (e) {}
      for (const el of document.querySelectorAll('[' + MARK + ']')) {
        el.style.outline = el.getAttribute(MARK);
        el.removeAttribute(MARK);
      }
    };
    clear();
    if (o.clear) return {cleared: true};
    const FOLD = {'\u2018': "'", '\u2019': "'", '\u201c': '"', '\u201d': '"', '\u2013': '-',
      '\u2014': '-', '\u2026': '...', '\u00ad': ''};
    const fold = (ch) => (ch in FOLD ? FOLD[ch] : ch.toLowerCase());
    const needle = [...o.text].filter((ch) => !/\s/.test(ch)).map(fold).join('');
    if (!needle) return {found: false};
    const SKIP = new Set(['SCRIPT', 'STYLE', 'NOSCRIPT', 'TEMPLATE', 'TEXTAREA', 'SELECT', 'OPTION']);
    const shown = new Map();
    const visible = (el) => {
      if (!el) return false;
      if (shown.has(el)) return shown.get(el);
      let yes = !SKIP.has(el.tagName);
      if (yes) {
        yes = el.checkVisibility
          ? el.checkVisibility({visibilityProperty: true, checkVisibilityCSS: true})
          : el.getClientRects().length > 0;
      }
      shown.set(el, yes);
      return yes;
    };
    // The page's visible text without whitespace, each character mapped
    // back to its text node and offset.
    let flat = '';
    const at = [];
    const walker = document.createTreeWalker(document.body || document.documentElement, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (!visible(node.parentElement)) continue;
      const data = node.data;
      for (let i = 0; i < data.length; i++) {
        const ch = data[i];
        if (/\s/.test(ch)) continue;
        const f = fold(ch);
        for (let k = 0; k < f.length; k++) { flat += f[k]; at.push([node, i]); }
      }
      if (flat.length > 2000000) break;
    }
    let range = null;
    const index = flat.indexOf(needle);
    if (index >= 0) {
      const start = at[index], end = at[index + needle.length - 1];
      range = document.createRange();
      range.setStart(start[0], start[1]);
      range.setEnd(end[0], Math.min(end[1] + 1, end[0].data.length));
    } else if (typeof window.find === 'function') {
      // The browser's own find, for text the walk could not match.
      const selection = getSelection();
      const before = selection.rangeCount ? selection.getRangeAt(0).cloneRange() : null;
      try {
        if (window.find(o.text, false, false, true, false, false, false) && selection.rangeCount) {
          range = selection.getRangeAt(0).cloneRange();
        }
      } catch (e) {}
      selection.removeAllRanges();
      if (before) selection.addRange(before);
    }
    if (!range) return {found: false};
    let el = range.startContainer.nodeType === 1 ? range.startContainer : range.startContainer.parentElement;
    if (el) el.scrollIntoView({block: 'center', inline: 'nearest'});
    let method = 'outline';
    if (window.CSS && CSS.highlights && typeof Highlight === 'function') {
      CSS.highlights.set(NAME, new Highlight(range));
      const css = '::highlight(' + NAME + '){background-color:#ffe066;color:#000}';
      let styled = false;
      try {
        if (!window.__socodeQuoteSheet) {
          const sheet = new CSSStyleSheet();
          sheet.replaceSync(css);
          document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
          window.__socodeQuoteSheet = sheet;
        }
        styled = true;
      } catch (e) {}
      if (!styled && !document.getElementById('socode-quote-style')) {
        const style = document.createElement('style');
        style.id = 'socode-quote-style';
        style.textContent = css;
        (document.head || document.documentElement).appendChild(style);
      }
      method = 'highlight';
    } else {
      let box = range.commonAncestorContainer;
      if (box.nodeType !== 1) box = box.parentElement;
      if (box) {
        box.setAttribute(MARK, box.style.outline || '');
        box.style.outline = '3px solid #ffb700';
        setTimeout(() => {
          if (box.hasAttribute(MARK)) { box.style.outline = box.getAttribute(MARK); box.removeAttribute(MARK); }
        }, 10000);
      }
    }
    // The sentence around the quote, from its block's text.
    const quoteText = range.toString().replace(/\s+/g, ' ').trim();
    let block = el;
    while (block && block.parentElement && /^inline/.test(getComputedStyle(block).display)) block = block.parentElement;
    const text = ((block && block.innerText) || '').replace(/\s+/g, ' ').trim();
    let context = quoteText;
    const from = text.toLowerCase().indexOf(quoteText.toLowerCase());
    if (from >= 0) {
      const head = text.slice(0, from);
      const marks = [...head.matchAll(/[.!?]\s/g)];
      const start = marks.length ? marks[marks.length - 1].index + 2 : 0;
      const tail = /[.!?](\s|$)/.exec(text.slice(from + quoteText.length));
      const end = tail ? from + quoteText.length + tail.index + 1 : text.length;
      context = text.slice(Math.max(start, from - 300), Math.min(end, from + quoteText.length + 300));
    }
    return {found: true, method, context};
  } catch (e) {
    return {error: String(e && e.message || e)};
  }
})"#;

/// `browser_highlight`: shows the user where a quote is on the page.
pub async fn highlight(ctx: &Ctx, args: &Value) -> Reply {
    let clear = args.get("clear").and_then(Value::as_bool).unwrap_or(false);
    let text = args
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let text = match (clear, text) {
        (true, _) => "",
        (false, Some(text)) => text,
        (false, None) => {
            return Err(invalid(
                "text is required: the quote to find (or clear: true)",
            ));
        }
    };
    if text.chars().count() > MAX_QUOTE {
        return Err(invalid(
            "text is too long; give a sentence or two of the quote",
        ));
    }
    let o = json!({"text": text, "clear": clear});
    let answer = ctx
        .call(
            "Runtime.evaluate",
            json!({"expression": format!("{HIGHLIGHT}({o})"), "returnByValue": true}),
        )
        .await?;
    let value = &answer["result"]["value"];
    if let Some(error) = value["error"].as_str() {
        return Err(ToolOutput::error(
            "browser_highlight_failed",
            format!("page {} could not highlight: {error}", ctx.id),
        ));
    }
    if clear {
        return Ok(ToolOutput::text(format!(
            "Removed the highlight from page {}.",
            ctx.id
        )));
    }
    if value["found"].as_bool() != Some(true) {
        return Err(ToolOutput::error(
            "browser_not_found",
            format!(
                "{} is not in the visible text of page {}; check the wording with browser_page_read",
                quote(text, 100),
                ctx.id
            ),
        ));
    }
    let mut out = format!(
        "Found {} on page {}: scrolled to the middle of the view and highlighted",
        quote(text, 100),
        ctx.id
    );
    if value["method"] == "outline" {
        out.push_str(" (its element outlined for 10 s)");
    }
    out.push('.');
    if let Some(context) = value["context"].as_str().filter(|c| !c.is_empty()) {
        out.push_str(&format!(" In context: {}", quote(context, 600)));
    }
    if !ctx.page.info().shown {
        out.push_str("\nThe user does not see this page now; show it with browser_tab_show.");
    }
    Ok(ToolOutput::text(out))
}

#[cfg(test)]
mod tests {
    use super::document;

    #[test]
    fn documents_start_with_their_title_and_url() {
        let doc = document(
            " A \n page ",
            "https://a.test/",
            "## Hi\n\ntext",
            0,
            100,
            false,
        );
        assert_eq!(doc, "# A page\nURL: https://a.test/\n\n## Hi\n\ntext");
        let empty = document("", "https://a.test/", "  ", 0, 100, false);
        assert_eq!(
            empty,
            "# (untitled)\nURL: https://a.test/\n\n(the page has no readable text)"
        );
    }

    #[test]
    fn long_documents_are_cut_at_a_line_end() {
        let body = format!("{}\n{}", "a".repeat(80), "b".repeat(80));
        let doc = document("T", "u", &body, 0, 100, false);
        assert!(doc.ends_with(&format!(
            "{}\n\n…(truncated: 81 more characters; read a part with selector)",
            "a".repeat(80)
        )));
        // What the reader left out counts too; characters, not bytes.
        let doc = document("T", "u", &"é".repeat(10), 5, 4, false);
        assert!(
            doc.ends_with("éééé\n\n…(truncated: 11 more characters; read a part with selector)"),
            "{doc}"
        );
    }
}
