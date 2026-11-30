//! Keys folded into folders at a separator: `user:42:name` sits in
//! `user` › `42`. Shared by the Database and Redis views.

use super::KeyInfo;
use std::collections::BTreeMap;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct KeyFolder {
    pub folders: BTreeMap<String, KeyFolder>,
    /// Indexes into the keys the folder was built from, sorted by name.
    pub keys: Vec<usize>,
    /// Keys at any depth below.
    pub count: usize,
}

pub fn build_tree(keys: &[KeyInfo], separator: &str) -> KeyFolder {
    let mut root = KeyFolder::default();
    for (i, key) in keys.iter().enumerate() {
        root.count += 1;
        let mut node = &mut root;
        if !separator.is_empty() {
            let mut rest = key.name.as_str();
            while let Some((head, tail)) = rest.split_once(separator) {
                // `a:` is a key named so, not a folder holding an empty name.
                if tail.is_empty() {
                    break;
                }
                node = node.folders.entry(head.to_owned()).or_default();
                node.count += 1;
                rest = tail;
            }
        }
        node.keys.push(i);
    }
    fn sort(folder: &mut KeyFolder, keys: &[KeyInfo]) {
        folder
            .keys
            .sort_by(|a, b| keys[*a].name.cmp(&keys[*b].name));
        for child in folder.folders.values_mut() {
            sort(child, keys);
        }
    }
    sort(&mut root, keys);
    root
}

/// One row of a folded key list, top to bottom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Flat {
    /// `path` ends in the separator (`user:42:`); `label` is its last part.
    Folder {
        path: String,
        label: String,
        depth: usize,
        count: usize,
    },
    /// `index` into the keys the tree was built from; the key's label
    /// starts at byte `start` of its name, after its folders.
    Key {
        index: usize,
        depth: usize,
        start: usize,
    },
}

/// The rows of `folder` starting at `depth`: its folders (and, when `open`
/// says so, what is inside them) and then its keys.
pub fn flatten(
    folder: &KeyFolder,
    separator: &str,
    depth: usize,
    open: &dyn Fn(&str) -> bool,
) -> Vec<Flat> {
    fn walk(
        folder: &KeyFolder,
        path: &str,
        depth: usize,
        separator: &str,
        open: &dyn Fn(&str) -> bool,
        out: &mut Vec<Flat>,
    ) {
        for (name, child) in &folder.folders {
            let child_path = format!("{path}{name}{separator}");
            out.push(Flat::Folder {
                path: child_path.clone(),
                label: name.clone(),
                depth,
                count: child.count,
            });
            if open(&child_path) {
                walk(child, &child_path, depth + 1, separator, open, out);
            }
        }
        out.extend(folder.keys.iter().map(|&index| Flat::Key {
            index,
            depth,
            start: path.len(),
        }));
    }
    let mut out = Vec::new();
    walk(folder, "", depth, separator, open, &mut out);
    out
}

/// The pattern matching every key in a folder (`user:42:?*`), glob
/// characters in the path escaped. A key named the path itself (`user:42:`)
/// sits beside the folder, not in it, so at least one more byte is required.
pub fn folder_pattern(path: &str) -> String {
    let mut out = String::new();
    for c in path.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push_str("?*");
    out
}

/// [`folder_pattern`] built from the bytes of a key in the folder, so a
/// folder of binary keys matches them: bytes that are not UTF-8 read as
/// `\xHH`, which [`super::parse::pattern_bytes`] turns back into the byte.
/// Falls back to the shown path when no listed key is in the folder or the
/// separator does not read the same escaped.
pub fn folder_pattern_in(keys: &[KeyInfo], path: &str, separator: &str) -> String {
    let plain = !separator.is_empty()
        && separator
            .chars()
            .all(|c| !matches!(c, '"' | '\\') && !c.is_control());
    let parts = path.matches(separator).count();
    let raw = plain
        .then(|| keys.iter().find(|k| k.name.starts_with(path)))
        .flatten()
        .and_then(|key| prefix_through(&key.raw, separator.as_bytes(), parts));
    let Some(raw) = raw else {
        return folder_pattern(path);
    };
    let mut out = String::new();
    for chunk in raw.utf8_chunks() {
        for c in chunk.valid().chars() {
            if matches!(c, '*' | '?' | '[' | ']' | '\\') {
                out.push('\\');
            }
            out.push(c);
        }
        for b in chunk.invalid() {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out.push_str("?*");
    out
}

/// `raw` up to and including the `n`th `separator`.
fn prefix_through<'a>(raw: &'a [u8], separator: &[u8], n: usize) -> Option<&'a [u8]> {
    if n == 0 || separator.is_empty() {
        return None;
    }
    let mut seen = 0;
    let mut i = 0;
    while i + separator.len() <= raw.len() {
        if raw[i..].starts_with(separator) {
            seen += 1;
            i += separator.len();
            if seen == n {
                return Some(&raw[..i]);
            }
        } else {
            i += 1;
        }
    }
    None
}

/// "3h", "12m", "40s", "2d"; `None` without expiry.
pub fn ttl_text(ms: i64) -> Option<String> {
    if ms < 0 {
        return None;
    }
    let s = ms / 1000;
    Some(match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m", s / 60),
        3600..=86_399 => format!("{}h", s / 3600),
        _ => format!("{}d", s / 86_400),
    })
}

/// 12345 → "12,345".
pub fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> KeyInfo {
        KeyInfo {
            raw: name.as_bytes().to_vec(),
            name: name.into(),
            kind: "string".into(),
            ttl_ms: -1,
        }
    }

    #[test]
    fn folded_keys_flatten_with_open_folders() {
        let keys: Vec<KeyInfo> = ["user:2", "user:1", "plain", "a:b:c"]
            .into_iter()
            .map(key)
            .collect();
        let tree = build_tree(&keys, ":");
        let closed = flatten(&tree, ":", 0, &|_| false);
        let labels = |rows: &[Flat]| -> Vec<String> {
            rows.iter()
                .map(|r| match r {
                    Flat::Folder { label, .. } => format!("{label}/"),
                    Flat::Key { index, start, .. } => keys[*index].name[*start..].to_owned(),
                })
                .collect()
        };
        assert_eq!(labels(&closed), ["a/", "user/", "plain"]);
        let open = flatten(&tree, ":", 2, &|p| p == "user:" || p == "a:");
        assert_eq!(labels(&open), ["a/", "b/", "user/", "1", "2", "plain"]);
        assert!(matches!(open[0], Flat::Folder { depth: 2, .. }));
        assert_eq!(folder_pattern("a*b:"), "a\\*b:?*");
        assert_eq!(thousands(12345), "12,345");
        assert_eq!(ttl_text(7_200_000).as_deref(), Some("2h"));
    }

    #[test]
    fn folder_patterns_of_binary_keys_keep_their_bytes() {
        let binary = KeyInfo {
            raw: b"\xffcache:1".to_vec(),
            name: super::super::key_text(b"\xffcache:1"),
            kind: "string".into(),
            ttl_ms: -1,
        };
        assert_eq!(binary.name, "\\xffcache:1");
        let keys = vec![binary, key("user:1"), key("a*b:c")];
        let pattern = folder_pattern_in(&keys, "\\xffcache:", ":");
        assert_eq!(pattern, "\\xffcache:?*");
        assert_eq!(
            super::super::parse::pattern_bytes(&pattern),
            b"\xffcache:?*"
        );
        assert_eq!(folder_pattern_in(&keys, "user:", ":"), "user:?*");
        assert_eq!(folder_pattern_in(&keys, "a*b:", ":"), "a\\*b:?*");
        // No listed key in the folder: the shown path.
        assert_eq!(folder_pattern_in(&keys, "gone:", ":"), "gone:?*");
    }
}
