//! Where the caret goes, as functions of the text alone: by words as code
//! has them, to a column that counts tabs, to the start of a line's text
//! and to the bracket that matches.
use super::indent::{Lang, find_open, is_close, is_open, line_end, line_start, mask};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Space,
    Word,
    Punctuation,
}

fn class(c: char) -> Class {
    if c.is_alphanumeric() || c == '_' {
        Class::Word
    } else if c.is_whitespace() {
        Class::Space
    } else {
        Class::Punctuation
    }
}

/// The end of the word or run of punctuation after `at`, past the spaces
/// before it. At the end of a line, the start of the next.
pub(crate) fn word_right(text: &str, at: usize) -> usize {
    let mut chars = text[at..].chars().peekable();
    let mut to = at;
    if chars.peek() == Some(&'\n') {
        return at + 1;
    }
    while let Some(c) = chars.next_if(|c| *c != '\n' && c.is_whitespace()) {
        to += c.len_utf8();
    }
    let Some(kind) = chars.peek().copied().filter(|c| *c != '\n').map(class) else {
        return to;
    };
    while let Some(c) = chars.next_if(|c| *c != '\n' && class(*c) == kind) {
        to += c.len_utf8();
    }
    to
}

/// The start of the word or run of punctuation before `at`, past the
/// spaces after it. At the start of a line, the end of the one above.
pub(crate) fn word_left(text: &str, at: usize) -> usize {
    let mut chars = text[..at].chars().rev().peekable();
    let mut to = at;
    if chars.peek() == Some(&'\n') {
        return at - 1;
    }
    while let Some(c) = chars.next_if(|c| *c != '\n' && c.is_whitespace()) {
        to -= c.len_utf8();
    }
    let Some(kind) = chars.peek().copied().filter(|c| *c != '\n').map(class) else {
        return to;
    };
    while let Some(c) = chars.next_if(|c| *c != '\n' && class(*c) == kind) {
        to -= c.len_utf8();
    }
    to
}

/// The word, run of punctuation or run of spaces at `at`: what a double
/// click selects.
pub(crate) fn word_at(text: &str, at: usize) -> Range<usize> {
    let Some(kind) = text[at..]
        .chars()
        .next()
        .filter(|c| *c != '\n')
        .or_else(|| text[..at].chars().next_back().filter(|c| *c != '\n'))
        .map(class)
    else {
        return at..at;
    };
    let same = |c: &char| *c != '\n' && class(*c) == kind;
    let back: usize = text[..at]
        .chars()
        .rev()
        .take_while(same)
        .map(char::len_utf8)
        .sum();
    let forward: usize = text[at..]
        .chars()
        .take_while(same)
        .map(char::len_utf8)
        .sum();
    at - back..at + forward
}

/// The column `prefix` ends at, a tab reaching the next multiple of `tab`.
pub(crate) fn column(prefix: &str, tab: usize) -> usize {
    prefix.graphemes(true).fold(0, |col, grapheme| {
        if grapheme == "\t" {
            col + tab - col % tab
        } else {
            col + 1
        }
    })
}

/// The offset in `line` nearest to `col` without passing it, or the end of
/// a line that is shorter.
pub(crate) fn at_column(line: &str, col: usize, tab: usize) -> usize {
    let mut reached = 0;
    for (at, grapheme) in line.grapheme_indices(true) {
        let next = if grapheme == "\t" {
            reached + tab - reached % tab
        } else {
            reached + 1
        };
        if next > col {
            return at;
        }
        reached = next;
    }
    line.len()
}

/// Home on `line` with the caret at `at` in it: to the start of its text,
/// and from there to the start of the line.
pub(crate) fn home(line: &str, at: usize) -> usize {
    let text = line.len() - line.trim_start_matches([' ', '\t']).len();
    if at == text { 0 } else { text }
}

/// The offset that `line` or `line:column` names in `text`, both counted
/// from one and held inside the text. `None` for anything else.
pub(crate) fn line_target(text: &str, query: &str) -> Option<usize> {
    let (line, column) = match query.trim().split_once(':') {
        Some((line, column)) if column.trim().is_empty() => (line, "1"),
        Some(pair) => pair,
        None => (query.trim(), "1"),
    };
    let line: usize = line.trim().parse().ok().filter(|line| *line > 0)?;
    let column: usize = column.trim().parse().ok().filter(|column| *column > 0)?;
    let mut start = 0;
    for _ in 1..line {
        match text[start..].find('\n') {
            Some(n) => start += n + 1,
            None => break,
        }
    }
    let content = &text[start..line_end(text, start)];
    let within = content
        .grapheme_indices(true)
        .nth(column - 1)
        .map_or(content.len(), |(at, _)| at);
    Some(start + within)
}

/// The closer of the bracket opened just before `from`.
fn find_close(text: &str, from: usize, lang: &Lang) -> Option<usize> {
    let mut depth = 0usize;
    let mut start = line_start(text, from);
    let mut begin = from - start;
    for _ in 0..2000 {
        let end = line_end(text, start);
        let code = mask(&text[start..end], lang);
        for (i, c) in code.iter().enumerate().skip(begin) {
            if is_open(*c) {
                depth += 1;
            } else if is_close(*c) {
                if depth == 0 {
                    return Some(start + i);
                }
                depth -= 1;
            }
        }
        if end == text.len() {
            break;
        }
        start = end + 1;
        begin = 0;
    }
    None
}

/// Where the caret at `at` goes to reach the matching bracket: past the
/// closer of an opener it touches, before the opener of a closer, and
/// before the opener of the brackets it is inside otherwise.
pub(crate) fn matching(text: &str, at: usize, lang: &Lang) -> Option<usize> {
    let bytes = text.as_bytes();
    let next = bytes.get(at).copied();
    let previous = at.checked_sub(1).map(|at| bytes[at]);
    if next.is_some_and(is_open) {
        find_close(text, at + 1, lang).map(|close| close + 1)
    } else if previous.is_some_and(is_close) {
        find_open(text, at - 1, lang)
    } else if next.is_some_and(is_close) {
        find_open(text, at, lang)
    } else if previous.is_some_and(is_open) {
        find_close(text, at, lang).map(|close| close + 1)
    } else {
        find_open(text, at, lang)
    }
}

/// The bracket the caret at `at` touches and its partner, opener first, as
/// byte offsets of the two characters. The bracket after the caret wins
/// over the one before it. `None` off a bracket, on one in a string or a
/// comment, and on one without a partner.
pub(crate) fn bracket_pair(text: &str, at: usize, lang: &Lang) -> Option<(usize, usize)> {
    let at = at.min(text.len());
    let start = line_start(text, at);
    let code = mask(&text[start..line_end(text, start)], lang);
    let pair = |pos: usize| {
        let c = *code.get(pos.checked_sub(start)?)?;
        if is_open(c) {
            find_close(text, pos + 1, lang).map(|close| (pos, close))
        } else if is_close(c) {
            find_open(text, pos, lang).map(|open| (open, pos))
        } else {
            None
        }
    };
    pair(at).or_else(|| pair(at.checked_sub(1)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bracket_beside_the_caret_pairs_with_its_partner() {
        let lang = Lang::for_path("a.py");
        let text = "f(a, [b, \")\"],\n  c) + d";
        // Before the opener, and after it with nothing else to touch.
        assert_eq!(bracket_pair(text, 1, &lang), Some((1, 18)));
        assert_eq!(bracket_pair(text, 2, &lang), Some((1, 18)));
        // After the closer, on the next line.
        assert_eq!(bracket_pair(text, 19, &lang), Some((1, 18)));
        // Between `]` and `,`: the closer before the caret.
        assert_eq!(bracket_pair(text, 13, &lang), Some((5, 12)));
        // In a string, and away from any bracket.
        assert_eq!(bracket_pair(text, 10, &lang), None);
        assert_eq!(bracket_pair(text, 22, &lang), None);
        assert_eq!(bracket_pair("(", 0, &lang), None);
        assert_eq!(bracket_pair("", 0, &lang), None);
    }

    /// Every stop from the start of `text` to its end, marked with `|`.
    fn stops(text: &str, right: bool) -> String {
        let mut at = if right { 0 } else { text.len() };
        let mut found = vec![at];
        loop {
            let next = if right {
                word_right(text, at)
            } else {
                word_left(text, at)
            };
            if next == at {
                break;
            }
            at = next;
            found.push(at);
        }
        found.sort_unstable();
        let mut out = String::new();
        let mut from = 0;
        for at in found {
            out.push_str(&text[from..at]);
            out.push('|');
            from = at;
        }
        out + &text[from..]
    }

    #[test]
    fn words_stop_at_punctuation_and_line_ends() {
        assert_eq!(stops("foo.bar(x, y)", true), "|foo|.|bar|(|x|,| y|)|");
        assert_eq!(stops("foo.bar(x, y)", false), "|foo|.|bar|(|x|, |y|)|");
        assert_eq!(stops("a_b  = 1;\n  c", true), "|a_b|  =| 1|;|\n|  c|");
        assert_eq!(stops("a_b  = 1;\n  c", false), "|a_b  |= |1|;|\n|  |c|");
        assert_eq!(stops("x  \ny", true), "|x|  |\n|y|");
        assert_eq!(stops("aşb == \"ş\"", true), "|aşb| ==| \"|ş|\"|");
    }

    #[test]
    fn a_double_click_takes_the_run_under_it() {
        assert_eq!(word_at("foo.bar_baz()", 6), 4..11);
        assert_eq!(word_at("foo.bar_baz()", 11), 11..13);
        assert_eq!(word_at("a == b", 2), 2..4);
        assert_eq!(word_at("a   b", 2), 1..4);
        assert_eq!(word_at("a\n\nb", 2), 2..2);
    }

    #[test]
    fn columns_count_tabs_to_their_stops() {
        assert_eq!(column("\tab", 4), 6);
        assert_eq!(column("ab\t", 4), 4);
        assert_eq!(column("şe", 4), 2);
        assert_eq!(at_column("\tabc", 5, 4), 2);
        assert_eq!(at_column("\tabc", 2, 4), 0);
        assert_eq!(at_column("ab", 9, 4), 2);
        assert_eq!(at_column("şeş", 2, 4), 3);
    }

    #[test]
    fn a_line_and_column_name_an_offset_inside_the_text() {
        let text = "ab\ncşd\n\nlast";
        assert_eq!(line_target(text, "1"), Some(0));
        assert_eq!(line_target(text, "2:3"), Some(6));
        assert_eq!(line_target(text, " 2 : 9 "), Some(7));
        assert_eq!(line_target(text, "3:"), Some(8));
        assert_eq!(line_target(text, "99"), Some(9));
        assert_eq!(line_target(text, "0"), None);
        assert_eq!(line_target(text, "x"), None);
        assert_eq!(line_target(text, ""), None);
    }

    #[test]
    fn home_goes_to_the_text_and_then_to_the_line_start() {
        assert_eq!(home("    foo", 7), 4);
        assert_eq!(home("    foo", 4), 0);
        assert_eq!(home("    foo", 0), 4);
        assert_eq!(home("foo", 2), 0);
        assert_eq!(home("\t\t", 1), 2);
    }

    #[test]
    fn brackets_are_matched_past_strings_and_lines() {
        let lang = Lang::for_path("a.rs");
        let text = "f(a, [b, \")\"],\n  c) + d";
        assert_eq!(matching(text, 1, &lang), Some(19));
        assert_eq!(matching(text, 19, &lang), Some(1));
        assert_eq!(matching(text, 5, &lang), Some(13));
        assert_eq!(matching(text, 13, &lang), Some(5));
        // Inside: out to the opener.
        assert_eq!(matching(text, 17, &lang), Some(1));
        assert_eq!(matching(text, 22, &lang), None);
        assert_eq!(matching("(", 0, &lang), None);
    }
}
