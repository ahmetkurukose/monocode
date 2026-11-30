//! `socode-plugin.json`: parsing and validation. Parsing is strict (unknown
//! keys are errors); `validate` checks everything that does not need the
//! plugin's files, `validate_files` the rest.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::capabilities::{self, Capability, Kind};
use crate::contributions::{Contributes, Point, check_relative_path};
use crate::identity::check_slug;
use crate::version::{EngineRange, Version};
use crate::{Error, PLUGIN_API, Result, Tier};

pub const MANIFEST_FILE: &str = "socode-plugin.json";
/// Largest manifest read, before parsing.
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;

/// Native targets a plugin may ship binaries for.
pub const TARGETS: &[&str] = &[
    "darwin-arm64",
    "darwin-x64",
    "linux-x64",
    "linux-arm64",
    "windows-x64",
];

pub const CATEGORIES: &[&str] = &[
    "themes",
    "editors",
    "languages",
    "agents",
    "cloud",
    "data",
    "productivity",
    "other",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Manifest {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub manifest_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<Author>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keywords: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<Image>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screenshots: Vec<Image>,
    pub engines: Engines,
    pub execution: Tier,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_api: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<Main>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<Runtime>,
    /// Native binaries published as release assets, per target.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub artifacts: BTreeMap<String, Artifact>,
    /// Environment variables a native plugin needs beyond the allowlist.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limits>,
    /// Run this script plugin in its own host process.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub isolate: bool,
    #[serde(default)]
    pub contributes: Contributes,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<Capability>,
    /// Read from an Orca plugin's `orca-plugin.json` (crate::orca).
    #[serde(skip)]
    pub orca: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Author {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Image {
    pub path: String,
    pub alt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Engines {
    pub socode: String,
}

/// `main`: one file, or one binary per target for native plugins.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Main {
    Path(String),
    Targets(BTreeMap<String, String>),
}

/// The interpreter a native plugin's `main` file needs on PATH.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Runtime {
    Node,
    Bun,
    Python3,
    Deno,
}

impl Runtime {
    pub fn program(self) -> &'static str {
        match self {
            Runtime::Node => "node",
            Runtime::Bun => "bun",
            Runtime::Python3 => "python3",
            Runtime::Deno => "deno",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Limits {
    /// QuickJS heap for a script plugin, 16–256 MiB (default 64).
    #[serde(default, rename = "memoryMiB", skip_serializing_if = "Option::is_none")]
    pub memory_mib: Option<u32>,
}

pub const DEFAULT_MEMORY_MIB: u32 = 64;
pub const MAX_MEMORY_MIB: u32 = 256;

impl Manifest {
    /// Parses manifest JSON strictly.
    pub fn parse(json: &str) -> Result<Self> {
        if json.len() as u64 > MAX_MANIFEST_BYTES {
            return Err(Error::invalid(format!(
                "{MANIFEST_FILE} is larger than 256 KiB"
            )));
        }
        serde_json::from_str(json).map_err(|e| Error::invalid(format!("{MANIFEST_FILE}: {e}")))
    }

    /// Reads and parses `<root>/socode-plugin.json`.
    pub fn read(root: &Path) -> Result<Self> {
        if crate::orca::is_orca_plugin(root) {
            return crate::orca::read(root);
        }
        let path = root.join(MANIFEST_FILE);
        let meta = std::fs::symlink_metadata(&path).map_err(|e| Error::io(path.display(), e))?;
        if !meta.is_file() {
            return Err(Error::invalid(format!(
                "{} is not a regular file",
                path.display()
            )));
        }
        if meta.len() > MAX_MANIFEST_BYTES {
            return Err(Error::invalid(format!(
                "{MANIFEST_FILE} is larger than 256 KiB"
            )));
        }
        let text = std::fs::read_to_string(&path).map_err(|e| Error::io(path.display(), e))?;
        Self::parse(&text)
    }

    pub fn parsed_version(&self) -> Result<Version> {
        Version::parse(&self.version)
    }

    pub fn engine(&self) -> Result<EngineRange> {
        EngineRange::parse(&self.engines.socode)
    }

    pub fn memory_mib(&self) -> u32 {
        self.limits
            .as_ref()
            .and_then(|l| l.memory_mib)
            .unwrap_or(DEFAULT_MEMORY_MIB)
    }

    pub fn has(&self, kind: Kind) -> bool {
        self.capabilities.iter().any(|c| c.kind == kind)
    }

    /// Everything that can be checked without the plugin's files.
    pub fn validate(&self) -> Result<()> {
        if self.manifest_version != 1 {
            return Err(Error::new(
                "manifest_unsupported",
                format!(
                    "manifestVersion {} is newer than this SOCode reads; update SOCode",
                    self.manifest_version
                ),
            ));
        }
        check_slug("id", &self.id)?;
        check_text("name", &self.name, 64)?;
        self.parsed_version()?;
        self.engine()?;
        if let Some(description) = &self.description {
            check_text("description", description, 400)?;
        }
        if self.keywords.len() > 16 {
            return Err(Error::invalid("at most 16 keywords"));
        }
        for keyword in &self.keywords {
            check_text("keyword", keyword, 32)?;
        }
        for category in &self.categories {
            if !CATEGORIES.contains(&category.as_str()) {
                return Err(Error::invalid(format!(
                    "unknown category \"{category}\"; use one of {}",
                    CATEGORIES.join(", ")
                )));
            }
        }
        for url in self.repository.iter().chain(&self.homepage) {
            if !url.starts_with("https://") {
                return Err(Error::invalid(format!("\"{url}\" must be an https URL")));
            }
        }
        if self.screenshots.len() > 6 {
            return Err(Error::invalid("at most 6 screenshots"));
        }
        for image in self.cover.iter().chain(&self.screenshots) {
            check_relative_path(&image.path)?;
            check_text("image alt text", &image.alt, 200)?;
        }
        if let Some(icon) = &self.icon {
            check_relative_path(icon)?;
        }

        let tier = self.execution;
        let needed = self.contributes.required_tier();
        if needed > tier {
            return Err(Error::invalid(format!(
                "these contributions need execution \"{}\"; the manifest declares \"{}\"",
                needed.as_str(),
                tier.as_str()
            )));
        }
        self.contributes.validate(tier)?;
        capabilities::validate(&self.capabilities, tier)?;
        self.validate_worker()?;
        self.validate_required_capabilities()?;
        Ok(())
    }

    fn validate_worker(&self) -> Result<()> {
        let tier = self.execution;
        // A native plugin with only MCP or language servers runs no worker.
        let workerless_native = tier == Tier::Native
            && !self.contributes.needs_worker()
            && self.main.is_none()
            && self.artifacts.is_empty();
        if workerless_native {
            if self.plugin_api.is_some() {
                return Err(Error::invalid(
                    "a native plugin without \"main\" has no \"pluginApi\"",
                ));
            }
        } else {
            self.validate_worker_entry()?;
        }
        if self.limits.is_some() || self.isolate {
            if tier != Tier::Script {
                return Err(Error::invalid(
                    "\"limits\" and \"isolate\" are for script plugins",
                ));
            }
            let mib = self.memory_mib();
            if !(16..=MAX_MEMORY_MIB).contains(&mib) {
                return Err(Error::invalid(format!(
                    "limits.memoryMiB must be 16–{MAX_MEMORY_MIB}"
                )));
            }
        }
        if !self.env.is_empty() && tier != Tier::Native {
            return Err(Error::invalid("\"env\" is for native plugins"));
        }
        for name in &self.env {
            check_env_name(name)?;
        }
        Ok(())
    }

    fn validate_worker_entry(&self) -> Result<()> {
        let tier = self.execution;
        match (tier, &self.plugin_api) {
            (Tier::Script | Tier::Native, None) => {
                return Err(Error::invalid(format!(
                    "a {} plugin needs \"pluginApi\"",
                    tier.as_str()
                )));
            }
            (Tier::Script | Tier::Native, Some(api)) if *api == 0 || *api > PLUGIN_API => {
                return Err(Error::new(
                    "plugin_api_unsupported",
                    format!("pluginApi {api} is not served by this SOCode (newest {PLUGIN_API})"),
                ));
            }
            (Tier::Data | Tier::Web, Some(_)) => {
                return Err(Error::invalid(format!(
                    "a {} plugin runs no worker, so it has no \"pluginApi\"",
                    tier.as_str()
                )));
            }
            _ => {}
        }
        if self.runtime.is_some() && tier != Tier::Native {
            return Err(Error::invalid("\"runtime\" is for native plugins"));
        }
        if !self.artifacts.is_empty() && tier != Tier::Native {
            return Err(Error::invalid("\"artifacts\" are for native plugins"));
        }
        for (target, artifact) in &self.artifacts {
            check_target(target)?;
            let hex_ok = artifact.sha256.len() == 64
                && artifact
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !artifact.url.starts_with("https://") || !hex_ok || artifact.size == 0 {
                return Err(Error::invalid(format!(
                    "artifact for {target} needs an https url, a lowercase sha256 and a size"
                )));
            }
        }

        match (tier, &self.main) {
            (Tier::Data | Tier::Web, Some(_)) => Err(Error::invalid(format!(
                "a {} plugin has no \"main\"",
                tier.as_str()
            ))),
            (Tier::Script, None) => Err(Error::invalid("a script plugin needs \"main\"")),
            (Tier::Native, None) if self.artifacts.is_empty() => Err(Error::invalid(
                "a native plugin with a worker needs \"main\" (or \"artifacts\")",
            )),
            (Tier::Script, Some(Main::Path(path))) => {
                check_relative_path(path)?;
                if !(path.ends_with(".js") || path.ends_with(".mjs")) {
                    return Err(Error::invalid(
                        "a script plugin's main is a bundled .js or .mjs file",
                    ));
                }
                Ok(())
            }
            (Tier::Script, Some(Main::Targets(_))) => Err(Error::invalid(
                "a script plugin's main is one .js file, not a map of targets",
            )),
            (Tier::Native, Some(Main::Path(path))) => {
                check_relative_path(path)?;
                if self.runtime.is_none() {
                    return Err(Error::invalid(
                        "a native plugin with one main file needs \"runtime\" (node, bun, python3 or deno); binaries go in a map of targets",
                    ));
                }
                Ok(())
            }
            (Tier::Native, Some(Main::Targets(targets))) => {
                if self.runtime.is_some() {
                    return Err(Error::invalid("binaries per target take no \"runtime\""));
                }
                if targets.is_empty() {
                    return Err(Error::invalid("main lists no targets"));
                }
                for (target, path) in targets {
                    check_target(target)?;
                    check_relative_path(path)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn validate_required_capabilities(&self) -> Result<()> {
        let c = &self.contributes;
        let needs = [
            (
                c.count(Point::AgentTools) > 0,
                Kind::AgentTools,
                "agentTools",
            ),
            (
                c.hooks.iter().any(|h| h.on.starts_with("agent.")),
                Kind::AgentHooks,
                "agent hooks",
            ),
            (
                c.hooks.iter().any(|h| h.on == "terminal.send"),
                Kind::TerminalSend,
                "the terminal.send hook",
            ),
            (
                c.hooks.iter().any(|h| h.on == "editor.save.before"),
                Kind::EditorWrite,
                "the editor.save.before hook",
            ),
            (
                c.count(Point::EditorProviders) > 0,
                Kind::EditorRead,
                "editorProviders",
            ),
            (c.count(Point::Settings) > 0, Kind::Settings, "settings"),
        ];
        for (used, kind, what) in needs {
            if used && !self.has(kind) {
                return Err(Error::invalid(format!(
                    "{what} needs the \"{}\" capability",
                    kind.name()
                )));
            }
        }
        Ok(())
    }

    /// Checks that every file the manifest names exists under `root` as a
    /// regular file (or folder, for skills).
    pub fn validate_files(&self, root: &Path) -> Result<()> {
        let mut files: Vec<(&str, bool)> = Vec::new();
        for (point, path) in self.contributes.referenced_files() {
            files.push((path, point == Point::Skills));
        }
        if let Some(icon) = &self.icon {
            files.push((icon, false));
        }
        for image in self.cover.iter().chain(&self.screenshots) {
            files.push((&image.path, false));
        }
        match &self.main {
            Some(Main::Path(path)) => files.push((path, false)),
            Some(Main::Targets(targets)) => {
                files.extend(targets.values().map(|p| (p.as_str(), false)))
            }
            None => {}
        }
        for (relative, is_dir) in files {
            let path = root.join(relative);
            let meta = std::fs::symlink_metadata(&path).map_err(|_| {
                Error::invalid(format!(
                    "\"{relative}\" is named in the manifest but missing"
                ))
            })?;
            let ok = if is_dir {
                meta.is_dir() && root.join(relative).join("SKILL.md").is_file()
            } else {
                meta.is_file()
            };
            if !ok {
                return Err(Error::invalid(if is_dir {
                    format!("skill folder \"{relative}\" needs a SKILL.md")
                } else {
                    format!("\"{relative}\" must be a regular file")
                }));
            }
        }
        Ok(())
    }

    /// The binary or entry file to start on this machine, if any.
    pub fn main_for_target(&self, target: &str) -> Option<&str> {
        match self.main.as_ref()? {
            Main::Path(path) => Some(path),
            Main::Targets(targets) => targets.get(target).map(String::as_str),
        }
    }
}

/// The target string of the running build (`darwin-arm64`, …).
pub fn current_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", "x86_64") => "darwin-x64",
        ("linux", "aarch64") => "linux-arm64",
        ("linux", "x86_64") => "linux-x64",
        ("windows", "x86_64") => "windows-x64",
        _ => "unsupported",
    }
}

fn check_target(target: &str) -> Result<()> {
    if TARGETS.contains(&target) {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "unknown target \"{target}\"; use one of {}",
            TARGETS.join(", ")
        )))
    }
}

/// `NAME` or a prefix wildcard `NAME_*`; uppercase letters, digits, `_`.
fn check_env_name(name: &str) -> Result<()> {
    let stem = name.strip_suffix('*').unwrap_or(name);
    let ok = !stem.is_empty()
        && stem.len() <= 64
        && stem
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_uppercase() || b == b'_')
        && stem
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        && !(name.ends_with('*') && stem.len() < 4);
    if !ok {
        return Err(Error::invalid(format!(
            "env \"{name}\" must be an uppercase variable name, or a prefix of at least 4 characters ending in *"
        )));
    }
    if stem.starts_with("MONOCODE_") || stem.starts_with("DYLD_") || stem.starts_with("LD_") {
        return Err(Error::invalid(format!(
            "env \"{name}\" is set by SOCode or the loader and cannot be requested"
        )));
    }
    Ok(())
}

fn check_text(what: &str, text: &str, max: usize) -> Result<()> {
    if text.trim().is_empty() || text.chars().count() > max || text.chars().any(char::is_control) {
        return Err(Error::invalid(format!(
            "{what} must be 1–{max} printable characters"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const DRACULA: &str = r##"{
      "manifestVersion": 1,
      "id": "dracula-theme",
      "name": "Dracula for SOCode",
      "version": "1.0.0",
      "description": "Dracula's dark palette for the app, the editor and terminals.",
      "categories": ["themes"],
      "engines": { "socode": ">=0.16.0" },
      "execution": "data",
      "contributes": {
        "themes": [{ "id": "dracula", "title": "Dracula", "path": "themes/dracula.json" }]
      }
    }"##;

    const LAUNCHPAD: &str = r##"{
      "manifestVersion": 1,
      "id": "launchpad",
      "name": "Launchpad",
      "version": "0.1.0",
      "engines": { "socode": ">=0.16.0" },
      "execution": "native",
      "pluginApi": 1,
      "main": { "darwin-arm64": "bin/launchpad-plugin-darwin-arm64" },
      "env": ["KUBECONFIG", "CLOUDSDK_*"],
      "contributes": {
        "modes": [{ "id": "launchpad", "title": "Launchpad", "icon": "rocket" }],
        "commands": [{ "id": "release.start", "title": "Launchpad: Start release" }],
        "keybindings": [{ "key": "l", "command": "release.start", "when": "view:launchpad" }],
        "agentTools": [{ "name": "pod_logs", "title": "Pod logs", "description": "Tail a pod's logs", "readOnly": true }]
      },
      "capabilities": [
        { "kind": "terminal:open" },
        { "kind": "notifications:show" },
        { "kind": "agent:tools" }
      ]
    }"##;

    #[test]
    fn example_manifests_validate() {
        Manifest::parse(DRACULA).unwrap().validate().unwrap();
        Manifest::parse(LAUNCHPAD).unwrap().validate().unwrap();
    }

    #[test]
    fn unknown_keys_are_refused() {
        let json = DRACULA.replace("\"execution\"", "\"publisher\": \"x\", \"execution\"");
        assert!(Manifest::parse(&json).is_err());
    }

    #[test]
    fn newer_manifest_versions_say_update() {
        let json = DRACULA.replace("\"manifestVersion\": 1", "\"manifestVersion\": 2");
        let error = Manifest::parse(&json).unwrap().validate().unwrap_err();
        assert_eq!(error.code, "manifest_unsupported");
    }

    #[test]
    fn worker_rules() {
        let edit = |from: &str, to: &str| {
            Manifest::parse(&LAUNCHPAD.replace(from, to))
                .unwrap()
                .validate()
        };
        assert!(edit("\"pluginApi\": 1,", "").is_err());
        assert_eq!(
            edit("\"pluginApi\": 1", "\"pluginApi\": 9")
                .unwrap_err()
                .code,
            "plugin_api_unsupported"
        );
        assert!(edit("\"darwin-arm64\"", "\"darwin-ppc\"").is_err());
        assert!(edit("\"KUBECONFIG\"", "\"kubeconfig\"").is_err());
        assert!(edit("\"KUBECONFIG\"", "\"DYLD_INSERT_LIBRARIES\"").is_err());
        assert!(
            edit(
                "{ \"kind\": \"agent:tools\" }",
                "{ \"kind\": \"storage:own\" }"
            )
            .is_err()
        );
        let node = edit(
            "\"main\": { \"darwin-arm64\": \"bin/launchpad-plugin-darwin-arm64\" }",
            "\"main\": \"index.mjs\", \"runtime\": \"node\"",
        );
        assert!(node.is_ok(), "{node:?}");
        assert!(
            edit(
                "\"main\": { \"darwin-arm64\": \"bin/launchpad-plugin-darwin-arm64\" }",
                "\"main\": \"index.mjs\""
            )
            .is_err()
        );
    }

    #[test]
    fn data_plugins_cannot_run_code() {
        let json = DRACULA.replace(
            "\"execution\": \"data\"",
            "\"execution\": \"data\", \"main\": \"x.js\"",
        );
        assert!(Manifest::parse(&json).unwrap().validate().is_err());
        let json = DRACULA.replace(
            "\"execution\": \"data\"",
            "\"execution\": \"data\", \"env\": [\"HOME\"]",
        );
        assert!(Manifest::parse(&json).unwrap().validate().is_err());
    }

    #[test]
    fn declared_tier_must_cover_contributions() {
        let json = LAUNCHPAD.replace("\"execution\": \"native\"", "\"execution\": \"web\"");
        assert!(Manifest::parse(&json).unwrap().validate().is_err());
    }

    #[test]
    fn script_plugins_set_their_heap_as_memory_mib() {
        let script = |limits: &str| {
            format!(
                r#"{{"manifestVersion":1,"id":"s","name":"S","version":"1.0.0",
                    "engines":{{"socode":">=0.16.0"}},"execution":"script","pluginApi":1,
                    "main":"main.js","contributes":{{"commands":[{{"id":"a","title":"A"}}]}}{limits}}}"#
            )
        };
        let manifest = Manifest::parse(&script(r#","limits":{"memoryMiB":128}"#)).unwrap();
        manifest.validate().unwrap();
        assert_eq!(manifest.memory_mib(), 128);
        assert_eq!(Manifest::parse(&script("")).unwrap().memory_mib(), 64);
        let small = Manifest::parse(&script(r#","limits":{"memoryMiB":8}"#)).unwrap();
        assert!(small.validate().is_err());
    }

    #[test]
    fn files_must_exist() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = Manifest::parse(DRACULA).unwrap();
        assert!(manifest.validate_files(dir.path()).is_err());
        std::fs::create_dir(dir.path().join("themes")).unwrap();
        std::fs::write(dir.path().join("themes/dracula.json"), "{}").unwrap();
        manifest.validate_files(dir.path()).unwrap();
    }
}
