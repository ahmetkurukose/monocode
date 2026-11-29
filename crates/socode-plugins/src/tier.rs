use serde::{Deserialize, Serialize};

/// What a plugin may run, ordered by authority. A plugin declares one tier
/// and may use every contribution allowed at that tier or below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    /// JSON and assets only; no code runs.
    Data,
    /// An HTML editor in an isolated Chromium page with no network.
    Web,
    /// JavaScript in the shared plugin host, limited to granted capabilities.
    Script,
    /// Its own program over stdio, with the user's full access.
    Native,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Data => "data",
            Tier::Web => "web",
            Tier::Script => "script",
            Tier::Native => "native",
        }
    }

    /// Whether plugin code runs at this tier (the content hash then joins
    /// the consent fingerprint).
    pub fn runs_code(self) -> bool {
        self != Tier::Data
    }

    /// Whether the tier has a worker that speaks the plugin protocol.
    pub fn has_worker(self) -> bool {
        matches!(self, Tier::Script | Tier::Native)
    }

    /// One line for the consent screen.
    pub fn consent_text(self) -> &'static str {
        match self {
            Tier::Data => "Content only: adds themes, shortcuts or templates. Runs no code.",
            Tier::Web => {
                "Opens files in its own editor page. It has no network and sees only the file you open."
            }
            Tier::Script => "Runs plugin code limited to the access listed below.",
            Tier::Native => "Full access: runs its own program with your user's permissions.",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiers_are_ordered_by_authority() {
        assert!(Tier::Data < Tier::Web);
        assert!(Tier::Web < Tier::Script);
        assert!(Tier::Script < Tier::Native);
    }

    #[test]
    fn tiers_parse_lowercase() {
        let tier: Tier = serde_json::from_str("\"native\"").unwrap();
        assert_eq!(tier, Tier::Native);
        assert!(serde_json::from_str::<Tier>("\"Native\"").is_err());
    }
}
