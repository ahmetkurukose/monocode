//! Contribution points: what a plugin can add, each entry's shape, and the
//! one policy table every other part reads (validation, consent, update
//! growth, docs). A new point is a new `Point` variant; the exhaustive
//! matches below make it impossible to forget its policy.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Error, Result, Tier};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Point {
    Themes,
    Keybindings,
    Commands,
    Skills,
    McpServers,
    NewFiles,
    CustomEditors,
    Events,
    StatusItems,
    Settings,
    Modes,
    Panels,
    AgentTools,
    Hooks,
    EditorProviders,
    LanguageServers,
}

/// The policy for one point.
#[derive(Debug, Clone, Copy)]
pub struct Policy {
    /// Manifest key under `contributes`.
    pub key: &'static str,
    /// The lowest tier that may use it.
    pub min_tier: Tier,
    /// Most entries a plugin may declare.
    pub max: usize,
    /// Approval binds to the bytes of the files the entries point at, even
    /// at the `data` tier (a shortcut or template is instructions).
    pub binds_content: bool,
    /// New entries on update count as access growth and ask again.
    pub authority: bool,
}

impl Point {
    pub const ALL: &'static [Point] = &[
        Point::Themes,
        Point::Keybindings,
        Point::Commands,
        Point::Skills,
        Point::McpServers,
        Point::NewFiles,
        Point::CustomEditors,
        Point::Events,
        Point::StatusItems,
        Point::Settings,
        Point::Modes,
        Point::Panels,
        Point::AgentTools,
        Point::Hooks,
        Point::EditorProviders,
        Point::LanguageServers,
    ];

    pub fn policy(self) -> Policy {
        use Tier::*;
        let p = |key, min_tier, max, binds_content, authority| Policy {
            key,
            min_tier,
            max,
            binds_content,
            authority,
        };
        match self {
            Point::Themes => p("themes", Data, 32, false, false),
            Point::Keybindings => p("keybindings", Data, 256, true, true),
            Point::Commands => p("commands", Data, 256, false, true),
            // Skills are instructions agents follow.
            Point::Skills => p("skills", Data, 32, true, true),
            // Starting an MCP server runs a program with the user's access.
            Point::McpServers => p("mcpServers", Native, 8, true, true),
            Point::NewFiles => p("newFiles", Data, 16, false, false),
            Point::CustomEditors => p("customEditors", Web, 16, false, true),
            Point::Events => p("events", Script, 16, false, true),
            Point::StatusItems => p("statusItems", Script, 8, false, false),
            Point::Settings => p("settings", Script, 64, false, false),
            Point::Modes => p("modes", Script, 2, false, true),
            Point::Panels => p("panels", Script, 16, false, true),
            Point::AgentTools => p("agentTools", Script, 64, false, true),
            Point::Hooks => p("hooks", Script, 8, false, true),
            Point::EditorProviders => p("editorProviders", Script, 16, false, true),
            // A language server is a program with the user's access.
            Point::LanguageServers => p("languageServers", Native, 8, true, true),
        }
    }
}

/// Keys claimed for later so they can ship as additive versions; they must
/// be absent or empty today.
pub const RESERVED: &[&str] = &[
    "syntaxes",
    "browserTools",
    "automationTriggers",
    "automationActions",
    "agentProviders",
    "layers",
];

// ---- entry shapes ----------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ThemeEntry {
    pub id: String,
    pub title: String,
    /// A SOCode theme file (see `theme`), or an Orca/VS Code theme that is
    /// imported when loaded.
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct KeybindingEntry {
    /// A chord like `cmd-shift-d`, in GPUI's keystroke syntax.
    pub key: String,
    /// One of this plugin's commands.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// A built-in action by its keymap name, e.g. `App: Command Palette`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// The key context it is active in; plugin views have `plugin:<key>/<view>`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CommandEntry {
    pub id: String,
    pub title: String,
    /// Run this built-in action instead of a plugin handler. Commands
    /// without one need a worker.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SkillEntry {
    /// A folder inside the plugin holding `SKILL.md`.
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct McpServerEntry {
    /// The server's name as agents see it.
    pub name: String,
    /// A program inside the plugin (`${pluginRoot}/…`) or on PATH.
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct NewFileEntry {
    pub id: String,
    pub title: String,
    /// The new file's extension, with the dot (`.excalidraw`).
    pub extension: String,
    /// A file inside the plugin copied as the new file's contents.
    pub template: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EditorPriority {
    /// Opens matching files by default.
    #[default]
    Default,
    /// Offered beside the built-in editor.
    Option,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContentKind {
    #[default]
    Text,
    Bytes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct CustomEditorEntry {
    pub id: String,
    pub title: String,
    /// Extensions with the dot; the longest match wins (`.excalidraw.svg`).
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub filenames: Vec<String>,
    /// The HTML page inside the plugin.
    pub entry: String,
    #[serde(default)]
    pub priority: EditorPriority,
    #[serde(default)]
    pub content_kind: ContentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct EventEntry {
    pub on: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct StatusItemEntry {
    pub id: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingType {
    Boolean,
    String,
    /// A multi-line string.
    Text,
    Number,
    Enum,
    /// Stored in the keychain through `secrets:own`, never in settings.
    Secret,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingScope {
    #[default]
    Global,
    /// One value per project.
    Project,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct SettingEntry {
    pub key: String,
    pub title: String,
    #[serde(rename = "type")]
    pub kind: SettingType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
    #[serde(default, rename = "enum", skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub scope: SettingScope,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ModeEntry {
    pub id: String,
    pub title: String,
    pub icon: String,
    /// The mode also draws the rail beside it: a second view of the same
    /// contribution, opened with area `sidebar`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub sidebar: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PanelArea {
    /// A right-panel tab.
    Right,
    /// A tab in the terminal dock.
    Dock,
    /// A title-bar tab, like Database or API.
    Tab,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct PanelEntry {
    pub id: String,
    pub title: String,
    pub icon: String,
    pub area: PanelArea,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AgentToolEntry {
    /// Snake-case tool name; agents see `<plugin id>__<name>`.
    pub name: String,
    pub title: String,
    pub description: String,
    /// Read-only tools run without asking; others ask the user per call.
    #[serde(default)]
    pub read_only: bool,
    /// JSON Schema of the tool input.
    #[serde(default = "empty_object_schema")]
    pub input_schema: Value,
}

fn empty_object_schema() -> Value {
    serde_json::json!({ "type": "object", "properties": {} })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookFailure {
    /// A timeout or crash lets the action continue.
    #[default]
    Pass,
    /// A timeout or crash blocks the action.
    Deny,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct HookEntry {
    pub on: String,
    #[serde(default)]
    pub on_error: HookFailure,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct EditorProviderEntry {
    /// `completion`, `hover`, `codeActions`, …
    pub kind: String,
    /// File extensions with the dot, or `*`.
    pub languages: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct LanguageServerEntry {
    pub id: String,
    pub extensions: Vec<String>,
    pub command: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
}

/// Events a plugin may subscribe to, and hooks it may install.
pub const EVENTS: &[&str] = &[
    "workspace.changed",
    "project.added",
    "project.removed",
    "editor.opened",
    "editor.saved",
    "editor.closed",
    "code.diagnosticsChanged",
    "run.started",
    "run.finished",
    "agent.statusChanged",
    "theme.changed",
];
pub const HOOKS: &[&str] = &[
    "agent.prompt.before",
    "agent.tool.before",
    "agent.tool.after",
    "editor.save.before",
    "terminal.send",
];
pub const EDITOR_PROVIDERS: &[&str] = &[
    "completion",
    "hover",
    "signature",
    "links",
    "codeActions",
    "rename",
    "gutter",
    "header",
];

/// `contributes` in the manifest.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Contributes {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub themes: Vec<ThemeEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keybindings: Vec<KeybindingEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<CommandEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<SkillEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<McpServerEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new_files: Vec<NewFileEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_editors: Vec<CustomEditorEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<EventEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub status_items: Vec<StatusItemEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settings: Vec<SettingEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modes: Vec<ModeEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub panels: Vec<PanelEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_tools: Vec<AgentToolEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<HookEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub editor_providers: Vec<EditorProviderEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub language_servers: Vec<LanguageServerEntry>,

    // Reserved keys: accepted only when empty.
    #[serde(default, skip_serializing)]
    pub syntaxes: Vec<Value>,
    #[serde(default, skip_serializing)]
    pub browser_tools: Vec<Value>,
    #[serde(default, skip_serializing)]
    pub automation_triggers: Vec<Value>,
    #[serde(default, skip_serializing)]
    pub automation_actions: Vec<Value>,
    #[serde(default, skip_serializing)]
    pub agent_providers: Vec<Value>,
    #[serde(default, skip_serializing)]
    pub layers: Vec<Value>,
}

impl Contributes {
    pub fn count(&self, point: Point) -> usize {
        match point {
            Point::Themes => self.themes.len(),
            Point::Keybindings => self.keybindings.len(),
            Point::Commands => self.commands.len(),
            Point::Skills => self.skills.len(),
            Point::McpServers => self.mcp_servers.len(),
            Point::NewFiles => self.new_files.len(),
            Point::CustomEditors => self.custom_editors.len(),
            Point::Events => self.events.len(),
            Point::StatusItems => self.status_items.len(),
            Point::Settings => self.settings.len(),
            Point::Modes => self.modes.len(),
            Point::Panels => self.panels.len(),
            Point::AgentTools => self.agent_tools.len(),
            Point::Hooks => self.hooks.len(),
            Point::EditorProviders => self.editor_providers.len(),
            Point::LanguageServers => self.language_servers.len(),
        }
    }

    /// The lowest tier these contributions need. Commands with a handler
    /// need a worker even though aliases are `data`.
    pub fn required_tier(&self) -> Tier {
        let mut tier = Tier::Data;
        for &point in Point::ALL {
            if self.count(point) > 0 {
                tier = tier.max(point.policy().min_tier);
            }
        }
        if self.commands.iter().any(|c| c.action.is_none()) {
            tier = tier.max(Tier::Script);
        }
        tier
    }

    /// Whether any contribution is served by a worker. A `native` plugin
    /// that only adds MCP or language servers has no worker of its own.
    pub fn needs_worker(&self) -> bool {
        self.commands.iter().any(|c| c.action.is_none())
            || [
                Point::Events,
                Point::StatusItems,
                Point::Settings,
                Point::Modes,
                Point::Panels,
                Point::AgentTools,
                Point::Hooks,
                Point::EditorProviders,
            ]
            .into_iter()
            .any(|point| self.count(point) > 0)
    }

    /// Paths to plugin files the entries name, for existence checks and for
    /// `binds_content` hashing.
    pub fn referenced_files(&self) -> Vec<(Point, &str)> {
        let mut files = Vec::new();
        files.extend(self.themes.iter().map(|t| (Point::Themes, t.path.as_str())));
        files.extend(self.skills.iter().map(|s| (Point::Skills, s.path.as_str())));
        files.extend(
            self.new_files
                .iter()
                .map(|n| (Point::NewFiles, n.template.as_str())),
        );
        files.extend(
            self.custom_editors
                .iter()
                .map(|e| (Point::CustomEditors, e.entry.as_str())),
        );
        files
    }

    /// Checks shapes, limits, ids and references. `tier` is the declared one.
    pub fn validate(&self, tier: Tier) -> Result<()> {
        let reserved = [
            ("syntaxes", self.syntaxes.len()),
            ("browserTools", self.browser_tools.len()),
            ("automationTriggers", self.automation_triggers.len()),
            ("automationActions", self.automation_actions.len()),
            ("agentProviders", self.agent_providers.len()),
            ("layers", self.layers.len()),
        ];
        if let Some((key, _)) = reserved.iter().find(|(_, n)| *n > 0) {
            return Err(Error::invalid(format!(
                "contributes.{key} is reserved for a later SOCode version and must be empty"
            )));
        }
        for &point in Point::ALL {
            let policy = point.policy();
            let count = self.count(point);
            if count > policy.max {
                return Err(Error::invalid(format!(
                    "contributes.{} has {count} entries; at most {}",
                    policy.key, policy.max
                )));
            }
            if count > 0 && tier < policy.min_tier {
                return Err(Error::invalid(format!(
                    "contributes.{} needs execution \"{}\" or higher (declared \"{}\")",
                    policy.key,
                    policy.min_tier.as_str(),
                    tier.as_str()
                )));
            }
        }
        if let Some(command) = self.commands.iter().find(|c| c.action.is_none())
            && !tier.has_worker()
        {
            return Err(Error::invalid(format!(
                "command \"{}\" has no action, so it needs a worker (execution \"script\" or \"native\")",
                command.id
            )));
        }

        unique("themes", self.themes.iter().map(|t| t.id.as_str()))?;
        unique("commands", self.commands.iter().map(|c| c.id.as_str()))?;
        unique("newFiles", self.new_files.iter().map(|n| n.id.as_str()))?;
        unique(
            "customEditors",
            self.custom_editors.iter().map(|e| e.id.as_str()),
        )?;
        unique(
            "statusItems",
            self.status_items.iter().map(|s| s.id.as_str()),
        )?;
        unique("settings", self.settings.iter().map(|s| s.key.as_str()))?;
        // Modes and panels share one id space: views are addressed by bare id.
        unique(
            "modes and panels",
            self.modes
                .iter()
                .map(|m| m.id.as_str())
                .chain(self.panels.iter().map(|p| p.id.as_str())),
        )?;
        unique(
            "agentTools",
            self.agent_tools.iter().map(|t| t.name.as_str()),
        )?;
        unique(
            "mcpServers",
            self.mcp_servers.iter().map(|m| m.name.as_str()),
        )?;
        unique(
            "languageServers",
            self.language_servers.iter().map(|l| l.id.as_str()),
        )?;

        for id in self
            .themes
            .iter()
            .map(|t| &t.id)
            .chain(self.commands.iter().map(|c| &c.id))
            .chain(self.new_files.iter().map(|n| &n.id))
            .chain(self.custom_editors.iter().map(|e| &e.id))
            .chain(self.status_items.iter().map(|s| &s.id))
            .chain(self.modes.iter().map(|m| &m.id))
            .chain(self.panels.iter().map(|p| &p.id))
        {
            check_entry_id(id)?;
        }
        for title in self
            .themes
            .iter()
            .map(|t| &t.title)
            .chain(self.commands.iter().map(|c| &c.title))
            .chain(self.new_files.iter().map(|n| &n.title))
            .chain(self.custom_editors.iter().map(|e| &e.title))
            .chain(self.modes.iter().map(|m| &m.title))
            .chain(self.panels.iter().map(|p| &p.title))
            .chain(self.agent_tools.iter().map(|t| &t.title))
        {
            check_text("title", title, 80)?;
        }

        let command_ids: BTreeSet<&str> = self.commands.iter().map(|c| c.id.as_str()).collect();
        let view_ids: BTreeSet<&str> = self
            .modes
            .iter()
            .map(|m| m.id.as_str())
            .chain(self.panels.iter().map(|p| p.id.as_str()))
            .collect();
        for binding in &self.keybindings {
            check_text("keybinding key", &binding.key, 64)?;
            if let Some(when) = &binding.when {
                let view = when.strip_prefix("view:").unwrap_or_default();
                if !view_ids.contains(view) {
                    return Err(Error::invalid(format!(
                        "keybinding {} has when \"{when}\"; use \"view:<id>\" with one of this plugin's modes or panels",
                        binding.key
                    )));
                }
            } else if !has_modifier(&binding.key) {
                return Err(Error::invalid(format!(
                    "keybinding {} has no modifier, so it needs \"when\": \"view:<id>\"",
                    binding.key
                )));
            }
            match (&binding.command, &binding.action) {
                (Some(command), None) if command_ids.contains(command.as_str()) => {}
                (Some(command), None) => {
                    return Err(Error::invalid(format!(
                        "keybinding {} names command \"{command}\", which this plugin does not declare",
                        binding.key
                    )));
                }
                (None, Some(action)) => check_text("keybinding action", action, 120)?,
                _ => {
                    return Err(Error::invalid(format!(
                        "keybinding {} needs exactly one of \"command\" or \"action\"",
                        binding.key
                    )));
                }
            }
        }
        for item in &self.status_items {
            if let Some(command) = &item.command
                && !command_ids.contains(command.as_str())
            {
                return Err(Error::invalid(format!(
                    "status item \"{}\" runs command \"{command}\", which this plugin does not declare",
                    item.id
                )));
            }
        }
        for new_file in &self.new_files {
            check_extension(&new_file.extension)?;
        }
        for editor in &self.custom_editors {
            if editor.extensions.is_empty() && editor.filenames.is_empty() {
                return Err(Error::invalid(format!(
                    "custom editor \"{}\" needs extensions or filenames",
                    editor.id
                )));
            }
            for extension in &editor.extensions {
                check_extension(extension)?;
            }
            if !(editor.entry.ends_with(".html") || editor.entry.ends_with(".htm")) {
                return Err(Error::invalid(format!(
                    "custom editor \"{}\" entry must be an HTML file",
                    editor.id
                )));
            }
        }
        for event in &self.events {
            if !EVENTS.contains(&event.on.as_str()) {
                return Err(Error::invalid(format!("unknown event \"{}\"", event.on)));
            }
        }
        for hook in &self.hooks {
            if !HOOKS.contains(&hook.on.as_str()) {
                return Err(Error::invalid(format!("unknown hook \"{}\"", hook.on)));
            }
        }
        for provider in &self.editor_providers {
            if !EDITOR_PROVIDERS.contains(&provider.kind.as_str()) {
                return Err(Error::invalid(format!(
                    "unknown editor provider \"{}\"",
                    provider.kind
                )));
            }
        }
        for tool in &self.agent_tools {
            let ok = !tool.name.is_empty()
                && tool.name.len() <= 48
                && tool
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if !ok {
                return Err(Error::invalid(format!(
                    "agent tool name \"{}\" must be snake_case, at most 48 characters",
                    tool.name
                )));
            }
            check_text("agent tool description", &tool.description, 1024)?;
            if tool.input_schema.get("type").and_then(Value::as_str) != Some("object") {
                return Err(Error::invalid(format!(
                    "agent tool \"{}\" inputSchema must be a JSON Schema object",
                    tool.name
                )));
            }
        }
        for server in &self.mcp_servers {
            let name_ok = !server.name.is_empty()
                && server.name.len() <= 48
                && server.name.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-'
                });
            if !name_ok {
                return Err(Error::invalid(format!(
                    "MCP server name \"{}\" must be lowercase letters, digits, \"-\" or \"_\"",
                    server.name
                )));
            }
            check_text("MCP server command", &server.command, 1024)?;
            for key in server.env.keys() {
                let ok = !key.is_empty()
                    && key
                        .bytes()
                        .next()
                        .is_some_and(|b| b.is_ascii_uppercase() || b == b'_')
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
                if !ok {
                    return Err(Error::invalid(format!(
                        "MCP server \"{}\" env name \"{key}\" must be an uppercase variable name",
                        server.name
                    )));
                }
            }
        }
        for setting in &self.settings {
            if setting.kind == SettingType::Enum && setting.options.is_empty() {
                return Err(Error::invalid(format!(
                    "setting \"{}\" needs enum values",
                    setting.key
                )));
            }
        }
        for (_, path) in self.referenced_files() {
            check_relative_path(path)?;
        }
        Ok(())
    }
}

/// Whether the first keystroke of a chord (`cmd-k cmd-s`) has a modifier.
fn has_modifier(key: &str) -> bool {
    let first = key.split_whitespace().next().unwrap_or_default();
    ["cmd-", "ctrl-", "alt-", "shift-", "fn-", "secondary-"]
        .iter()
        .any(|m| first.starts_with(m) || first.contains(&format!("-{m}")))
}

fn unique<'a>(what: &str, ids: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if !seen.insert(id) {
            return Err(Error::invalid(format!(
                "contributes.{what} declares \"{id}\" twice"
            )));
        }
    }
    Ok(())
}

/// Entry ids: lowercase letters, digits, `-`, `.` and `_`, 1–64 characters.
fn check_entry_id(id: &str) -> Result<()> {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.' | b'_')
        });
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "contribution id \"{id}\" must be lowercase letters, digits, \"-\", \".\" or \"_\""
        )))
    }
}

fn check_text(what: &str, text: &str, max: usize) -> Result<()> {
    if text.trim().is_empty() || text.chars().count() > max || text.chars().any(char::is_control) {
        return Err(Error::invalid(format!(
            "{what} must be 1–{max} printable characters"
        )));
    }
    Ok(())
}

fn check_extension(extension: &str) -> Result<()> {
    let ok = extension.len() >= 2
        && extension.len() <= 32
        && extension.starts_with('.')
        && extension[1..].bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'_')
        });
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "extension \"{extension}\" must start with \".\" and be lowercase"
        )))
    }
}

/// A path inside the plugin: relative, `/`-separated, no `.`/`..` parts.
pub fn check_relative_path(path: &str) -> Result<()> {
    let ok = !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && path
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if ok {
        Ok(())
    } else {
        Err(Error::invalid(format!(
            "\"{path}\" must be a relative path inside the plugin"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contributes(json: &str) -> Contributes {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn policy_keys_are_unique_and_match_serde_names() {
        let mut keys = BTreeSet::new();
        for point in Point::ALL {
            assert!(keys.insert(point.policy().key));
        }
        // Every policy key is a field `Contributes` accepts.
        let all = serde_json::to_value(Contributes::default()).unwrap();
        assert!(all.as_object().unwrap().is_empty());
        for key in keys {
            let json = format!("{{\"{key}\":[]}}");
            assert!(serde_json::from_str::<Contributes>(&json).is_ok(), "{key}");
        }
    }

    #[test]
    fn required_tier_follows_the_points() {
        assert_eq!(
            contributes(r#"{"themes":[{"id":"d","title":"D","path":"t.json"}]}"#).required_tier(),
            Tier::Data
        );
        let alias =
            contributes(r#"{"commands":[{"id":"p","title":"P","action":"App: Command Palette"}]}"#);
        assert_eq!(alias.required_tier(), Tier::Data);
        let handler = contributes(r#"{"commands":[{"id":"p","title":"P"}]}"#);
        assert_eq!(handler.required_tier(), Tier::Script);
        let editor = contributes(
            r#"{"customEditors":[{"id":"x","title":"X","extensions":[".x"],"entry":"e/index.html"}]}"#,
        );
        assert_eq!(editor.required_tier(), Tier::Web);
        let mcp = contributes(r#"{"mcpServers":[{"name":"k8s","command":"kubectl-mcp"}]}"#);
        assert_eq!(mcp.required_tier(), Tier::Native);
    }

    #[test]
    fn declared_tier_must_cover_contributions() {
        let editor = contributes(
            r#"{"customEditors":[{"id":"x","title":"X","extensions":[".x"],"entry":"e/index.html"}]}"#,
        );
        assert!(editor.validate(Tier::Web).is_ok());
        assert!(editor.validate(Tier::Data).is_err());
        let handler = contributes(r#"{"commands":[{"id":"p","title":"P"}]}"#);
        assert!(handler.validate(Tier::Web).is_err());
        assert!(handler.validate(Tier::Script).is_ok());
    }

    #[test]
    fn reserved_and_unknown_keys() {
        assert!(contributes(r#"{"layers":[]}"#).validate(Tier::Data).is_ok());
        assert!(
            contributes(r#"{"layers":[{}]}"#)
                .validate(Tier::Data)
                .is_err()
        );
        assert!(serde_json::from_str::<Contributes>(r#"{"sidebarCards":[]}"#).is_err());
    }

    #[test]
    fn references_are_checked() {
        let bad_binding = contributes(r#"{"keybindings":[{"key":"cmd-k","command":"nope"}]}"#);
        assert!(bad_binding.validate(Tier::Script).is_err());
        let both = contributes(
            r#"{"commands":[{"id":"a","title":"A"}],"keybindings":[{"key":"cmd-k","command":"a","action":"x"}]}"#,
        );
        assert!(both.validate(Tier::Script).is_err());
        let escape = contributes(r#"{"themes":[{"id":"d","title":"D","path":"../t.json"}]}"#);
        assert!(escape.validate(Tier::Data).is_err());
        let dup = contributes(
            r#"{"themes":[{"id":"d","title":"D","path":"a.json"},{"id":"d","title":"E","path":"b.json"}]}"#,
        );
        assert!(dup.validate(Tier::Data).is_err());
    }

    #[test]
    fn agent_tools_and_hooks() {
        let tools = contributes(
            r#"{"agentTools":[{"name":"pod_logs","title":"Pod logs","description":"Tail a pod","readOnly":true}]}"#,
        );
        assert!(tools.validate(Tier::Native).is_ok());
        assert!(
            contributes(r#"{"agentTools":[{"name":"Pod-Logs","title":"P","description":"d"}]}"#)
                .validate(Tier::Native)
                .is_err()
        );
        assert!(
            contributes(r#"{"hooks":[{"on":"agent.tool.before","onError":"deny"}]}"#)
                .validate(Tier::Script)
                .is_ok()
        );
        assert!(
            contributes(r#"{"hooks":[{"on":"boot"}]}"#)
                .validate(Tier::Script)
                .is_err()
        );
    }
}
