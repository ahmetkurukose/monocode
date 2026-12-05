# Contribution points

What a plugin can add to SOCode, declared under `contributes` in
[`socode-plugin.json`](manifest.md). The contract is [design.md](design.md)
§6; where they disagree, design.md wins.

## 1. The policy table

Every point is a variant of `socode_plugins::contributions::Point`, and
`Point::policy()` gives its row (an exhaustive `match`, so a new point does
not compile without one):

| Column | Meaning |
|---|---|
| `min_tier` | the lowest `execution` tier that may use the point |
| `binds_content` | approval covers the bytes of the files the point names, even on `data` plugins (a changed keybinding file or MCP server command asks again) |
| `authority` | entries count toward access growth on update (new entries ask again) |
| `limit` | maximum entries |
| `phase` | the phase that ships it; points of later phases are refused with "not supported yet" |

Validation, the consent screen, the update-growth check and this page all
iterate that table, so a point that is not in it cannot be accepted.

| Point | Min tier | Binds content | Authority | Limit | Phase |
|---|---|---|---|---|---|
| `themes` | data | no | no | 32 | P0 |
| `keybindings` | data | yes | yes | 256 | P0 |
| `commands` (alias, with `action`) | data | no | yes | 256 | P0 |
| `skills` | data | yes | yes | 32 | P0 |
| `mcpServers` | native | yes | yes | 8 | P0 |
| `newFiles` | data | no | no | 16 | P1 |
| `customEditors` | web | no (code hash covers it) | yes | 16 | P1 |
| `commands` (handler, no `action`) | script | no (code hash covers it) | yes | 256 | P2 |
| `events` | script | no | yes | 16 | P2 |
| `statusItems` | script | no | no | 8 | P2 |
| `settings` | script | no | no | 64 | P2 |
| `modes` | script | no | yes | 2 | P3 |
| `panels` | script | no | yes | 16 | P3 |
| `agentTools` | script | no | yes | 64 | P4 |
| `hooks` | script | no | yes | 8 | P4 |
| `editorProviders` | script | no | yes | 16 | P4 |
| `languageServers` | native | yes | yes | 8 | P4 |

`mcpServers` and `languageServers` start a program with the user's access, so
they need the `native` tier. A `native` plugin that contributes only these
(and `data` points) runs no worker: it has no `main` and no `pluginApi`.

Reserved keys, accepted only as empty arrays until built: `syntaxes`,
`browserTools`, `automationTriggers`, `automationActions`, `agentProviders`,
`layers`. Claiming them now lets each ship later as an additive change. Any
other unknown key under `contributes` is refused.

**Ids.** Entry ids are 1–64 characters of lowercase letters, digits, `-`,
`.` and `_`, unique within their point. Titles are 1–80 printable characters.
Inside SOCode an id is namespaced as `plugin:<key>/<id>`, so two plugins can
use the same id. Paths a contribution names are relative, `/`-separated, with
no `.` or `..` parts.

**Failure isolation.** A contribution that fails to load (a theme file that
does not parse, a template that is missing) disables that one contribution and
shows the error on the plugin card. The rest of the plugin keeps working.

## 2. `themes` (P0, data)

```json
"themes": [{ "id": "dracula", "title": "Dracula", "path": "themes/dracula.json" }]
```

| Field | Rules |
|---|---|
| `id`, `title` | required |
| `path` | a theme file, at most 64 KiB |

A theme appears in Settings → Appearance next to the built-in palettes, and in
the per-project appearance picker. Selecting it stores `plugin:<key>/<id>` in
`Preferences.workspace_theme` (or the project's `ProjectAppearance`); if the
plugin is later removed or disabled, the setting falls back to `default`
without being rewritten, so re-enabling restores it.

### Theme file schema

```json
{
  "$schema": "https://socode.dev/schemas/socode-theme-1.json",
  "themeVersion": 1,
  "variants": {
    "dark": {
      "app": {
        "surface": "#282a36",
        "panel": "#21222c",
        "solid": "#343746",
        "content": "#f8f8f2",
        "accent": "#bd93f9"
      },
      "syntax": {
        "keyword": "#ff79c6",
        "callable": "#50fa7b",
        "string": "#f1fa8c",
        "type": "#8be9fd",
        "tag": "#ff79c6",
        "number": "#bd93f9",
        "comment": "#6272a4",
        "property": "#66d9ef",
        "meta": "#ffb86c",
        "invalid": "#ff5555",
        "heading": "#bd93f9"
      },
      "terminal": {
        "foreground": "#f8f8f2",
        "background": "#282a36",
        "cursor": "#f8f8f2",
        "selection": "#44475a",
        "ansi": [
          "#21222c", "#ff5555", "#50fa7b", "#f1fa8c",
          "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2",
          "#6272a4", "#ff6e6e", "#69ff94", "#ffffa5",
          "#d6acff", "#ff92df", "#a4ffff", "#ffffff"
        ]
      }
    }
  }
}
```

| Key | Rules |
|---|---|
| `themeVersion` | `1` |
| `variants` | `dark`, `light` or both. A theme with one variant is offered only in that appearance; the app follows the system setting with the other variant from `default`. |
| `app` | all five required: `surface`, `panel`, `solid`, `content`, `accent`, the fields of `settings::palettes::Palette` (`crates/monocode-gpui/src/settings/palettes.rs`) |
| `syntax` | optional; when present, all eleven keys of `SYNTAX_KEYS` in `theme.rs` (`keyword`, `callable`, `string`, `type`, `tag`, `number`, `comment`, `property`, `meta`, `invalid`, `heading`). Missing → the `default` palette's syntax for that variant. |
| `terminal` | optional; `foreground`, `background`, `cursor`, `selection` and `ansi` (exactly 16: black, red, green, yellow, blue, magenta, cyan, white, then the bright eight). Missing → derived from `app`. |
| colors | `#rrggbb` or `#rrggbbaa` |

Today the palettes are compiled in (`PALETTES` in `settings/palettes.rs`) and
the syntax colors come from `assets/editor-palettes.json` through
`include_str!`. P0 turns both into a runtime registry: built-in themes are
loaded from the same format (the current constants become theme files in
`assets/themes/`), and plugin themes are added beside them. Lookups stay
synchronous; a registry change re-renders the window once.

### Importer: VS Code and Orca themes

`monocode-gpui plugin import-theme <file>` writes a SOCode theme file from a
VS Code color theme or an Orca theme (`tokens` + `tokenColors`). The importer
is a tool, not a runtime path: the host only ever loads SOCode theme files.

| SOCode | VS Code `colors` | Orca `tokens` |
|---|---|---|
| `app.surface` | `editor.background` | `--background` |
| `app.panel` | `sideBar.background` | `--sidebar` |
| `app.solid` | `editorWidget.background`, else `dropdown.background` | `--card` |
| `app.content` | `editor.foreground`, else `foreground` | `--foreground` |
| `app.accent` | `focusBorder`, else `button.background` | `--primary` |
| `terminal.*` | `terminal.foreground`, `terminal.background`, `terminalCursor.foreground`, `terminal.selectionBackground`, `terminal.ansi*` (16) | Orca `terminalThemes` file |

Syntax keys come from `tokenColors`, taking the first rule whose scope matches
(most specific first):

| SOCode key | TextMate scopes |
|---|---|
| `keyword` | `keyword`, `storage.type`, `storage.modifier` |
| `callable` | `entity.name.function`, `support.function` |
| `string` | `string` |
| `type` | `entity.name.type`, `entity.name.class`, `support.type`, `support.class` |
| `tag` | `entity.name.tag` |
| `number` | `constant.numeric`, `constant.language` |
| `comment` | `comment` |
| `property` | `variable.other.property`, `support.type.property-name`, `entity.other.attribute-name` |
| `meta` | `meta.decorator`, `entity.name.function.decorator`, `punctuation.definition.template-expression` |
| `invalid` | `invalid` |
| `heading` | `markup.heading`, `entity.name.section` |

`type` in the VS Code file (`dark`, `light`, `hc*`) or Orca's `base` picks the
variant. Unmapped keys are filled from the `default` palette and listed as
warnings so the author can tune them.

## 3. `keybindings` (P0, data)

```json
"keybindings": [
  { "action": "App: Command Palette", "key": "cmd-alt-p" },
  { "command": "release.start", "key": "n", "when": "view:launchpad" }
]
```

| Field | Rules |
|---|---|
| `key` | GPUI keystroke syntax (`cmd-shift-p`, `ctrl-1`, `g g`), 1–64 characters |
| `command` | one of this plugin's own command ids |
| `action` | a built-in action by its keymap name (as in `settings/keymap.rs`, e.g. `App: Command Palette`) |
| `when` | optional: `view:<id>`, where `<id>` is one of this plugin's modes or panels |

Exactly one of `command` and `action`. A binding whose first keystroke has no
modifier (`cmd`, `ctrl`, `alt`, `shift`, `fn`) needs `when`; global single-key
bindings are refused. A plugin view's GPUI key context is
`plugin:<key>/<contribution id>`, and `view:<id>` binds to that context.

Bindings are added to the defaults that `settings/keymap.rs` captures, so the
user's overrides in `Preferences.keybindings` still win and every plugin
binding shows in Settings → Keybindings under the plugin's name. When two
plugins bind the same chord in the same context, the plugin installed first
keeps it and the other binding is listed as "conflict", not loaded; no plugin
is disabled for it.

## 4. `commands` (P0 alias, P2 handler)

```json
"commands": [
  { "id": "palette", "title": "Open the command palette", "action": "App: Command Palette" },
  { "id": "release.start", "title": "Launchpad: Start release", "icon": "rocket" }
]
```

| Field | Rules |
|---|---|
| `id`, `title` | required; `title` at most 80 characters, shown in the palette |
| `action` | a built-in action by its keymap name. The command is an alias and never starts plugin code (`data` tier). |
| `icon` | an icon name from the host icon set |

A worker can hide or disable its own commands at run time with view flags
(`view.setFlags`, see [ui.md](ui.md)); the manifest has no `when` on
commands.

Commands without `action` need a handler registered by the worker in `ready`
(tier `script`); a handler the manifest does not declare, or a declared
command without a handler, kills the worker at start. They are listed through
`code_shell::commands::register_commands`, so they appear in the command
palette (⌘P) and Everywhere's `>` prefix. The handler's string result, if any,
is shown as a toast.

## 5. `skills` (P0, data)

```json
"skills": [{ "path": "skills/kubectl-triage" }]
```

`path` is a folder with a `SKILL.md` (Claude Code skill format). At most
1 MiB per skill folder.

Agents find skills themselves, so SOCode hands them over at launch:
whenever plugins change, `monocode_core::plugins::publish_agent_contributions`
writes one generated Claude Code plugin per SOCode plugin under
`<data>/Plugin Data/.agents/claude/socode-<key>/` (a `.claude-plugin/plugin.json`
and a `skills/` folder linking to the plugin's skill folders), and Claude
sessions start with `--plugin-dir` pointing at that folder. Codex has no
per-session skill option, so plugin skills reach Claude sessions only for
now. Listing plugin skills in Settings → Skills is still to do.

## 6. `mcpServers` (P0, native)

```json
"mcpServers": [
  {
    "name": "k8s",
    "command": "${pluginRoot}/bin/k8s-mcp-${target}",
    "args": ["--read-only"],
    "env": { "K8S_MCP_READONLY": "1" }
  }
]
```

| Field | Rules |
|---|---|
| `name` | unique within the plugin |
| `command` | a program on `PATH`, or a path under `${pluginRoot}`. `${target}` expands to `darwin-arm64` etc. |
| `args` | strings; `${pluginRoot}`, `${pluginData}` and `${target}` expand (also in `command` and `env` values) |
| `env` | fixed `NAME: value` pairs set for the server; variables the manifest lists in its top-level `env` are passed through as well |

Starting an MCP server runs a program with the user's access, so this point
needs `execution: "native"`. A plugin that only ships MCP servers has no
`main` and no `pluginApi`.

The server is added to agent sessions by `run_operation` in
`crates/monocode-core/src/provider.rs`, beside the built-in bridges: into
`--mcp-config` for Claude (the shape `mcp_server()` produces), through
`-c mcp_servers.<name>.…` for Codex (`plugins::configure_codex()`). ACP
providers do not get them yet. The server name agents see is
`plugin_<id>_<publisher>` with `-` folded to `_`. Their tools are not pre-allowed, so Claude asks before each call. A per-project
on/off switch in Settings → MCP is still to do. A server whose command or args change counts as growth on update.

## 7. `newFiles` (P1, data)

```json
"newFiles": [
  { "id": "drawing", "title": "New Excalidraw drawing", "extension": ".excalidraw",
    "template": "templates/empty.excalidraw", "icon": "images/tab-icon.png" }
]
```

Adds an entry to the title bar's + ("New tab") menu, the explorer's New menu
and the palette. Choosing it asks for a file name in the right-clicked folder
(or the focused project's root), copies `template` (at most 1 MiB, as bytes)
there, and opens the file with its default editor; it does not create an
untitled buffer. `extension` starts with `.` and is lowercase (2–32
characters).

## 8. `customEditors` (P1, web)

```json
"customEditors": [
  { "id": "excalidraw", "title": "Excalidraw", "icon": "images/tab-icon.png",
    "extensions": [".excalidraw", ".excalidraw.json"], "filenames": [],
    "entry": "editor/index.html", "priority": "default", "contentKind": "text" }
]
```

| Field | Rules |
|---|---|
| `extensions` / `filenames` | at least one entry between them; longest extension match wins (`.excalidraw.svg` beats `.svg`) |
| `entry` | an HTML file in the plugin, loaded at `socode-plugin://<key>/<entry>` |
| `priority` | `default`: opens with this editor; `option`: Source opens, the editor is in the view toggle (text editors only; a `default` editor of another plugin wins, and Chromium starts only when the editor is chosen) |
| `contentKind` | `text` (UTF-8) or `bytes` (an `ArrayBuffer`), at most 64 MiB |

The editor is a view of the file pane (`file_editor`), with a toggle beside
Source. The host owns the buffer, dirty state, save, and merging outside
changes; the page sees only the content through the document bridge, never a
path (see [ui.md](ui.md)). New file types claimed with `priority: default` and
changed `contentKind` count as growth on update.

## 9. `events` (P2, script)

```json
"events": [{ "on": "workspace.changed" }, { "on": "agent.statusChanged" }]
```

Subscribes the worker; an event starts the worker if it is stopped. Events in
API 1: `workspace.changed`, `project.added`, `project.removed`,
`editor.opened`, `editor.saved`, `editor.closed`, `code.diagnosticsChanged`,
`run.started`, `run.finished`, `agent.statusChanged`, `theme.changed`. Each
event is delivered only with the capability of its domain
(`workspace:read`, `editor:read`, `code:read`, `run:read`, `agent:read`;
`theme.changed` needs none). Payloads are in [host-api.md](host-api.md).

## 10. `statusItems` (P2, script)

```json
"statusItems": [{ "id": "health", "text": "Cluster", "icon": "server", "tooltip": "Cluster health", "command": "open" }]
```

A row in the footer's one "Plugins" chip, shared by every plugin
(`code_shell::chips`, `crates/monocode-gpui/src/code_shell/chips.rs`): the
chip shows "Plugins" (with a count when several items are shown) in the
most urgent item's tone, and its list shows each item's text with its
plugin's name. The manifest gives the initial state; the worker updates
`text`, `tone` and `tooltip` with `statusItem.update` (`hidden: true`
removes the row). Choosing a row runs `command`, which must be one of the
plugin's own commands. Text at most 32 characters.

## 11. `settings` (P2, script)

Declared settings drawn by the host on the plugin's page; requires
`settings:own`. Schema (types `boolean`, `string`, `text`, `number`, `enum`,
`secret`; `scope` `global` or `project`) in [manifest.md](manifest.md) §9. Settings with `scope: "project"` are also shown
on the project's settings page through `code_shell::settings`, stored in
`Workspace::project_code_settings` under `plugin:<key>`.

## 12. `modes` (P3, script)

```json
"modes": [{ "id": "launchpad", "title": "Launchpad", "icon": "rocket" }]
```

| Field | Rules |
|---|---|
| `id`, `title`, `icon` | all required; at most 2 modes per plugin. The worker renders the mode as the view with the mode's `id`. |
| `sidebar` | optional, `true`: the mode also draws the rail beside it (where the mode bar sits), as a second view of the same `id` opened with `area: "sidebar"`. The rail resizes like the app's sidebar, and a sideways two-finger swipe over it moves between modes. |

Once a mode has been opened its worker stays running until the app quits.
The user can switch that to "stop when hidden" per plugin; the choice is
stored in `plugins.keepWarm.<key>`, not in the manifest.

A plugin offers a mode; it does not take a slot. Settings → Modes lists the
built-in modes and every plugin mode; the user pins a plugin mode to a free
slot (`MAX_MODES` is 4, ⌃1–⌃4). Only a pinned plugin mode takes the whole
window: an unpinned one (opened from Everywhere, the palette or a mode's
right-click menu) opens as a title tab in Dev mode, and hiding the mode on
screen moves it into such a tab.

### Stored by string key, not by enum

`AppMode` stays a closed enum for the built-in modes with one added variant,
`AppMode::Plugin(String)` (the key `plugin:<key>/<id>`), which is never
serialized directly. Pins live in their own record:

```json
"plugins.modePins": [ { "slot": 3, "mode": "plugin:cagdas-yanar.launchpad/launchpad" } ]
```

The workspace stores the active mode as a string. If a pinned plugin is
missing, its slot shows the plugin's name greyed out with "Not installed" and
the workspace loads normally.

## 13. `panels` (P3, script)

```json
"panels": [
  { "id": "pods", "title": "Pods", "icon": "server", "area": "right" },
  { "id": "logs", "title": "Logs", "icon": "terminal", "area": "dock" },
  { "id": "release", "title": "Release", "icon": "rocket", "area": "tab" }
]
```

All four fields are required; the worker renders the panel as the view with
the panel's `id`.

| `area` | Lands in |
|---|---|
| `right` | a right-panel tab through `code_shell::panel_tabs` (`RightTab::Extra`, string-keyed) |
| `dock` | a dock tab through `code_shell::dock::add_tab` |
| `tab` | a title-bar tab that can be split, grouped and moved like other tabs |

`TitleTab` gets no plugin variant in the saved workspace. Plugin title tabs
are kept in a side record (`Workspace::plugin_tabs`, keyed by tab id, holding
`plugin:<key>/<id>`, project and view state), as `ProjectApps` already is;
the layout refers to them by id. A missing plugin shows a placeholder tab
("Launchpad is not installed") instead of failing to load the workspace.

## 14. `agentTools` (P4, script)

```json
"agentTools": [
  { "name": "pod_logs", "title": "Pod logs", "description": "The last lines of a pod's logs.",
    "readOnly": true,
    "inputSchema": { "type": "object", "properties": { "pod": { "type": "string" } }, "required": ["pod"] } },
  { "name": "workload_restart", "title": "Restart a workload",
    "description": "Rollout-restart a deployment.", "readOnly": false }
]
```

| Field | Rules |
|---|---|
| `name` | snake_case: lowercase letters, digits and `_`, at most 48 characters |
| `title` | shown in approval prompts |
| `description` | required, 1–1024 characters; what the agent reads |
| `readOnly` | default `false`; `false` means every call asks the user, as `browser_eval` does |
| `inputSchema` | a JSON Schema whose `type` is `object`; defaults to an empty object schema |

Description and schema come from the manifest, so they are part of what the
user approved. Agents see the tools through one MCP bridge,
`monocode_plugins`, built like the other bridges
(`crates/monocode-core/src/*_bridge.rs`), with names `<plugin id>__<name>`.
Calls arrive at the plugin's worker as `tool.call`. Tools are enabled per
plugin (`plugins.tools.<key>`). Needs `agent:tools`.

## 15. `hooks` (P4, script)

```json
"hooks": [{ "on": "agent.tool.before", "onError": "pass" }]
```

Hooks: `agent.tool.before`, `agent.tool.after`, `agent.prompt.before`,
`editor.save.before`, `terminal.send`. A plugin with hooks is resident.
Deadlines are in [design.md](design.md) §4. `onError` is `pass` (default) or
`deny`. Needs `agent:hooks` for `agent.*`, `editor:write` for
`editor.save.before`, `terminal:send` for `terminal.send`.

## 16. `editorProviders` (P4, script)

```json
"editorProviders": [{ "kind": "completion", "languages": [".yaml", ".yml"] }]
```

`kind` is one of `completion`, `hover`, `signature`, `links`, `codeActions`,
`rename`, `gutter`, `header`, each backed by a `code_editor::Providers` slot.
`languages` lists file extensions with the dot, or `*`. Registered with
`code_editor::register`; answers are async and dropped when late. Needs
`editor:read`.

## 17. `languageServers` (P4, native)

```json
"languageServers": [
  { "id": "helm-ls", "extensions": [".tpl"], "command": "helm_ls", "args": ["serve"] }
]
```

Adds a `ServerSpec` to the registry in
`crates/monocode-core/src/code/lsp/registry.rs`. The command is looked up as
other servers are (setting, venv, `PATH`); nothing is downloaded. A language
server is a program with the user's access, so this point needs
`execution: "native"`; a plugin with only language servers has no `main`.

## 18. `syntaxes` (reserved)

Reserved for grammars of languages without a built-in Tree-sitter grammar
(`editor_syntax.rs`); must be absent or empty today. Whether these are
Tree-sitter WASM grammars or TextMate grammars is not decided.
