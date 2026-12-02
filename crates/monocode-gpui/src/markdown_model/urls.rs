//! Bare web addresses in prose become links, much as GitHub's extended
//! autolinks do, so a reply that names a page can be clicked open. Unlike
//! GitHub, an address may follow a letter of a script that writes no spaces,
//! and ends at that script's punctuation.

use super::{Block, InlineRun};

/// Links the bare `http(s)://` addresses in `block`'s prose, and code spans
/// that hold one address and nothing else. Code blocks stay text.
pub(super) fn link_urls(block: &mut Block) {
    match block {
        Block::Paragraph { runs } | Block::Heading { runs, .. } => link_runs(runs),
        Block::List { items, .. } => items.iter_mut().flatten().for_each(link_urls),
        Block::BlockQuote { children } => children.iter_mut().for_each(link_urls),
        Block::Table { header, rows, .. } => header
            .iter_mut()
            .chain(rows.iter_mut().flatten())
            .for_each(link_runs),
        _ => {}
    }
}

/// Runs a link may be cut from: text with no link, code or other marker.
fn plain(run: &InlineRun) -> bool {
    let style = &run.style;
    style.link.is_none() && !style.code && !style.math && style.task.is_none()
}

fn link_runs(runs: &mut Vec<InlineRun>) {
    if !runs
        .iter()
        .any(|run| run.style.link.is_none() && run.text.contains("://"))
    {
        return;
    }
    // The parser may hand one address over as several texts (at `_`, `*` or
    // `[`), so neighbours in the same style are joined before the search.
    let mut joined: Vec<InlineRun> = Vec::with_capacity(runs.len());
    for run in runs.drain(..) {
        match joined.last_mut() {
            Some(last) if plain(&run) && last.style == run.style => last.text.push_str(&run.text),
            _ => joined.push(run),
        }
    }
    for mut run in joined {
        if run.style.code && run.style.link.is_none() {
            run.style.link = whole_address(&run.text);
            runs.push(run);
        } else if plain(&run) {
            split_addresses(run, runs);
        } else {
            runs.push(run);
        }
    }
}

/// Pushes `run` back as its text around each address and the addresses as
/// links, in order.
fn split_addresses(run: InlineRun, out: &mut Vec<InlineRun>) {
    let text = run.text.as_str();
    let mut done = 0;
    let mut from = 0;
    while let Some(start) = next_scheme(text, from) {
        let end = start + address_len(&text[start..]);
        let address = &text[start..end];
        // `xhttp://` is not a web address, but Chinese or Japanese prose
        // sets one right after a word, with no space.
        let after_letter = text[..start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_ascii_alphanumeric());
        if after_letter || crate::shell::browser_links::web_host(address).is_none() {
            // The scheme's letters are ASCII: one byte on is a char boundary.
            from = start + 1;
            continue;
        }
        if start > done {
            out.push(InlineRun {
                text: text[done..start].to_owned(),
                style: run.style.clone(),
            });
        }
        let mut style = run.style.clone();
        style.link = Some(address.to_owned());
        out.push(InlineRun {
            text: address.to_owned(),
            style,
        });
        done = end;
        from = end;
    }
    if done == 0 {
        out.push(run);
    } else if done < text.len() {
        out.push(InlineRun {
            text: text[done..].to_owned(),
            style: run.style,
        });
    }
}

/// `text` as a link target when it is one web address and nothing else.
fn whole_address(text: &str) -> Option<String> {
    let text = text.trim();
    (next_scheme(text, 0) == Some(0)
        && address_len(text) == text.len()
        && crate::shell::browser_links::web_host(text).is_some())
    .then(|| text.to_owned())
}

/// Where the next `http://` or `https://` (in any case) starts, from `from`.
fn next_scheme(text: &str, from: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    (from..bytes.len()).find(|&at| {
        let rest = &bytes[at..];
        let starts = |scheme: &[u8]| {
            rest.len() >= scheme.len() && rest[..scheme.len()].eq_ignore_ascii_case(scheme)
        };
        starts(b"http://") || starts(b"https://")
    })
}

/// Characters an address ends at, as at a space: ones a URL does not hold
/// unescaped and prose sets against an address, in any script.
fn ends_address(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '<' | '>' | '"' | '`'
            // Zero-width space, word joiner and byte order mark. The zero-width
            // (non-)joiners stay: Persian words and emoji hold them.
            | '\u{200b}' | '\u{2060}' | '\u{feff}'
            // Curly double quotes, guillemets, ellipsis and em dash. The en
            // dash stays: titles in Wikipedia addresses hold it.
            | '\u{201c}' | '\u{201d}' | '\u{ab}' | '\u{bb}' | '\u{2039}' | '\u{203a}'
            | '\u{2026}' | '\u{2014}'
            // CJK commas, full stops and brackets, but not the iteration
            // marks of the same block, which are part of words.
            | '\u{3001}' | '\u{3002}' | '\u{3008}'..='\u{3011}' | '\u{3014}'..='\u{301b}'
            // Fullwidth and halfwidth sentence punctuation and brackets.
            | '\u{ff01}' | '\u{ff08}' | '\u{ff09}' | '\u{ff0c}' | '\u{ff0e}' | '\u{ff1a}'
            | '\u{ff1b}' | '\u{ff1f}' | '\u{ff3b}' | '\u{ff3d}' | '\u{ff5b}' | '\u{ff5d}'
            | '\u{ff61}'..='\u{ff64}'
        )
}

/// A straight or curly apostrophe.
fn apostrophe(c: char) -> bool {
    matches!(c, '\'' | '\u{2019}')
}

/// The length of the address `text` starts with: up to a space or a
/// character an address does not hold, less trailing punctuation, brackets
/// it did not open and a possessive (`'s`) or other short suffix after an
/// apostrophe, such as a Turkish case ending.
fn address_len(text: &str) -> usize {
    let mut end = text.find(ends_address).unwrap_or(text.len());
    loop {
        let address = &text[..end];
        let Some(last) = address.chars().next_back() else {
            return 0;
        };
        let unopened = |open: char, close: char| {
            last == close && address.matches(open).count() < address.matches(close).count()
        };
        if matches!(
            last,
            '.' | ',' | ':' | ';' | '!' | '?' | '*' | '_' | '~' | '\u{2018}'
        ) || apostrophe(last)
            || unopened('(', ')')
            || unopened('[', ']')
            || unopened('{', '}')
        {
            end -= last.len_utf8();
            continue;
        }
        if let Some((at, mark)) = address.char_indices().rev().find(|&(_, c)| apostrophe(c)) {
            let suffix = &address[at + mark.len_utf8()..];
            if (1..=8).contains(&suffix.chars().count()) && suffix.chars().all(char::is_alphabetic)
            {
                end = at;
                continue;
            }
        }
        return end;
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Block, parse_full};

    /// The first block's runs as (text, link) pairs.
    fn runs(markdown: &str) -> Vec<(String, Option<String>)> {
        let tree = parse_full(markdown);
        let runs = match &tree.blocks[0].block {
            Block::Paragraph { runs } | Block::Heading { runs, .. } => runs.clone(),
            Block::List { items, .. } => match &items[0][0] {
                Block::Paragraph { runs } => runs.clone(),
                other => panic!("expected a paragraph in the item, got {other:?}"),
            },
            Block::Table { rows, .. } => rows[0][0].clone(),
            other => panic!("unexpected block {other:?}"),
        };
        runs.into_iter()
            .map(|run| (run.text, run.style.link))
            .collect()
    }
    fn text(value: &str) -> (String, Option<String>) {
        (value.into(), None)
    }
    fn link(value: &str) -> (String, Option<String>) {
        (value.into(), Some(value.into()))
    }

    #[test]
    fn a_bare_address_in_prose_is_a_link() {
        assert_eq!(
            runs("The report is ready: https://example.com/a/b and waiting"),
            [
                text("The report is ready: "),
                link("https://example.com/a/b"),
                text(" and waiting"),
            ]
        );
    }

    #[test]
    fn trailing_punctuation_and_unbalanced_brackets_stay_outside() {
        assert_eq!(
            runs("See https://example.com/x."),
            [text("See "), link("https://example.com/x"), text(".")]
        );
        assert_eq!(
            runs("(see https://example.com/a_(b))"),
            [text("(see "), link("https://example.com/a_(b)"), text(")")]
        );
        assert_eq!(
            runs("Is it http://localhost:8080/?"),
            [text("Is it "), link("http://localhost:8080/"), text("?")]
        );
    }

    #[test]
    fn a_possessive_after_the_address_is_not_part_of_it() {
        assert_eq!(
            runs("Open https://example.com/page's copy"),
            [
                text("Open "),
                link("https://example.com/page"),
                text("'s copy")
            ]
        );
    }

    /// A delimiter that pairs up (`*x*`) is emphasis before any address is
    /// looked for, as on GitHub; one that does not stays in the address.
    #[test]
    fn markdown_delimiters_inside_an_address_do_not_cut_it() {
        assert_eq!(
            runs("Go to https://example.com/a_b_c?q=a*b&y=[1] now"),
            [
                text("Go to "),
                link("https://example.com/a_b_c?q=a*b&y=[1]"),
                text(" now")
            ]
        );
    }

    #[test]
    fn only_whole_addresses_with_a_host_count() {
        assert_eq!(runs("xhttp://example.com"), [text("xhttp://example.com")]);
        assert_eq!(
            runs("an empty https:// here"),
            [text("an empty https:// here")]
        );
        assert_eq!(runs("HTTPS://EXAMPLE.COM"), [link("HTTPS://EXAMPLE.COM")]);
    }

    #[test]
    fn links_the_author_wrote_are_left_alone() {
        assert_eq!(
            runs("[the docs](https://example.com/docs)"),
            [("the docs".into(), Some("https://example.com/docs".into()))]
        );
        assert_eq!(
            runs("<https://example.com/x>"),
            [link("https://example.com/x")]
        );
    }

    #[test]
    fn a_code_span_that_is_one_address_is_a_link() {
        let tree = parse_full("Served at `http://127.0.0.1:8765/page.html`");
        let Block::Paragraph { runs: parsed } = &tree.blocks[0].block else {
            panic!("expected a paragraph")
        };
        let code = &parsed[1];
        assert!(code.style.code);
        assert_eq!(
            code.style.link.as_deref(),
            Some("http://127.0.0.1:8765/page.html")
        );
        assert_eq!(
            runs("Run `curl https://example.com` first")[1],
            text("curl https://example.com")
        );
    }

    #[test]
    fn code_blocks_stay_text() {
        let tree = parse_full("```\nhttps://example.com\n```");
        assert!(matches!(tree.blocks[0].block, Block::CodeBlock { .. }));
    }

    #[test]
    fn lists_headings_and_tables_are_linked_too() {
        assert_eq!(
            runs("- item https://example.com/l"),
            [text("item "), link("https://example.com/l")]
        );
        assert_eq!(
            runs("## Notes https://example.com/h"),
            [text("Notes "), link("https://example.com/h")]
        );
        assert_eq!(
            runs("| a |\n| --- |\n| https://example.com/t |"),
            [link("https://example.com/t")]
        );
    }

    #[test]
    fn non_ascii_text_around_an_address_is_kept() {
        // U+0131 and U+015F: multi-byte letters next to the address.
        assert_eq!(
            runs("\u{131} https://example.com/p \u{15f}"),
            [
                text("\u{131} "),
                link("https://example.com/p"),
                text(" \u{15f}")
            ]
        );
    }

    /// Unicode in the host or the path is part of the address; opening it
    /// encodes it (IDNA for the host, percent-encoding for the path).
    #[test]
    fn addresses_in_other_scripts_are_linked_whole() {
        for address in [
            // Latin letters outside ASCII, Russian and Chinese titles, and
            // an emoji.
            "https://example.com/wiki/\u{130}a_b\u{11f}c\u{131}",
            "https://ru.wikipedia.org/wiki/\u{41c}\u{43e}\u{441}\u{43a}\u{432}\u{430}",
            "https://zh.wikipedia.org/wiki/\u{5317}\u{4eac}",
            "https://example.com/\u{1f389}",
            // A host that is not ASCII, and the same host in Punycode.
            "https://\u{f6}x.example/page",
            "https://xn--x-0ga.example/page",
            "https://example.com/%C4%B1",
            // An en dash, a Japanese iteration mark and a Persian zero-width
            // non-joiner belong to the title they are in.
            "https://en.wikipedia.org/wiki/Mexican\u{2013}American_War",
            "https://ja.wikipedia.org/wiki/\u{4eba}\u{3005}",
            "https://fa.wikipedia.org/wiki/\u{645}\u{6cc}\u{200c}\u{62e}",
        ] {
            assert_eq!(
                runs(&format!("see {address} now")),
                [text("see "), link(address), text(" now")],
                "{address}"
            );
        }
    }

    #[test]
    fn cjk_punctuation_and_typographic_quotes_end_an_address() {
        let address = "https://example.com/a";
        for (before, after) in [
            // Chinese with no space before, then a fullwidth comma or an
            // ideographic full stop.
            ("\u{8bf7}\u{8bbf}\u{95ee}", "\u{ff0c}\u{8c22}\u{8c22}"),
            ("\u{8bf7}\u{8bbf}\u{95ee}", "\u{3002}\u{8c22}\u{8c22}"),
            // Japanese corner brackets and fullwidth parentheses.
            ("\u{300c}", "\u{300d}\u{3092}"),
            ("\u{ff08}", "\u{ff09}"),
            // Curly quotes, guillemets, an ellipsis and an em dash.
            ("\u{201c}", "\u{201d}"),
            ("\u{ab}", "\u{bb}"),
            ("", "\u{2026}"),
            ("", "\u{2014}then"),
        ] {
            let mut want = Vec::new();
            if !before.is_empty() {
                want.push(text(before));
            }
            want.push(link(address));
            want.push(text(after));
            assert_eq!(runs(&format!("{before}{address}{after}")), want, "{after}");
        }
    }

    #[test]
    fn a_suffix_after_a_curly_apostrophe_is_not_part_of_the_address() {
        assert_eq!(
            runs("https://example.com/page\u{2019}s copy"),
            [link("https://example.com/page"), text("\u{2019}s copy")]
        );
        assert_eq!(
            runs("https://example.com\u{2019}xyz next"),
            [link("https://example.com"), text("\u{2019}xyz next")]
        );
    }

    #[test]
    fn invisible_and_unusual_spaces_end_an_address() {
        // No-break space, ideographic space, zero-width space and a byte
        // order mark.
        for space in ['\u{a0}', '\u{3000}', '\u{200b}', '\u{feff}'] {
            assert_eq!(
                runs(&format!("https://example.com/a{space}next")),
                [link("https://example.com/a"), text(&format!("{space}next"))],
                "{:x}",
                space as u32
            );
        }
    }
}
