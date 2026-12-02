//! Completion answered asynchronously, by a language server for instance.
//! The editor asks after a pause in typing or on the provider's trigger
//! characters, drops an answer the caret has moved past, and narrows and
//! orders what comes back by what is typed. An answer is kept for the word
//! it was given for: more typing narrows it here, at once, and the provider
//! is asked again only when its list was not all there was.
use super::{DocumentInfo, Position, TextEdit};
use gpui::{App, SharedString, Task};
use std::{any::Any, ops::Range, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CompletionTrigger {
    /// Asked for with the key command.
    Invoked,
    /// A word character was typed.
    Typed,
    /// One of the provider's trigger characters was typed.
    Character(char),
}

#[derive(Clone)]
pub(crate) struct CompletionRequest {
    pub at: Position,
    pub trigger: CompletionTrigger,
}

#[derive(Clone, Default)]
pub(crate) struct CompletionItem {
    pub label: String,
    /// "function", "method", "class", "variable", "keyword", "module",
    /// "property", "field", "constant" or anything else for a plain dot.
    pub kind: String,
    pub detail: String,
    /// Markdown shown beside the list. `None` asks the provider's `resolve`
    /// when the item is selected.
    pub documentation: Option<String>,
    pub insert: String,
    /// Bytes of the request's text that `insert` replaces.
    pub replace: Range<usize>,
    /// Caret offset inside `insert` afterwards; its end when `None`.
    pub cursor: Option<usize>,
    /// Matched against what is typed instead of the label.
    pub filter: Option<String>,
    /// Orders items instead of the label.
    pub sort: Option<String>,
    /// Edits elsewhere in the file applied with the item, such as an import.
    /// They must not overlap `replace` or each other.
    pub additional_edits: Vec<TextEdit>,
    /// The provider's own handle on the item, for `resolve`.
    pub data: Option<Arc<dyn Any + Send + Sync>>,
    /// The name is defined in this file, this many lines from the caret at
    /// its nearest use. Such names lead their equals.
    pub local: Option<u32>,
}

/// A provider's answer.
#[derive(Clone, Default)]
pub(crate) struct Completions {
    pub items: Vec<CompletionItem>,
    /// More typing narrows the list at the provider: ask again rather than
    /// trust what is here to be everything.
    pub incomplete: bool,
}
impl From<Vec<CompletionItem>> for Completions {
    fn from(items: Vec<CompletionItem>) -> Self {
        Self {
            items,
            incomplete: false,
        }
    }
}
impl From<crate::editor_analysis::Completion> for CompletionItem {
    fn from(option: crate::editor_analysis::Completion) -> Self {
        Self {
            label: option.label,
            kind: option.kind,
            detail: option.detail,
            replace: option.from..option.to,
            cursor: Some(option.cursor),
            insert: option.insert,
            ..Self::default()
        }
    }
}

pub(crate) trait CompletionProvider {
    /// Characters besides word characters that ask for completion when typed.
    fn trigger_characters(&self, _doc: &DocumentInfo) -> SharedString {
        SharedString::default()
    }
    fn complete(&self, request: CompletionRequest, cx: &mut App) -> Task<Completions>;
    /// The documentation of an item that came without it. `None` when there
    /// is nothing to look up.
    fn resolve(
        &self,
        _doc: &DocumentInfo,
        _item: &CompletionItem,
        _cx: &mut App,
    ) -> Option<Task<Option<String>>> {
        None
    }
}

/// How well `key` answers `typed`, lower being better, and `None` when the
/// letters of `typed` are not all in `key` in their order. The steps: the
/// same word, a prefix, either without regard to case, the starts of the
/// key's words (`gpm` for `get_path_matches`, `PM` for `PathMatcher`), a run
/// inside it, and letters scattered through it.
pub(crate) fn score(typed: &str, key: &str) -> Option<u32> {
    if typed.is_empty() {
        return Some(0);
    }
    if key.starts_with(typed) {
        return Some(if key.len() == typed.len() { 0 } else { 10 });
    }
    let (low_typed, low_key) = (typed.to_lowercase(), key.to_lowercase());
    if low_key.starts_with(&low_typed) {
        return Some(if low_key.len() == low_typed.len() {
            15
        } else {
            20
        });
    }
    let letters: Vec<char> = key.chars().collect();
    let wanted: Vec<char> = low_typed.chars().collect();
    let low = |c: char| c.to_lowercase().next().unwrap_or(c);
    // A word starts after a separator, at a capital after a small letter
    // and at a digit after a letter.
    let starts = |n: usize| {
        n == 0 || {
            let (before, here) = (letters[n - 1], letters[n]);
            !before.is_alphanumeric()
                || (here.is_uppercase() && !before.is_uppercase())
                || (here.is_numeric() != before.is_numeric())
        }
    };
    // Each letter continues the run before it or starts a later word. The
    // ways to try multiply in a name of many alike words; `tries` bounds
    // them, and such a name falls to the plainer steps below.
    fn words(
        wanted: &[char],
        letters: &[char],
        from: usize,
        run: bool,
        tries: &std::cell::Cell<u32>,
        starts: &dyn Fn(usize) -> bool,
        low: &dyn Fn(char) -> char,
    ) -> bool {
        let Some((first, rest)) = wanted.split_first() else {
            return true;
        };
        if tries.get() == 0 {
            return false;
        }
        tries.set(tries.get() - 1);
        if run
            && letters.get(from).is_some_and(|c| low(*c) == *first)
            && words(rest, letters, from + 1, true, tries, starts, low)
        {
            return true;
        }
        (from..letters.len()).any(|n| {
            starts(n)
                && low(letters[n]) == *first
                && words(rest, letters, n + 1, true, tries, starts, low)
        })
    }
    let tries = std::cell::Cell::new(512);
    if words(&wanted, &letters, 0, false, &tries, &starts, &low) {
        let leads = letters.first().is_some_and(|c| low(*c) == wanted[0]);
        return Some(if leads { 40 } else { 60 });
    }
    if low_key.contains(&low_typed) {
        return Some(70);
    }
    let mut rest = low_key.chars();
    wanted.iter().all(|c| rest.any(|k| k == *c)).then_some(110)
}

/// Keeps the items that match what is typed between an item's start and the
/// caret and orders them: the better match first (see `score`), then names
/// defined in this file by how near they are used, then the provider's own
/// order. Names like `__init__` wait behind the others until an underscore
/// is typed. Servers answer for a position, not for the word, so the
/// narrowing is the editor's.
pub(crate) fn rank(items: Vec<CompletionItem>, text: &str, offset: usize) -> Vec<CompletionItem> {
    let mut scored: Vec<_> = items
        .into_iter()
        .filter_map(|item| {
            let typed = text.get(item.replace.start..offset).unwrap_or("");
            let key = item.filter.as_deref().unwrap_or(&item.label);
            let score = score(typed, key)?;
            let dunder = key.starts_with("__") && !typed.starts_with('_');
            let order = match &item.sort {
                Some(sort) => sort.to_lowercase(),
                None => item.label.to_lowercase(),
            };
            let key = (score, dunder, item.local.is_none(), item.local, order);
            Some((key, item))
        })
        .collect();
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.label.cmp(&b.1.label)));
    scored.into_iter().map(|(_, item)| item).collect()
}

/// The provider's items and the ones found in the file as one list. A name
/// both know is the provider's item, which can say more about it, marked as
/// defined here.
pub(crate) fn merge(
    local: Vec<CompletionItem>,
    mut provided: Vec<CompletionItem>,
) -> Vec<CompletionItem> {
    if local.is_empty() {
        return provided;
    }
    let mut known = std::collections::HashSet::new();
    {
        let by_label: std::collections::HashMap<&str, &CompletionItem> = local
            .iter()
            .map(|item| (item.label.as_str(), item))
            .collect();
        for item in &mut provided {
            if let Some(found) = by_label.get(item.label.as_str()) {
                item.local = item.local.or(found.local);
                if item.kind.is_empty() {
                    item.kind = found.kind.clone();
                }
            }
            known.insert(item.label.clone());
        }
    }
    provided.extend(
        local
            .into_iter()
            .filter(|item| !known.contains(&item.label)),
    );
    provided
}

/// Writes the call's parentheses after a Python function taken from the
/// list and puts the caret between them. Not where a name is only named: an
/// import, a decorator, or with the parenthesis already there. True when it
/// did.
pub(crate) fn call_parentheses(item: &mut CompletionItem, text: &str, path: &str) -> bool {
    let python = std::path::Path::new(path)
        .extension()
        .is_some_and(|extension| extension == "py" || extension == "pyi");
    if !python
        || !matches!(item.kind.as_str(), "function" | "method")
        || item.insert != item.label
        || item.cursor.is_some()
        || !item.additional_edits.is_empty()
    {
        return false;
    }
    let (Some(before), Some(after)) =
        (text.get(..item.replace.start), text.get(item.replace.end..))
    else {
        return false;
    };
    if after.starts_with('(') {
        return false;
    }
    let line = before.rsplit('\n').next().unwrap_or("").trim_start();
    let named = line.starts_with("import ")
        || line.starts_with("from ")
        || line.starts_with('@')
        || line.starts_with("def ")
        || line.starts_with("class ")
        || line.ends_with("del ");
    // `from x import (` with its names on the lines after it.
    let mut depth = 0;
    let listed = before.char_indices().rev().take(4000).find_map(|(at, c)| {
        match c {
            ')' => depth += 1,
            '(' if depth > 0 => depth -= 1,
            '(' => return Some(before[..at].trim_end().ends_with("import")),
            _ => {}
        }
        None
    });
    if named || listed == Some(true) {
        return false;
    }
    item.insert.push_str("()");
    item.cursor = Some(item.insert.len() - 1);
    true
}

/// Moves a list over word characters typed or deleted at the caret, so an
/// answer for `(old, old_at)` serves `(new, new_at)` too. Nothing is
/// narrowed: `rank` does that, and a deleted letter needs the items back.
/// `None` when the change was anything else.
pub(crate) fn shift(
    items: Vec<CompletionItem>,
    old: &str,
    old_at: usize,
    new: &str,
    new_at: usize,
) -> Option<Vec<CompletionItem>> {
    let (kept, changed) = if new_at > old_at {
        (old_at, new.get(old_at..new_at))
    } else {
        (new_at, old.get(new_at..old_at))
    };
    let word =
        |text: &str| !text.is_empty() && text.chars().all(|c| c.is_alphanumeric() || c == '_');
    let around = old.get(..kept) == new.get(..kept)
        && old.get(old_at..).is_some()
        && old.get(old_at..) == new.get(new_at..);
    if !around || !changed.is_some_and(word) {
        return None;
    }
    let moved = |at: usize| at - old_at + new_at;
    Some(
        items
            .into_iter()
            .filter_map(|mut item| {
                if item.replace.start > kept || item.replace.end < old_at {
                    return None;
                }
                item.replace.end = moved(item.replace.end);
                for edit in &mut item.additional_edits {
                    if edit.range.start >= old_at {
                        edit.range = moved(edit.range.start)..moved(edit.range.end);
                    } else if edit.range.end > kept {
                        return None;
                    }
                }
                Some(item)
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_follows_typing_and_deleting_inside_its_word() {
        let old = "import os\nos.pa\nrest";
        let at = old.find("\nrest").unwrap();
        let items = || {
            let mut path = item("path", None);
            path.replace = at - 2..at;
            path.additional_edits = vec![
                TextEdit {
                    range: 0..0,
                    text: "import sys\n".into(),
                },
                TextEdit {
                    range: at + 1..at + 5,
                    text: "tail".into(),
                },
            ];
            let mut parse = item("parse", None);
            parse.replace = at - 2..at;
            vec![path, parse]
        };
        // One more letter moves what lies after it; ranking narrows.
        let typed = "import os\nos.pat\nrest";
        let shifted = shift(items(), old, at, typed, at + 1).unwrap();
        assert_eq!(shifted.len(), 2, "nothing is dropped for a letter");
        let ranked = rank(shifted, typed, at + 1);
        assert_eq!(ranked.len(), 1, "`parse` has no `t`");
        assert_eq!(ranked[0].label, "path");
        assert_eq!(&typed[ranked[0].replace.clone()], "pat");
        assert_eq!(ranked[0].additional_edits[0].range, 0..0);
        assert_eq!(&typed[ranked[0].additional_edits[1].range.clone()], "rest");
        // A deleted letter keeps both.
        let deleted = "import os\nos.p\nrest";
        let shifted = shift(items(), old, at, deleted, at - 1).unwrap();
        assert_eq!(shifted.len(), 2);
        assert_eq!(&deleted[shifted[0].replace.clone()], "p");
        // Anything else starts over: a typed space, an edit elsewhere, and
        // a deletion that reaches before the word.
        assert!(shift(items(), old, at, "import os\nos.pa \nrest", at + 1).is_none());
        assert!(shift(items(), old, at, "import  os\nos.pa\nrest", at + 1).is_none());
        assert!(
            shift(items(), old, at, "import os\nos\nrest", at - 3)
                .is_none_or(|items| items.is_empty())
        );
    }

    fn item(label: &str, sort: Option<&str>) -> CompletionItem {
        CompletionItem {
            label: label.into(),
            insert: label.into(),
            replace: 3..5,
            sort: sort.map(Into::into),
            ..Default::default()
        }
    }

    fn labels(items: &[CompletionItem]) -> Vec<&str> {
        items.iter().map(|item| item.label.as_str()).collect()
    }

    #[test]
    fn items_narrow_to_what_is_typed_and_prefer_prefixes() {
        let ranked = rank(
            vec![
                item("split", None),
                item("partition", Some("1")),
                item("path", Some("2")),
                item("Path", Some("0")),
                item("zip", None),
            ],
            "os.pa",
            5,
        );
        // "split" has no `a` after its `p`; "zip" has no `a` at all. The
        // two written as typed lead in the provider's order, then the one
        // that differs in case.
        assert_eq!(labels(&ranked), ["partition", "path", "Path"]);
    }

    #[test]
    fn matches_are_ordered_by_how_they_match() {
        assert_eq!(score("", "anything"), Some(0));
        let order = [
            ("comp", "comp"),
            ("comp", "compute"),
            ("comp", "Comp"),
            ("comp", "Compute"),
            ("gpm", "get_path_matches"),
            ("pm", "getPathMatches"),
            ("ath", "get_path"),
            ("gtp", "get_path"),
        ];
        let scores: Vec<u32> = (order.iter())
            .map(|(typed, key)| score(typed, key).unwrap())
            .collect();
        assert!(
            scores.windows(2).all(|pair| pair[0] < pair[1]),
            "{scores:?}"
        );
        assert_eq!(score("PM", "PathMatcher"), score("pm", "path_matcher"));
        assert_eq!(score("xyz", "compute"), None);
        // A name of many alike words is not tried every way there is.
        let alike = "a_".repeat(40);
        assert_eq!(score("aaaaaaaaaaaaaaaaaaaab", &alike), None);
        // `ş` is two bytes: counted as the one letter it is.
        assert_eq!(score("aş", "aşb"), Some(10));
    }

    #[test]
    fn names_of_this_file_lead_and_dunders_wait() {
        let near = CompletionItem {
            local: Some(2),
            ..item("compute_total", None)
        };
        let far = CompletionItem {
            local: Some(40),
            ..item("compare", None)
        };
        let ranked = rank(
            vec![
                item("__cached__", Some("0")),
                item("complex", Some("1")),
                far,
                item("compile", Some("2")),
                near,
                item("c", None),
            ],
            "x =c",
            4,
        );
        assert_eq!(
            labels(&ranked),
            [
                "c",
                "compute_total",
                "compare",
                "complex",
                "compile",
                "__cached__"
            ]
        );
        // The underscore asks for them.
        let ranked = rank(
            vec![item("_private", None), item("__init__", None)],
            "x =_",
            4,
        );
        assert_eq!(labels(&ranked), ["__init__", "_private"]);
    }

    #[test]
    fn a_python_function_is_taken_as_a_call_except_where_it_is_only_named() {
        let taken = |text: &str, kind: &str, path: &str| {
            let at = text.find('|').unwrap();
            let text = text.replacen('|', "", 1);
            let start = text[..at].rfind(|c: char| !c.is_alphanumeric() && c != '_');
            let mut item = CompletionItem {
                kind: kind.into(),
                replace: start.map_or(0, |start| start + 1)..at,
                ..item("compute", None)
            };
            let called = call_parentheses(&mut item, &text, path);
            (called, item.insert, item.cursor)
        };
        let call = (true, "compute()".to_string(), Some(8));
        let plain = (false, "compute".to_string(), None);
        assert_eq!(taken("x = comp|", "function", "a.py"), call);
        assert_eq!(taken("x = self.comp|", "method", "a.py"), call);
        assert_eq!(taken("x = (1 +\n  comp|", "function", "a.py"), call);
        assert_eq!(taken("x = comp|(1)", "function", "a.py"), plain);
        assert_eq!(taken("x = comp|", "class", "a.py"), plain);
        assert_eq!(taken("x = comp|", "function", "a.rs"), plain);
        assert_eq!(taken("from m import comp|", "function", "a.py"), plain);
        assert_eq!(
            taken("from m import (\n    other,\n    comp|", "function", "a.py"),
            plain
        );
        assert_eq!(taken("@comp|", "function", "a.py"), plain);
    }

    #[test]
    fn a_name_both_sources_know_is_the_providers_item_marked_local() {
        let local = vec![
            CompletionItem {
                local: Some(3),
                kind: "function".into(),
                ..item("helper", None)
            },
            item("only_here", None),
        ];
        let provided = vec![
            CompletionItem {
                detail: "(a) -> int".into(),
                ..item("helper", Some("09"))
            },
            item("print", Some("10")),
        ];
        let merged = merge(local, provided);
        assert_eq!(labels(&merged), ["helper", "print", "only_here"]);
        assert_eq!(merged[0].detail, "(a) -> int");
        assert_eq!(merged[0].local, Some(3));
        assert_eq!(merged[0].kind, "function");
    }
}
