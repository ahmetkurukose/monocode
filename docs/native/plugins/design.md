# Plugins: design contract

Status: design agreed 2026-11-28, implementation starting on branch
`AK/plugin-system`. This file is the contract the parts are built against. The
reference pages next to it ([README](README.md)) explain each part in depth;
when they disagree with this file, this file wins and the page is fixed.

## 1. Goal

SOCode gets a plugin system with the reach of Orca's (themes, editors, panels,
commands, workers, agent integration), built for a native Rust + GPUI app:

1. **Full capability.** A plugin can add a whole mode with its own backend
   (the Launchpad GUI), an editor for a file type (Excalidraw), or only colors
   (Dracula).
2. **No cost when idle, no slowdown ever.** Plugins add nothing to startup but
   reading cached JSON, never run on the UI thread, and every place a plugin can
   sit in a hot path has a hard deadline.
3. **Memory safe.** No plugin code runs inside the app process. Everything a
   plugin sends is untrusted data, parsed with strict schemas and size limits.
4. **Built for a public marketplace, used first by one person.** The first
   authors are the user and their agents; the package model, identity, hashes,
   consent and lockfile are designed so a catalog can be added without
   changing any of them.
5. **Agents can write plugins.** Every authoring step has a CLI and an MCP
   face, documentation comes from the running app's version, and an agent can
   see what its plugin draws as text.

The three plugins that define the first scope:

| Plugin | What it needs | Phase |
|---|---|---|
| Dracula for SOCode | `themes` (app palette, editor syntax, terminal colors) | P0 |
| Excalidraw | `customEditors` + `newFiles` on the web tier, document bridge | P1 |
| Launchpad GUI | `native` worker (Go), `modes`, declarative UI with live tables, log streams, diff and terminal | P2–P3 |

### Decided, do not reopen

- **Four execution tiers**, ordered by authority: `data < web < script < native`
  (§3). A plugin declares one; the validator refuses contributions above it.
- **No plugin code in the app process.** `data` plugins are parsed JSON.
  `script` plugins run in one shared `plugin-host` process, one QuickJS runtime
  and one thread per plugin. `native` plugins are their own process. `web`
  plugins are CEF pages with no network.
- **Node is allowed but never required.** The app does not ship or look for
  Node. A `native` plugin may be a Node program; that is the plugin's
  dependency, shown at install. Recommended runtimes for heavy work are Go and
  Rust binaries.
- **One protocol** for `script` and `native`: Content-Length framed JSON
  (the framing of `code/wire.rs`), envelope `req / res / evt / cancel`, with an
  `encoding` field in the handshake so a binary encoding can be added later.
- **Declarative UI, drawn by GPUI.** Plugins send a tree of host components;
  the host draws them with its own controls and theme. Large data (logs,
  table rows) flows as host-owned streams and patches, never inside the tree.
  HTML is only for the `web` tier (custom editors), not for panels.
- **Modes are a contribution point** (decision 7-A). A plugin *offers* a mode;
  the user pins it to one of the ⌃1–⌃4 slots in Settings → Modes. Unpinned
  plugin modes open from Everywhere and the command palette.
- **Capabilities are real for `script`**: QuickJS has no file system, network
  or process access except through host methods, so per-path and per-host
  scopes are enforced. `native` plugins run with the user's privileges; their
  capabilities gate only host methods and the consent screen says
  "Full access".
- **Consent is a fingerprint** over tier, capabilities, contribution authority
  and code hash. An update that does not grow access is silent; one that does
  asks again.
- **Content-addressed installs** with a `current` pointer and one rollback
  version. Install sources: a local folder (development) and a Git URL pinned
  to a commit. The catalog (marketplace) is a later phase that adds a source,
  not a format.
- **Publisher comes from the source**, never from the manifest: the Git owner,
  or `local` for a folder.
- **Partial Orca compatibility**: `orca-plugin.json` is read for `data`
  contributions (themes, terminal themes, syntaxes) and for `customEditors` and
  `newFiles` with a small `window.orca.document` bridge. Orca workers are not
  supported.
- **Agent surface**: plugins can give agents tools (`agentTools`, served
  through one `monocode_plugins` MCP bridge) and ship standard MCP servers
  (`mcpServers`). Mutating tools ask the user on every call.
- **Out of scope for now:** in-process plugins of any kind, WASM, plugin
  dependencies on other plugins, paid plugins, telemetry, HTML panels outside
  custom editors, sandboxing `native` plugins (Seatbelt is a later option).

## 2. Names

New code is named for SOCode; identifiers that data hangs on follow the
existing rule in `CLAUDE.md`.

| Thing | Name |
|---|---|
| Crate (manifest, validation, hashing, consent, install, protocol types, host API spec) | `crates/socode-plugins`, lib `socode_plugins` |
| Manifest file | `socode-plugin.json` |
| Plugin key | `<publisher>.<id>`, e.g. `local.dracula-theme`, `cagdas.launchpad` |
| Install root | `<data>/Plugins/` |
| Plugin data | `<data>/Plugin Data/<key>/` |
| Host process | `monocode-gpui plugin-host` (subcommand, like `code-mcp`) |
| CLI | `monocode-gpui plugin <command>` |
| MCP server for agents | `monocode_plugins` |
| Environment variables | `MONOCODE_PLUGIN_*` |
| Keychain service for plugin secrets | `dev.usemono.gpui.plugins` |
| Web tier scheme | `socode-plugin://<key>/<path>` |
| Agent skill | `socode-plugin-authoring` |

## 3. Execution tiers

| Tier | Runs | Can contribute | Authority |
|---|---|---|---|
| `data` | nothing; JSON and assets read by the app | themes, keybindings to built-in actions, command aliases, `newFiles` templates, skills | none; approved with one click |
| `web` | a CEF page per open editor, on `socode-plugin://<key>/`, network blocked | everything in `data`, plus `customEditors` | only the document it was opened on |
| `script` | JS (bundled by the author) in the shared `plugin-host` process: one QuickJS runtime, one thread, memory and time limits | everything in `web`, plus commands, events, hooks, modes, panels, status items, settings pages, agent tools | exactly its granted capabilities, scoped |
| `native` | an executable started lazily with `posix_spawn`, stdio protocol | everything in `script`, plus `mcpServers` and `languageServers` (these alone need no worker) | full user access; capabilities gate host methods only |

A plugin with a `web` editor and a `script` worker declares `script`. Launchpad
is `native`. Dracula is `data`. Excalidraw is `web`.

### Process and memory model

```
SOCode app process (Rust only)
 ├─ PluginService (monocode-core): discovery, consent, registries, routing
 ├─ GPUI: draws plugin trees, owns streams, tables, terminals, diffs
 ├─ CEF renderer per open web editor  (only while the tab is open)
 ├─ plugin-host process (one, lazy)   ← script plugins
 │    ├─ thread + QuickJS runtime: plugin A  (memory cap, interrupt deadline)
 │    └─ thread + QuickJS runtime: plugin B
 └─ native plugin processes (lazy, one per plugin)  ← Go / Rust / Node …
```

- The `plugin-host` process starts the first time a `script` plugin is needed
  and exits when it has no plugins left. Each runtime gets a memory limit
  (default 64 MiB, at most 256 MiB on request) and an interrupt handler that
  stops a call running longer than 250 ms of CPU; async work through host
  methods does not count against it.
- A crash in the host process restarts it; its plugins come back one by one.
  A crash in a native plugin restarts that plugin only.
- Restarts: 3 with backoff 0.5 s, 2 s, 5 s, then the plugin is `errored` until
  the user restarts it or it changes on disk.
- Idle workers are stopped after 5 minutes without a call, except: plugins
  with hooks (resident), and plugins whose mode is open (they stay until the
  app quits unless the user sets the mode to "stop when hidden").
- Every plugin process is registered with `code_shell::processes`, so it shows
  in resource pressure with a stop button.

## 4. Performance budget

These are limits the host enforces, not goals.

| Path | Budget | When it is exceeded |
|---|---|---|
| App startup | read the lockfile and cached, parsed `data` contributions; start no process | — |
| Keystroke in the editor | never waits for a plugin; completion and hover are async | late answers are dropped |
| `editor.save.before` hook | 200 ms per plugin | the plugin is skipped, save continues |
| `agent.tool.before` / `agent.prompt.before` hooks | 500 ms per plugin | skipped (or denied if the hook says `onError: "deny"`) |
| Command invocation | 30 s | the call fails with `timeout` |
| UI tree apply | at most once per frame, latest revision wins | older revisions are dropped |
| Hidden mode or panel | no renders or stream updates are drawn | the last state is drawn when it shows again |
| Log streams | batched by the plugin SDK in 16 ms windows; the host keeps a ring buffer (default 100 000 lines) and draws only visible rows | oldest lines drop |
| Messages per plugin | 64 KiB per request, 1 MiB per result, 2 MiB/s and 500 messages/s sustained | `rate_limited` |
| UI tree | 5 000 nodes, depth 64, 512 KiB | render refused, last good tree stays |

Each plugin's card shows its memory, average and slowest response, and how
many times it missed a hook deadline, so a slow plugin is visible by name.

## 5. Package

A plugin is a folder with `socode-plugin.json` at its root.

```json
{
  "manifestVersion": 1,
  "id": "launchpad",
  "name": "Launchpad",
  "version": "0.1.0",
  "description": "SOCRadar cloud control: workloads, logs, builds and releases.",
  "engines": { "socode": ">=0.1.0" },
  "execution": "native",
  "pluginApi": 1,
  "main": {
    "darwin-arm64": "bin/launchpad-plugin-darwin-arm64",
    "darwin-x64": "bin/launchpad-plugin-darwin-x64"
  },
  "env": ["KUBECONFIG", "CLOUDSDK_CONFIG"],
  "contributes": {
    "modes": [{ "id": "launchpad", "title": "Launchpad", "icon": "rocket" }],
    "commands": [{ "id": "release.start", "title": "Launchpad: Start release" }],
    "agentTools": [{ "name": "pod_logs", "title": "Pod logs", "description": "Tail a pod's logs.", "readOnly": true }]
  },
  "capabilities": [
    { "kind": "terminal:open" },
    { "kind": "notifications:show" },
    { "kind": "agent:tools" }
  ]
}
```

- **Identity.** `id` is kebab-case, at most 64 characters. The publisher is
  derived from the install source. Reserved publishers (`socode`, `monocode`,
  `official`, anything starting `socode-`) only come from the official catalog.
- **Strict parsing.** Unknown keys are errors (`deny_unknown_fields`); every
  field has a `since` version so an older app can say "needs SOCode x.y".
- **`engines.socode`** accepts only `>=x.y.z`.
- **Limits.** 2 000 files, 50 MiB (native binaries counted separately, at most
  200 MiB per platform), no symlinks.
- **`main`** is a path for `script` (a `.js`/`.mjs` bundle) or a map from
  target (`darwin-arm64`, `darwin-x64`, `linux-x64`, …) to a path for `native`.
  `native` may instead name a command found on `PATH` with `"runtime": "node"`
  and an entry file; the install screen lists the missing runtime.
- **Content hash.** SHA-256 over the sorted, length-framed file list and
  contents (domain tag `socode-plugin-tree-v1`). It names the install folder
  and is part of consent.

See [manifest.md](manifest.md) for every field.

## 6. Contribution points

One table in `socode_plugins::contributions` lists every point with its
minimum tier, whether its approval binds to the file contents, and the phase
that ships it. Validation, consent, update-growth and the docs all read that
table; a point missing from it does not compile.

| Point | Min tier | Lands in | Phase |
|---|---|---|---|
| `themes` | data | app palette (`settings/palettes.rs`), editor syntax (`editor-palettes.json`), terminal colors | P0 |
| `keybindings` | data | `settings/keymap.rs`, scoped to a context | P0 |
| `commands` with `action` (alias of a built-in) | data | command palette | P0 |
| `skills` | data | `monocode_core::skills` discovery | P0 |
| `mcpServers` | native | provider launch (`mcp_server()` / `configure_codex()`) | P0 |
| `newFiles` | data | the + menu and palette | P1 |
| `customEditors` | web | file pane, view toggle beside Source | P1 |
| `commands` with a handler | script | palette, Everywhere `>` | P2 |
| `events` | script | worker subscriptions | P2 |
| `statusItems` | script | `code_shell::chips` | P2 |
| `settings` | script | Settings → plugin page (drawn by the host) | P2 |
| `modes` | script | `AppMode::Plugin(key)`, pinned by the user | P3 |
| `panels` (`area`: right, dock, tab) | script | `panel_tabs`, `dock::add_tab`, plugin title tabs | P3 |
| `agentTools` | script | `monocode_plugins` MCP bridge | P4 |
| `hooks` | script | agent tool/prompt, editor save, terminal send | P4 |
| `editorProviders` | script | `code_editor::Providers` slots | P4 |
| `languageServers` | native | `code/lsp/registry.rs` spec table | P4 |
| `syntaxes` | data | Tree-sitter grammars (WASM grammars or TextMate, undecided) | later |

Reserved and refused until built: `browserTools`, `automationTriggers`,
`automationActions`, `agentProviders`, `layers`.

Plugin views never become new enum variants in saved state. `TitleTab`,
`AppMode` and right-panel tabs store plugin entries by string key in their own
side records, the way `ProjectApps` and `ExtraTab` already do, so a removed
plugin cannot break loading the workspace.

## 7. Protocol

One envelope on every transport (host ↔ `plugin-host`, host ↔ native plugin):

```
{"v":1,"kind":"req","id":7,"method":"terminal.open","params":{...}}
{"v":1,"kind":"res","id":7,"result":{...}}
{"v":1,"kind":"res","id":7,"error":{"code":"capability_denied","message":"...","retryable":false}}
{"v":1,"kind":"evt","event":"workspace.changed","payload":{...}}
{"v":1,"kind":"cancel","id":7}
```

- Framing: `Content-Length: N\r\n\r\n` + JSON, as in `code/wire.rs`.
- Ids are per direction. Either side can cancel; a cancelled host call is
  aborted before its side effect.
- Closed error codes: `invalid_params`, `unknown_method`, `capability_denied`,
  `consent_required`, `not_permitted`, `not_found`, `conflict`, `timeout`,
  `rate_limited`, `too_large`, `unavailable`, `cancelled`, `action_failed`.
- Handshake: host sends `init` (`protocol`, `encodings`, plugin key, granted
  capabilities, `pluginApi`, data directory); the plugin answers `ready` with
  the handlers it registered. A handler the manifest does not declare kills
  the plugin.
- **Streams** for continuous data: `stream.open` returns an id; the plugin
  sends `stream.data` (batched), `stream.end`; either side sends
  `stream.cancel`. A `LogView` or `Terminal` binds to a stream id.

See [protocol.md](protocol.md).

## 8. Host API

One spec table in Rust (`socode_plugins::host_api`) lists every method with
its capability, tiers, whether it mutates, whether it needs a user gesture,
`since`, and its parameter and result schemas. The gate, the TS typings, the
Go SDK and [host-api.md](host-api.md) are generated from it; CI checks the
generated files are current. Every call passes one gate: method known →
tier allowed → plugin still approved → capability granted (and in scope) →
params valid → audit (for mutations) → side effect → result valid.

Namespaces in API 1: `workspace`, `project`, `fs` (scoped, `script` only),
`net.fetch` (host list, `script` only), `process.run` (program list, `script`
only), `terminal`, `run`, `agents`, `editor`, `browser` (read-only first),
`db` (read-only), `notifications`, `clipboard`, `storage`, `secrets`,
`settings`, `ui`, `stream`, `statusItem`.

## 9. UI

- A plugin view is a tree `{ "type", "key", "props", "children" }`, function
  props become `{ "$cb": "<id>" }`. The first render is sent whole
  (`ui.render`); later ones as keyed patches (`ui.patch`). Events come back as
  `ui.event { view, rev, cb, args, edit }` against the revision on screen.
- The host owns the value of every input (`$edit` protocol), so typing never
  waits on a plugin.
- Components (catalog v1): layout (`Stack`, `Row`, `Grid`, `Split`, `Tabs`,
  `Toolbar`, `Card`, `Separator`, `Scroll`), content (`Text`, `Heading`,
  `Badge`, `Icon`, `Code`, `Markdown`, `KeyValue`, `Callout`, `EmptyState`,
  `RelativeTime`, `Progress`, `Spinner`), forms (`Button`, `IconButton`,
  `Input`, `Textarea`, `Switch`, `Checkbox`, `Select`, `Radio`, `Slider`),
  data (`List`, `Table`, `Tree`), heavy host views (`LogView`, `DiffView`,
  `Terminal`, `CodeView`), and `Dialog`/`Confirm`.
- Styling is semantic only (`tone`, `size`, `gap`, `variant`); the theme comes
  from the host. Unknown props are dropped, unknown components draw a
  placeholder, `ui.has(component, prop)` lets a plugin feature-detect.
- Plugin keybindings are bound to the plugin view's GPUI key context, so
  single-key bindings (`l`, `s`, `1`–`5`) work only while that view is focused,
  and the user can rebind them.

See [ui.md](ui.md).

## 10. Security and consent

- **Consent fingerprint** = SHA-256 over: tier, sorted capabilities (with
  scopes), `env` requests, authority-bearing contributions (commands, hooks,
  modes, agent tools, keybindings, custom editor file types), and for `web`,
  `script` and `native`, the content hash. A development folder adds its real
  path and leaves out the content hash, so saving code does not ask again.
- **Access growth** decides updates: a new capability or scope, a higher tier,
  new hooks, tools, modes or file types, or a changed source repository asks
  again; anything else updates quietly.
- **Environment** for `native`: an allowlist (`PATH`, `HOME`, `USER`, `LANG`,
  `LC_*`, `TZ`, `TMPDIR`, `SSH_AUTH_SOCK`) plus the variables the manifest
  lists in `env`, shown on the consent screen.
- **Web tier**: own CEF request context per plugin, only `socode-plugin://`
  and `data:`/`blob:` load, no popups, no navigation away, no permissions,
  no downloads. The page talks only to the document bridge.
- **Consent UI** is drawn with host chrome no plugin theme can restyle, and
  agents never approve on the user's behalf: the CLI and MCP tools return
  `approval_required` with the fingerprint, and only the user's click or the
  user typing the command approves.

See [security.md](security.md).

## 11. Install, update, marketplace

- Layout: `<data>/Plugins/<key>/<contentHash>/` with a `current` file; one
  previous version is kept for rollback. Install = inspect → copy to staging →
  rehash the copy → move into place → write provenance → move `current` →
  write the lockfile. A crash at any step leaves the previous version working.
- `<data>/Plugins/plugins.lock.json` records key, version, source (folder,
  git url + ref + commit, later catalog), content hash and install time.
  Enabled state, consent fingerprints and mode pins live in the database
  settings (`plugins.*` keys).
- Git installs pin the resolved commit; only `https` and `ssh` URLs, no
  submodules, no hooks.
- Native binaries for marketplace plugins are release assets listed with
  their SHA-256 per target; the host downloads, verifies and copies them into
  the install folder (no quarantine bypass needed).
- The marketplace (later) is a Git repository with a catalog file whose
  releases pin commit and content hash, plus a kill list. Auto-update follows
  the access-growth rule.

See [packaging.md](packaging.md).

## 12. Authoring

- CLI: `monocode-gpui plugin create | validate | inspect | dev load | dev
  watch | dev reload | logs | test | check | shot | install | enable |
  disable | uninstall`.
- MCP (`monocode_plugins`): the same authoring actions for agents, plus the
  tools plugins contribute.
- `dev watch` prints NDJSON events (`loaded`, `reloaded`, `log`, `status`,
  `check`, `approval`) so an agent can follow it from a background terminal.
- `check` renders each view headlessly and prints a text summary of the tree
  (headings, tables and their sizes, empty states, refused props); `shot`
  renders a PNG on demand.
- SDKs: TypeScript (`@socode/plugin` types + a tiny runtime for `script`) and
  Go (`socode-plugin-go`) for native plugins, both generated from the host API
  spec.
- The `socode-plugin-authoring` skill is served by the app for its own
  version.

See [authoring.md](authoring.md).

## 13. Settled details

Decided while writing the reference pages and the P0 crate; the pages and
`crates/socode-plugins` follow these exactly.

**Capabilities** (closed list; objects `{ "kind": … }`):
`workspace:read`, `workspace:write`, `fs:read{paths}`, `fs:write{paths}`,
`net{hosts}`, `process:run{programs}`, `terminal:open`, `terminal:read`,
`terminal:send`, `run:read`, `run:control`, `code:read`, `agent:read`,
`agent:launch`, `agent:tools`, `agent:hooks`, `editor:read`, `editor:write`,
`browser:read`, `browser:open`, `db:read`, `notifications:show`,
`clipboard:read`, `clipboard:write`, `storage:own`, `secrets:own`,
`settings:own`.

- Scoped kinds (`fs:*`, `net`, `process:run`) are `script`-only; a `native`
  plugin already has that access and may not list them.
- Path scopes start with `${project}`, `${pluginData}` or `${home}/…`
  (bare `${home}` is refused), name a folder or file and cover everything
  under it; no globs, no `.`/`..`. Symlinks are resolved before checking.
- Host scopes are host names (`api.github.com`, `*.googleapis.com`, optional
  port); requests are `https` only, except `localhost:<port>` when listed.
- Program scopes are a name looked up on `PATH` or an absolute path.
- Contributions that imply a capability require it: `agentTools` →
  `agent:tools`, `agent.*` hooks → `agent:hooks`, `terminal.send` hook →
  `terminal:send`, `editor.save.before` → `editor:write`, `editorProviders`
  → `editor:read`, `settings` → `settings:own`.

**Tiers of points that start programs.** `mcpServers` and
`languageServers` start a program with the user's access, so they need the
`native` tier (not `data` as the first draft of §6 said).

**Manifest extras:** `keywords` (≤16), `categories` (themes, editors,
languages, agents, cloud, data, productivity, other), `runtime` (`node`,
`bun`, `python3`, `deno`; only with a single-file native `main`), `artifacts`
(`{url, sha256, size}` per target), `limits.memoryMiB` (16–256, script
only), `isolate` (script only: own host process). Targets: `darwin-arm64`,
`darwin-x64`, `linux-x64`, `linux-arm64`, `windows-x64`. `env` entries are
uppercase names or prefixes of ≥4 characters ending in `*`; `MONOCODE_*`,
`DYLD_*`, `LD_*` are refused. A plugin may declare a higher tier than its
contributions need, never a lower one.

**Names inside SOCode.** Agent tools appear as `<plugin id>__<name>`;
contributed MCP servers as `plugin_<id>_<publisher>`. A plugin view's GPUI
key context is `plugin:<key>/<contribution id>`; keybindings target it with
`"when": "view:<contribution id>"`. A binding without a modifier is allowed
only with such a `when`. Panels are one point with `"area": "right" | "dock"
| "tab"`.

**Events** (API 1): `workspace.changed`, `project.added`, `project.removed`,
`editor.opened`, `editor.saved`, `editor.closed`,
`code.diagnosticsChanged`, `run.started`, `run.finished`,
`agent.statusChanged`, `theme.changed`. **Hooks**: `agent.prompt.before`,
`agent.tool.before`, `agent.tool.after`, `editor.save.before`,
`terminal.send`.

**Protocol additions:** one `plugin-host` pipe carries several plugins, each
frame has a top-level `"plugin"` key; `init` lists the host methods served
so `host.has` needs no round trip; views use `view.open`,
`view.visibility`, `view.close`, `view.saveState` (≤64 KiB),
`view.setFlags`; agent tool calls are `tool.call` (120 s); streams use
credit-based flow control (`stream.credit`, 1 MiB initial) and `seq`
numbers; workers may send `progress` events. Patches address nodes by key
path and carry the `base` revision; a mismatch makes the host send
`ui.resync`. Table and tree rows travel as `table.patch` / `tree.patch`
(`upsert`, `remove`, `clear`) on a `source` id.

**Settings keys** (database settings): `plugins.enabled`,
`plugins.disabled`, `plugins.consent.<key>`, `plugins.devFolders`,
`plugins.modePins`, `plugins.keepWarm.<key>`, `plugins.tools.<key>`,
`plugins.settings.<key>`, `plugins.updatePolicy`.

**Consent fingerprint** strings start with `spf1-`. A `data` plugin's
fingerprint has no content line, so a color-only update is quiet.

**Failure scope.** A contribution that fails to load disables only that
contribution, not the plugin. Keybinding conflicts between plugins: the
first installed wins, none is disabled.

**Theme files** carry `themeVersion: 1` and `variants.{dark,light}` with
`app` (required) and optional `syntax` and `terminal`. The selected theme is
stored as `plugin:<key>/<theme id>` in `workspace_theme`. Built-in palettes
move to the same format in P0.

**Web bridge:** `window.socode.document` has the same shape as Orca's
`orca.document`; `window.orca` is an alias. Theme variables are
`--socode-*` with `--orca-*` mirrors. Orca manifests with a worker, panels,
hooks, events or capabilities are refused.

## 14. Progress

Updated as parts land. Branch `AK/plugin-system`.

P0, done:

- [x] `crates/socode-plugins`: manifest and validation, capabilities with
      scopes, contribution policy table, content hash, consent fingerprint
      and access growth, lockfile, local install with rollback, discovery,
      theme files and the VS Code / Orca theme importer.
- [x] `monocode_core::plugins`: stored state (`plugins.*` settings),
      discovery joined with consent, theme loading, install and uninstall.
- [x] `monocode-gpui plugin …` CLI: `validate`, `list`, `install`,
      `enable`, `disable`, `uninstall`, `dev add|remove`, `import-theme`.
- [x] Plugin themes in Appearance and the project theme picker: app palette,
      editor syntax and terminal ANSI colors, dark and light.
- [x] Settings → Plugins: install from a folder, development folders,
      turn on (with the shown fingerprint), turn off, remove, reload.
- [x] `examples/plugins/dracula-theme`.
- [x] A "Use <theme>" button on an active plugin's row applies its theme in
      one click (installing only offers it).
- [x] Development folders are watched (`fs_watch`); a save reloads plugins
      after a 200 ms settle.

- [x] `keybindings` to built-in actions (by keymap name) are added after
      the user's overrides, only on keys nothing else uses
      (`settings/keymap.rs`).
- [x] `commands` aliasing built-in actions appear in the command palette
      under the plugin's name.
- [x] `skills` reach Claude sessions through a generated Claude Code plugin
      folder and `--plugin-dir`.
- [x] `mcpServers` from `native` plugins reach Claude (`--mcp-config`) and
      Codex (`-c mcp_servers.…`); their tools are not pre-allowed.

P1, done:

- [x] `socode-plugin://` scheme in every CEF process with its own handler
      slot (`monocode_cef::extensions::set_plugin_handler`).
- [x] Sealed pages (`BrowserView::seal_to`): every request outside the
      plugin's origin, `data:` and `blob:` is cancelled; downloads refused.
- [x] `crate::plugin_editors`: serves active plugins' files, puts the
      document bridge first in each editor page with a strict CSP, one
      session per open editor (token in the page address, long-poll events).
- [x] `plugin_editors/bridge.js`: `window.socode` = `window.orca`
      (`document.session`, `onDidChange`, `get`, `on('editor.flush')`,
      `host.has`, `locale`), theme class and tokens, ⌘S to save.
- [x] `FileEditor` shows the plugin's page for files it claims (longest
      extension wins), with an Editor / Source switch; the file editor keeps
      the buffer, dirty state, save (after a flush) and outside changes.
- [x] `browser::EmbeddedPage`: a bare CEF page in a GPUI element, with
      per-plugin isolated storage (`Profile::Isolated("plugin-<key>")`).
- [x] `newFiles` in the "+" menu: creates `<id><ext>` (or `-2`, …) from the
      template in the working copy's root and opens it.
- [x] Orca compatibility (`socode_plugins::orca`): an `orca-plugin.json`
      with data or editors only is read as a SOCode manifest; Orca's
      Excalidraw plugin validates as a `web` plugin.

- [x] Chromium starts when a plugin editor opens; the page says
      "Opening …" until it runs.
- [x] Plugin pages hide and step aside for overlays like browser tabs (the
      window paints its sweep whenever any Chromium view lives), and a pane
      showing one is not drawn from GPUI's view cache (no blinking).
- [x] Editors of bytes (`contentKind: bytes`, `.excalidraw.png`): the file
      editor holds the bytes and saves them atomically
      (`document::save_bytes`); the bridge carries base64 and gives pages
      ArrayBuffers.
- [x] Open files follow plugin changes (editor added when plugins load
      after a restore, removed when a plugin is turned off).
- [x] Verified by the user in the running app: Excalidraw draws, saves,
      hides on tab switch, and the close prompt shows over it.

P2, done:

- [x] `socode_plugins::protocol` (envelope, closed error set) and
      `host_api` (method table, gate: method, tier, capability).
- [x] `monocode_core::plugin_worker`: native workers (program per target, or
      a single file with `runtime`), env allowlist plus what the manifest
      asks, `init`/`ready` with handlers checked against the manifest,
      requests both ways with timeouts and cancel, a 200-line log.
- [x] `monocode_core::plugin_host`: the gate for every call, then storage
      (per plugin JSON in its data folder), settings, and what the app shows
      (notifications as notices, clipboard, workspace context, status
      items).
- [x] `crate::plugin_workers`: workers start when used (commands) or at once
      for plugins with status items; a crashed resident one restarts after
      0.5 s, 2 s, 5 s, then gives up; changed plugins restart; removed ones
      stop; all stop (and are waited for) at quit.
- [x] Worker commands in the command palette; status items as footer chips
      that run their command on click; the plugin card shows whether its
      program runs, why it did not start, and its last log line.
- [x] `examples/plugins/hello-native` (Python, no SDK), run end to end in a
      core test.
- [x] `script` tier: `monocode-gpui plugin-host` (`monocode_core::
      plugin_script`), started with the first script plugin and closed after
      the last; one thread and QuickJS runtime per plugin with its heap
      limit, a 1 MiB stack and a 250 ms CPU slice (three overruns in a minute,
      or running out of heap, end that runtime alone with `plugin.exited`);
      `isolate: true` gets its own process. The app's `Worker` carries both
      transports, so supervision, the gate and the UI are shared with
      `native`.
- [x] The runtime (`plugin_script/prelude.js`): `activate(socode)`,
      `socode.<namespace>.<method>` for each served method, command and
      event handlers, `console`, `setTimeout`/`setInterval`, `deactivate`.
- [x] `examples/plugins/hello-script` (one hand-written ES module, no build),
      run end to end in a core test and against the real binary.

- [x] Events: `event.deliver` to plugins that subscribe and hold the
      event's capability (`host_api::event_capability`), starting stopped
      workers (not within 30 s of a failed start); at most 64 waiting per
      worker. Wired: `workspace.changed` (also sent first after each start),
      `theme.changed`, `editor.opened`/`saved`/`closed` and
      `code.diagnosticsChanged` from the editors' hub.
- [x] Idle stops: a worker without status items stops (`shutdown` reason
      `idle`) after 5 minutes without a command or an event; callers that
      arrive while a worker starts wait for that one start.

- [x] Every event of API 1: `project.added`/`removed` (from the shell's
      project list), `run.started`/`finished` (the run registry),
      `agent.statusChanged` (session marks).
- [x] Host API: `fs.*` (except `fs.watch`), `net.fetch`, `process.run`
      and `secrets.*`, with scopes checked in
      `monocode_core::plugin_host::scope` (paths after resolving symlinks,
      hosts with ports, listed programs only). Uninstalling a plugin deletes
      its secrets.
- [x] The rest of host API 1, served on the main thread
      (`plugin_host::App::call` → `monocode-gpui` `plugin_api/`):
      `project.list`, `workspace.openFile`/`reveal`/`openUrl`,
      `terminal.*` (own terminals unless `terminal:read`/`send`), `run.*`
      (streams are P3), `code.*` (joins running language servers),
      `editor.*` (edits with version checks, decorations), `agents.*`
      (no conversation contents). `storage.*` honor `scope: "project"`
      and `prefix`.
- [x] Authoring against the running app (`monocode_core::plugin_dev`, a
      loopback door announced in `plugin-dev.json`): `plugin dev watch`
      (NDJSON `loaded`, `reloaded`, `invalid`, `approval`, `status`, `log`,
      `unloaded`), `plugin logs [--follow]`, `plugin restart`,
      `plugin dev emit`. CLI changes make the running app reload, and the
      app re-reads plugin settings from disk on each reload (its shared
      store kept them in memory, so CLI approvals never reached it).
      A save in a development folder restarts the worker (content hash).
- [x] `monocode_plugins` MCP server (`monocode-gpui plugins-mcp`, given to
      Claude and Codex sessions): list, create, validate, inspect, dev
      load/reload/unload, logs, status, emit, install, enable (never
      approves), disable. CLI `plugin create --template
      theme|editor|script|native-go`, `plugin inspect`, `plugin status`.
- [x] SDKs: `sdk/typescript` (`@socode/plugin` types, checked against the
      method table by `crates/socode-plugins/tests/typescript_sdk.rs`) and
      `sdk/go` (`socode-plugin-go`, standard library only), with
      `sdk/typescript/examples/hello` and `examples/plugins/hello-go`.
- [x] Settings values: `plugins.settings.<key>` (`{ values, projects }`),
      edited on the plugin's card (switch, field, dropdown, keychain for
      `secret`); a change reaches the worker as `data.changed`, not a
      restart.
- [x] Script heaps are counted by their own allocator, so running out of
      memory ends the runtime even when QuickJS cannot build the error.

P2, smaller follow-ups:

- [ ] Project-scoped settings on the project's settings page (stored by
      project path in the plugin's object today); number bounds.
- [x] Runs a plugin starts open as dock tabs ("<plugin>: <command>",
      `reveal`), never the project's last run; `run.stop` stays open to
      any run (decided 2026-11-30).
- [x] Plugin status items share one footer chip, "Plugins" (with a count
      when several are shown, coloured by the most urgent), whose list
      shows each item with its plugin's name; a row runs its command.
- [ ] Decorations and terminals of a plugin cleared when it is turned off;
      an `error` agent status.
- [ ] `plugin open`, `dev request`/`hook`/`tool`, `plugin_check`/`shot`/
      `test` (with views and hooks, P3–P4); the authoring skill and
      `plugin guide`.

P1, to do (smaller follow-ups):

- [ ] Ask for the new file's name (and the right-clicked folder) instead of
      the working copy's root.
- [ ] `editor.document` with `ancestor` for three-way merges of outside
      changes while the page has unsent edits (the bridge merges against its
      own base today).

P0, to do (smaller follow-ups):

- [ ] Plugin skills listed in Settings → Skills; Codex sessions (no
      per-session skill option yet).
- [ ] Plugin MCP servers for ACP providers, and a per-project on/off switch
      in Settings → MCP.
- [ ] `keybindings` to a plugin's own commands and `when: view:<id>` (need
      workers and views, P2–P3).

P3, done:

- [x] `socode_plugins::ui`: catalog v1 (45 components), the iterative tree
      parser with every limit and degrade rule of ui.md §11, patches, the
      view model (revisions, acks, resync, `$edit`), table and tree sources
      and log rings.
- [x] `monocode-gpui` `plugin_views`: views opened, shown, hidden and closed
      with `view.*`, renders acked, views reopened when a worker restarts;
      every catalog component drawn with SOCode's controls (layout,
      content, forms, `List`/`Table`/`Tree` on `uniform_list`, `LogView`,
      `CodeView`, `DiffView` (the app's own), `Terminal`); streams with
      `seq` and credit; `ui.dialog` / `ui.confirm`.
- [x] Surfaces: `AppMode::Plugin` (an interned id, so `AppMode` stays
      `Copy`; saved as its `plugin:<key>/<id>` string), pins in the mode bar
      (`plugins.modePins`), unpinned modes from the palette, Everywhere and
      the bar's `+` menu; right-panel, dock and title-tab panels (title tabs
      in `Workspace::plugin_tabs`); a mode keeps its worker running unless
      "stop when hidden" (`plugins.keepWarm.<key>`); `view:<id>`
      keybindings in the view's key context; saved view state
      (`plugins.viewState.<key>/<contribution>`).
- [x] SDKs: views, sources and streams in the script runtime (`prelude.js`,
      with a JSX runtime in `@socode/plugin`) and in `socode-plugin-go`;
      examples `hello-panel` (script) and the `hello` mode of `hello-go`.
- [x] `plugin check` / `plugin_check`: headless, with scenarios
      (`<view>.check.json`); `plugin open <key|dir> --view <id>` opens a
      mode or panel in the running app.

P3, smaller follow-ups:

- [ ] `plugin shot` (an offscreen PNG of a view).
- [ ] Tree dialogs (`ui.dialog` with a tree), `ui.closeView`; Markdown
      `onLink`; a `Terminal` byte stream through the real emulator (today a
      coloured line display); DiffView `onFileChange` and a full
      `onLineComment` payload; context menus drawn for `onContextMenu`.
- [ ] Settings → Keybindings lists view-scoped plugin bindings; disabled
      commands greyed in the palette; the focused node's path in
      `command.invoke`; panels reopened after a restart; one dock panel per
      project.
- [ ] Launchpad GUI (the P3 proof), in the `socradar` repository.

## 15. Phases

| Phase | Delivers | Proven by |
|---|---|---|
| P0 | `socode-plugins` crate (manifest, validation, contribution table, hashing, fingerprint, lockfile, local install), `PluginService` discovery, Settings → Plugins list, `data` tier: `themes`, `keybindings`, command aliases, `skills`; `mcpServers` (native tier, no worker) | Dracula for SOCode |
| P1 | `web` tier: CEF page per editor, `socode-plugin://` scheme, document bridge, `customEditors`, `newFiles`, Orca compatibility for data and editors | Excalidraw |
| P2 | protocol, `plugin-host` (QuickJS), `native` runner, host API v1, commands, events, status items, settings pages, storage and secrets, CLI and MCP authoring, `dev watch` | a sample script plugin and a Go "hello" |
| P3 | declarative UI renderer, modes, panels, streams, `Table`/`Tree`/`LogView`/`DiffView`/`Terminal`, Go SDK | Launchpad GUI |
| P4 | `agentTools`, hooks, `editorProviders`, `languageServers` | Launchpad tools for agents |
| P5 | Git install UI, catalog, updates, kill list, signing | marketplace |
