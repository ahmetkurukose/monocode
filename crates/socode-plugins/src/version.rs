//! Plugin versions (`x.y.z` with an optional prerelease) and the one engine
//! range form plugins may use (`>=x.y.z`).

use std::cmp::Ordering;

use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// Text after `-`, compared as a whole; a prerelease ranks below its
    /// release.
    pub pre: Option<String>,
}

impl Version {
    pub fn parse(text: &str) -> Result<Self> {
        let bad = || Error::invalid(format!("\"{text}\" is not a version like 1.2.3"));
        let (core, pre) = match text.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (text, None),
        };
        // Build metadata is not part of a plugin version.
        if text.contains('+') {
            return Err(bad());
        }
        let mut parts = core.split('.');
        let mut number = || -> Result<u64> {
            let part = parts.next().ok_or_else(bad)?;
            if part.is_empty()
                || !part.bytes().all(|b| b.is_ascii_digit())
                || (part.len() > 1 && part.starts_with('0'))
            {
                return Err(bad());
            }
            part.parse().map_err(|_| bad())
        };
        let version = Version {
            major: number()?,
            minor: number()?,
            patch: number()?,
            pre: pre.map(str::to_owned),
        };
        if parts.next().is_some() {
            return Err(bad());
        }
        if let Some(pre) = &version.pre {
            let ok = !pre.is_empty()
                && pre.split('.').all(|id| {
                    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                });
            if !ok {
                return Err(bad());
            }
        }
        Ok(version)
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.pre {
            write!(f, "-{pre}")?;
        }
        Ok(())
    }
}

/// `engines.socode`: only `>=x.y.z` is accepted, so every host can answer
/// "needs SOCode x.y.z or later" without a range language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineRange {
    pub minimum: Version,
}

impl EngineRange {
    pub fn parse(text: &str) -> Result<Self> {
        let rest = text.strip_prefix(">=").ok_or_else(|| {
            Error::invalid(format!(
                "engines.socode \"{text}\" must look like \">=0.16.0\""
            ))
        })?;
        Ok(Self {
            minimum: Version::parse(rest.trim())?,
        })
    }

    pub fn accepts(&self, host: &Version) -> bool {
        // A prerelease host satisfies a range for its own release, so
        // development builds can load plugins written for them.
        let host_release = Version {
            pre: None,
            ..host.clone()
        };
        let wanted_release = Version {
            pre: None,
            ..self.minimum.clone()
        };
        if host.pre.is_some() && host_release == wanted_release {
            return true;
        }
        *host >= self.minimum
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_orders_versions() {
        let a = Version::parse("1.2.3").unwrap();
        let b = Version::parse("1.10.0").unwrap();
        let pre = Version::parse("1.2.3-beta.1").unwrap();
        assert!(a < b);
        assert!(pre < a);
        assert_eq!(pre.to_string(), "1.2.3-beta.1");
    }

    #[test]
    fn rejects_malformed_versions() {
        for text in [
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.2.x",
            "1.2.3+build",
            "1.2.3-",
            "v1.2.3",
        ] {
            assert!(Version::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn engine_range_accepts_newer_hosts_only() {
        let range = EngineRange::parse(">=0.16.0").unwrap();
        assert!(range.accepts(&Version::parse("0.16.0").unwrap()));
        assert!(range.accepts(&Version::parse("0.17.2").unwrap()));
        assert!(range.accepts(&Version::parse("0.16.0-dev").unwrap()));
        assert!(!range.accepts(&Version::parse("0.15.9").unwrap()));
        assert!(EngineRange::parse("^0.16.0").is_err());
    }
}
