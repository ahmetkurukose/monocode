//! The Redis console's language: redis-cli's. One command per line,
//! arguments split at whitespace, `"…"` with backslash escapes (`\n`, `\t`,
//! `\xHH`, `\"`, `\\`…) and `'…'` with only `\'`. A line whose first
//! character is `#` is a comment. Offsets are byte offsets into the script.

use crate::db::split::Statement;

/// Every command line of `text`, trimmed; blank and comment lines skipped.
pub fn split(text: &str) -> Vec<Statement> {
    let mut out = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let trimmed = body.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let lead = body.len() - body.trim_start().len();
            out.push(Statement {
                from: start + lead,
                to: start + lead + trimmed.len(),
                text: trimmed.to_owned(),
            });
        }
        start += line.len();
    }
    out
}

/// The command the cursor is on; otherwise the one before it, else the first.
pub fn at_cursor(text: &str, cursor: usize) -> Option<Statement> {
    let all = split(text);
    all.iter()
        .find(|s| cursor >= s.from && cursor <= s.to)
        .or_else(|| all.iter().rev().find(|s| s.to < cursor))
        .or_else(|| all.first())
        .cloned()
}

/// The arguments of one command line, as bytes (`"\xff"` is one byte).
pub fn tokenize(line: &str) -> Result<Vec<Vec<u8>>, String> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            return Ok(out);
        }
        let mut arg = Vec::new();
        let mut in_double = false;
        let mut in_single = false;
        loop {
            let Some(&c) = bytes.get(i) else {
                if in_double || in_single {
                    return Err("Unbalanced quotes".into());
                }
                break;
            };
            if in_double {
                match c {
                    b'\\'
                        if i + 3 < bytes.len()
                            && bytes[i + 1] == b'x'
                            && bytes[i + 2].is_ascii_hexdigit()
                            && bytes[i + 3].is_ascii_hexdigit() =>
                    {
                        arg.push(hex(bytes[i + 2]) * 16 + hex(bytes[i + 3]));
                        i += 3;
                    }
                    b'\\' if i + 1 < bytes.len() => {
                        i += 1;
                        arg.push(match bytes[i] {
                            b'n' => b'\n',
                            b'r' => b'\r',
                            b't' => b'\t',
                            b'b' => 0x08,
                            b'a' => 0x07,
                            other => other,
                        });
                    }
                    b'"' => {
                        // redis-cli wants a space (or the end) after a closing quote.
                        if bytes.get(i + 1).is_some_and(|b| !b.is_ascii_whitespace()) {
                            return Err("A closing quote must be followed by a space".into());
                        }
                        i += 1;
                        break;
                    }
                    _ => arg.push(c),
                }
            } else if in_single {
                match c {
                    b'\\' if bytes.get(i + 1) == Some(&b'\'') => {
                        arg.push(b'\'');
                        i += 1;
                    }
                    b'\'' => {
                        if bytes.get(i + 1).is_some_and(|b| !b.is_ascii_whitespace()) {
                            return Err("A closing quote must be followed by a space".into());
                        }
                        i += 1;
                        break;
                    }
                    _ => arg.push(c),
                }
            } else {
                match c {
                    b'"' if arg.is_empty() => in_double = true,
                    b'\'' if arg.is_empty() => in_single = true,
                    c if c.is_ascii_whitespace() => break,
                    _ => arg.push(c),
                }
            }
            i += 1;
        }
        out.push(arg);
    }
}

fn hex(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => c - b'A' + 10,
    }
}

/// One argument as the console writes it: bare when that reads back the
/// same, otherwise double-quoted with escapes.
pub fn quote(arg: &[u8]) -> String {
    let bare = !arg.is_empty()
        && arg
            .iter()
            .all(|&b| b.is_ascii_graphic() && !matches!(b, b'"' | b'\'' | b'\\'));
    if bare {
        return String::from_utf8_lossy(arg).into_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    escape_into(arg, &mut out);
    out.push('"');
    out
}

/// Bytes as redis-cli prints them inside quotes: UTF-8 text stays as it is,
/// control and invalid bytes become escapes.
/// A `SCAN MATCH` pattern as bytes: `\xHH` is the byte (so a pattern can
/// name keys that are not UTF-8); every other backslash pair is left for
/// the glob, which reads `\*` as a literal star and `\\` as a backslash.
pub fn pattern_bytes(pattern: &str) -> Vec<u8> {
    let bytes = pattern.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            if bytes[i + 1] == b'x'
                && i + 3 < bytes.len()
                && bytes[i + 2].is_ascii_hexdigit()
                && bytes[i + 3].is_ascii_hexdigit()
            {
                out.push(hex(bytes[i + 2]) * 16 + hex(bytes[i + 3]));
                i += 4;
            } else {
                out.extend_from_slice(&bytes[i..i + 2]);
                i += 2;
            }
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// The bytes [`escape`] wrote: `\xHH`, `\n`, `\r`, `\t`, `\"` and `\\`
/// read back; any other text is kept as it is.
pub fn unescape(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            let next = bytes[i + 1];
            if next == b'x'
                && i + 3 < bytes.len()
                && bytes[i + 2].is_ascii_hexdigit()
                && bytes[i + 3].is_ascii_hexdigit()
            {
                out.push(hex(bytes[i + 2]) * 16 + hex(bytes[i + 3]));
                i += 4;
                continue;
            }
            let plain = match next {
                b'n' => Some(b'\n'),
                b'r' => Some(b'\r'),
                b't' => Some(b'\t'),
                b'"' => Some(b'"'),
                b'\\' => Some(b'\\'),
                _ => None,
            };
            if let Some(b) = plain {
                out.push(b);
                i += 2;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

pub fn escape(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    escape_into(bytes, &mut out);
    out
}

fn escape_into(bytes: &[u8], out: &mut String) {
    for chunk in bytes.utf8_chunks() {
        for c in chunk.valid().chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                    out.push_str(&format!("\\x{:02x}", c as u32));
                }
                c => out.push(c),
            }
        }
        for b in chunk.invalid() {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        tokenize(line)
            .unwrap()
            .into_iter()
            .map(|a| String::from_utf8_lossy(&a).into_owned())
            .collect()
    }

    #[test]
    fn splits_lines_and_skips_comments_and_blanks() {
        let text = "# keys\nGET a\n\n  HGETALL user:1  \r\n# end";
        let all = split(text);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].text, "GET a");
        assert_eq!(&text[all[1].from..all[1].to], "HGETALL user:1");
        assert_eq!(at_cursor(text, text.len()).unwrap().text, "HGETALL user:1");
        assert_eq!(at_cursor(text, 9).unwrap().text, "GET a");
    }

    #[test]
    fn tokenizes_like_redis_cli() {
        assert_eq!(args("set  k   v"), ["set", "k", "v"]);
        assert_eq!(args(r#"set "a b" 'c d'"#), ["set", "a b", "c d"]);
        assert_eq!(
            args(r#"set k "line\nnext \"q\"""#),
            ["set", "k", "line\nnext \"q\""]
        );
        assert_eq!(args(r"set k 'it\'s'"), ["set", "k", "it's"]);
        assert_eq!(
            tokenize(r#"set k "\xff\x00""#).unwrap()[2],
            vec![0xff, 0x00]
        );
        assert_eq!(args(r#"get """#), ["get", ""]);
        assert!(tokenize(r#"get "open"#).is_err());
        assert!(tokenize(r#"get "a"b"#).is_err());
        // A quote inside a bare word is just a character.
        assert_eq!(args("get it's"), ["get", "it's"]);
    }

    #[test]
    fn quoting_reads_back_the_same_bytes() {
        for raw in [
            b"user:42".to_vec(),
            b"has space".to_vec(),
            b"q\"uote\\".to_vec(),
            vec![0xff, b'a', 0x00, b'\n'],
            "ş".as_bytes().to_vec(),
            Vec::new(),
        ] {
            let line = format!("GET {}", quote(&raw));
            assert_eq!(tokenize(&line).unwrap()[1], raw, "{line}");
        }
        assert_eq!(quote(b"user:42"), "user:42");
        assert_eq!(escape(&[b'a', 0xff, b'\n']), "a\\xff\\n");
        for raw in [
            vec![b's', 0xff, b'1'],
            vec![b'"', b'\\', 0x00, 0xfe, b'\t'],
            "\u{15f}".as_bytes().to_vec(),
        ] {
            assert_eq!(unescape(&escape(&raw)), raw);
        }
        assert_eq!(pattern_bytes("\\xffa:?*"), b"\xffa:?*");
        assert_eq!(pattern_bytes("a\\*b\\\\x41"), b"a\\*b\\\\x41");
    }
}
