# Manifest: `socode-plugin.json`

Every plugin is a folder with `socode-plugin.json` at its root. This page lists
every field of `manifestVersion: 1`. The contract is
[design.md](design.md) §5; where this page and design.md disagree, design.md
wins.

The schema lives in `socode_plugins::manifest` and is the only parser: the app,
the `plugin-host` process, the CLI and the MCP tools all use it. Parsing is
strict (`#[serde(deny_unknown_fields)]` at every level): an unknown key is an
error, never ignored, so a key cannot smuggle in behavior an older host does
not understand.

## 1. Top-level fields

| Field | Type | Required | Since | Rules |
|---|---|---|---|---|
| `$schema` | string | no | 0.1.0 | Ignored by the host; lets editors validate. |
| `manifestVersion` | integer | yes | 0.1.0 | Must be `1`. |
| `id` | string | yes | 0.1.0 | See [§2 Identity](#2-identity). |
| `name` | string | yes | 0.1.0 | 1–64 characters, shown everywhere the plugin is named. |
| `version` | string | yes | 0.1.0 | `MAJOR.MINOR.PATCH[-pre]`; no leading zeros, no `+build`. |
| `description` | string | no | 0.1.0 | 1–400 printable characters. |
| `author` | object | no | 0.1.0 | `{ "name": string, "url"?: https URL }`. |
| `license` | string | no | 0.1.0 | SPDX expression. |
| `repository` | string | no | 0.1.0 | `https` URL. Shown only; the install source is what counts. |
| `homepage` | string | no | 0.1.0 | `https` URL. |
| `engines` | object | yes | 0.1.0 | `{ "socode": ">=x.y.z" }`. See [§3](#3-engines). |
| `execution` | string | yes | 0.1.0 | `data`, `web`, `script` or `native`. See [§4](#4-execution). |
| `pluginApi` | integer | for a worker | 0.1.0 | Host API major version the plugin is written against (`1`). Required for `script` and for `native` with `main`; refused on `data`, `web` and on a `native` plugin without `main`. |
| `main` | string or object | for a worker | 0.1.0 | See [§5](#5-main). |
| `runtime` | string | no | 0.1.0 | `native` only, with a string `main`: `node`, `bun`, `python3`, `deno`. See [§5](#5-main). |
| `artifacts` | object | no | 0.1.0 | `native` only: release-asset binaries per target, `{ url, sha256, size }`. See [packaging.md](packaging.md) §7. |
| `env` | string[] | no | 0.1.0 | `native` only. See [§6](#6-env). |
| `contributes` | object | no | 0.1.0 | See [contribution-points.md](contribution-points.md). |
| `capabilities` | object[] | no | 0.1.0 | See [§7](#7-capabilities). At most 32. |
| `limits` | object | no | 0.1.0 | `script` only: `{ "memoryMiB": 16–256 }` (default 64), the QuickJS heap. |
| `isolate` | boolean | no | 0.1.0 | `script` only: run this plugin in its own `plugin-host` process. |
| `icon` | string | no | 0.1.0 | See [§8](#8-images). |
| `cover` | object | no | 0.1.0 | See [§8](#8-images). |
| `screenshots` | object[] | no | 0.1.0 | See [§8](#8-images). |
| `keywords` | string[] | no | 0.1.0 | At most 16, each 1–32 printable characters; used by search. |
| `categories` | string[] | no | 0.1.0 | From a closed set: `themes`, `editors`, `languages`, `agents`, `cloud`, `data`, `productivity`, `other`. |

Every field and every enum value carries a `since` version in the schema
(`x-socode-since`). `monocode-gpui plugin validate` computes the newest `since` the
manifest actually uses and refuses an `engines.socode` lower than that, so an
older SOCode can always answer "needs SOCode x.y" instead of failing to parse.
At run time this floor is not enforced: a manifest the running host parses is
loaded.

## 2. Identity

- **`id`**: `^[a-z0-9]+(?:-[a-z0-9]+)*$`, 1–64 characters (lowercase
  letters, digits and single dashes).
- **Publisher** is never read from the manifest. The host derives it from the
  install source:

  | Source | Publisher |
  |---|---|
  | Local folder or development folder | `local` |
  | Git URL `https://github.com/<owner>/<repo>` (or GitLab, any host) | `<owner>`, lowercased, `.` and `_` folded to `-` |
  | Catalog (later) | the catalog entry's repository owner, folded the same way |
  | Bundled with the app | `socode` |

- **Plugin key** = `<publisher>.<id>`, for example `local.dracula-theme`,
  `cagdas-yanar.launchpad`. The key names the install folder, the data folder,
  consent, settings and logs.
- **Reserved publishers**: `socode`, `monocode`, `official`, `anthropic`,
  `openai`, `github`, anything starting `socode-`. A plugin with one of these
  publishers is only accepted from the app bundle or the official catalog.
- A manifest whose `id` does not match the folder name it was discovered in
  (for installed plugins) is refused.

## 3. Engines

`engines.socode` accepts exactly one form: `>=MAJOR.MINOR.PATCH`. Ranges,
carets, tildes and `*` are refused; the closed grammar keeps compatibility
checks trivial. A prerelease host (`0.16.0-dev`) ranks below its release but
still satisfies a range for that same release (`>=0.16.0`), so development
builds load plugins written for them.

A plugin whose range the host does not satisfy is listed with "Needs SOCode
x.y.z or later" and is not loaded.

## 4. `execution`

The tier a plugin declares. Tiers are ordered by authority:
`data < web < script < native`. A plugin may use every contribution allowed
at its tier and below; the validator derives the least tier its contributions
need and refuses a manifest that declares a lower one. Declaring a higher
tier than needed is allowed (a `native` plugin with only themes is valid);
the consent screen always shows the declared tier.

| Tier | `main` | `pluginApi` | `capabilities` | `env` |
|---|---|---|---|---|
| `data` | refused | refused | must be empty | refused |
| `web` | refused | refused | must be empty | refused |
| `script` | required, string | required | allowed, scoped kinds enforced | refused |
| `native` | required if it has a worker | with `main` | allowed except scoped kinds; gate host methods only | allowed |

A `native` plugin has a worker when any contribution is served by one
(commands without `action`, `events`, `statusItems`, `settings`, `modes`,
`panels`, `agentTools`, `hooks`, `editorProviders`). A `native` plugin that
only adds `mcpServers` or `languageServers` runs no worker: it has no `main`,
no `artifacts` and no `pluginApi`.

## 5. `main`

**`script`**: a relative path to one JavaScript file, `.js` or `.mjs`. The
author bundles everything (the host loads no `node_modules`, resolves no bare
imports, and does not transpile TypeScript). At most 1 MiB. A map of targets
is refused.

```json
"main": "dist/main.js"
```

**`native`, binary per target**: an object from target to a relative path.
Targets: `darwin-arm64`, `darwin-x64`, `linux-x64`, `linux-arm64`,
`windows-x64`. At least one; the plugin is "not available on this computer"
when the current target is missing. Binaries must be regular files, not
symlinks, with the executable bit set (the host sets it on install). Binaries
count against a separate 200 MiB per-target limit, not the 50 MiB package
limit.

```json
"main": {
  "darwin-arm64": "bin/launchpad-plugin-darwin-arm64",
  "darwin-x64": "bin/launchpad-plugin-darwin-x64"
}
```

**`native`, interpreted**: a string path to the entry file, plus `runtime`
(required with a string `main`, refused with a map of targets).
The host looks the runtime up on `PATH` (and in the project's terminal setup
for `python3`); it never downloads one. A missing runtime is shown on the
plugin card and on the install screen ("Needs Node on PATH").

```json
"main": "server/index.mjs",
"runtime": "node"
```

For a marketplace plugin, binaries may be release assets instead of files in
the repository; see [packaging.md](packaging.md) §7. In that case `main` names
the path the asset is placed at after download.

## 6. `env`

`native` only. Names of environment variables the plugin needs beyond the
allowlist (`PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `LANG`, `LC_*`, `TZ`,
`TMPDIR`, `SSH_AUTH_SOCK`). Each entry is an exact name
(`^[A-Z_][A-Z0-9_]*$`, at most 64 characters) or a prefix of at least 4
characters ending in `*` (`CLOUDSDK_*`). `MONOCODE_*`, `DYLD_*` and `LD_*` are
refused.

Values come from the app's own environment, then from the active project's
terminal setup (`monocode_core::terminal_setup`), the latter winning. The
consent screen lists every requested name. `MONOCODE_*` variables are never
passed except the ones the host sets for the plugin (`MONOCODE_PLUGIN_KEY`,
`MONOCODE_PLUGIN_DATA`, `MONOCODE_PLUGIN_API`).

## 7. Capabilities

Each capability is an object with a `kind` and, for scoped kinds, one scope
field. Bare strings and unknown fields are refused, so scopes can be added to
any kind later without a format change. A kind may appear once. `data` and
`web` plugins may not list any. Consent text per kind is in
[security.md](security.md).

| Kind | Scope field | Grants | Tiers |
|---|---|---|---|
| `workspace:read` | — | projects, checkouts, focused file, workspace events | script, native |
| `workspace:write` | — | open files and views, run built-in commands | script, native |
| `fs:read` | `paths` | read files and list folders | script |
| `fs:write` | `paths` | write, create, rename, delete files | script |
| `net` | `hosts` | `net.fetch` | script |
| `process:run` | `programs` | `process.run` (output captured, no PTY) | script |
| `terminal:open` | — | open a dock terminal with a command, send text to terminals it opened | script, native |
| `terminal:read` | — | read the output of any terminal | script, native |
| `terminal:send` | — | type into terminals it did not open; the `terminal.send` hook | script, native |
| `run:read` | — | run configurations and their output | script, native |
| `run:control` | — | start and stop run configurations | script, native |
| `code:read` | — | diagnostics, symbols, definitions from language servers | script, native |
| `agent:read` | — | sessions list and status, never conversations | script, native |
| `agent:launch` | — | start a session with a prompt | script, native |
| `agent:tools` | — | serve `agentTools` to agents | script, native |
| `agent:hooks` | — | `agent.*` hooks | script, native |
| `editor:read` | — | open documents, selections; `editorProviders` | script, native |
| `editor:write` | — | edit open documents; the `editor.save.before` hook | script, native |
| `browser:read` | — | tabs, URLs, page text of the project's browser | script, native |
| `browser:open` | — | open pages in the project's browser | script, native |
| `db:read` | — | read-only queries on the user's database sources | script, native |
| `notifications:show` | — | toasts and desktop notifications | script, native |
| `clipboard:read` | — | read the clipboard (gesture required) | script, native |
| `clipboard:write` | — | write the clipboard (gesture required) | script, native |
| `storage:own` | — | the plugin's own key-value store | script, native |
| `secrets:own` | — | the plugin's own keychain items | script, native |
| `settings:own` | — | read its own `contributes.settings` values | script, native |

Scopes (1–32 entries each):

- **`paths`**: each entry starts with `${project}` (the project the call is
  made for), `${pluginData}` (the plugin's data folder) or `${home}/…`. A
  bare `${home}` is refused. An entry names a folder or file and covers
  everything under it; no globs (`*`), no `.`/`..` parts, no empty segments.
  Symlinks are resolved before the check.
- **`hosts`**: lowercase host names with at least two labels
  (`api.github.com`), optionally a leading `*.` wildcard and a `:port`; no
  scheme. Requests are always `https`, except `localhost:<port>`, which must
  name its port and may then use `http`.
- **`programs`**: a program name looked up on `PATH` (letters, digits, `-`,
  `_`, `.`), or an absolute path without `..`. Shells and interpreters
  (`sh`, `bash`, `env`, `sudo`, `osascript`, `python3`, `node`, …) are refused:
  listing one would allow running anything.

Some contributions require a capability; the validator refuses the manifest
without it:

| Contribution | Requires |
|---|---|
| `agentTools` | `agent:tools` |
| a hook on `agent.*` | `agent:hooks` |
| the `terminal.send` hook | `terminal:send` |
| the `editor.save.before` hook | `editor:write` |
| `editorProviders` | `editor:read` |
| `settings` | `settings:own` |

```json
"capabilities": [
  { "kind": "fs:read", "paths": ["${project}", "${home}/.kube/config"] },
  { "kind": "net", "hosts": ["api.github.com", "*.socradar.com"] },
  { "kind": "process:run", "programs": ["kubectl", "gh"] },
  { "kind": "notifications:show" }
]
```

Scoped kinds are `script`-only. A `native` plugin already reaches the file
system, network and processes directly, so listing them is refused rather
than shown as if it limited anything; its consent screen says "Full access".

## 8. Images

| Field | Shape | Limits |
|---|---|---|
| `icon` | relative path | PNG or SVG, square, at most 256 KiB |
| `cover` | `{ "path", "alt" }` | PNG, JPEG or WebP, at most 2 MiB, `alt` 1–200 characters |
| `screenshots` | `[{ "path", "alt", "caption"? }]` | at most 6, together at most 8 MiB, same formats |

Images are decoded by the host before display; a file that does not decode as
its extension is refused at validation.

## 9. Settings schema

`contributes.settings` (tier `script` or higher; requires `settings:own`)
declares settings the host draws on the plugin's page in Settings and stores
per plugin. The plugin reads them through `settings.get` and receives
`settings.changed`.

```json
"settings": [
  { "key": "namespace", "title": "Namespace", "type": "string", "default": "default",
    "description": "Kubernetes namespace to watch.", "scope": "project" },
  { "key": "autoPilot", "title": "Approve rollout gates automatically", "type": "boolean", "default": false },
  { "key": "diffTheme", "title": "Diff theme", "type": "enum",
    "enum": ["dracula", "github-dark", "tokyo-night"], "default": "dracula" },
  { "key": "refreshSeconds", "title": "Refresh interval (seconds)", "type": "number", "default": 60 },
  { "key": "slackWebhook", "title": "Slack webhook", "type": "secret" }
]
```

| Field | Rules |
|---|---|
| `key` | unique within the plugin |
| `title` | 1–80 printable characters |
| `type` | `boolean`, `string`, `text` (multi-line), `number`, `enum`, `secret` |
| `default` | optional; should match `type`; not used for `secret` |
| `enum` | the allowed values; required and non-empty for `type: "enum"` |
| `description` | optional plain text |
| `scope` | `global` (default) or `project`: project values are stored per project |

`secret` values are stored in the keychain under the plugin's own items and
are never sent in `settings.get`; the plugin reads them with
`secrets.get("settings.<key>")`, which needs `secrets:own`. At most 64
settings.

## 10. Validation summary

`monocode-gpui plugin validate <dir>` (and the install pipeline) check, in order:

1. The file parses with the strict schema (at most 256 KiB); `manifestVersion` is known (a newer one fails with `manifest_unsupported`: "update SOCode").
2. `id`, `version`, `engines` formats; the engine floor from `since` tags.
3. Tier rules (§4): `main`, `pluginApi`, `runtime`, `env`, `capabilities`.
4. Every contribution is allowed at the declared tier and within its limits
   ([contribution-points.md](contribution-points.md)).
5. Every path the manifest names exists inside the plugin folder, is a regular
   file, and is not reached through a symlink or `..`.
6. Package limits: at most 2 000 files and 50 MiB excluding native binaries,
   no symlinks anywhere.
7. Referenced data files (themes, templates, skills) parse with their own
   schemas.

Errors carry a JSON pointer into the manifest (`/contributes/themes/0/path`)
and a one-line fix.

## 11. Examples

### Dracula for SOCode (`data`)

```json
{
  "$schema": "https://socode.dev/schemas/socode-plugin-1.json",
  "manifestVersion": 1,
  "id": "dracula-theme",
  "name": "Dracula for SOCode",
  "version": "1.0.0",
  "description": "Dracula's dark palette for the app, the editor and the terminal.",
  "author": { "name": "Cagdas" },
  "license": "MIT",
  "engines": { "socode": ">=0.16.0" },
  "execution": "data",
  "categories": ["themes"],
  "icon": "images/icon.png",
  "contributes": {
    "themes": [
      { "id": "dracula", "title": "Dracula", "path": "themes/dracula.json" }
    ]
  }
}
```

### Excalidraw (`web`)

```json
{
  "manifestVersion": 1,
  "id": "excalidraw",
  "name": "Excalidraw",
  "version": "1.0.0",
  "description": "Draw and edit .excalidraw diagrams in the editor.",
  "license": "MIT",
  "engines": { "socode": ">=0.16.0" },
  "execution": "web",
  "categories": ["editors"],
  "icon": "images/tab-icon.png",
  "contributes": {
    "customEditors": [
      {
        "id": "excalidraw",
        "title": "Excalidraw",
        "icon": "images/tab-icon.png",
        "extensions": [".excalidraw", ".excalidraw.json"],
        "entry": "editor/index.html",
        "priority": "default",
        "contentKind": "text"
      }
    ],
    "newFiles": [
      {
        "id": "drawing",
        "title": "New Excalidraw drawing",
        "extension": ".excalidraw",
        "template": "templates/empty.excalidraw",
        "icon": "images/tab-icon.png"
      }
    ]
  }
}
```

### Launchpad (`native`)

```json
{
  "manifestVersion": 1,
  "id": "launchpad",
  "name": "Launchpad",
  "version": "0.1.0",
  "description": "SOCRadar cloud control: workloads, logs, builds and guided releases.",
  "engines": { "socode": ">=0.16.0" },
  "execution": "native",
  "pluginApi": 1,
  "main": {
    "darwin-arm64": "bin/launchpad-plugin-darwin-arm64",
    "darwin-x64": "bin/launchpad-plugin-darwin-x64"
  },
  "env": ["KUBECONFIG", "CLOUDSDK_*", "GH_TOKEN"],
  "categories": ["cloud"],
  "contributes": {
    "modes": [
      { "id": "launchpad", "title": "Launchpad", "icon": "rocket" }
    ],
    "commands": [
      { "id": "open", "title": "Launchpad: Open" },
      { "id": "release.start", "title": "Launchpad: Start release" },
      { "id": "release.dry-run", "title": "Launchpad: Start dry-run release" },
      { "id": "workloads.sweep-failed", "title": "Launchpad: Sweep failed pods" }
    ],
    "keybindings": [
      { "command": "release.start", "key": "n", "when": "view:launchpad" }
    ],
    "statusItems": [
      { "id": "health", "text": "Cluster", "icon": "server", "command": "open" }
    ],
    "settings": [
      { "key": "namespace", "title": "Namespace", "type": "string", "default": "default" },
      { "key": "autoPilot", "title": "Approve rollout gates automatically", "type": "boolean", "default": false }
    ],
    "agentTools": [
      { "name": "workload_status", "title": "Workload status",
        "description": "Health and replica counts of the cluster's workloads.", "readOnly": true },
      { "name": "pod_logs", "title": "Pod logs",
        "description": "The last lines of a pod's logs.", "readOnly": true },
      { "name": "workload_restart", "title": "Restart a workload",
        "description": "Rollout-restart a deployment. Asks the user every time.", "readOnly": false }
    ]
  },
  "capabilities": [
    { "kind": "terminal:open" },
    { "kind": "notifications:show" },
    { "kind": "clipboard:write" },
    { "kind": "storage:own" },
    { "kind": "secrets:own" },
    { "kind": "settings:own" },
    { "kind": "agent:tools" }
  ]
}
```

The single-key binding `n` is valid only because it is limited to the mode's
view with `"when": "view:launchpad"`; a binding without a modifier and
without `when` is refused. Agents see the tools as
`launchpad__workload_status`, `launchpad__pod_logs` and
`launchpad__workload_restart`.
