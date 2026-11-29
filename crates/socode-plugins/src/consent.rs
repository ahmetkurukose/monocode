//! Consent: the fingerprint a user approves, and the access-growth rule that
//! decides whether an update must ask again. See
//! `docs/native/plugins/security.md` §4–§6.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::Tier;
use crate::hash::sha256_hex;
use crate::manifest::Manifest;

pub const PREFIX: &str = "spf1-";

/// What the fingerprint is computed from besides the manifest.
#[derive(Debug, Clone, Default)]
pub struct Context<'a> {
    /// The tree's content hash. Left out for development folders.
    pub content_hash: Option<&'a str>,
    /// The real path of a development folder.
    pub dev_path: Option<&'a str>,
    /// `(skill path, tree hash of the skill folder)`: skills are
    /// instructions, so their text is bound even at the `data` tier.
    pub skill_hashes: &'a [(String, String)],
}

/// The canonical lines, sorted and deduplicated.
pub fn lines(manifest: &Manifest, context: &Context<'_>) -> BTreeSet<String> {
    let mut lines = BTreeSet::new();
    let c = &manifest.contributes;
    lines.insert(format!("tier:{}", manifest.execution.as_str()));
    for capability in &manifest.capabilities {
        lines.insert(format!("cap:{}", capability.canonical()));
    }
    for name in &manifest.env {
        lines.insert(format!("env:{name}"));
    }
    for command in &c.commands {
        let target = command
            .action
            .as_deref()
            .map_or("handler".to_owned(), |a| format!("action={a}"));
        lines.insert(format!("contrib:commands:{}|{target}", command.id));
    }
    for hook in &c.hooks {
        lines.insert(format!("contrib:hooks:{}|{:?}", hook.on, hook.on_error).to_lowercase());
    }
    for event in &c.events {
        lines.insert(format!("contrib:events:{}", event.on));
    }
    for mode in &c.modes {
        lines.insert(format!("contrib:modes:{}", mode.id));
    }
    for panel in &c.panels {
        lines.insert(format!("contrib:panels:{}|{:?}", panel.id, panel.area).to_lowercase());
    }
    for tool in &c.agent_tools {
        lines.insert(format!(
            "contrib:agentTools:{}|readOnly={}",
            tool.name, tool.read_only
        ));
    }
    for binding in &c.keybindings {
        lines.insert(format!(
            "contrib:keybindings:{}|{}|{}|{}",
            binding.key,
            binding.command.as_deref().unwrap_or(""),
            binding.action.as_deref().unwrap_or(""),
            binding.when.as_deref().unwrap_or("")
        ));
    }
    for editor in &c.custom_editors {
        let mut matches: Vec<&str> = editor
            .extensions
            .iter()
            .chain(&editor.filenames)
            .map(String::as_str)
            .collect();
        matches.sort_unstable();
        lines.insert(format!(
            "contrib:customEditors:{}|{}|{:?}|{:?}",
            editor.id,
            matches.join(","),
            editor.priority,
            editor.content_kind
        ));
    }
    for provider in &c.editor_providers {
        let mut languages = provider.languages.clone();
        languages.sort_unstable();
        lines.insert(format!(
            "contrib:editorProviders:{}|{}",
            provider.kind,
            languages.join(",")
        ));
    }
    for server in &c.mcp_servers {
        lines.insert(format!(
            "contrib:mcpServers:{}|{}|{}",
            server.name,
            server.command,
            server.args.join(" ")
        ));
    }
    for server in &c.language_servers {
        lines.insert(format!(
            "contrib:languageServers:{}|{}|{}",
            server.id,
            server.command,
            server.args.join(" ")
        ));
    }
    for (path, hash) in context.skill_hashes {
        lines.insert(format!("contrib:skills:{path}|{hash}"));
    }
    if manifest.execution.runs_code()
        && context.dev_path.is_none()
        && let Some(hash) = context.content_hash
    {
        lines.insert(format!("content:{hash}"));
    }
    if let Some(path) = context.dev_path {
        lines.insert(format!("devpath:{path}"));
    }
    lines
}

/// The fingerprint the user approves: `spf1-<sha256 hex>`.
pub fn fingerprint(manifest: &Manifest, context: &Context<'_>) -> String {
    let joined: Vec<String> = lines(manifest, context).into_iter().collect();
    format!("{PREFIX}{}", sha256_hex(joined.join("\n").as_bytes()))
}

/// Why an update needs a new approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Growth {
    /// The tier went up.
    Tier { from: Tier, to: Tier },
    /// A capability or scope that was not granted.
    Capability { line: String },
    /// An environment variable that was not requested.
    Env { name: String },
    /// A new or changed authority-bearing contribution.
    Contribution { line: String },
    /// The plugin now comes from another repository.
    Source { from: String, to: String },
}

/// What the new version asks for beyond the approved one. Removals never
/// count; code changes alone never count (they are covered by the approved
/// tier and capabilities). An empty result means the update is quiet.
pub fn access_growth(approved: &Manifest, updated: &Manifest) -> Vec<Growth> {
    let empty = Context::default();
    let old = lines(approved, &empty);
    let new = lines(updated, &empty);
    let mut growth = Vec::new();
    if updated.execution > approved.execution {
        growth.push(Growth::Tier {
            from: approved.execution,
            to: updated.execution,
        });
    }
    for line in new.difference(&old) {
        if let Some(cap) = line.strip_prefix("cap:") {
            growth.push(Growth::Capability {
                line: cap.to_owned(),
            });
        } else if let Some(name) = line.strip_prefix("env:") {
            growth.push(Growth::Env {
                name: name.to_owned(),
            });
        } else if let Some(contrib) = line.strip_prefix("contrib:") {
            growth.push(Growth::Contribution {
                line: contrib.to_owned(),
            });
        }
    }
    growth
}

/// Same rule with the source repository checked too.
pub fn update_growth(
    approved: &Manifest,
    approved_source: &str,
    updated: &Manifest,
    updated_source: &str,
) -> Vec<Growth> {
    let mut growth = access_growth(approved, updated);
    if approved_source != updated_source {
        growth.push(Growth::Source {
            from: approved_source.to_owned(),
            to: updated_source.to_owned(),
        });
    }
    growth
}

/// The state of a plugin for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum State {
    Disabled,
    Pending,
    Approved,
}

/// `disabled` wins; otherwise approved when the stored fingerprint matches.
pub fn state(disabled: bool, stored: Option<&str>, current: &str) -> State {
    if disabled {
        State::Disabled
    } else if stored == Some(current) {
        State::Approved
    } else {
        State::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(json: &str) -> Manifest {
        let manifest = Manifest::parse(json).unwrap();
        manifest.validate().unwrap();
        manifest
    }

    fn script(capabilities: &str, contributes: &str) -> Manifest {
        manifest(&format!(
            r#"{{"manifestVersion":1,"id":"p","name":"P","version":"1.0.0",
            "engines":{{"socode":">=0.16.0"}},"execution":"script","pluginApi":1,
            "main":"main.js","capabilities":[{capabilities}],"contributes":{{{contributes}}}}}"#
        ))
    }

    const THEME: &str = r#"{"manifestVersion":1,"id":"t","name":"T","version":"1.0.0",
        "engines":{"socode":">=0.16.0"},"execution":"data",
        "contributes":{"themes":[{"id":"t","title":"T","path":"t.json"}]}}"#;

    #[test]
    fn fingerprint_binds_code_only_for_code_tiers() {
        let theme = manifest(THEME);
        let a = fingerprint(
            &theme,
            &Context {
                content_hash: Some("aa"),
                ..Default::default()
            },
        );
        let b = fingerprint(
            &theme,
            &Context {
                content_hash: Some("bb"),
                ..Default::default()
            },
        );
        assert_eq!(a, b, "a data plugin's colors can change quietly");
        assert!(a.starts_with(PREFIX));

        let code = script("", "");
        let a = fingerprint(
            &code,
            &Context {
                content_hash: Some("aa"),
                ..Default::default()
            },
        );
        let b = fingerprint(
            &code,
            &Context {
                content_hash: Some("bb"),
                ..Default::default()
            },
        );
        assert_ne!(a, b);
    }

    #[test]
    fn dev_folders_bind_their_path_not_their_code() {
        let code = script("", "");
        let dev = |path, hash| {
            fingerprint(
                &code,
                &Context {
                    content_hash: Some(hash),
                    dev_path: Some(path),
                    ..Default::default()
                },
            )
        };
        assert_eq!(dev("/a", "aa"), dev("/a", "bb"));
        assert_ne!(dev("/a", "aa"), dev("/b", "aa"));
    }

    #[test]
    fn capability_order_does_not_matter() {
        let one = script(
            r#"{"kind":"storage:own"},{"kind":"notifications:show"}"#,
            "",
        );
        let two = script(
            r#"{"kind":"notifications:show"},{"kind":"storage:own"}"#,
            "",
        );
        let context = Context {
            content_hash: Some("x"),
            ..Default::default()
        };
        assert_eq!(fingerprint(&one, &context), fingerprint(&two, &context));
    }

    #[test]
    fn growth_counts_additions_only() {
        let old = script(
            r#"{"kind":"storage:own"},{"kind":"net","hosts":["a.com"]}"#,
            r#""commands":[{"id":"a","title":"A"}]"#,
        );
        assert!(access_growth(&old, &old).is_empty());

        let fewer = script(r#"{"kind":"storage:own"}"#, "");
        assert!(access_growth(&old, &fewer).is_empty());

        let wider = script(
            r#"{"kind":"storage:own"},{"kind":"net","hosts":["a.com","b.com"]}"#,
            r#""commands":[{"id":"a","title":"A"},{"id":"b","title":"B"}]"#,
        );
        let growth = access_growth(&old, &wider);
        assert!(growth.contains(&Growth::Capability {
            line: "net[a.com,b.com]".into()
        }));
        assert!(growth.contains(&Growth::Contribution {
            line: "commands:b|handler".into()
        }));
        assert_eq!(growth.len(), 2);
    }

    #[test]
    fn source_change_always_asks() {
        let theme = manifest(THEME);
        assert!(
            update_growth(
                &theme,
                "https://github.com/a/x",
                &theme,
                "https://github.com/a/x"
            )
            .is_empty()
        );
        assert_eq!(
            update_growth(
                &theme,
                "https://github.com/a/x",
                &theme,
                "https://github.com/b/x"
            )
            .len(),
            1
        );
    }

    /// Pins the line format documented in security.md §4.
    #[test]
    fn line_format() {
        let plugin = script(
            r#"{"kind":"net","hosts":["b.com","a.com"]},{"kind":"agent:tools"},{"kind":"agent:hooks"}"#,
            r#""commands":[{"id":"go","title":"Go"}],
               "agentTools":[{"name":"pod_logs","title":"Logs","description":"d","readOnly":true}],
               "hooks":[{"on":"agent.tool.before","onError":"deny"}],
               "panels":[{"id":"pods","title":"Pods","icon":"box","area":"right"}]"#,
        );
        let lines: Vec<String> = lines(
            &plugin,
            &Context {
                content_hash: Some("abc"),
                ..Default::default()
            },
        )
        .into_iter()
        .collect();
        assert_eq!(
            lines,
            [
                "cap:agent:hooks",
                "cap:agent:tools",
                "cap:net[a.com,b.com]",
                "content:abc",
                "contrib:agentTools:pod_logs|readOnly=true",
                "contrib:commands:go|handler",
                "contrib:hooks:agent.tool.before|deny",
                "contrib:panels:pods|right",
                "tier:script",
            ]
        );
    }

    #[test]
    fn state_machine() {
        assert_eq!(state(true, Some("f"), "f"), State::Disabled);
        assert_eq!(state(false, Some("f"), "f"), State::Approved);
        assert_eq!(state(false, Some("old"), "f"), State::Pending);
        assert_eq!(state(false, None, "f"), State::Pending);
    }
}
