//! What typing does beyond inserting a character, as functions of the text
//! alone: brackets and quotes come in pairs, a closer that is already
//! there is typed over, and lines join and go as wholes.
use super::indent::{
    Edit, Family, Lang, closer_of, is_close, is_open, leading, line_end, line_start, mask,
};
use std::ops::Range;

/// What a typed character does instead of being inserted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Typed {
    /// The character is already there: the caret steps over it.
    Over,
    /// An edit, and how much after its caret ends up selected.
    Edit(Edit, usize),
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether a pair may open before `next`: at the end of a line, before
/// whitespace or before something that closes or separates.
fn room(next: Option<char>) -> bool {
    next.is_none_or(|c| c.is_whitespace() || matches!(c, ')' | ']' | '}' | ':' | ';' | ',' | '>'))
}

/// `ch` typed over `selection`. `literal` says the caret is inside a
/// string or a comment. `None` leaves the character to be inserted.
pub(crate) fn typed(
    text: &str,
    selection: &Range<usize>,
    ch: char,
    lang: &Lang,
    literal: bool,
) -> Option<Typed> {
    let quote = match ch {
        '"' => true,
        '\'' => !lang.lifetimes && lang.family != Family::Plain,
        '`' => lang.backticks,
        _ => false,
    };
    let open = ch.is_ascii() && is_open(ch as u8);
    let close = ch.is_ascii() && is_close(ch as u8);
    if !(quote || open || close) {
        return None;
    }
    let at = selection.start;
    if !selection.is_empty() {
        if close {
            return None;
        }
        // A selection is wrapped, and stays selected inside the pair.
        let closer = if open {
            closer_of(ch as u8) as char
        } else {
            ch
        };
        let inner = &text[selection.clone()];
        return Some(Typed::Edit(
            Edit {
                range: selection.clone(),
                text: format!("{ch}{inner}{closer}"),
                caret: 1,
            },
            inner.len(),
        ));
    }
    let start = line_start(text, at);
    let line = &text[start..line_end(text, at)];
    let before = &text[start..at];
    let next = text[at..].chars().next();
    let previous = before.chars().next_back();
    let pair = |closer: &str| {
        Some(Typed::Edit(
            Edit {
                range: at..at,
                text: format!("{ch}{closer}"),
                caret: 1,
            },
            0,
        ))
    };
    if close {
        // Typed over when it already closes a pair: when the line has no
        // opener still waiting for it.
        let code = mask(line, lang);
        let count = |c: u8| code.iter().filter(|b| **b == c).count();
        let opener = match ch {
            ')' => b'(',
            ']' => b'[',
            _ => b'{',
        };
        return (next == Some(ch) && count(opener) <= count(ch as u8)).then_some(Typed::Over);
    }
    if open {
        return if room(next) {
            pair(&(closer_of(ch as u8) as char).to_string())
        } else {
            None
        };
    }
    // A quote. Inside a string it opened, the closing one is typed over.
    let mut quotes = 0;
    let mut escaped = false;
    for c in before.chars() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == ch {
            quotes += 1;
        }
    }
    if next == Some(ch) && quotes % 2 == 1 {
        return Some(Typed::Over);
    }
    if literal {
        return None;
    }
    if previous == Some(ch) {
        // The third quote of Python's `"""` brings the three that close it.
        let triple = lang.family == Family::Python
            && ch != '`'
            && before.ends_with(&format!("{ch}{ch}"))
            && !before.ends_with(&format!("{ch}{ch}{ch}"))
            && room(next);
        return if triple {
            pair(&format!("{ch}{ch}{ch}"))
        } else {
            None
        };
    }
    // Not after a word (`don't`), but after a string prefix (`f"`, `r"`).
    let word: String = before.chars().rev().take_while(|c| is_word(*c)).collect();
    let prefix = !word.is_empty()
        && word.len() <= 2
        && word.chars().all(|c| "rbfuRBFU".contains(c))
        && matches!(lang.family, Family::Python | Family::Braces);
    if (word.is_empty() || prefix) && room(next) {
        pair(&ch.to_string())
    } else {
        None
    }
}

/// The empty pair around a caret at `at`, which Backspace removes whole.
pub(crate) fn empty_pair(text: &str, at: usize) -> Option<Range<usize>> {
    let previous = text[..at].chars().next_back()?;
    let next = text[at..].chars().next()?;
    matches!(
        (previous, next),
        ('(', ')') | ('[', ']') | ('{', '}') | ('"', '"') | ('\'', '\'') | ('`', '`')
    )
    .then(|| at - 1..at + 1)
}

/// Whether two pieces of a line meet without a space between them.
fn tight(left: &str, right: &str) -> bool {
    right.is_empty()
        || left.ends_with(['(', '[', '{'])
        || right.starts_with([')', ']', '}', '.', ',', ';'])
}

/// Join Lines: the lines of `selection`, or the caret's line and the next,
/// become one, with a single space where they meet. `None` on the last line.
pub(crate) fn join(text: &str, selection: &Range<usize>, lang: &Lang) -> Option<Edit> {
    let start = line_start(text, selection.start);
    let mut end = line_end(text, selection.end);
    if line_start(text, selection.end) == start {
        if end == text.len() {
            return None;
        }
        end = line_end(text, end + 1);
    }
    let mut lines = text[start..end].split('\n');
    let mut joined = lines.next()?.to_owned();
    let mut caret = joined.len();
    for line in lines {
        let kept = joined.trim_end().len();
        joined.truncate(kept);
        let mut line = line.trim_start();
        // A comment joined to a comment drops its marker.
        if let Some(marker) = lang.line_comment
            && joined.trim_start().starts_with(marker)
            && line.starts_with(marker)
        {
            line = line[marker.len()..]
                .trim_start_matches(['/', '!'])
                .trim_start();
        }
        if !tight(&joined, line) {
            joined.push(' ');
        }
        caret = if tight(&joined, line) && !joined.ends_with(' ') {
            joined.len()
        } else {
            joined.len() - 1
        };
        joined.push_str(line);
    }
    Some(Edit {
        range: start..end,
        text: joined,
        caret,
    })
}

/// Delete Line: the range of the lines of `selection`, and where the caret
/// goes once they are gone: the same column of the line that takes their
/// place.
pub(crate) fn delete_line(text: &str, selection: &Range<usize>) -> (Range<usize>, usize) {
    let start = line_start(text, selection.start);
    let last = if selection.end > selection.start && text[..selection.end].ends_with('\n') {
        selection.end - 1
    } else {
        selection.end
    };
    let end = line_end(text, last);
    let column = selection.start - start;
    if end < text.len() {
        let next = &text[end + 1..line_end(text, end + 1)];
        let mut column = column.min(next.len());
        while !next.is_char_boundary(column) {
            column -= 1;
        }
        return (start..end + 1, start + column);
    }
    // The last line takes the break before it along.
    let from = start.saturating_sub(1);
    let above = line_start(text, from);
    let mut column = column.min(from - above);
    while !text.is_char_boundary(above + column) {
        column -= 1;
    }
    (from..end, above + column)
}

/// The leading whitespace of the line at `at`, for a line opened next to it.
pub(crate) fn lead_of(text: &str, at: usize) -> &str {
    let start = line_start(text, at);
    leading(&text[start..line_end(text, start)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(source: &str) -> (String, Range<usize>) {
        if let (Some(from), Some(to)) = (source.find('<'), source.find('>')) {
            let text = format!(
                "{}{}{}",
                &source[..from],
                &source[from + 1..to],
                &source[to + 1..]
            );
            return (text, from..to - 1);
        }
        let at = source.rfind('|').expect("a caret");
        (format!("{}{}", &source[..at], &source[at + 1..]), at..at)
    }
    fn show(text: &str, caret: usize, selected: usize) -> String {
        if selected > 0 {
            return format!(
                "{}<{}>{}",
                &text[..caret],
                &text[caret..caret + selected],
                &text[caret + selected..]
            );
        }
        format!("{}|{}", &text[..caret], &text[caret..])
    }
    fn apply(text: &str, edit: Edit, selected: usize) -> String {
        let out = format!(
            "{}{}{}",
            &text[..edit.range.start],
            edit.text,
            &text[edit.range.end..]
        );
        show(&out, edit.range.start + edit.caret, selected)
    }
    /// Types `ch` at the mark of `source` in a file named `path`.
    fn key(path: &str, source: &str, ch: char) -> String {
        let (text, selection) = marked(source);
        match typed(&text, &selection, ch, &Lang::for_path(path), false) {
            Some(Typed::Over) => show(&text, selection.start + ch.len_utf8(), 0),
            Some(Typed::Edit(edit, selected)) => apply(&text, edit, selected),
            None => {
                let out = format!("{}{ch}{}", &text[..selection.start], &text[selection.end..]);
                show(&out, selection.start + ch.len_utf8(), 0)
            }
        }
    }

    #[test]
    fn brackets_come_in_pairs_where_there_is_room() {
        assert_eq!(key("a.rs", "f|", '('), "f(|)");
        assert_eq!(key("a.rs", "f(|)", '['), "f([|])");
        assert_eq!(key("a.rs", "x = | ;", '{'), "x = {|} ;");
        assert_eq!(key("a.rs", "|name", '('), "(|name");
        assert_eq!(key("a.rs", "f(<a + b>)", '('), "f((<a + b>))");
        assert_eq!(key("a.md", "see |", '['), "see [|]");
    }

    #[test]
    fn a_closer_that_closes_a_pair_is_typed_over() {
        assert_eq!(key("a.rs", "f(|)", ')'), "f()|");
        assert_eq!(key("a.rs", "f((a|)", ')'), "f((a)|)");
        assert_eq!(key("a.rs", "f(a|", ')'), "f(a)|");
        assert_eq!(key("a.rs", "f(\"(\"|)", ')'), "f(\"(\")|");
        assert_eq!(key("a.rs", "x[1|]", ']'), "x[1]|");
    }

    #[test]
    fn quotes_pair_outside_words_and_close_by_typing_over() {
        assert_eq!(key("a.py", "x = |", '"'), "x = \"|\"");
        assert_eq!(key("a.py", "x = \"a|\"", '"'), "x = \"a\"|");
        assert_eq!(key("a.py", "don|", '\''), "don'|");
        assert_eq!(key("a.py", "x = f|", '"'), "x = f\"|\"");
        assert_eq!(key("a.py", "x = \"\"|", '"'), "x = \"\"\"|\"\"\"");
        assert_eq!(key("a.py", "x = <ab>", '\''), "x = '<ab>'");
        assert_eq!(key("a.py", "x = |y", '"'), "x = \"|y");
        assert_eq!(key("a.py", "s = \"a\\\"|\"", '"'), "s = \"a\\\"\"|");
        assert_eq!(key("a.ts", "x = |", '`'), "x = `|`");
        assert_eq!(key("a.py", "x = |", '`'), "x = `|");
        // A lifetime's apostrophe stays alone.
        assert_eq!(key("a.rs", "fn f<|", '\''), "fn f<'|");
        assert_eq!(key("a.go", "c := |", '\''), "c := '|'");
        assert_eq!(key("a.md", "it|", '\''), "it'|");
        let text = "# say ";
        assert_eq!(
            typed(text, &(6..6), '"', &Lang::for_path("a.py"), true),
            None
        );
    }

    #[test]
    fn backspace_takes_an_empty_pair_whole() {
        assert_eq!(empty_pair("f()", 2), Some(1..3));
        assert_eq!(empty_pair("x = \"\"", 5), Some(4..6));
        assert_eq!(empty_pair("f(a)", 2), None);
        assert_eq!(empty_pair("(", 1), None);
        assert_eq!(empty_pair("", 0), None);
    }

    fn joined(path: &str, source: &str) -> String {
        let (text, selection) = marked(source);
        match join(&text, &selection, &Lang::for_path(path)) {
            Some(edit) => apply(&text, edit, 0),
            None => "none".into(),
        }
    }

    #[test]
    fn lines_join_with_one_space_or_none() {
        assert_eq!(joined("a.rs", "let a =|\n    1;"), "let a =| 1;");
        assert_eq!(joined("a.rs", "f(|\n    a,\n)"), "f(|a,\n)");
        assert_eq!(joined("a.rs", "f(a|\n)"), "f(a|)");
        assert_eq!(joined("a.rs", "a  |\n\nb"), "a|\nb");
        assert_eq!(joined("a.rs", "// one|\n// two"), "// one| two");
        assert_eq!(joined("a.rs", "/// one|\n/// two"), "/// one| two");
        assert_eq!(joined("a.rs", "<a\n  b\n  c>\nd"), "a b| c\nd");
        assert_eq!(joined("a.rs", "last|"), "none");
    }

    #[test]
    fn a_deleted_line_leaves_the_caret_in_its_column() {
        assert_eq!(delete_line("ab\ncdef\ng", &(1..1)), (0..3, 1));
        assert_eq!(delete_line("abcd\ne\ng", &(3..3)), (0..5, 1));
        assert_eq!(delete_line("ab\ncd", &(4..4)), (2..5, 1));
        assert_eq!(delete_line("ab", &(1..1)), (0..2, 0));
        // A selection ending at the start of a line leaves that line.
        assert_eq!(delete_line("a\nb\nc", &(0..2)), (0..2, 0));
        assert_eq!(delete_line("a\nb\nc", &(0..3)), (0..4, 0));
    }
}
