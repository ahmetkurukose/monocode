//! SOCode plugins: the parts that need no UI and no app services.
//!
//! The design contract is `docs/native/plugins/design.md`. This crate owns
//! the package model (manifest, validation, the contribution table, content
//! hashes, consent fingerprints, the lockfile and installs) and the theme file
//! format. Running plugins and drawing their views live in `monocode-core`
//! and `monocode-gpui`.

pub mod capabilities;
pub mod consent;
pub mod contributions;
pub mod discovery;
pub mod error;
pub mod hash;
pub mod host_api;
pub mod identity;
pub mod install;
pub mod lockfile;
pub mod manifest;
pub mod orca;
pub mod protocol;
pub mod theme;
pub mod tier;
pub mod ui;
pub mod version;

pub use error::{Error, Result};
pub use manifest::{MANIFEST_FILE, Manifest};
pub use tier::Tier;

/// The SOCode version plugins are checked against (`engines.socode`).
pub const HOST_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The newest host API major version this build serves (`pluginApi`).
pub const PLUGIN_API: u32 = 1;
