//! Plugin identity: `id` from the manifest, publisher from where the plugin
//! came from, and the key `<publisher>.<id>` everything is stored under.

use crate::{Error, Result};

const MAX_ID: usize = 64;

/// Publishers only the official catalog may install under.
const RESERVED_PUBLISHERS: &[&str] = &[
    "socode",
    "monocode",
    "official",
    "anthropic",
    "openai",
    "github",
];

/// Checks a plugin id or publisher: lowercase kebab-case, 1–64 characters.
pub fn check_slug(what: &str, text: &str) -> Result<()> {
    let ok = !text.is_empty()
        && text.len() <= MAX_ID
        && text.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "{what} \"{text}\" must be lowercase letters, digits and single dashes, at most {MAX_ID} characters"
        )))
    }
}

/// Where a plugin was installed from; the publisher is derived from it and
/// never read from the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// A folder on this machine (installed copy or development folder).
    Local,
    /// A Git repository; the owner is the first path segment of the URL.
    Git { url: String },
    /// Shipped inside SOCode.
    Bundled,
    /// The official catalog (later).
    Official,
}

/// The publisher for a plugin from `origin`.
pub fn publisher_for(origin: &Origin) -> Result<String> {
    match origin {
        Origin::Local => Ok("local".into()),
        Origin::Bundled | Origin::Official => Ok("socode".into()),
        Origin::Git { url } => {
            let owner = git_owner(url)
                .ok_or_else(|| Error::invalid(format!("cannot tell the owner of \"{url}\"")))?;
            let publisher = fold_publisher(&owner);
            check_slug("publisher", &publisher)?;
            if is_reserved(&publisher) {
                return Err(Error::new(
                    "publisher_reserved",
                    format!("the publisher \"{publisher}\" is reserved for official plugins"),
                ));
            }
            Ok(publisher)
        }
    }
}

pub fn is_reserved(publisher: &str) -> bool {
    RESERVED_PUBLISHERS.contains(&publisher) || publisher.starts_with("socode-")
}

/// `<publisher>.<id>`.
pub fn plugin_key(publisher: &str, id: &str) -> String {
    format!("{publisher}.{id}")
}

/// Splits a key back into publisher and id.
pub fn split_key(key: &str) -> Option<(&str, &str)> {
    let (publisher, id) = key.split_once('.')?;
    (check_slug("publisher", publisher).is_ok() && check_slug("id", id).is_ok())
        .then_some((publisher, id))
}

/// Lowercases an owner and folds `.` and `_` to `-` (GitHub allows them,
/// keys do not).
fn fold_publisher(owner: &str) -> String {
    let mut out = String::with_capacity(owner.len());
    for c in owner.chars() {
        let c = c.to_ascii_lowercase();
        let c = if c == '.' || c == '_' { '-' } else { c };
        if c == '-' && out.ends_with('-') {
            continue;
        }
        out.push(c);
    }
    out.trim_matches('-').to_owned()
}

/// The owner segment of `https://host/owner/repo(.git)` or
/// `git@host:owner/repo(.git)`.
fn git_owner(url: &str) -> Option<String> {
    let path = if let Some(rest) = url.strip_prefix("https://") {
        rest.split_once('/')?.1
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        rest.split_once('/')?.1
    } else if url.starts_with("git@") {
        url.split_once(':')?.1
    } else {
        return None;
    };
    let owner = path.split('/').next()?;
    (!owner.is_empty()).then(|| owner.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert!(check_slug("id", "dracula-theme").is_ok());
        assert!(check_slug("id", "a1").is_ok());
        for bad in [
            "",
            "Dracula",
            "a--b",
            "-a",
            "a-",
            "a_b",
            "a.b",
            &"x".repeat(65),
        ] {
            assert!(check_slug("id", bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn publisher_comes_from_the_source() {
        assert_eq!(publisher_for(&Origin::Local).unwrap(), "local");
        let git = |url: &str| publisher_for(&Origin::Git { url: url.into() });
        assert_eq!(
            git("https://github.com/Cagdas_Y.dev/plugins").unwrap(),
            "cagdas-y-dev"
        );
        assert_eq!(
            git("git@github.com:imacross/launchpad.git").unwrap(),
            "imacross"
        );
        assert_eq!(
            git("https://github.com/socode/x").unwrap_err().code,
            "publisher_reserved"
        );
        assert!(git("file:///tmp/x").is_err());
    }

    #[test]
    fn keys_round_trip() {
        let key = plugin_key("local", "dracula-theme");
        assert_eq!(split_key(&key), Some(("local", "dracula-theme")));
        assert_eq!(split_key("nodot"), None);
    }
}
