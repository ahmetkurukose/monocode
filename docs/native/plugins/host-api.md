# Plugins: host API (API 1)

The host API is what a `script` or `native` plugin can ask SOCode to do.
Plugins call methods as protocol requests ([protocol.md](protocol.md)); the
SDKs wrap them (`host.terminal.open(...)` in TypeScript,
`host.Terminal.Open(ctx, ...)` in Go).

This page is written by hand until the spec table exists. After that it is
generated from `socode_plugins::host_api`, the one table that also produces
the gate, the TypeScript typings and the Go SDK. CI fails when the generated
files are out of date. The table below is the content that spec table starts
with.

## 1. How a call is checked

Every request goes through one function, `PluginService::call`, in this
order. The first failing step answers the request.

| Step | Check | Error |
|---|---|---|
| 1 | The method exists in the plugin's `pluginApi` major. | `unknown_method` |
| 2 | The plugin's tier is allowed to call it (e.g. `fs.*` is `script` only). | `not_permitted` |
| 3 | The plugin is approved and its consent fingerprint is current. | `consent_required` |
| 4 | The capability is granted, and the target is inside its scope (path, host, program, terminal the plugin owns). | `capability_denied` |
| 5 | Params match the schema exactly (unknown fields refused). | `invalid_params` |
| 6 | Rate and size budgets for this plugin. | `rate_limited`, `too_large` |
| 7 | Methods marked *gesture* need a user action in the plugin's view within the last second (a press on a host-drawn control, not a render). | `not_permitted` |
| 8 | For mutating methods, an audit entry is written first; if it cannot be written, the call is refused. | `action_failed` |
| 9 | Immediately before the side effect: the plugin is still approved, and the call was not cancelled. | `consent_required`, `cancelled` |
| 10 | The handler runs. Its result is checked against the result schema; a bad result becomes `action_failed`. | handler errors |

The gate is a pure function in `socode-plugins`, tested without the app.
Grants are checked on every call; the `capabilities` list a plugin receives in
`init` is informational.

## 2. Capabilities

A capability is `{ "kind": "...", ...scope }` in the manifest. The consent
screen shows one plain sentence per capability, describing only what the host
enforces.

| Kind | Scope fields | Allows |
|---|---|---|
| `workspace:read` | — | Projects, checkouts, the focused file, open tabs. |
| `workspace:write` | — | Open files and tabs, switch projects, reveal things. |
| `fs:read` | `paths: [..]` | Read files inside the paths. `script` only. |
| `fs:write` | `paths: [..]` | Create, write, rename and delete inside the paths. `script` only. |
| `net` | `hosts: [..]` | `net.fetch` to these hosts (`*.example.com` allowed, no bare `*`). `script` only. |
| `process:run` | `programs: [..]` | Run these programs (names looked up on `PATH`, or absolute paths) without a terminal. `script` only. |
| `terminal:open` | — | Open dock terminals, optionally running a command; send to, focus and close the terminals it opened. |
| `terminal:send` | — | Type into terminals it did not open (the user's, agents'); the `terminal.send` hook. |
| `terminal:read` | — | List terminals and read the screen and scrollback of any of them. |
| `run:read` | — | List runs and read their output. |
| `run:control` | — | Start and stop run configurations. |
| `code:read` | — | Diagnostics, symbols, definitions, references, hover from the language servers. |
| `editor:read` | — | Read open documents, selection and cursor. |
| `editor:write` | — | Edit open documents (as an undoable edit), decorate them. |
| `agent:read` | — | Agent sessions: list, status, metadata. Not conversation contents. |
| `agent:launch` | — | Start a session with a prompt, or send a prompt to one. |
| `agent:tools` | — | Serve the manifest's `agentTools` to agents. |
| `agent:hooks` | — | Run the manifest's agent `hooks`. |
| `browser:read` | — | List the project's browser tabs, read a tab's URL, title and accessibility snapshot. |
| `browser:open` | — | Open a URL in a project browser tab. |
| `db:read` | — | List the user's database sources and run read-only queries on them. |
| `notifications:show` | — | Show notices and desktop notifications. |
| `clipboard:read` | — | Read the clipboard (gesture). |
| `clipboard:write` | — | Write the clipboard (gesture). |
| `storage:own` | — | The plugin's own key-value store. |
| `secrets:own` | — | The plugin's own keychain items. |
| `settings:own` | — | Read the plugin's declared settings (the user edits them). |

### Path scopes

`paths` entries are one of:

| Form | Means |
|---|---|
| `${project}` | Every checkout of the project the call is about (the focused one unless `project` is passed). |
| `${project}/sub/dir` | That folder (or file) in each checkout. |
| `${pluginData}` | The plugin's data folder. It is always readable and writable without a capability; listing it is allowed but not needed. |
| `${home}/.kube` | A folder or file under the home directory. Bare `${home}` is refused. |

An entry covers everything under it. Paths are resolved with symlinks
followed and must stay inside a scope after resolving. Globs, absolute paths
and `.`/`..` parts are not accepted.

### Native plugins

A `native` plugin runs with the user's privileges and can read files, open
sockets and start programs on its own. For it, capabilities gate only the
methods below, and `fs:*`, `net` and `process:run` cannot be declared. The
consent screen says "Full access" for every `native` plugin.

## 3. Methods

Columns: **Tiers** — `S` script, `N` native. **Mut** — mutates something
outside the plugin. **G** — needs a user gesture.

### workspace, project

| Method | Tiers | Capability | Mut | G | Params → Result |
|---|---|---|---|---|---|
| `workspace.readContext` | S N | `workspace:read` | | | `{}` → `{ project? }` (today; `checkout`, `file`, `selection` and `mode` come later) |
| `project.list` | S N | `workspace:read` | | | `{}` → `{ projects: [{ id, name, root, checkouts: [{ path, branch }] }] }` |
| `workspace.openFile` | S N | `workspace:write` | ✓ | | `{ path, line?, column?, preview? }` → `{}` |
| `workspace.openUrl` | S N | `browser:open` | ✓ | | `{ url, background? }` → `{ tab }` (project browser tab) |
| `workspace.openExternal` | S N | — | ✓ | ✓ | `{ url }` → `{}`; asks once per host, with "Always allow" |
| `workspace.reveal` | S N | `workspace:write` | ✓ | | `{ path }` → `{}` (file tree) |
| `workspace.showMode` | S N | — | ✓ | | `{ mode }` → `{}`; only the plugin's own modes |

### fs (script only)

| Method | Capability | Mut | Params → Result |
|---|---|---|---|
| `fs.stat` | `fs:read` | | `{ path }` → `{ kind, size, mtime }` |
| `fs.readDir` | `fs:read` | | `{ path }` → `{ entries: [{ name, kind }] }` |
| `fs.readText` | `fs:read` | | `{ path, maxBytes? }` → `{ text }` (UTF-8, 8 MiB max) |
| `fs.readBytes` | `fs:read` | | `{ path, offset?, length? }` → `{ data }` (base64, 1 MiB per call) |
| `fs.writeText` | `fs:write` | ✓ | `{ path, text, create? }` → `{}` |
| `fs.writeBytes` | `fs:write` | ✓ | `{ path, data, create? }` → `{}` |
| `fs.rename` | `fs:write` | ✓ | `{ from, to }` → `{}` (both in scope) |
| `fs.delete` | `fs:write` | ✓ | `{ path, recursive? }` → `{}` (moves to the Trash; a folder with files needs `recursive`) |
| `fs.watch` | `fs:read` | | `{ path, recursive? }` → `{ stream }`; changes arrive as `stream.data` |

Paths are absolute, or start with `${project}`, `${home}` or
`${pluginData}` like scopes do; `.` and `..` are refused, and the path is
checked against the scope after resolving symlinks (through its folder, for
a file about to be created). `fs.writeText` and `fs.writeBytes` create
missing folders and write atomically; `create: false` fails with
`not_found` on a missing file. `fs.rename` refuses an existing target
(`conflict`). `fs.stat` answers `kind` (`file`, `directory`, `other`), size
and `mtime` in ms; `fs.readDir` lists at most 10 000 entries. `fs.watch`
comes with streams (P3).

### net, process (script only)

| Method | Capability | Mut | Params → Result |
|---|---|---|---|
| `net.fetch` | `net` (host) | ✓ | `{ url, method?, headers?, body?, timeoutMs? }` → `{ status, headers, body }` (body up to 8 MiB; `https` only, redirects re-checked against the scope) |
| `process.run` | `process:run` (program) | ✓ | `{ program, args, cwd?, env?, stdin?, timeoutMs? }` → `{ code, stdout, stderr }` (output capped at 8 MiB; started with `monocode_core::process`, `posix_spawn`, own process group) |
| `process.spawn` | `process:run` (program) | ✓ | same params → `{ process, stream }`; output arrives as a `bytes` stream, `process.kill { process }` stops it (P3, with streams) |

`net.fetch` answers `encoding: "utf8"` with the body as text, or `"base64"`
for bytes that are not UTF-8. It sets `Host`, `Content-Length`,
`Transfer-Encoding` and `Connection` itself, follows at most 5 redirects
(a 303, or a 301/302 after a POST, becomes a GET), and times out after
`timeoutMs` (default 30 s, at most 120 s). `process.run` starts the program
in its own process group with a small environment (`PATH`, `HOME`, `USER`,
`LANG`, `TZ`, `TMPDIR`, `LC_*`) plus `env` (no `DYLD_*`/`LD_*`), in `cwd`
or the plugin's data folder; `timeoutMs` defaults to 30 s (at most
10 minutes), after which the group is killed and the call fails with
`timeout`.

### terminal, run

| Method | Tiers | Capability | Mut | Params → Result |
|---|---|---|---|---|
| `terminal.open` | S N | `terminal:open` | ✓ | `{ title?, cwd?, command?, env?, focus? }` → `{ terminal }` (a dock terminal with the project's terminal setup) |
| `terminal.list` | S N | `terminal:open` or `terminal:read` | | `{}` → `{ terminals: [{ terminal, title, running, own }] }` (only the plugin's own with `terminal:open` alone; all with `terminal:read`) |
| `terminal.send` | S N | `terminal:open` (own) / `terminal:send` (others) | ✓ | `{ terminal, text, enter? }` → `{}` |
| `terminal.read` | S N | `terminal:read` | | `{ terminal, lines? }` → `{ lines, cursor }` (at most 2 000 lines) |
| `terminal.focus` | S N | `terminal:open` | ✓ | `{ terminal }` → `{}` |
| `terminal.close` | S N | `terminal:open` | ✓ | `{ terminal }` → `{}` |
| `run.list` | S N | `run:read` | | `{ project? }` → `{ configs, runs }` |
| `run.start` | S N | `run:control` | ✓ | `{ config?, command?, cwd?, reveal? }` → `{ run }` |
| `run.output` | S N | `run:read` | | `{ run, stream? }` → `{ text }`, or `{ stream }` when `stream: true` |
| `run.stop` | S N | `run:control` | ✓ | `{ run }` → `{}` |

With `terminal:open` alone a plugin sees, sends to, focuses and closes only
the terminals it opened. Reading other terminals needs `terminal:read`;
typing into them needs `terminal:send`. Focusing and closing stay limited to
its own terminals.

**Positions** in `code.*` and `editor.*`: `{ line, character }`, both
counting from 1, `character` in Unicode characters (`column` is accepted
in params); a range's `end` is exclusive. Terminals and runs:
`terminal.open` answers a terminal id (a string) and remembers the plugin
as its owner; `terminal.read` answers `cursor` as `{ line, column }` from
0 (`line` null when above the lines returned). Run ids are numbers;
`run.list` also answers `project`, `run.output` also `truncated` and
`state`. A run a plugin starts opens in a dock tab like the user's own,
titled "<plugin name>: <command>"; `run.start` takes `reveal` (default
true; `false` adds the tab without opening the dock), and it is not the
project's last run.

### code, editor

| Method | Tiers | Capability | Mut | Params → Result |
|---|---|---|---|---|
| `code.diagnostics` | S N | `code:read` | | `{ path? }` → `{ items: [{ path, range, severity, message, source }] }` |
| `code.symbols` | S N | `code:read` | | `{ path }` → `{ symbols }` |
| `code.definition` | S N | `code:read` | | `{ path, line, column }` → `{ locations }` |
| `code.references` | S N | `code:read` | | `{ path, line, column }` → `{ locations }` |
| `code.hover` | S N | `code:read` | | `{ path, line, column }` → `{ markdown? }` |
| `editor.documents` | S N | `editor:read` | | `{}` → `{ documents: [{ path, version, dirty, language }] }` |
| `editor.read` | S N | `editor:read` | | `{ path }` → `{ text, version, selections }` |
| `editor.edit` | S N | `editor:write` | ✓ | `{ path, version, edits: [{ range, text }] }` → `{ version }`; a stale `version` fails with `conflict` |
| `editor.decorate` | S N | `editor:write` | | `{ path, set, items: [{ range, kind, message? }] }` → `{}`; replaces the plugin's decorations in that set (gutter marks, inline notes, through `code_editor::Hub`) |

### agents

| Method | Tiers | Capability | Mut | Params → Result |
|---|---|---|---|---|
| `agents.providers` | S N | `agent:read` | | `{}` → `{ providers: [{ kind, name, available }] }` |
| `agents.sessions` | S N | `agent:read` | | `{ project? }` → `{ sessions: [{ id, title, provider, status, checkout, updatedAt }] }` |
| `agents.launch` | S N | `agent:launch` | ✓ | `{ prompt, provider?, project?, checkout?, background? }` → `{ session }` |
| `agents.send` | S N | `agent:launch` | ✓ | `{ session, prompt }` → `{}` |

`agentTools` and `hooks` are served, not called: the host sends `tool.call`
and `hook.run` to the plugin ([protocol.md](protocol.md) §5).

### browser, db

| Method | Tiers | Capability | Mut | Params → Result |
|---|---|---|---|---|
| `browser.tabs` | S N | `browser:read` | | `{}` → `{ tabs: [{ tab, url, title }] }` (the project's tabs) |
| `browser.snapshot` | S N | `browser:read` | | `{ tab }` → `{ text }` (the same accessibility snapshot as the `browser_snapshot` tool, passwords masked) |
| `db.sources` | S N | `db:read` | | `{}` → `{ sources: [{ name, kind }] }` |
| `db.query` | S N | `db:read` | | `{ source, database?, query, limit? }` → `{ columns, rows }` (always read-only, one statement, through the same path as `db_query`) |

Browser control beyond opening and reading, and database writes, are not in
API 1.

### notifications, clipboard

| Method | Tiers | Capability | Mut | G | Params → Result |
|---|---|---|---|---|---|
| `notifications.show` | S N | `notifications:show` | | | `{ title, body?, tone?, desktop?, action? }` → `{ clicked? }` (a notice in the app; a desktop notification only when `desktop` and the app is in the background) |
| `clipboard.readText` | S N | `clipboard:read` | | ✓ | `{}` → `{ text }` |
| `clipboard.write` | S N | `clipboard:write` | ✓ | ✓ | `{ text }` → `{}` (the gesture is not checked yet) |

### storage, secrets, settings

| Method | Tiers | Capability | Mut | Params → Result |
|---|---|---|---|---|
| `storage.get` | S N | `storage:own` | | `{ key, scope? }` → `{ value? }` |
| `storage.set` | S N | `storage:own` | | `{ key, value, scope? }` → `{}` |
| `storage.delete` | S N | `storage:own` | | `{ key, scope? }` → `{}` |
| `storage.keys` | S N | `storage:own` | | `{ prefix?, scope? }` → `{ keys }` |
| `secrets.get` | S N | `secrets:own` | | `{ name }` → `{ value? }` |
| `secrets.set` | S N | `secrets:own` | | `{ name, value }` → `{}` |
| `secrets.delete` | S N | `secrets:own` | | `{ name }` → `{}` |
| `settings.get` | S N | `settings:own` | | `{ keys?, project? }` → `{ values }`: the project's own values over the global ones (`project` defaults to the focused one); `secret` settings are left out (read them with `secrets.get({ name: "settings.<key>" })`) |

- **Storage** is SQLite in the app database, keyed by plugin. `scope` is
  `global` (default) or `project` (the focused project). Limits: 256 KiB per
  value, 10 MiB and 4 096 keys per plugin. Plugins that need more use their
  data folder (`native`) or `fs` on `${pluginData}` (`script`).
- **Secrets** are keychain items in the service `dev.usemono.gpui.plugins`,
  account `<key>/<name>`, through `monocode_core::credentials`. 16 KiB per
  value, 64 per plugin. Uninstalling a plugin deletes them.
- **Settings** are the values of `contributes.settings`, edited by the user on
  the plugin's settings page (or the project's, for `scope: "project"`). The
  plugin only reads them. A change is announced with `data.changed`.

### ui, stream, statusItem

| Method | Tiers | Capability | Mut | Params → Result |
|---|---|---|---|---|
| `ui.has` | S N | — | | `{ component, prop? }` → `{ supported }` (also answered locally by the SDKs from `init`) |
| `ui.openView` | S N | — | | `{ contribution, props? }` → `{ view }`; opens one of the plugin's own panels or its mode |
| `ui.closeView` | S N | — | | `{ view }` → `{}` |
| `ui.confirm` | S N | — | | `{ title, body?, confirm, cancel?, tone? }` → `{ confirmed }`; a host-drawn dialog, one at a time per plugin |
| `ui.pick` | S N | — | | `{ title, items: [{ id, label, detail? }], multiple? }` → `{ ids }`; quick-pick list |
| `stream.open` | S N | — | | `{ kind, title?, capacity? }` → `{ stream }` ([protocol.md](protocol.md) §8) |
| `stream.close` | S N | — | | `{ stream }` → `{}` |
| `statusItem.update` | S N | — | | `{ id, text?, icon?, tone?, tooltip?, hidden? }` → `{}`; only items declared in `statusItems` |

Tree rendering itself (`ui.render`, `ui.patch`) is a protocol event, not a
method; see [ui.md](ui.md).

## 4. Events

Plugins subscribe to events in `contributes.events`. Each needs the
capability of its domain.

| Event | Capability | Payload |
|---|---|---|
| `workspace.changed` | `workspace:read` | `{ project?, checkout?, file? }`; also sent once right after subscribing |
| `project.added` / `project.removed` | `workspace:read` | `{ project }` |
| `editor.opened` / `editor.saved` / `editor.closed` | `editor:read` | `{ path, language }` (from `code_editor::Hub`) |
| `code.diagnosticsChanged` | `code:read` | `{ path, count }` |
| `run.started` / `run.finished` | `run:read` | `{ run, config?, code? }` |
| `agent.statusChanged` | `agent:read` | `{ session, status }` |
| `theme.changed` | — | `{ scheme }` |

`project.added` / `project.removed` follow the open projects (those open at
start are not announced); `agent.statusChanged` carries `waiting`,
`running`, `idle` or `archived` and fires only on a change; `run.finished`
carries `code` when the process exited by itself.

`editor.decorate` kinds: `error`, `warning`, `info`, `hint` (underlines
with the message on hover) and `note`, `noteSuccess`, `noteError` (a
message after the line). They live under the source `plugin:<key>/<set>`.

Events are delivered to running workers and start idle ones. A plugin with no
running view should not subscribe to high-frequency events it does not need;
the cost of starting it is the plugin's.

## 5. Not in API 1

- Reading another plugin's storage, secrets or views.
- Agent conversation contents.
- Focusing or closing terminals the plugin did not open.
- Browser automation (click, fill, eval) and database writes.
- Changing app settings, keybindings or themes at run time (themes are
  `data` contributions).
- Any method on the `web` tier: web editors talk only to the document bridge.
