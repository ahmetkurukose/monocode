//! The code editor's indentation rules, as functions of the text alone so
//! they can be tested without a window: what Enter, Tab, Backspace, a typed
//! closer and a paste do to the whitespace that leads a line.
//!
//! One question sits under all of them, [`next_indent`]: how far the line
//! after a given piece of code is indented. It is answered from the line
//! itself, with strings and comments blanked out: an unclosed bracket or a
//! block opener (`:` in Python, `do` in Ruby, an opening tag in HTML) adds a
//! level, a closer goes back to the line that opened it.
use std::{ops::Range, path::Path};

/// How a file indents: with tabs or spaces, and how many columns a level is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Style {
    pub tabs: bool,
    pub width: usize,
}

impl Style {
    /// One level of indentation.
    pub(crate) fn unit(&self) -> String {
        if self.tabs {
            "\t".into()
        } else {
            " ".repeat(self.width)
        }
    }
    /// Whitespace that reaches `col`.
    pub(crate) fn make(&self, col: usize) -> String {
        if self.tabs {
            format!(
                "{}{}",
                "\t".repeat(col / self.width),
                " ".repeat(col % self.width)
            )
        } else {
            " ".repeat(col)
        }
    }
    /// The column whitespace `ws` ends at.
    pub(crate) fn col(&self, ws: &str) -> usize {
        ws.chars().fold(0, |col, c| {
            if c == '\t' {
                col + self.width - col % self.width
            } else {
                col + 1
            }
        })
    }
    /// What the language of `path` usually uses.
    fn default_for(path: &str) -> Self {
        let (name, extension) = name_of(path);
        let tabs = matches!(extension.as_str(), "go" | "mk")
            || matches!(name.as_str(), "makefile" | "gnumakefile" | "go.mod");
        let width = match extension.as_str() {
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "json" | "jsonc"
            | "json5" | "yaml" | "yml" | "html" | "htm" | "xml" | "svg" | "vue" | "svelte"
            | "css" | "scss" | "sass" | "less" | "rb" | "lua" | "ex" | "exs" | "md"
            | "markdown" | "sh" | "bash" | "zsh" | "tf" | "nix" | "dart" | "graphql" | "gql" => 2,
            _ => 4,
        };
        Self { tabs, width }
    }
    /// What `text` itself uses, read from its first lines: tabs when more
    /// lines start with one than with spaces, else the commonest step
    /// between the indents of neighbouring lines.
    fn detect(text: &str) -> (Option<bool>, Option<usize>) {
        let (mut tab_led, mut space_led) = (0usize, 0usize);
        let mut steps = [0usize; 9];
        let mut previous = 0usize;
        for line in text.lines().take(4000) {
            if line.trim().is_empty() {
                continue;
            }
            let lead = leading(line);
            if lead.starts_with('\t') {
                tab_led += 1;
                continue;
            }
            if lead.len() >= 2 {
                space_led += 1;
            }
            let step = lead.len().abs_diff(previous);
            if (2..=8).contains(&step) {
                steps[step] += 1;
            }
            previous = lead.len();
        }
        if tab_led > space_led {
            return (Some(true), None);
        }
        let width = (2..=8)
            .filter(|step| steps[*step] > 0)
            .max_by_key(|step| (steps[*step], std::cmp::Reverse(*step)));
        (width.map(|_| false), width)
    }
    /// The style of the file at `path` holding `text`: its `.editorconfig`
    /// first, then what the text uses, then the language's habit.
    pub(crate) fn for_file(path: &str, text: &str) -> Self {
        let mut style = Self::default_for(path);
        let (tabs, width) = Self::detect(text);
        let config = editorconfig(Path::new(path));
        if let Some(tabs) = config.tabs.or(tabs) {
            style.tabs = tabs;
        }
        if let Some(width) = config.width.or(width) {
            style.width = width.clamp(1, 16);
        }
        style
    }
}

#[derive(Default)]
struct Config {
    tabs: Option<bool>,
    width: Option<usize>,
}

/// The indentation the `.editorconfig` files above `path` ask for. Files
/// nearer to it win; one marked `root` ends the walk.
fn editorconfig(path: &Path) -> Config {
    let mut config = Config::default();
    if !path.is_absolute() {
        return config;
    }
    for dir in path.ancestors().skip(1) {
        let Ok(source) = std::fs::read_to_string(dir.join(".editorconfig")) else {
            continue;
        };
        let Ok(relative) = path.strip_prefix(dir) else {
            continue;
        };
        let relative = relative.to_string_lossy().replace('\\', "/");
        let (found, root) = parse_editorconfig(&source, &relative);
        config.tabs = config.tabs.or(found.tabs);
        config.width = config.width.or(found.width);
        if root || (config.tabs.is_some() && config.width.is_some()) {
            break;
        }
    }
    config
}

/// What one `.editorconfig` says about the file at `relative`, and whether
/// it is the root one. Later sections override earlier ones.
fn parse_editorconfig(source: &str, relative: &str) -> (Config, bool) {
    let mut config = Config::default();
    let (mut root, mut applies, mut preamble) = (false, false, true);
    let (mut size, mut tab_width) = (None::<String>, None::<usize>);
    for line in source.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if let Some(pattern) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            preamble = false;
            applies = section_matches(pattern, relative);
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (
            key.trim().to_ascii_lowercase(),
            value.trim().to_ascii_lowercase(),
        );
        if preamble {
            root |= key == "root" && value == "true";
        } else if applies {
            match key.as_str() {
                "indent_style" => config.tabs = Some(value == "tab"),
                "indent_size" => size = Some(value),
                "tab_width" => tab_width = value.parse().ok(),
                _ => {}
            }
        }
    }
    config.width = match size.as_deref() {
        Some("tab") | None => tab_width,
        Some(size) => size.parse().ok(),
    };
    (config, root)
}

fn section_matches(pattern: &str, relative: &str) -> bool {
    let name = relative.rsplit('/').next().unwrap_or(relative);
    expand_braces(pattern).iter().any(|pattern| {
        match pattern.strip_prefix('/') {
            Some(anchored) => glob(anchored.as_bytes(), relative.as_bytes()),
            None if pattern.contains('/') => glob(pattern.as_bytes(), relative.as_bytes()),
            // A pattern without a slash names files at any depth.
            None => glob(pattern.as_bytes(), name.as_bytes()),
        }
    })
}

/// `a.{b,c}` as `a.b` and `a.c`.
fn expand_braces(pattern: &str) -> Vec<String> {
    let Some(open) = pattern.find('{') else {
        return vec![pattern.to_owned()];
    };
    let Some(close) = pattern[open..].find('}').map(|n| open + n) else {
        return vec![pattern.to_owned()];
    };
    let inner = &pattern[open + 1..close];
    if !inner.contains(',') {
        return vec![pattern.to_owned()];
    }
    inner
        .split(',')
        .flat_map(|choice| {
            expand_braces(&format!(
                "{}{choice}{}",
                &pattern[..open],
                &pattern[close + 1..]
            ))
        })
        .collect()
}

fn glob(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.first() {
        None => text.is_empty(),
        Some(b'*') if pattern.get(1) == Some(&b'*') => {
            let rest = &pattern[2..];
            (0..=text.len()).any(|n| glob(rest, &text[n..]))
        }
        Some(b'*') => {
            let rest = &pattern[1..];
            (0..=text.len())
                .take_while(|n| *n == 0 || text[n - 1] != b'/')
                .any(|n| glob(rest, &text[n..]))
        }
        Some(b'?') => text.first().is_some_and(|c| *c != b'/') && glob(&pattern[1..], &text[1..]),
        Some(c) => text.first() == Some(c) && glob(&pattern[1..], &text[1..]),
    }
}

/// Words that open, continue and close a block in a language that marks
/// blocks with words instead of brackets.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Keywords {
    /// A line starting with one of these opens a block.
    start: &'static [&'static str],
    /// So does a line ending with one of these.
    end: &'static [&'static str],
    /// These close a block and open the next (`else`).
    middle: &'static [&'static str],
    close: &'static [&'static str],
}

const RUBY: Keywords = Keywords {
    start: &[
        "def", "class", "module", "if", "unless", "while", "until", "for", "begin", "case",
    ],
    end: &["do"],
    middle: &["else", "elsif", "when", "rescue", "ensure"],
    close: &["end"],
};
const LUA: Keywords = Keywords {
    start: &["function", "if", "for", "while", "repeat"],
    end: &["then", "do", "else"],
    middle: &["else", "elseif"],
    close: &["end", "until"],
};
const SHELL: Keywords = Keywords {
    start: &[],
    end: &["then", "do", "else"],
    middle: &["else", "elif"],
    close: &["fi", "done", "esac"],
};
const ELIXIR: Keywords = Keywords {
    start: &[],
    end: &["do", "->"],
    middle: &["else", "rescue", "catch", "after"],
    close: &["end"],
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Family {
    /// Blocks in brackets; the rule for a language not known here too.
    Braces,
    Python,
    Yaml,
    Keyword(&'static Keywords),
    /// Tags: HTML, XML, Vue.
    Markup,
    /// Prose and data: a new line keeps the indent and nothing more.
    Plain,
}

/// What the rules need to know of a language.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lang {
    pub family: Family,
    pub(super) line_comment: Option<&'static str>,
    /// `/* */` comments.
    pub(super) block_comment: bool,
    /// `'` opens a string, not a character or a lifetime.
    pub(super) quote_strings: bool,
    /// `'a` names a lifetime, so an apostrophe is not half of a pair.
    pub(super) lifetimes: bool,
    /// Backticks quote text.
    pub(super) backticks: bool,
}

fn name_of(path: &str) -> (String, String) {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(path)
        .to_ascii_lowercase();
    let extension = name
        .rsplit_once('.')
        .map_or(String::new(), |(_, extension)| extension.to_owned());
    (name, extension)
}

impl Lang {
    pub(crate) fn for_path(path: &str) -> Self {
        let (name, extension) = name_of(path);
        let lang = |family, line_comment, block_comment, quote_strings| Self {
            family,
            line_comment,
            block_comment,
            quote_strings,
            lifetimes: extension == "rs",
            backticks: matches!(
                extension.as_str(),
                "js" | "jsx"
                    | "mjs"
                    | "cjs"
                    | "ts"
                    | "tsx"
                    | "mts"
                    | "cts"
                    | "go"
                    | "vue"
                    | "svelte"
                    | "md"
                    | "markdown"
                    | "sh"
                    | "bash"
                    | "zsh"
                    | "kt"
                    | "kts"
                    | "sql"
            ),
        };
        if matches!(name.as_str(), "makefile" | "gnumakefile") {
            return lang(Family::Plain, Some("#"), false, true);
        }
        match extension.as_str() {
            "py" | "pyi" | "pyw" => lang(Family::Python, Some("#"), false, true),
            "yaml" | "yml" => lang(Family::Yaml, Some("#"), false, true),
            "rb" | "rake" => lang(Family::Keyword(&RUBY), Some("#"), false, true),
            "lua" => lang(Family::Keyword(&LUA), Some("--"), false, true),
            "sh" | "bash" | "zsh" => lang(Family::Keyword(&SHELL), Some("#"), false, true),
            "ex" | "exs" => lang(Family::Keyword(&ELIXIR), Some("#"), false, true),
            "html" | "htm" | "xml" | "svg" | "vue" | "svelte" | "xhtml" | "plist" => {
                lang(Family::Markup, None, false, true)
            }
            "md" | "markdown" | "txt" | "log" | "diff" | "patch" | "csv" | "tsv" | "mk" => {
                lang(Family::Plain, None, false, true)
            }
            "rs" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "java" | "kt" | "kts"
            | "go" | "cs" | "scala" | "zig" | "m" | "mm" | "swift" => {
                lang(Family::Braces, Some("//"), true, false)
            }
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "dart" | "php"
            | "proto" | "groovy" | "gradle" | "jsonc" | "json5" | "scss" | "sass" | "less"
            | "sol" => lang(Family::Braces, Some("//"), true, true),
            "css" => lang(Family::Braces, None, true, true),
            "sql" => lang(Family::Braces, Some("--"), true, true),
            "toml" | "tf" | "tfvars" | "r" | "pl" | "pm" | "nix" | "conf" | "ini" | "cfg"
            | "properties" | "graphql" | "gql" | "ps1" => {
                lang(Family::Braces, Some("#"), false, true)
            }
            _ => lang(Family::Braces, None, false, true),
        }
    }
}

/// A replacement and where the caret goes inside its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Edit {
    pub range: Range<usize>,
    pub text: String,
    pub caret: usize,
}

pub(super) fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |n| n + 1)
}
pub(super) fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |n| at + n)
}
/// The spaces and tabs `line` starts with.
pub(super) fn leading(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}
pub(super) fn is_open(c: u8) -> bool {
    matches!(c, b'(' | b'[' | b'{')
}
pub(super) fn is_close(c: u8) -> bool {
    matches!(c, b')' | b']' | b'}')
}
pub(super) fn closer_of(c: u8) -> u8 {
    match c {
        b'(' => b')',
        b'[' => b']',
        _ => b'}',
    }
}

/// `line` with its strings and comments blanked, byte for byte, so what is
/// left is code and offsets still fit.
pub(super) fn mask(line: &str, lang: &Lang) -> Vec<u8> {
    scan(line, lang).0
}

/// [`mask`], and where the comment that runs to the end of the line starts.
pub(super) fn scan(line: &str, lang: &Lang) -> (Vec<u8>, Option<usize>) {
    let bytes = line.as_bytes();
    let mut out = bytes.to_vec();
    if matches!(lang.family, Family::Markup | Family::Plain) {
        return (out, None);
    }
    let mut comment = None;
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        let c = bytes[i];
        if let Some(marker) = lang.line_comment
            && bytes[i..].starts_with(marker.as_bytes())
            && (marker != "#" || i == 0 || bytes[i - 1].is_ascii_whitespace())
        {
            out[i..].fill(b' ');
            comment = Some(i);
            break;
        }
        if lang.block_comment && bytes[i..].starts_with(b"/*") {
            let end = line[i + 2..].find("*/").map_or(len, |n| i + 2 + n + 2);
            out[i..end].fill(b' ');
            i = end;
            continue;
        }
        let end = match c {
            b'"' | b'`' => Some(string_end(bytes, i)),
            b'\'' if lang.quote_strings || bytes.get(i + 1) == Some(&b'\\') => {
                Some(string_end(bytes, i))
            }
            // A character (`'a'`, `'é'`), which a lifetime (`'a`) is not.
            b'\'' => match bytes.get(i + 1) {
                Some(next) if next.is_ascii() => {
                    (bytes.get(i + 2) == Some(&b'\'')).then_some(i + 3)
                }
                Some(_) => (i + 2..(i + 6).min(len))
                    .find(|j| bytes[*j] == b'\'')
                    .map(|j| j + 1),
                None => None,
            },
            _ => None,
        };
        match end {
            Some(end) => {
                out[i..end].fill(b' ');
                i = end;
            }
            None => i += 1,
        }
    }
    (out, comment)
}

/// Where the string opened at `open` ends, past its closing quote, or the
/// end of the line when it is not closed there.
fn string_end(bytes: &[u8], open: usize) -> usize {
    let mut j = open + 1;
    while j < bytes.len() {
        if bytes[j] == b'\\' {
            j += 2;
        } else if bytes[j] == bytes[open] {
            return j + 1;
        } else {
            j += 1;
        }
    }
    bytes.len()
}

#[derive(Default)]
struct Brackets {
    /// Openers the line leaves open, and the last of them.
    open: usize,
    last_open: Option<usize>,
    /// The last closer whose opener is on an earlier line, unless it is
    /// among the closers the line starts with.
    stray: Option<usize>,
}

fn brackets(code: &[u8]) -> Brackets {
    let mut stack = Vec::new();
    let mut found = Brackets::default();
    let mut leading = true;
    for (i, c) in code.iter().enumerate() {
        if is_open(*c) {
            stack.push(i);
            leading = false;
        } else if is_close(*c) {
            if stack.pop().is_none() && !leading {
                found.stray = Some(i);
            }
        } else if !c.is_ascii_whitespace() {
            leading = false;
        }
    }
    found.open = stack.len();
    found.last_open = stack.last().copied();
    found
}

/// The opener of the bracket that a closer at `at` would close.
pub(super) fn find_open(text: &str, at: usize, lang: &Lang) -> Option<usize> {
    let mut depth = 0usize;
    let mut end = at;
    let mut start = line_start(text, at);
    for _ in 0..2000 {
        let code = mask(&text[start..line_end(text, start)], lang);
        for i in (0..end - start).rev() {
            if is_close(code[i]) {
                depth += 1;
            } else if is_open(code[i]) {
                if depth == 0 {
                    return Some(start + i);
                }
                depth -= 1;
            }
        }
        if start == 0 {
            break;
        }
        end = start - 1;
        start = line_start(text, end);
    }
    None
}

/// The whitespace leading the line that holds `at`.
fn lead_at(text: &str, at: usize) -> &str {
    let start = line_start(text, at);
    leading(&text[start..line_end(text, start)])
}

pub(super) fn first_word(code: &str) -> &str {
    let code = code.trim_start();
    let end = code
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(code.len());
    &code[..end]
}
fn last_word(code: &str) -> &str {
    code.trim_end()
        .rsplit(|c: char| c.is_whitespace())
        .next()
        .unwrap_or("")
}
fn has_word(code: &str, words: &[&str]) -> bool {
    code.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .any(|word| words.contains(&word))
}

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track",
    "wbr",
];

/// Whether `code` ends with a tag that opens an element.
fn opens_tag(code: &str) -> bool {
    let code = code.trim_end();
    if !code.ends_with('>') || code.ends_with("/>") || code.ends_with("-->") {
        return false;
    }
    let Some(open) = code.rfind('<') else {
        return false;
    };
    let tag = &code[open + 1..];
    if tag.starts_with(['/', '!', '?']) {
        return false;
    }
    let name = first_word(tag).to_ascii_lowercase();
    !name.is_empty() && !VOID_TAGS.contains(&name.as_str())
}

/// Whether code ending a line opens a block without a bracket.
fn opens_block(code: &str, lang: &Lang) -> bool {
    let code = code.trim_end();
    match lang.family {
        Family::Python => code.ends_with(':'),
        Family::Yaml => code.ends_with(':') || code.ends_with(": |") || code.ends_with(": >"),
        Family::Keyword(words) => {
            let first = first_word(code);
            words.end.contains(&last_word(code))
                || (code.ends_with('|') && has_word(code, &["do"]))
                || ((words.start.contains(&first) || words.middle.contains(&first))
                    && !has_word(
                        &code[code.len() - code.trim_start().len()..][first.len()..],
                        words.close,
                    ))
        }
        Family::Markup => opens_tag(code),
        Family::Braces | Family::Plain => false,
    }
}

struct Next {
    indent: String,
    /// The indent of a closer that takes a line of its own (`{|}`).
    closing: Option<String>,
}

/// How the line after `before` is indented. `before` starts the line at
/// `start` in `text` and is counted as indented by `lead`; `after` is what
/// follows the break on the new line.
fn next_indent(
    text: &str,
    start: usize,
    lead: &str,
    before: &str,
    after: &str,
    lang: &Lang,
    style: Style,
) -> Next {
    let masked = mask(before, lang);
    let code = String::from_utf8_lossy(&masked);
    let code = code.trim_end();
    let found = brackets(&masked);
    let deeper = format!("{lead}{}", style.unit());
    let keep = |indent: String| Next {
        indent,
        closing: None,
    };
    if lang.family == Family::Plain || code.trim().is_empty() {
        return keep(lead.to_owned());
    }
    let closes = after.bytes().next().filter(|c| is_close(*c));
    if found.open > 0 {
        return match closes {
            // Between a pair: the caret's line goes a level in and the
            // closer returns to the opener's indent.
            Some(close)
                if found.last_open == Some(code.len() - 1)
                    && closer_of(masked[code.len() - 1]) == close =>
            {
                Next {
                    indent: deeper,
                    closing: Some(lead.to_owned()),
                }
            }
            Some(_) => keep(lead.to_owned()),
            None => keep(deeper),
        };
    }
    if closes.is_some() {
        let opener = find_open(text, start + before.len(), lang);
        return keep(opener.map_or_else(
            || style.make(style.col(lead).saturating_sub(style.width)),
            |at| lead_at(text, at).to_owned(),
        ));
    }
    if lang.family == Family::Markup && opens_tag(code) {
        return if after.starts_with("</") {
            Next {
                indent: deeper,
                closing: Some(lead.to_owned()),
            }
        } else {
            keep(deeper)
        };
    }
    if opens_block(code, lang) {
        return keep(deeper);
    }
    if lang.family == Family::Yaml
        && let Some(item) = code.trim_start().strip_prefix("- ")
        && item.contains(": ")
    {
        // The keys of a list item line up under its first one.
        return keep(format!("{lead}  "));
    }
    if let Some(stray) = found.stray
        && let Some(open) = find_open(text, start + stray, lang)
    {
        // The statement ended here: back to where it began.
        return keep(lead_at(text, open).to_owned());
    }
    if lang.family == Family::Python
        && matches!(
            first_word(code),
            "return" | "pass" | "break" | "continue" | "raise"
        )
        && !code.ends_with([',', '\\'])
    {
        return keep(style.make(style.col(lead).saturating_sub(style.width)));
    }
    keep(lead.to_owned())
}

/// The start of the last line above `start` that is not blank.
pub(super) fn previous_line(text: &str, start: usize) -> Option<usize> {
    let mut at = start;
    while at > 0 {
        at = line_start(text, at - 1);
        if !text[at..line_end(text, at)].trim().is_empty() {
            return Some(at);
        }
    }
    None
}

/// The indent of the block that a word closing or continuing one belongs
/// to, for a line at `start` now indented to `col`: that of the nearest
/// line above indented less. `None` when the line already sits there.
fn block_indent(
    text: &str,
    start: usize,
    col: usize,
    lang: &Lang,
    style: Style,
    accepts: impl Fn(&str) -> bool,
) -> Option<String> {
    let line = |at: usize| &text[at..line_end(text, at)];
    let mut at = previous_line(text, start)?;
    let above = style.col(leading(line(at)));
    if above > col {
        return None;
    }
    if above == col {
        let next = next_indent(text, at, leading(line(at)), line(at), "", lang, style);
        if style.col(&next.indent) > above {
            // The line above opens the block this one closes.
            return None;
        }
        loop {
            at = previous_line(text, at)?;
            if style.col(leading(line(at))) < col {
                break;
            }
        }
    }
    accepts(first_word(line(at))).then(|| leading(line(at)).to_owned())
}

/// Enter inside a comment: the new line is a comment too. A documentation
/// comment (`///`) always goes on; a plain line comment only when the caret
/// splits it, so that Enter at its end leaves it. `None` outside comments.
fn continue_comment(text: &str, selection: &Range<usize>, lang: &Lang) -> Option<Edit> {
    let start = line_start(text, selection.start);
    let end = line_end(text, selection.start);
    if selection.end > end {
        return None;
    }
    let line = &text[start..end];
    let before = &text[start..selection.start];
    let rest = &text[selection.end..end];
    let lead = leading(line);
    let swallowed = leading(rest).len();
    let follows = &rest[swallowed..];
    let edit = |inserted: String, tail: &str| {
        Some(Edit {
            range: selection.start..selection.end + swallowed,
            caret: inserted.len(),
            text: format!("{inserted}{tail}"),
        })
    };
    if let Some(marker) = lang.line_comment
        && let Some(at) = scan(line, lang).1
    {
        let body = &line[at..];
        let doc = ["///", "//!"]
            .into_iter()
            .find(|doc| marker == "//" && body.starts_with(doc) && !body.starts_with("////"));
        let marker = doc.unwrap_or(marker);
        if before.len() < at + marker.len() || (doc.is_none() && follows.is_empty()) {
            return None;
        }
        let gap = leading(&body[marker.len()..]);
        let gap = if gap.is_empty() && doc.is_some() {
            " "
        } else {
            gap
        };
        // Spaces left at the end of the split line go.
        let kept = before.trim_end().len().max(at + marker.len());
        let inserted = format!("\n{lead}{marker}{gap}");
        return Some(Edit {
            range: start + kept..selection.end + swallowed,
            caret: inserted.len(),
            text: inserted,
        });
    }
    if !lang.block_comment || before.contains("*/") {
        return None;
    }
    let body = &line[lead.len()..];
    if body.starts_with("/*") && before.len() >= lead.len() + 2 {
        if follows.starts_with("*/") {
            return edit(format!("\n{lead} * "), &format!("\n{lead} "));
        }
        // An opener nothing closes yet gets its closer.
        let closed = rest.contains("*/")
            || text[end..]
                .lines()
                .find(|line| !line.trim().is_empty())
                .is_some_and(|line| line.trim_start().starts_with('*'));
        let tail = if closed || !follows.is_empty() {
            String::new()
        } else {
            format!("\n{lead} */")
        };
        return edit(format!("\n{lead} * "), &tail);
    }
    let above = previous_line(text, start).map(|at| text[at..line_end(text, at)].trim_start());
    if body.starts_with('*')
        && !body.starts_with("*/")
        && before.len() > lead.len()
        && above.is_some_and(|above| above.starts_with("/*") || above.starts_with('*'))
    {
        return edit(format!("\n{lead}* "), "");
    }
    None
}

/// Enter over `selection`. `literal` says the caret is inside a string or
/// a comment, where a new line only keeps the indent.
pub(crate) fn enter(
    text: &str,
    selection: Range<usize>,
    lang: &Lang,
    style: Style,
    literal: bool,
) -> Edit {
    let start = line_start(text, selection.start);
    let before = &text[start..selection.start];
    let rest = &text[selection.end..line_end(text, selection.end)];
    let lead = leading(before);
    let spaces = leading(rest);
    if before.len() == lead.len() {
        // In the leading whitespace: the text moves down with its indent,
        // and the line left behind is emptied.
        let inserted = format!("\n{lead}{spaces}");
        return Edit {
            range: start..selection.end + spaces.len(),
            caret: inserted.len(),
            text: inserted,
        };
    }
    if let Some(edit) = continue_comment(text, &selection, lang) {
        return edit;
    }
    if literal || lang.family == Family::Plain {
        let inserted = format!("\n{lead}");
        return Edit {
            range: selection,
            caret: inserted.len(),
            text: inserted,
        };
    }
    let after = &rest[spaces.len()..];
    let mut from = selection.start;
    let mut prefix = String::new();
    let mut base = lead.to_owned();
    // A word that closes a block (`end`, `fi`, `else`) goes back to the
    // block's indent as its line is left.
    if let Family::Keyword(words) = lang.family {
        let word = first_word(&before[lead.len()..]);
        if (words.close.contains(&word) || words.middle.contains(&word))
            && let Some(to) = block_indent(text, start, style.col(lead), lang, style, |_| true)
            && to != lead
        {
            from = start;
            prefix = format!("{to}{}", &before[lead.len()..]);
            base = to;
        }
    }
    let next = next_indent(text, start, &base, before, after, lang, style);
    let mut inserted = format!("{prefix}\n{}", next.indent);
    let caret = inserted.len();
    if let Some(closing) = next.closing {
        inserted.push('\n');
        inserted.push_str(&closing);
    }
    Edit {
        range: from..selection.end + spaces.len(),
        text: inserted,
        caret,
    }
}

/// What Tab inserts at a caret at `at`: up to the next indent stop.
pub(crate) fn tab(text: &str, at: usize, style: Style) -> String {
    if style.tabs {
        return "\t".into();
    }
    let col = text[line_start(text, at)..at].chars().fold(0, |col, c| {
        if c == '\t' {
            col + style.width - col % style.width
        } else {
            col + 1
        }
    });
    " ".repeat(style.width - col % style.width)
}

/// Indenting `line` a level, or taking one off: how many bytes go from its
/// start and what replaces them. `None` when the line stays as it is.
pub(crate) fn shift(line: &str, outdent: bool, style: Style) -> Option<(usize, String)> {
    if !outdent {
        return (!line.trim().is_empty()).then(|| (0, style.unit()));
    }
    if line.starts_with('\t') {
        return Some((1, String::new()));
    }
    let spaces = line.bytes().take_while(|c| *c == b' ').count();
    // Back to the stop before, which a ragged indent is less than a level from.
    (spaces > 0).then(|| ((spaces - 1) % style.width + 1, String::new()))
}

/// Backspace at a caret in the whitespace leading its line. Where blocks
/// are told by indentation alone it goes back one stop. Elsewhere it goes
/// back to the indent the line should have, and from there joins the line
/// to the one above. `None` leaves Backspace to delete a character.
pub(crate) fn backspace(
    text: &str,
    at: usize,
    lang: &Lang,
    style: Style,
    literal: bool,
) -> Option<Edit> {
    let start = line_start(text, at);
    let before = &text[start..at];
    if before.is_empty() || !before.chars().all(|c| matches!(c, ' ' | '\t')) {
        return None;
    }
    let col = style.col(before);
    let to = |col: usize| {
        let indent = style.make(col);
        Some(Edit {
            range: start..at,
            caret: indent.len(),
            text: indent,
        })
    };
    let by_stops = literal
        || matches!(
            lang.family,
            Family::Python | Family::Yaml | Family::Plain | Family::Markup
        );
    if by_stops {
        return to((col - 1) / style.width * style.width);
    }
    let spaces = leading(&text[at..line_end(text, at)]);
    let rest = &text[at + spaces.len()..line_end(text, at)];
    let above = previous_line(text, start);
    let proper = above.map_or(0, |above| {
        let line = &text[above..line_end(text, above)];
        let next = next_indent(text, above, leading(line), line, rest, lang, style);
        style.col(next.closing.as_deref().unwrap_or(&next.indent))
    });
    if col > proper {
        return to(proper);
    }
    if start == 0 {
        return None;
    }
    let previous = line_start(text, start - 1);
    let line = &text[previous..start - 1];
    if line.trim().is_empty() {
        // A blank line above goes, and this one keeps its indent.
        return Some(Edit {
            range: previous..at,
            text: before.to_owned(),
            caret: before.len(),
        });
    }
    let kept = line.trim_end();
    let tight = rest.is_empty()
        || kept.ends_with(['(', '[', '{'])
        || rest.starts_with([')', ']', '}', '.', ',', ';']);
    let joint = if tight { "" } else { " " };
    Some(Edit {
        range: previous + kept.len()..at + spaces.len(),
        text: joint.to_owned(),
        caret: joint.len(),
    })
}

/// After a character was typed and the caret is at `at`: the whitespace
/// leading the line and what it becomes, when the character put the line
/// at another level (a closer, Python's `else:`).
pub(crate) fn typed(
    text: &str,
    at: usize,
    lang: &Lang,
    style: Style,
) -> Option<(Range<usize>, String)> {
    if lang.family == Family::Plain {
        return None;
    }
    let start = line_start(text, at);
    let before = &text[start..at];
    let lead = leading(before);
    let word = &before[lead.len()..];
    let indent = if word.len() == 1 && is_close(word.as_bytes()[0]) {
        lead_at(text, find_open(text, at - 1, lang)?).to_owned()
    } else if lang.family == Family::Python
        && word.ends_with(':')
        && text[at..line_end(text, at)].trim().is_empty()
    {
        let openers: &[&str] = match first_word(word) {
            "else" => &["if", "elif", "for", "while", "try", "except"],
            "elif" => &["if", "elif"],
            "except" => &["try", "except"],
            "finally" => &["try", "except", "else"],
            _ => return None,
        };
        block_indent(text, start, style.col(lead), lang, style, |word| {
            openers.contains(&word)
        })?
    } else {
        return None;
    };
    (indent != lead).then(|| (start..start + lead.len(), indent))
}

/// Auto-Indent Lines: the lines of `selection` at the indent the code
/// before each asks for, as one edit whose caret is the selection's start
/// carried along. `None` where indentation is the structure itself and
/// cannot be worked out again (Python, YAML), or when nothing changes.
pub(crate) fn reindent(
    text: &str,
    selection: &Range<usize>,
    lang: &Lang,
    style: Style,
) -> Option<Edit> {
    if !matches!(lang.family, Family::Braces | Family::Keyword(_)) {
        return None;
    }
    let start = line_start(text, selection.start);
    let last = if selection.end > selection.start && text[..selection.end].ends_with('\n') {
        selection.end - 1
    } else {
        selection.end
    };
    let end = line_end(text, last);
    let mut out = text[..start].to_owned();
    let mut caret = None;
    let mut at = start;
    for line in text[start..end].split('\n') {
        let lead = leading(line);
        let body = &line[lead.len()..];
        let indent = if body.is_empty() {
            String::new()
        } else {
            match previous_line(&out, out.len()) {
                Some(above) => {
                    let above_line = &out[above..line_end(&out, above)];
                    let above_lead = leading(above_line);
                    let above_body = above_line[above_lead.len()..].to_owned();
                    if body.starts_with('*')
                        && (above_body.starts_with("/*") || above_body.starts_with('*'))
                    {
                        // The lines of a block comment sit under its first star.
                        let pad = if above_body.starts_with("/*") {
                            " "
                        } else {
                            ""
                        };
                        format!("{above_lead}{pad}")
                    } else {
                        let mut base = above_lead.to_owned();
                        if above_body.starts_with('*') && above_body.contains("*/") {
                            // Past a block comment's last line, which sits
                            // a space in under the comment's first star.
                            base.pop();
                        }
                        let above_line = above_line.to_owned();
                        if let Family::Keyword(words) = lang.family {
                            let word = first_word(body);
                            if words.close.contains(&word) || words.middle.contains(&word) {
                                // Out a level from the body it ends.
                                let next =
                                    next_indent(&out, above, &base, &above_line, "", lang, style);
                                base =
                                    style.make(style.col(&next.indent).saturating_sub(style.width));
                                out.push_str(&base);
                                out.push_str(body);
                                out.push('\n');
                                if caret.is_none() && selection.start <= at + line.len() {
                                    caret = Some(
                                        out.len() - 1 - body.len()
                                            + selection.start.saturating_sub(at + lead.len()),
                                    );
                                }
                                at += line.len() + 1;
                                continue;
                            }
                        }
                        let next = next_indent(&out, above, &base, &above_line, body, lang, style);
                        base = next.closing.unwrap_or(next.indent);
                        base
                    }
                }
                None => String::new(),
            }
        };
        if caret.is_none() && selection.start <= at + line.len() {
            caret =
                Some(out.len() + indent.len() + selection.start.saturating_sub(at + lead.len()));
        }
        out.push_str(&indent);
        out.push_str(body);
        out.push('\n');
        at += line.len() + 1;
    }
    out.pop();
    let replaced = out[start..].to_owned();
    (replaced != text[start..end]).then(|| Edit {
        range: start..end,
        caret: caret.map_or(0, |caret| caret.min(out.len()) - start),
        text: replaced,
    })
}

/// `pasted` as it goes in over `selection`: a block of lines moves as a
/// whole to the indent of the place it lands in, keeping its shape.
pub(crate) fn paste(
    text: &str,
    selection: &Range<usize>,
    pasted: &str,
    lang: &Lang,
    style: Style,
) -> String {
    if lang.family == Family::Plain || !pasted.contains('\n') {
        return pasted.to_owned();
    }
    let mut lines: Vec<&str> = pasted.split('\n').collect();
    let first = lines.remove(0);
    let whole_first = !leading(first).is_empty();
    // The block's own indent: the shallowest of its lines, the first one
    // counted only when it was copied with its indent.
    let block = lines
        .iter()
        .chain(whole_first.then_some(&first))
        .filter(|line| !line.trim().is_empty())
        .map(|line| style.col(leading(line)))
        .min();
    let Some(mut block) = block else {
        return pasted.to_owned();
    };
    let body = lines
        .iter()
        .find(|line| !line.trim().is_empty())
        .map(|line| style.col(leading(line)));
    if !whole_first && body == Some(block) && first.trim_end().ends_with([':', '{', '(', '[']) {
        // Copied from the middle of the line that opens the block, and
        // nothing after is shallower than its body: that line began a
        // level out from there.
        block = block.saturating_sub(style.width);
    }
    let start = line_start(text, selection.start);
    let before = &text[start..selection.start];
    let in_lead = before.chars().all(|c| matches!(c, ' ' | '\t'));
    let target = if in_lead {
        style.col(before)
    } else {
        style.col(leading(before))
    };
    let mut out = String::with_capacity(pasted.len());
    out.push_str(if in_lead {
        first.trim_start_matches([' ', '\t'])
    } else {
        first
    });
    for line in lines {
        out.push('\n');
        if line.trim().is_empty() {
            continue;
        }
        let lead = leading(line);
        out.push_str(&style.make((style.col(lead) + target).saturating_sub(block)));
        out.push_str(&line[lead.len()..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUR: Style = Style {
        tabs: false,
        width: 4,
    };
    const TWO: Style = Style {
        tabs: false,
        width: 2,
    };

    /// Splits text marked with a `|` for the caret, the last one in it.
    fn marked(source: &str) -> (String, usize) {
        let at = source.rfind('|').expect("a caret");
        (format!("{}{}", &source[..at], &source[at + 1..]), at)
    }
    fn show(text: &str, caret: usize) -> String {
        format!("{}|{}", &text[..caret], &text[caret..])
    }
    fn apply(text: &str, edit: Edit) -> String {
        let out = format!(
            "{}{}{}",
            &text[..edit.range.start],
            edit.text,
            &text[edit.range.end..]
        );
        show(&out, edit.range.start + edit.caret)
    }
    fn entered(path: &str, source: &str) -> String {
        let (text, at) = marked(source);
        let style = Style::for_file(path, "");
        apply(
            &text,
            enter(&text, at..at, &Lang::for_path(path), style, false),
        )
    }
    fn erased(path: &str, source: &str) -> String {
        let (text, at) = marked(source);
        let style = Style::for_file(path, "");
        match backspace(&text, at, &Lang::for_path(path), style, false) {
            Some(edit) => apply(&text, edit),
            None => "default".into(),
        }
    }
    /// Types the character before the caret mark and re-indents.
    fn retyped(path: &str, source: &str) -> String {
        let (text, at) = marked(source);
        let style = Style::for_file(path, "");
        match typed(&text, at, &Lang::for_path(path), style) {
            Some((range, indent)) => {
                let caret = at + indent.len() - range.len();
                show(
                    &format!("{}{indent}{}", &text[..range.start], &text[range.end..]),
                    caret,
                )
            }
            None => source.to_owned(),
        }
    }

    #[test]
    fn enter_goes_a_level_in_after_an_opener_and_opens_a_pair() {
        assert_eq!(entered("a.rs", "fn main() {|"), "fn main() {\n    |");
        assert_eq!(entered("a.rs", "fn main() {|}"), "fn main() {\n    |\n}");
        assert_eq!(entered("a.ts", "  call(|)"), "  call(\n    |\n  )");
        assert_eq!(entered("a.ts", "  call(a,|"), "  call(a,\n    |");
        assert_eq!(entered("a.ts", "  call(a, b|)"), "  call(a, b\n  |)");
        assert_eq!(entered("a.rs", "    let x = 1;|"), "    let x = 1;\n    |");
        // Whitespace after the caret does not pile up before the text.
        assert_eq!(entered("a.rs", "    a(|   b"), "    a(\n        |b");
    }

    #[test]
    fn enter_ignores_brackets_in_strings_and_comments() {
        assert_eq!(
            entered("a.rs", "  let s = \"{\";|"),
            "  let s = \"{\";\n  |"
        );
        assert_eq!(entered("a.rs", "  x(); // {|"), "  x(); // {\n  |");
        assert_eq!(
            entered("a.rs", "  f::<'a>(c == '{');|"),
            "  f::<'a>(c == '{');\n  |"
        );
        assert_eq!(entered("a.py", "x = 1  # see:|"), "x = 1  # see:\n|");
        assert_eq!(entered("a.rs", "  a /* { */ b|"), "  a /* { */ b\n  |");
    }

    #[test]
    fn enter_returns_to_where_a_statement_began() {
        assert_eq!(
            entered("a.py", "x = call(\n    a,\n    b)|"),
            "x = call(\n    a,\n    b)\n|"
        );
        assert_eq!(
            entered("a.rs", "    foo(\n        a,|\n    )"),
            "    foo(\n        a,\n        |\n    )"
        );
        assert_eq!(
            entered("a.rs", "    foo(\n        a|)"),
            "    foo(\n        a\n    |)"
        );
    }

    #[test]
    fn enter_follows_pythons_blocks() {
        assert_eq!(entered("a.py", "def f(a):|"), "def f(a):\n    |");
        assert_eq!(entered("a.py", "    if x:|"), "    if x:\n        |");
        assert_eq!(entered("a.py", "    return x|"), "    return x\n|");
        assert_eq!(entered("a.py", "        pass|"), "        pass\n    |");
        assert_eq!(
            entered("a.py", "    return f(|"),
            "    return f(\n        |"
        );
        assert_eq!(
            entered("a.py", "    d = {|}"),
            "    d = {\n        |\n    }"
        );
        assert_eq!(entered("a.py", "    x = a[1:|"), "    x = a[1:\n        |");
    }

    #[test]
    fn enter_in_leading_whitespace_moves_the_text_and_empties_the_line() {
        assert_eq!(entered("a.rs", "    |foo"), "\n    |foo");
        assert_eq!(entered("a.rs", "  |  foo"), "\n    |foo");
        assert_eq!(entered("a.py", "x:\n    |"), "x:\n\n    |");
        assert_eq!(entered("a.py", "|"), "\n|");
    }

    #[test]
    fn enter_keeps_the_indent_in_prose_and_literals() {
        assert_eq!(entered("a.md", "  - item {|"), "  - item {\n  |");
        let text = "  s = \"\"\"doc {";
        let edit = enter(text, 14..14, &Lang::for_path("a.py"), FOUR, true);
        assert_eq!(apply(text, edit), "  s = \"\"\"doc {\n  |");
    }

    #[test]
    fn enter_follows_yaml_keys_and_list_items() {
        assert_eq!(entered("a.yml", "services:|"), "services:\n  |");
        assert_eq!(entered("a.yml", "  name: web|"), "  name: web\n  |");
        assert_eq!(entered("a.yml", "  - name: web|"), "  - name: web\n    |");
        assert_eq!(entered("a.yml", "  - web|"), "  - web\n  |");
        assert_eq!(entered("a.yml", "  run: ||"), "  run: |\n    |");
    }

    #[test]
    fn enter_follows_word_blocks_and_puts_their_closers_back() {
        assert_eq!(entered("a.rb", "def f|"), "def f\n  |");
        assert_eq!(
            entered("a.rb", "  xs.each do |x||"),
            "  xs.each do |x|\n    |"
        );
        assert_eq!(entered("a.rb", "  x = 1 if y|"), "  x = 1 if y\n  |");
        assert_eq!(entered("a.rb", "if a then b end|"), "if a then b end\n|");
        assert_eq!(entered("a.rb", "def f\n  x\n  end|"), "def f\n  x\nend\n|");
        assert_eq!(
            entered("a.rb", "if a\n  x\n  else|"),
            "if a\n  x\nelse\n  |"
        );
        assert_eq!(entered("a.sh", "if x; then|"), "if x; then\n  |");
        assert_eq!(
            entered("a.sh", "if x; then\n  y\n  fi|"),
            "if x; then\n  y\nfi\n|"
        );
        // Already where it belongs.
        assert_eq!(
            entered("a.rb", "def f\n  if a\n    x\n  end|"),
            "def f\n  if a\n    x\n  end\n  |"
        );
        assert_eq!(entered("a.rb", "  if a\n  end|"), "  if a\n  end\n  |");
    }

    #[test]
    fn enter_goes_on_with_a_comment() {
        assert_eq!(entered("a.rs", "  /// Adds.|"), "  /// Adds.\n  /// |");
        assert_eq!(entered("a.rs", "  //! Crate|"), "  //! Crate\n  //! |");
        // A plain comment goes on only when it is split.
        assert_eq!(entered("a.rs", "  // one|"), "  // one\n  |");
        assert_eq!(entered("a.rs", "  // one | two"), "  // one\n  // |two");
        assert_eq!(entered("a.py", "x = 1  # one |two"), "x = 1  # one\n# |two");
        assert_eq!(entered("a.py", "    #one|two"), "    #one\n    #|two");
        assert_eq!(
            entered("a.rs", "  let s = \"// a |b\";"),
            "  let s = \"// a \n  |b\";"
        );
        assert_eq!(entered("a.ts", "  /**|"), "  /**\n   * |\n   */");
        assert_eq!(entered("a.ts", "  /**|*/"), "  /**\n   * |\n   */");
        assert_eq!(
            entered("a.ts", "  /**\n   * one|\n   */"),
            "  /**\n   * one\n   * |\n   */"
        );
        assert_eq!(entered("a.ts", "  /* a */ b(|"), "  /* a */ b(\n    |");
        assert_eq!(entered("a.ts", "  a\n  * b|"), "  a\n  * b\n  |");
    }

    #[test]
    fn enter_opens_tags() {
        assert_eq!(entered("a.html", "<div>|"), "<div>\n  |");
        assert_eq!(entered("a.html", "  <ul>|</ul>"), "  <ul>\n    |\n  </ul>");
        assert_eq!(entered("a.html", "  <br>|"), "  <br>\n  |");
        assert_eq!(entered("a.html", "  <p>a</p>|"), "  <p>a</p>\n  |");
        assert_eq!(
            entered("a.html", "  <img src=\"a\" />|"),
            "  <img src=\"a\" />\n  |"
        );
    }

    #[test]
    fn tab_reaches_the_next_stop_and_lines_shift_by_a_level() {
        assert_eq!(tab("ab", 2, FOUR), "  ");
        assert_eq!(tab("    ", 4, FOUR), "    ");
        assert_eq!(tab("x\n\ta", 4, FOUR), "   ");
        assert_eq!(
            tab(
                "a",
                1,
                Style {
                    tabs: true,
                    width: 4
                }
            ),
            "\t"
        );
        assert_eq!(shift("a", false, TWO), Some((0, "  ".into())));
        assert_eq!(shift("  ", false, TWO), None);
        assert_eq!(shift("      a", true, FOUR), Some((2, String::new())));
        assert_eq!(shift("    a", true, FOUR), Some((4, String::new())));
        assert_eq!(shift("\t\ta", true, FOUR), Some((1, String::new())));
        assert_eq!(shift("a", true, FOUR), None);
    }

    #[test]
    fn backspace_goes_back_a_stop_where_indentation_is_the_block() {
        assert_eq!(erased("a.py", "if x:\n        |y"), "if x:\n    |y");
        assert_eq!(erased("a.py", "if x:\n      |y"), "if x:\n    |y");
        assert_eq!(erased("a.py", "if x:\n    |y"), "if x:\n|y");
        assert_eq!(erased("a.yml", "a:\n    |b"), "a:\n  |b");
        assert_eq!(erased("a.py", "ab|c"), "default");
        assert_eq!(erased("a.py", "|abc"), "default");
    }

    #[test]
    fn backspace_goes_to_the_proper_indent_and_then_joins_the_line_above() {
        assert_eq!(
            erased("a.rs", "fn f() {\n            |x"),
            "fn f() {\n    |x"
        );
        assert_eq!(erased("a.rs", "fn f() {\n    |x"), "fn f() {|x");
        assert_eq!(erased("a.rs", "let a = 1;\n    |b"), "let a = 1;\n|b");
        assert_eq!(erased("a.rs", "  let a = 1;\n  |b"), "  let a = 1; |b");
        assert_eq!(erased("a.rs", "  f(a\n  |)"), "  f(a|)");
        assert_eq!(erased("a.rs", "  a();\n\n  |b();"), "  a();\n  |b();");
        assert_eq!(erased("a.rs", "  a();\n  |"), "  a();|");
        assert_eq!(erased("a.rs", "    |x"), "|x");
    }

    #[test]
    fn a_typed_closer_lines_up_with_its_opener() {
        assert_eq!(
            retyped("a.rs", "fn f() {\n    x;\n    }|"),
            "fn f() {\n    x;\n}|"
        );
        assert_eq!(
            retyped("a.rs", "  f(\n    a,\n    )|"),
            "  f(\n    a,\n  )|"
        );
        assert_eq!(retyped("a.rs", "  f(a)|"), "  f(a)|");
        assert_eq!(retyped("a.rs", "    }|"), "    }|");
        assert_eq!(
            retyped("a.rs", "if a {\n    let s = \"}\";\n    }|"),
            "if a {\n    let s = \"}\";\n}|"
        );
    }

    #[test]
    fn pythons_else_and_except_line_up_with_their_block() {
        assert_eq!(
            retyped("a.py", "if a:\n    x\n    else:|"),
            "if a:\n    x\nelse:|"
        );
        assert_eq!(retyped("a.py", "if a:\n    else:|"), "if a:\nelse:|");
        assert_eq!(
            retyped("a.py", "try:\n    x\n    except E:|"),
            "try:\n    x\nexcept E:|"
        );
        assert_eq!(
            retyped("a.py", "if a:\n    if b:\n        y\n    else:|"),
            "if a:\n    if b:\n        y\n    else:|"
        );
        assert_eq!(
            retyped("a.py", "def f():\n    x = 1\n    else:|"),
            "def f():\n    x = 1\n    else:|"
        );
        assert_eq!(
            retyped("a.py", "if a:\n    x = {1:|"),
            "if a:\n    x = {1:|"
        );
    }

    fn reindented(path: &str, text: &str) -> String {
        let style = Style::for_file(path, "");
        match reindent(text, &(0..text.len()), &Lang::for_path(path), style) {
            Some(edit) => format!(
                "{}{}{}",
                &text[..edit.range.start],
                edit.text,
                &text[edit.range.end..]
            ),
            None => "unchanged".into(),
        }
    }

    #[test]
    fn lines_go_back_to_the_indent_their_code_asks_for() {
        assert_eq!(
            reindented(
                "a.rs",
                "fn f() {\nlet a = g(\n1,\n      2,\n);\n\n  if a {\nb();\n}\n        }"
            ),
            "fn f() {\n    let a = g(\n        1,\n        2,\n    );\n\n    if a {\n        b();\n    }\n}"
        );
        assert_eq!(
            reindented("a.ts", "  /**\n* one\n      */\nf();"),
            "/**\n * one\n */\nf();"
        );
        assert_eq!(
            reindented("a.rb", "def f\nif a\nx\nelse\ny\nend\nend"),
            "def f\n  if a\n    x\n  else\n    y\n  end\nend"
        );
        assert_eq!(reindented("a.rs", "fn f() {\n    a();\n}"), "unchanged");
        assert_eq!(reindented("a.py", "if a:\nb"), "unchanged");
        // Only the caret's line, with the caret kept on its text.
        let text = "fn f() {\n  a();\n}";
        let edit = reindent(text, &(13..13), &Lang::for_path("a.rs"), FOUR).unwrap();
        assert_eq!(
            (edit.range, edit.text.as_str(), edit.caret),
            (9..15, "    a();", 6)
        );
    }

    #[test]
    fn a_pasted_block_moves_to_the_indent_it_lands_in() {
        let lang = Lang::for_path("a.py");
        let block = "    if a:\n        b\n    c";
        // Onto a blank, indented line: the caret's column is the indent.
        assert_eq!(
            paste("x:\n        ", &(11..11), block, &lang, FOUR),
            "if a:\n            b\n        c"
        );
        assert_eq!(paste("", &(0..0), block, &lang, FOUR), "if a:\n    b\nc");
        // Copied from the middle of the opening line.
        assert_eq!(
            paste(
                "    ",
                &(4..4),
                "if a:\n            b\n        c",
                &lang,
                FOUR
            ),
            "if a:\n        b\n    c"
        );
        // In the middle of a line: the line's indent counts.
        assert_eq!(
            paste("    x = ", &(8..8), "[\n  1,\n]", &lang, FOUR),
            "[\n      1,\n    ]"
        );
        assert_eq!(paste("  ", &(2..2), "a\n\n  b", &lang, FOUR), "a\n\n  b");
        assert_eq!(paste("  ", &(2..2), "one", &lang, FOUR), "one");
        assert_eq!(
            paste("", &(0..0), "if a:\n        b", &lang, FOUR),
            "if a:\n    b"
        );
        let prose = Lang::for_path("a.md");
        assert_eq!(paste("  ", &(2..2), "  a\n  b", &prose, FOUR), "  a\n  b");
    }

    #[test]
    fn the_style_comes_from_the_text_before_the_language() {
        assert_eq!(Style::for_file("a.py", ""), FOUR);
        assert_eq!(Style::for_file("a.ts", ""), TWO);
        assert_eq!(Style::for_file("a.py", "if a:\n  b\n  if c:\n    d\n"), TWO);
        assert_eq!(Style::for_file("a.ts", "f(\n    a,\n    b,\n)\n"), FOUR);
        let tabs = Style::for_file("a.ts", "f(\n\ta,\n\tb,\n)\n");
        assert!(tabs.tabs);
        assert!(Style::for_file("main.go", "").tabs);
        assert!(Style::for_file("Makefile", "").tabs);
        let tabs = Style {
            tabs: true,
            width: 4,
        };
        assert_eq!(tabs.make(6), "\t  ");
        assert_eq!(tabs.col("\t  \t"), 8);
    }

    #[test]
    fn editorconfig_sections_name_files_by_glob() {
        let source = "root = true\n[*]\nindent_style = space\nindent_size = 2\n\
                      [*.{py,rs}]\nindent_size = 4\n[Makefile]\nindent_style = tab\n\
                      [lib/**.js]\nindent_size = tab\ntab_width = 8\n";
        let read = |path: &str| {
            let (config, root) = parse_editorconfig(source, path);
            assert!(root);
            (config.tabs, config.width)
        };
        assert_eq!(read("src/a.ts"), (Some(false), Some(2)));
        assert_eq!(read("src/a.py"), (Some(false), Some(4)));
        assert_eq!(read("Makefile"), (Some(true), Some(2)));
        assert_eq!(read("lib/x/y.js"), (Some(false), Some(8)));
        assert_eq!(read("src/y.js"), (Some(false), Some(2)));
    }
}
