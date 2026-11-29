//! What a plugin may ask SOCode to do. Capabilities are objects so a kind can
//! carry scopes (`paths`, `hosts`, `programs`); the scoped kinds exist only
//! for `script` plugins, whose runtime has no other way to reach files, the
//! network or processes. `native` plugins already have the user's access, so
//! their capabilities gate host methods only.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{Error, Result, Tier};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Kind {
    #[serde(rename = "workspace:read")]
    WorkspaceRead,
    #[serde(rename = "workspace:write")]
    WorkspaceWrite,
    #[serde(rename = "fs:read")]
    FsRead,
    #[serde(rename = "fs:write")]
    FsWrite,
    #[serde(rename = "net")]
    Net,
    #[serde(rename = "process:run")]
    ProcessRun,
    #[serde(rename = "terminal:open")]
    TerminalOpen,
    #[serde(rename = "terminal:read")]
    TerminalRead,
    #[serde(rename = "terminal:send")]
    TerminalSend,
    #[serde(rename = "run:read")]
    RunRead,
    #[serde(rename = "run:control")]
    RunControl,
    #[serde(rename = "code:read")]
    CodeRead,
    #[serde(rename = "agent:read")]
    AgentRead,
    #[serde(rename = "agent:launch")]
    AgentLaunch,
    #[serde(rename = "agent:tools")]
    AgentTools,
    #[serde(rename = "agent:hooks")]
    AgentHooks,
    #[serde(rename = "editor:read")]
    EditorRead,
    #[serde(rename = "editor:write")]
    EditorWrite,
    #[serde(rename = "browser:read")]
    BrowserRead,
    #[serde(rename = "browser:open")]
    BrowserOpen,
    #[serde(rename = "db:read")]
    DbRead,
    #[serde(rename = "notifications:show")]
    NotificationsShow,
    #[serde(rename = "clipboard:read")]
    ClipboardRead,
    #[serde(rename = "clipboard:write")]
    ClipboardWrite,
    #[serde(rename = "storage:own")]
    Storage,
    #[serde(rename = "secrets:own")]
    Secrets,
    #[serde(rename = "settings:own")]
    Settings,
}

/// Which scope field a kind takes, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    None,
    Paths,
    Hosts,
    Programs,
}

impl Kind {
    pub const ALL: &'static [Kind] = &[
        Kind::WorkspaceRead,
        Kind::WorkspaceWrite,
        Kind::FsRead,
        Kind::FsWrite,
        Kind::Net,
        Kind::ProcessRun,
        Kind::TerminalOpen,
        Kind::TerminalRead,
        Kind::TerminalSend,
        Kind::RunRead,
        Kind::RunControl,
        Kind::CodeRead,
        Kind::AgentRead,
        Kind::AgentLaunch,
        Kind::AgentTools,
        Kind::AgentHooks,
        Kind::EditorRead,
        Kind::EditorWrite,
        Kind::BrowserRead,
        Kind::BrowserOpen,
        Kind::DbRead,
        Kind::NotificationsShow,
        Kind::ClipboardRead,
        Kind::ClipboardWrite,
        Kind::Storage,
        Kind::Secrets,
        Kind::Settings,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Kind::WorkspaceRead => "workspace:read",
            Kind::WorkspaceWrite => "workspace:write",
            Kind::FsRead => "fs:read",
            Kind::FsWrite => "fs:write",
            Kind::Net => "net",
            Kind::ProcessRun => "process:run",
            Kind::TerminalOpen => "terminal:open",
            Kind::TerminalRead => "terminal:read",
            Kind::TerminalSend => "terminal:send",
            Kind::RunRead => "run:read",
            Kind::RunControl => "run:control",
            Kind::CodeRead => "code:read",
            Kind::AgentRead => "agent:read",
            Kind::AgentLaunch => "agent:launch",
            Kind::AgentTools => "agent:tools",
            Kind::AgentHooks => "agent:hooks",
            Kind::EditorRead => "editor:read",
            Kind::EditorWrite => "editor:write",
            Kind::BrowserRead => "browser:read",
            Kind::BrowserOpen => "browser:open",
            Kind::DbRead => "db:read",
            Kind::NotificationsShow => "notifications:show",
            Kind::ClipboardRead => "clipboard:read",
            Kind::ClipboardWrite => "clipboard:write",
            Kind::Storage => "storage:own",
            Kind::Secrets => "secrets:own",
            Kind::Settings => "settings:own",
        }
    }

    pub fn scope(self) -> Scope {
        match self {
            Kind::FsRead | Kind::FsWrite => Scope::Paths,
            Kind::Net => Scope::Hosts,
            Kind::ProcessRun => Scope::Programs,
            _ => Scope::None,
        }
    }

    /// Scoped kinds stand in for access a `native` program has anyway, so
    /// they are `script`-only.
    pub fn script_only(self) -> bool {
        self.scope() != Scope::None
    }

    /// One plain line for the consent screen; it describes only what the
    /// host enforces.
    pub fn consent_text(self) -> &'static str {
        match self {
            Kind::WorkspaceRead => "See your projects, checkouts and the focused file",
            Kind::WorkspaceWrite => "Open files, tabs and projects, and run built-in actions",
            Kind::FsRead => "Read files in the folders listed",
            Kind::FsWrite => "Change files in the folders listed",
            Kind::Net => "Connect to the hosts listed",
            Kind::ProcessRun => "Run the programs listed",
            Kind::TerminalOpen => "Open terminals and run commands in them",
            Kind::TerminalRead => "Read what terminals show",
            Kind::TerminalSend => "Type into terminals it did not open",
            Kind::RunRead => "See run configurations and their output",
            Kind::RunControl => "Start and stop run configurations",
            Kind::CodeRead => "See diagnostics, symbols and definitions from language servers",
            Kind::AgentRead => "See agent sessions and their status (not conversations)",
            Kind::AgentLaunch => "Start agent sessions with a prompt",
            Kind::AgentTools => "Give agents tools of its own",
            Kind::AgentHooks => "Inspect and block agent prompts and tool calls",
            Kind::EditorRead => "Read open editor documents",
            Kind::EditorWrite => "Change open editor documents",
            Kind::BrowserRead => "See the project's browser tabs and their pages",
            Kind::BrowserOpen => "Open pages in the project's browser",
            Kind::DbRead => "Run read-only queries on your database connections",
            Kind::NotificationsShow => "Show notifications",
            Kind::ClipboardRead => "Read the clipboard",
            Kind::ClipboardWrite => "Write to the clipboard",
            Kind::Storage => "Keep its own data",
            Kind::Secrets => "Keep its own secrets in the keychain",
            Kind::Settings => "Read its own settings",
        }
    }
}

/// One entry of `capabilities` in the manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Capability {
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub programs: Vec<String>,
}

impl Capability {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            paths: Vec::new(),
            hosts: Vec::new(),
            programs: Vec::new(),
        }
    }

    /// A canonical string for fingerprints: kind plus sorted scopes.
    pub fn canonical(&self) -> String {
        let scopes: &[String] = match self.kind.scope() {
            Scope::None => &[],
            Scope::Paths => &self.paths,
            Scope::Hosts => &self.hosts,
            Scope::Programs => &self.programs,
        };
        let sorted: BTreeSet<&str> = scopes.iter().map(String::as_str).collect();
        if sorted.is_empty() {
            self.kind.name().to_owned()
        } else {
            let list: Vec<&str> = sorted.into_iter().collect();
            format!("{}[{}]", self.kind.name(), list.join(","))
        }
    }
}

pub const MAX_CAPABILITIES: usize = 32;
const MAX_SCOPES: usize = 32;

/// Path roots a `paths` scope may start with. A scope names a folder (or a
/// file) and covers everything under it; there are no globs.
pub const PATH_ROOTS: &[&str] = &["${project}", "${home}", "${pluginData}"];

/// Checks the capability list against the tier. Returns the first problem.
pub fn validate(capabilities: &[Capability], tier: Tier) -> Result<()> {
    if capabilities.len() > MAX_CAPABILITIES {
        return Err(Error::invalid(format!(
            "at most {MAX_CAPABILITIES} capabilities"
        )));
    }
    if !capabilities.is_empty() && !tier.has_worker() {
        return Err(Error::invalid(format!(
            "a {} plugin runs no worker, so it cannot ask for capabilities",
            tier.as_str()
        )));
    }
    let mut seen = BTreeSet::new();
    for capability in capabilities {
        let kind = capability.kind;
        if !seen.insert(kind) {
            return Err(Error::invalid(format!(
                "capability {} is listed twice",
                kind.name()
            )));
        }
        if kind.script_only() && tier != Tier::Script {
            return Err(Error::invalid(format!(
                "{} is for script plugins; a native plugin already has this access",
                kind.name()
            )));
        }
        let (field, values, wanted) = match kind.scope() {
            Scope::None => ("", &Vec::new(), false),
            Scope::Paths => ("paths", &capability.paths, true),
            Scope::Hosts => ("hosts", &capability.hosts, true),
            Scope::Programs => ("programs", &capability.programs, true),
        };
        let stray = [
            ("paths", &capability.paths),
            ("hosts", &capability.hosts),
            ("programs", &capability.programs),
        ]
        .into_iter()
        .find(|(name, list)| *name != field && !list.is_empty());
        if let Some((name, _)) = stray {
            return Err(Error::invalid(format!(
                "{} does not take \"{name}\"",
                kind.name()
            )));
        }
        if wanted {
            if values.is_empty() || values.len() > MAX_SCOPES {
                return Err(Error::invalid(format!(
                    "{} needs 1 to {MAX_SCOPES} entries in \"{field}\"",
                    kind.name()
                )));
            }
            for value in values {
                match kind.scope() {
                    Scope::Paths => check_path_scope(value)?,
                    Scope::Hosts => check_host_scope(value)?,
                    Scope::Programs => check_program_scope(value)?,
                    Scope::None => {}
                }
            }
        }
    }
    Ok(())
}

fn check_path_scope(path: &str) -> Result<()> {
    let rooted = PATH_ROOTS
        .iter()
        .any(|root| path == *root || path.starts_with(&format!("{root}/")));
    let bad_part = path
        .split('/')
        .any(|part| part.is_empty() || part == ".." || part == "." || part.contains('*'));
    if !rooted || bad_part {
        return Err(Error::invalid(format!(
            "path scope \"{path}\" must start with {}, name a folder or file without globs, and contain no \".\" or \"..\"",
            PATH_ROOTS.join(", ")
        )));
    }
    if path == "${home}" {
        return Err(Error::invalid(
            "path scope \"${home}\" would cover your whole home folder; name a folder inside it",
        ));
    }
    Ok(())
}

fn check_host_scope(host: &str) -> Result<()> {
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => (name, Some(port)),
        None => (host, None),
    };
    let name = name.strip_prefix("*.").unwrap_or(name);
    let name_ok = !name.is_empty()
        && name.split('.').count() >= 2
        && name.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
    let port_ok = port.is_none_or(|p| p.parse::<u16>().is_ok_and(|p| p > 0));
    // Plain http is allowed only to a local port the manifest names.
    if name == "localhost" && port_ok && port.is_some() && !host.starts_with("*.") {
        return Ok(());
    }
    if !(name_ok && port_ok) {
        return Err(Error::invalid(format!(
            "host scope \"{host}\" must be a lowercase host name like api.github.com, *.example.com or localhost:8080"
        )));
    }
    Ok(())
}

/// Programs that run arbitrary code given as arguments; listing one would
/// turn a program scope into "run anything".
const UNSCOPABLE_PROGRAMS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "csh",
    "tcsh",
    "env",
    "sudo",
    "doas",
    "xargs",
    "nohup",
    "osascript",
    "python",
    "python3",
    "node",
    "bun",
    "deno",
    "perl",
    "ruby",
    "php",
    "lua",
    "awk",
];

fn check_program_scope(program: &str) -> Result<()> {
    let name = program.rsplit('/').next().unwrap_or(program);
    let base = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    if UNSCOPABLE_PROGRAMS.contains(&name) || UNSCOPABLE_PROGRAMS.contains(&base) {
        return Err(Error::invalid(format!(
            "program scope \"{program}\" is a shell or interpreter, which would allow running anything; use a native plugin instead"
        )));
    }
    let bare = !program.is_empty()
        && !program.contains('/')
        && program
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    let absolute = program.starts_with('/') && !program.split('/').any(|p| p == "..");
    if !(bare || absolute) {
        return Err(Error::invalid(format!(
            "program scope \"{program}\" must be a program name found on PATH or an absolute path"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(json: &str) -> Capability {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn every_kind_round_trips_by_name() {
        for kind in Kind::ALL {
            let json = serde_json::to_string(kind).unwrap();
            assert_eq!(json, format!("\"{}\"", kind.name()));
            assert_eq!(&serde_json::from_str::<Kind>(&json).unwrap(), kind);
        }
    }

    #[test]
    fn scoped_kinds_need_scopes_and_script() {
        let fs = cap(r#"{"kind":"fs:read","paths":["${project}","${home}/.kube"]}"#);
        assert!(validate(std::slice::from_ref(&fs), Tier::Script).is_ok());
        assert!(validate(&[fs], Tier::Native).is_err());
        assert!(validate(&[cap(r#"{"kind":"fs:read"}"#)], Tier::Script).is_err());
        assert!(
            validate(
                &[cap(r#"{"kind":"net","paths":["${home}"]}"#)],
                Tier::Script
            )
            .is_err()
        );
    }

    #[test]
    fn scopes_are_checked() {
        let ok = |json: &str| validate(&[cap(json)], Tier::Script).is_ok();
        assert!(ok(
            r#"{"kind":"net","hosts":["api.github.com","*.googleapis.com:443"]}"#
        ));
        assert!(!ok(r#"{"kind":"net","hosts":["https://api.github.com"]}"#));
        assert!(!ok(r#"{"kind":"net","hosts":["localhost"]}"#));
        assert!(ok(r#"{"kind":"net","hosts":["localhost:8080"]}"#));
        assert!(!ok(r#"{"kind":"fs:read","paths":["${home}"]}"#));
        assert!(!ok(r#"{"kind":"fs:read","paths":["${project}/**"]}"#));
        assert!(ok(
            r#"{"kind":"process:run","programs":["kubectl","/usr/bin/git"]}"#
        ));
        assert!(!ok(r#"{"kind":"process:run","programs":["../kubectl"]}"#));
        assert!(!ok(r#"{"kind":"process:run","programs":["bash"]}"#));
        assert!(!ok(
            r#"{"kind":"process:run","programs":["/usr/bin/python3.12"]}"#
        ));
        assert!(!ok(r#"{"kind":"fs:write","paths":["/etc"]}"#));
        assert!(!ok(r#"{"kind":"fs:write","paths":["${home}/../x"]}"#));
    }

    #[test]
    fn data_and_web_cannot_ask_for_capabilities() {
        let storage = Capability::new(Kind::Storage);
        assert!(validate(std::slice::from_ref(&storage), Tier::Data).is_err());
        assert!(validate(std::slice::from_ref(&storage), Tier::Web).is_err());
        assert!(validate(&[storage.clone(), storage], Tier::Script).is_err());
    }

    #[test]
    fn unknown_fields_are_refused() {
        assert!(serde_json::from_str::<Capability>(r#"{"kind":"storage","why":"x"}"#).is_err());
        assert!(serde_json::from_str::<Capability>(r#"{"kind":"root"}"#).is_err());
    }

    #[test]
    fn canonical_sorts_scopes() {
        let a = cap(r#"{"kind":"net","hosts":["b.com","a.com"]}"#);
        assert_eq!(a.canonical(), "net[a.com,b.com]");
        assert_eq!(Capability::new(Kind::Storage).canonical(), "storage:own");
    }
}
