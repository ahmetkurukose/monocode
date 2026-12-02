//! Completion from the file itself: the names it defines and uses and the
//! language's keywords, found by one pass over the text. It needs no server
//! and no parse, so the list is there with the keystroke, and a language
//! server's answer joins it when it comes. The pass knows comments, strings
//! and the words that introduce a definition (`def`, `fn`, `class`, `let`,
//! ...), which is enough to tell a function from a variable and a name that
//! is defined here from one that is only mentioned.
use super::CompletionItem;
use std::collections::HashMap;

/// Texts longer than this are left to the providers.
const MAX_BYTES: usize = 2 * 1024 * 1024;

struct Language {
    line_comments: &'static [&'static str],
    /// Bytes that open and close a string.
    quotes: &'static [u8],
    /// `"""` and `'''` strings that span lines.
    triple_quotes: bool,
    keywords: &'static [&'static str],
    /// Keywords followed by the name of a function, a type and a variable.
    functions: &'static [&'static str],
    types: &'static [&'static str],
    variables: &'static [&'static str],
    /// Keywords that start a line of imports.
    imports: &'static [&'static str],
    /// A name at the start of a line followed by `:` is annotated.
    annotations: bool,
}

const PYTHON: Language = Language {
    line_comments: &["#"],
    quotes: b"\"'",
    triple_quotes: true,
    keywords: &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "case", "class",
        "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
        "if", "import", "in", "is", "lambda", "match", "nonlocal", "not", "or", "pass", "raise",
        "return", "try", "while", "with", "yield",
    ],
    functions: &["def"],
    types: &["class"],
    variables: &["for", "as", "global", "nonlocal"],
    imports: &["import", "from"],
    annotations: true,
};

const RUST: Language = Language {
    line_comments: &["//"],
    quotes: b"\"",
    triple_quotes: false,
    keywords: &[
        "Self", "as", "async", "await", "break", "const", "continue", "crate", "dyn", "else",
        "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod",
        "move", "mut", "pub", "ref", "return", "self", "static", "struct", "super", "trait",
        "true", "type", "unsafe", "use", "where", "while",
    ],
    functions: &["fn"],
    types: &["struct", "enum", "trait", "type", "mod", "union"],
    variables: &["let", "mut", "const", "static", "for", "ref"],
    imports: &["use"],
    annotations: false,
};

const SCRIPT: Language = Language {
    line_comments: &["//"],
    quotes: b"\"'`",
    triple_quotes: false,
    keywords: &[
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "debugger",
        "default",
        "delete",
        "do",
        "else",
        "enum",
        "export",
        "extends",
        "false",
        "finally",
        "for",
        "from",
        "function",
        "if",
        "implements",
        "import",
        "in",
        "instanceof",
        "interface",
        "let",
        "new",
        "null",
        "of",
        "return",
        "static",
        "super",
        "switch",
        "this",
        "throw",
        "true",
        "try",
        "type",
        "typeof",
        "undefined",
        "var",
        "void",
        "while",
        "yield",
    ],
    functions: &["function"],
    types: &["class", "interface", "type", "enum"],
    variables: &["const", "let", "var"],
    imports: &["import"],
    annotations: false,
};

const GO: Language = Language {
    line_comments: &["//"],
    quotes: b"\"`",
    triple_quotes: false,
    keywords: &[
        "break",
        "case",
        "chan",
        "const",
        "continue",
        "default",
        "defer",
        "else",
        "fallthrough",
        "false",
        "for",
        "func",
        "go",
        "goto",
        "if",
        "import",
        "interface",
        "map",
        "nil",
        "package",
        "range",
        "return",
        "select",
        "struct",
        "switch",
        "true",
        "type",
        "var",
    ],
    functions: &["func"],
    types: &["type"],
    variables: &["var", "const"],
    imports: &[],
    annotations: false,
};

/// Languages without a keyword list still get their names.
const C_LIKE: Language = Language {
    line_comments: &["//"],
    quotes: b"\"",
    triple_quotes: false,
    keywords: &[],
    functions: &["fun", "func", "function", "def", "fn"],
    types: &["class", "struct", "interface", "enum", "trait", "object"],
    variables: &["val", "var", "let", "const"],
    imports: &["import", "using"],
    annotations: false,
};

const HASH_LIKE: Language = Language {
    line_comments: &["#"],
    quotes: b"\"'",
    triple_quotes: false,
    keywords: &[],
    functions: &["def", "function"],
    types: &["class", "module"],
    variables: &["local", "export", "readonly", "declare"],
    imports: &[],
    annotations: false,
};

fn language(path: &str) -> Option<&'static Language> {
    let extension = std::path::Path::new(path).extension()?.to_str()?;
    Some(match extension.to_ascii_lowercase().as_str() {
        "py" | "pyi" | "pyw" => &PYTHON,
        "rs" => &RUST,
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" => &SCRIPT,
        "go" => &GO,
        "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "m" | "mm" | "java" | "kt" | "kts"
        | "cs" | "swift" | "scala" | "dart" | "zig" | "php" => &C_LIKE,
        "rb" | "sh" | "bash" | "zsh" | "fish" => &HASH_LIKE,
        _ => return None,
    })
}

/// What the file offers at a caret.
#[derive(Default)]
pub(crate) struct Local {
    pub items: Vec<CompletionItem>,
    /// The caret follows a `.`: the items are the names this file reaches
    /// through one, a guess to fall back on when no provider knows the
    /// object's real members.
    pub member: bool,
}

#[derive(Default)]
struct Seen {
    kind: &'static str,
    defined: bool,
    /// Lines between the caret and the nearest mention.
    nearest: u32,
    plain: bool,
    member: bool,
}

fn word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// Where the word being typed at `at` starts.
pub(crate) fn word_start(text: &str, at: usize) -> usize {
    text[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
        .last()
        .map_or(at, |(start, _)| start)
}

/// The names of `text` and its language's keywords that what is typed
/// before `at` could become, unordered: `rank` orders them. With nothing
/// typed only what the file defines is offered. Empty for a file of a
/// language the pass does not know.
pub(crate) fn local(path: &str, text: &str, at: usize) -> Local {
    let Some(language) = language(path) else {
        return Local::default();
    };
    if text.len() > MAX_BYTES || !text.is_char_boundary(at) {
        return Local::default();
    }
    let start = word_start(text, at);
    let typed = &text[start..at];
    if typed.starts_with(|c: char| c.is_numeric()) {
        return Local::default();
    }
    let before = text[..start].trim_end_matches([' ', '\t']);
    let member = text[..start].ends_with('.') || before.ends_with("::") || before.ends_with("->");
    let seen = scan(language, text, start, at);
    let wanted: Vec<char> = typed.to_lowercase().chars().collect();
    let fits = |name: &str| {
        let mut rest = name.chars().flat_map(char::to_lowercase);
        wanted.iter().all(|c| rest.any(|k| k == *c))
    };
    let item = |label: &str, kind: &str, local: Option<u32>| CompletionItem {
        label: label.into(),
        kind: kind.into(),
        insert: label.into(),
        replace: start..at,
        local,
        ..Default::default()
    };
    let mut items = Vec::new();
    for (name, seen) in &seen {
        let offered = match member {
            // What is reached through a dot somewhere, and the functions
            // and fields defined here, which may be the object's own.
            true => seen.member || (seen.defined && matches!(seen.kind, "function" | "field")),
            false => seen.plain && (seen.defined || !typed.is_empty()),
        };
        if offered && fits(name) {
            let kind = match (member, seen.kind) {
                (true, "function") => "method",
                (true, "") => "property",
                (_, kind) => kind,
            };
            items.push(item(name, kind, seen.defined.then_some(seen.nearest)));
        }
    }
    if !member && !typed.is_empty() {
        for keyword in language.keywords {
            if *keyword != typed && fits(keyword) {
                items.push(item(keyword, "keyword", None));
            }
        }
    }
    Local { items, member }
}

/// Every name of `text` outside comments and strings, except the word
/// being typed at `caret`, with what the text around each mention says
/// about it.
fn scan<'a>(
    language: &Language,
    text: &'a str,
    caret_word: usize,
    caret: usize,
) -> HashMap<&'a str, Seen> {
    let bytes = text.as_bytes();
    let caret_line = bytes[..caret].iter().filter(|b| **b == b'\n').count() as u32;
    let mut seen: HashMap<&str, Seen> = HashMap::new();
    let mut line = 0u32;
    // The last thing before the word at hand, on its line.
    let mut previous = b'\n';
    let mut first_on_line = true;
    let mut import_line = false;
    // The kind the next name is defined as, after `def`, `class`, `let`.
    let mut defines: Option<&'static str> = None;
    // A function's name was read: its parameters follow in the next `(`.
    let mut awaits_parameters = false;
    let mut depth = 0usize;
    let mut parameters: Option<usize> = None;
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        if byte == b'\n' {
            line += 1;
            previous = b'\n';
            first_on_line = true;
            import_line = false;
            defines = None;
            at += 1;
            continue;
        }
        if byte == b' ' || byte == b'\t' || byte == b'\r' {
            at += 1;
            continue;
        }
        if (language.line_comments.iter()).any(|mark| text[at..].starts_with(mark)) {
            at += bytes[at..]
                .iter()
                .position(|b| *b == b'\n')
                .unwrap_or(bytes.len() - at);
            continue;
        }
        // Languages that comment with `//` have `/* ... */` too.
        if language.line_comments.contains(&"//") && bytes[at..].starts_with(b"/*") {
            let end = (bytes[at + 2..].windows(2))
                .position(|window| window == b"*/")
                .map_or(bytes.len(), |found| at + 2 + found + 2);
            line += bytes[at..end].iter().filter(|b| **b == b'\n').count() as u32;
            at = end;
            continue;
        }
        if language.quotes.contains(&byte) {
            let triple = [byte; 3];
            if language.triple_quotes && bytes[at..].starts_with(&triple) {
                let body = at + 3;
                let end = (bytes[body..].windows(3))
                    .position(|window| window == triple)
                    .map_or(bytes.len(), |found| body + found + 3);
                line += bytes[at..end].iter().filter(|b| **b == b'\n').count() as u32;
                at = end;
            } else {
                at += 1;
                while at < bytes.len() && bytes[at] != byte && bytes[at] != b'\n' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                at = (at + 1).min(bytes.len());
                if bytes.get(at - 1) == Some(&b'\n') {
                    at -= 1;
                }
            }
            previous = b'"';
            first_on_line = false;
            defines = None;
            continue;
        }
        if !word_byte(byte) {
            match byte {
                b'(' => {
                    if std::mem::take(&mut awaits_parameters) {
                        parameters = Some(depth);
                    }
                    depth += 1;
                }
                b')' => {
                    depth = depth.saturating_sub(1);
                    if parameters == Some(depth) {
                        parameters = None;
                    }
                }
                _ => {}
            }
            previous = byte;
            first_on_line = false;
            defines = None;
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && word_byte(bytes[at]) {
            at += 1;
        }
        let word = &text[start..at];
        let leads = std::mem::take(&mut first_on_line);
        let before = std::mem::replace(&mut previous, b'a');
        let defined_as = defines.take();
        // A number, or a string's prefix as in `rb"..."`.
        let prefix = language.triple_quotes
            && word.len() <= 2
            && bytes
                .get(at)
                .is_some_and(|next| language.quotes.contains(next));
        if byte.is_ascii_digit() || prefix {
            continue;
        }
        let reserved = [
            language.keywords,
            language.functions,
            language.types,
            language.variables,
            language.imports,
        ];
        if reserved.iter().any(|words| words.contains(&word)) {
            if language.functions.contains(&word) {
                defines = Some("function");
            } else if language.types.contains(&word) {
                defines = Some("class");
            } else if language.variables.contains(&word) {
                defines = Some("variable");
            }
            if language.imports.contains(&word) {
                // `from a import b`: the names follow the second keyword.
                import_line = leads || import_line || word == "import";
            }
            continue;
        }
        if start == caret_word || word.len() < 2 {
            continue;
        }
        let member = before == b'.';
        let next = |skip: usize| {
            bytes[at..]
                .iter()
                .filter(|b| **b != b' ' && **b != b'\t')
                .nth(skip)
                .copied()
        };
        let assigned = (next(0) == Some(b'=') && next(1) != Some(b'='))
            || (next(0) == Some(b':') && next(1) == Some(b'='));
        let annotated = language.annotations
            && next(0) == Some(b':')
            && !matches!(bytes.get(at + 1), None | Some(b'\n' | b'\r'));
        let kind = if let Some(kind) = defined_as {
            awaits_parameters = kind == "function";
            Some(kind)
        } else if import_line && !member {
            Some("module")
        } else if parameters.is_some_and(|open| depth == open + 1)
            && matches!(before, b'(' | b',' | b'*' | b'&')
        {
            Some("variable")
        } else if member && assigned && leads_with_self(text, start) {
            Some("field")
        } else if leads && !member && (assigned || annotated) {
            Some("variable")
        } else {
            None
        };
        let entry = seen.entry(word).or_insert_with(|| Seen {
            nearest: u32::MAX,
            ..Seen::default()
        });
        entry.nearest = entry.nearest.min(line.abs_diff(caret_line));
        entry.plain |= !member;
        entry.member |= member;
        if let Some(kind) = kind {
            // A function or class stays one when its name is assigned too.
            if !entry.defined || entry.kind == "variable" || entry.kind == "module" {
                entry.kind = kind;
            }
            entry.defined = true;
        }
    }
    seen
}

/// `self.name` or `this.name` with nothing before it on its line.
fn leads_with_self(text: &str, name: usize) -> bool {
    let line = text[..name].rfind('\n').map_or(0, |at| at + 1);
    matches!(text[line..name].trim(), "self." | "this.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> (String, usize) {
        let caret = text.find('|').unwrap();
        (text.replacen('|', "", 1), caret)
    }

    fn found(path: &str, text: &str) -> Vec<(String, String, Option<u32>)> {
        let (text, caret) = at(text);
        let mut items: Vec<_> = (local(path, &text, caret).items.into_iter())
            .map(|item| {
                assert_eq!(
                    &text[item.replace.clone()],
                    &text[word_start(&text, caret)..caret]
                );
                (item.label, item.kind, item.local)
            })
            .collect();
        items.sort();
        items
    }

    fn names(path: &str, text: &str) -> Vec<String> {
        (found(path, text).into_iter())
            .map(|(label, ..)| label)
            .collect()
    }

    const MODULE: &str = "\
import os
from pathlib import Path as FilePath

LIMIT = 10


class Counter:
    \"\"\"Counts compute_nothing calls.\"\"\"

    def __init__(self, start):
        self.count = start

    def compute_total(self, values, *extra):
        # compute_commented is not a name
        for value in values:
            self.count += value
        return self.count


def compute_local(items):
    counter = Counter(0)
    return counter.compute_total(items)


result = co|
";

    #[test]
    fn a_function_of_the_same_file_is_offered_at_once() {
        let items = found("/project/app.py", MODULE);
        let get = |label: &str| {
            (items.iter())
                .find(|(name, ..)| name == label)
                .unwrap_or_else(|| panic!("{label} is missing from {items:?}"))
        };
        assert_eq!(get("compute_local").1, "function");
        assert_eq!(
            get("compute_local").2,
            Some(5),
            "its last mention's distance"
        );
        assert_eq!(get("Counter").1, "class");
        assert_eq!(get("counter").1, "variable");
        assert_eq!(get("continue").1, "keyword");
        // Names in a comment or a string are not names.
        let labels = names("/project/app.py", MODULE);
        assert!(!labels.iter().any(|label| label.contains("commented")));
        assert!(!labels.iter().any(|label| label.contains("nothing")));
        // The method is reached through a dot once, and is defined: plain
        // completion offers it, since `def` put it in plain sight.
        assert_eq!(get("compute_total").1, "function");
        // `count` is only ever reached through `self.`.
        assert!(!labels.contains(&"count".to_string()));
    }

    #[test]
    fn what_a_name_is_follows_from_how_it_is_introduced() {
        let text = MODULE.replace("result = co|", "|");
        let items = found("/project/app.py", &text);
        let kinds: Vec<(&str, &str)> = (items.iter())
            .map(|(label, kind, _)| (label.as_str(), kind.as_str()))
            .collect();
        // With nothing typed: what the file defines, no keywords, and no
        // names it only mentions.
        assert_eq!(
            kinds,
            [
                ("Counter", "class"),
                ("FilePath", "variable"),
                ("LIMIT", "variable"),
                ("Path", "module"),
                ("__init__", "function"),
                ("compute_local", "function"),
                ("compute_total", "function"),
                ("counter", "variable"),
                ("extra", "variable"),
                ("items", "variable"),
                ("os", "module"),
                ("pathlib", "module"),
                ("self", "variable"),
                ("start", "variable"),
                ("value", "variable"),
                ("values", "variable"),
            ]
        );
    }

    #[test]
    fn after_a_dot_only_what_is_reached_through_one_is_offered() {
        let text = MODULE.replace("result = co|", "result = counter.c|");
        let found = local("/project/app.py", &at(&text).0, at(&text).1);
        assert!(found.member);
        let mut labels: Vec<_> = (found.items.iter())
            .map(|item| (item.label.as_str(), item.kind.as_str()))
            .collect();
        labels.sort();
        assert_eq!(
            labels,
            [
                ("compute_local", "method"),
                ("compute_total", "method"),
                ("count", "field"),
            ]
        );
    }

    #[test]
    fn other_languages_name_their_definitions_their_own_way() {
        let rust = "use std::fmt;\nstruct Point { x: u32 }\nfn distance(first: &Point, other: Point) -> u32 {\n    let mut total = 0;\n    // let hidden = 1;\n    /* let also_hidden = 2;\n       let more = 3; */\n    total\n}\nfn main() { |";
        assert_eq!(
            names("/p/main.rs", rust),
            [
                "Point", "distance", "first", "fmt", "main", "other", "std", "total"
            ]
        );
        let script = "import { render } from 'react';\nconst limit = 10;\nfunction draw(canvas, size) {\n  let label = `text ${size}`;\n}\nclass Shape {}\n|";
        assert_eq!(
            names("/p/app.ts", script),
            [
                "Shape", "canvas", "draw", "label", "limit", "render", "size"
            ]
        );
        let go = "package main\n\nfunc Area(width int, height int) int {\n\ttotal := width * height\n\treturn total\n}\n\ntype Shape struct{}\n|";
        assert_eq!(
            names("/p/main.go", go),
            ["Area", "Shape", "height", "total", "width"]
        );
        // A file of no known language, and a number being typed.
        assert!(names("/p/notes.md", "alpha beta al|").is_empty());
        assert!(names("/p/app.py", "alpha = 1\nx = 12|").is_empty());
        // `ş` is two bytes: names with it are whole names.
        assert_eq!(names("/p/app.py", "aşb = 1\nx = aş|"), ["aşb"]);
        // A string's prefix is not a name.
        assert_eq!(
            names("/p/app.py", "raw = rb'x' + fr'y'\nvalue = ra|"),
            ["break", "raise", "raw"]
        );
    }
}
