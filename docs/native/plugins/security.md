# Plugins: security

How SOCode decides what a plugin may do, how the user agrees to it, and what
the host does with everything a plugin sends. [design.md](design.md) is the
contract; this page explains it in depth.

## 1. Principles

1. **No plugin code in the app process.** The app process parses plugin JSON
   and draws plugin trees; it never runs plugin code. A plugin cannot corrupt
   the app's memory or crash it.
2. **Everything a plugin sends is untrusted data.** Manifests, theme files,
   UI trees, protocol messages, tool results and logs are parsed with strict
   schemas and size limits before anything reads them.
3. **Approve what you reviewed.** Consent is bound to a fingerprint of the
   plugin's authority and code. If either changes, the old approval does not
   carry over to more access.
4. **Say only what is enforced.** Consent text describes what the host
   actually stops. A `native` plugin is shown as "Full access" because it has
   it.
5. **The user approves, never an agent.** Agents can write, load and test
   plugins; only the user's click (or the user typing the approval command)
   grants access.

## 2. Threat model per tier

| Tier | Runs where | Can | Cannot |
|---|---|---|---|
| `data` | nowhere; JSON and assets read by the app | change colors, add keybindings to built-in actions, add command aliases, file templates, skills | run code in SOCode, reach files outside its folder, use the network |
| `web` | a CEF page per open editor tab, origin `socode-plugin://<key>/` | read and edit the one document it was opened on, through the document bridge; draw anything inside its tab | load anything outside its own folder, use the network, open windows, navigate away, ask for permissions, download, learn the document's path, touch other files |
| `script` | its own QuickJS runtime and thread inside the shared `plugin-host` process | call host methods its capabilities grant, inside their scopes; draw declarative UI; give agents tools; hook agent and editor events within deadlines | read or write files, use the network or start programs except through scoped host methods; exceed its memory limit or CPU deadline; see other plugins' data |
| `native` | its own process, started with `posix_spawn` | anything the user's account can do; host methods its capabilities grant | nothing is prevented outside the host API: see §11 |

Notes:

- `mcpServers` and `languageServers` start a program with the user's access
  (MCP servers are started by the agent provider, language servers by
  SOCode). Both therefore need the `native` tier and are shown as "Full
  access", with the command on the consent screen
  ("Adds an MCP server that agents start: `<command>`"); the command is part
  of the fingerprint (§4). A `native` plugin that contributes only these runs
  no worker of its own.
- `skills` are instructions to agents. They cannot run anything by
  themselves, but they can steer an agent; their files are part of the
  fingerprint for the same reason.
- The `plugin-host` process is shared by all `script` plugins. QuickJS is
  written in C, so a bug in it could let one plugin reach another plugin's
  runtime in the same process. That is the accepted risk of the shared host;
  it is still isolated from the app process. A plugin can ask to run in its
  own host process with `"isolate": true`, at the cost of the process
  baseline (§3 of [design.md](design.md)).

## 3. Capabilities

Capabilities are declared in the manifest as objects, so scopes can be added
per kind: `{ "kind": "fs:read", "paths": ["${project}"] }`. Unknown kinds
and unknown fields are errors; a kind may appear once; `data` and `web`
plugins may list none.

For `script` plugins every capability is enforced, scope included. For
`native` plugins a capability gates only the host method; the process itself
can do anything the user can. The scoped kinds (`fs:*`, `net`,
`process:run`) are therefore `script`-only and refused on `native`.

The consent line is `Kind::consent_text()` in
`crates/socode-plugins/src/capabilities.rs`; scoped kinds list their scopes
under the line.

| Capability | Scope | Gates | Consent line |
|---|---|---|---|
| `workspace:read` | — | `workspace.*` and `project.*` reads, the focused checkout and file | See your projects, checkouts and the focused file |
| `workspace:write` | — | open files and tabs, run built-in actions, rename | Open files, tabs and projects, and run built-in actions |
| `fs:read` | `paths` | `fs.read`, `fs.list`, `fs.stat`, `fs.watch` (`script` only) | Read files in the folders listed |
| `fs:write` | `paths` | `fs.write`, `fs.delete`, `fs.rename` (`script` only) | Change files in the folders listed |
| `net` | `hosts` | `net.fetch` (`script` only) | Connect to the hosts listed |
| `process:run` | `programs` | `process.run` (`script` only) | Run the programs listed |
| `terminal:open` | — | `terminal.open`, and `terminal.send`/`terminal.close` on terminals it opened | Open terminals and run commands in them |
| `terminal:read` | — | `terminal.read`, `terminal.list` | Read what terminals show |
| `terminal:send` | — | `terminal.send` to terminals it did not open; the `terminal.send` hook | Type into terminals it did not open |
| `run:read` | — | `run.list`, run output | See run configurations and their output |
| `run:control` | — | `run.start`, `run.stop` | Start and stop run configurations |
| `code:read` | — | diagnostics, symbols, definitions, references | See diagnostics, symbols and definitions from language servers |
| `agent:read` | — | `agents.list`, session status (never the conversation) | See agent sessions and their status (not conversations) |
| `agent:launch` | — | `agents.launch`, `agents.prompt` | Start agent sessions with a prompt |
| `agent:tools` | — | `agentTools` contribution, served by `monocode_plugins` | Give agents tools of its own |
| `agent:hooks` | — | `hooks` on agent prompts and tool calls | Inspect and block agent prompts and tool calls |
| `editor:read` | — | open documents' text and selection; `editorProviders` | Read open editor documents |
| `editor:write` | — | edits to open documents, `editor.save.before` | Change open editor documents |
| `browser:read` | — | tab list, URL, title, page text of project tabs | See the project's browser tabs and their pages |
| `browser:open` | — | open a page in a project tab | Open pages in the project's browser |
| `db:read` | — | read-only queries on the user's Database sources | Run read-only queries on your database connections |
| `notifications:show` | — | `notifications.show` | Show notifications |
| `clipboard:read` | — | `clipboard.read` (needs a user gesture) | Read the clipboard |
| `clipboard:write` | — | `clipboard.write` (needs a user gesture) | Write to the clipboard |
| `storage:own` | — | `storage.*` in its own data | Keep its own data |
| `secrets:own` | — | `secrets.*` in the keychain service `dev.usemono.gpui.plugins` | Keep its own secrets in the keychain |
| `settings:own` | — | `settings.*` for its declared settings | Read its own settings |

Scope syntax (1–32 entries per scope):

- `paths`: entries start with `${project}` (the project the call is made
  for), `${pluginData}` (its data folder) or `${home}/…` (bare `${home}` is
  refused). An entry names a folder or file and covers everything under it;
  there are no globs and no `.`/`..` parts. Every path is checked again after
  resolving symlinks.
- `hosts`: lowercase host names (`api.github.com`) or `*.example.com`, with
  an optional `:port`; requests are `https` only, except `localhost:<port>`
  when listed, which may use `http`.
- `programs`: program names resolved on `PATH`, or absolute paths. Arguments
  are passed as a list, never through a shell. Shells and interpreters are
  refused as programs, since they would turn the scope into "run anything".

Some contributions carry authority without a capability, and are listed on
the consent screen from the manifest: `hooks` (and their `onError`),
`modes`, `keybindings` (with their keys), `customEditors` (with their file
types and whether they open by default), `mcpServers` and `languageServers`
(with their command), `agentTools` (with whether they are read-only).

The consent screen groups capabilities by risk: **Full access** (`native`)
first, then anything that runs programs, changes files, talks to the
network, steers agents (`agent:launch`, `agent:hooks`, `agent:tools`), then
the rest.

## 4. Consent fingerprint

The fingerprint is SHA-256 over a canonical, line-separated string. Lines
are sorted and deduplicated; objects are serialized with sorted keys.

```
tier:<data|web|script|native>
cap:<kind>[<scopes, sorted, comma-separated>]
env:<each requested variable>
contrib:commands:<id>|<action=… or handler>
contrib:hooks:<hook>|<pass|deny>
contrib:events:<event>
contrib:modes:<id>
contrib:panels:<id>|<area>
contrib:agentTools:<name>|readOnly=<bool>
contrib:keybindings:<key>|<command>|<action>|<when>
contrib:customEditors:<id>|<extensions and filenames, sorted>|<priority>|<contentKind>
contrib:editorProviders:<kind>|<languages, sorted>
contrib:mcpServers:<name>|<command>|<args>
contrib:languageServers:<id>|<command>|<args>
contrib:skills:<path>|<tree hash of the skill folder>
content:<content hash>                 (web, script, native only)
devpath:<real path of the folder>      (development folders only)
```

`socode_plugins::consent::lines` builds exactly this set; a test pins it.

- For development folders the `content:` line is left out and `devpath:` is
  added, so saving code does not ask again, and approving one folder never
  approves another folder that claims the same key.
- `data` plugins have no `content:` line: their files can only change what
  is listed above, so a theme that changes colors updates quietly.
- The fingerprint is printed in hex with the prefix `spf1-` and is what the
  CLI and MCP tools ask for in `--approve`.

## 5. Consent state

Stored in the database settings under `plugins.consent.<key>` (the approved
fingerprint) and `plugins.disabled` (a list of keys).

```
            install / discover
                   │
                   ▼
   ┌────────── pending ◄──────────── fingerprint changed
   │   user approves│                (and access grew)
   │                ▼
   │            approved ──────► disabled (user turns it off)
   │                ▲                   │
   │                └── user turns on ──┘  (asks again if the
   │                                        fingerprint changed)
   └─► refused: stays pending, nothing runs
```

- `disabled` if the key is in `plugins.disabled`; otherwise `approved` if the
  stored fingerprint equals the current one; otherwise `pending`.
- Nothing of a `pending` or `disabled` plugin is registered: no colors, no
  keybindings, no process.
- An approval must name the fingerprint the user saw. If the plugin changed
  between showing the screen and the click, the approval is refused and the
  screen shows the new access.
- The host checks approval again before starting a process, before every
  side effect of a host call, and after every await inside one. Turning a
  plugin off stops its process and cancels its calls in flight.
- `data` plugins whose only contributions are `themes` and `keybindings` are
  approved with one click from the plugin list; there is no separate screen.

## 6. Updates and access growth

An update gets a new fingerprint (its content hash changed). Whether the
user is asked depends on **access growth** between the approved version and
the new one:

| Change | Asks again |
|---|---|
| new capability, or a wider scope (more paths, hosts, programs) | yes |
| higher tier | yes |
| new `env` variable | yes |
| new hook, agent tool, mode, panel, event subscription, editor provider, or a hook switching to `onError: "deny"` | yes |
| new command, or a command that switches from a built-in `action` to a handler | yes |
| custom editor taking new file types, or becoming the default opener | yes |
| new or changed `mcpServers` / `languageServers` command, new or changed skill | yes |
| new keybinding | yes |
| source repository changed (owner or URL) | yes, always |
| code, assets, text, colors, new themes, new file templates, status items, settings | no: the new fingerprint is recorded and the update runs |

The "asks again" rows are the points whose `authority` flag is set in the
contribution table ([contribution-points.md](contribution-points.md) §1),
plus capabilities, scopes, tier, `env` and source.

When no access grew, the host records the new fingerprint and the update
applies. When it grew, the running version keeps running and the plugin shows
"Update needs review"; the review screen shows only what is new
("New in this version: …") with the full list collapsed.

For `native` plugins the code itself can do anything, so a code-only update
of a full-access plugin also changes what it does without asking. The
consent screen says so: "Updates can change what this plugin does without
asking."

## 7. Development folders

- A folder added with `plugin dev load` or Settings → Plugins → Development
  folders is trusted once, after a screen that says "Reviewed once. Later
  code edits run without asking."
- Its fingerprint uses `devpath:` instead of `content:` (§4). Adding a
  capability, scope, hook or any other access-growth item in the folder asks
  again on the next reload.
- A development folder overrides an installed plugin with the same key while
  it is loaded, and shows a "Development" badge.

## 8. Native plugins: environment

A `native` process gets a built environment, not the app's:

- Always: `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `LANG`, `LC_*`, `TZ`,
  `TMPDIR`, `SSH_AUTH_SOCK`.
- Set by the host: `MONOCODE_PLUGIN_KEY`, `MONOCODE_PLUGIN_DATA` (its data
  folder), `MONOCODE_PLUGIN_API` (API major).
- The variables the manifest lists in `env`, each shown on the consent
  screen. Names only; values come from the app's environment and, if the user
  turns it on for that plugin, the project's terminal setup
  (`terminal_setup`).
- Never: other `MONOCODE_*` variables (bridge endpoints and tokens), provider
  API keys, anything not listed.

The process is started with `posix_spawn` through `monocode_core::process`,
in its own process group, owned by the app (it is killed when the app
quits), with stdin/stdout for the protocol and stderr into the plugin log.

## 9. Web tier isolation

Each `web` plugin gets its own CEF request context (its own cookies, cache
and storage), created on first use and kept in `<data>/Plugin Data/<key>/web/`.

| Rule | Mechanism |
|---|---|
| Only its own files load | origin `socode-plugin://<key>/`; the scheme handler serves only files under the plugin's install folder, checked against the content hash, with `..` and symlinks refused |
| No network | the request context's request handler cancels every request whose scheme is not `socode-plugin`, `data` or `blob` |
| No popups | `OnBeforePopup` refuses; `window.open` returns null |
| No navigation away | `OnBeforeBrowse` refuses any navigation off the origin |
| No permissions | every permission request (camera, microphone, location, notifications, clipboard read, …) is denied without a prompt |
| No downloads | `OnBeforeDownload` cancels |
| No dialogs | `alert`, `confirm`, `prompt` and file pickers are suppressed |
| CSP | each served HTML gets `default-src 'self'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; connect-src 'self' data: blob:; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'` |

The page reaches the host only through the document bridge
(`window.socode.document`, and `window.orca.document` for Orca editors):
read the document, propose an edit against a `baseVersion` (refused with
`conflict` when stale), and receive outside changes. It never learns the
file's path. Saving is the host's: ⌘S, the dirty marker and unsaved-changes
prompts behave as in any other tab.

## 10. Messages and validation

Everything that crosses from a plugin to the host is validated before use:

- **Strict schemas.** Every host method's params and result, every protocol
  envelope, every UI tree node, every event payload. Unknown fields are
  errors (`#[serde(deny_unknown_fields)]`); a malformed result becomes
  `action_failed`.
- **Size limits.** 64 KiB per request, 1 MiB per result, UI trees at most
  5 000 nodes, depth 64, 512 KiB; text props 16 KiB; theme files 64 KiB.
  Parsing is iterative, so a deep tree cannot overflow the stack.
- **Rate limits.** 500 messages and 2 MiB per second sustained per plugin;
  past that, calls fail with `rate_limited` and pushes are dropped and
  logged.
- **No raw strings into commands.** Program arguments are lists; terminal
  text is sent as typed text; paths are resolved and checked against scopes
  after following symlinks.
- **Errors are fixed messages.** Host errors carry a code and a short message;
  internal details go to the plugin log, not to the plugin.

Plugin output shown to agents (tool results) is framed as untrusted content
in the tool description, like the browser and database tools.

## 11. Gestures and agents

**Gesture-gated methods** run only within one second of the user pressing a
host-drawn control of that plugin (a `Button`, `IconButton`, `ListItem` or
`Link` that has not moved for 500 ms): `clipboard.readText`,
`clipboard.writeText` and `workspace.openExternal` (which also asks once per
new host, with "Always allow"). On the `web` tier the same rule applies to a
real click inside the editor page for the bridge's `socode.shell.openExternal`
and `socode.files.saveAs` (the page never learns the path); see
[ui.md](ui.md).

**Agents never approve.** `plugin_enable`, `plugin_install` and
`plugin_dev_load` in the CLI and in `monocode_plugins` return
`approval_required` with the fingerprint and the access list. The agent
shows that to the user; the user approves in the app or by typing the
command with `--approve spf1-…`. The MCP tools have no approve parameter.

**Mutating agent tools ask every time.** An `agentTools` entry without
`"readOnly": true` asks the user on each call, like `browser_eval`, with the
plugin name, tool name and arguments. A read-only tool runs without asking.
The user can turn off a plugin's tools per project.

## 12. Audit log

Every mutating host call is written to `<data>/Plugin Data/<key>/audit.log`
before it runs: time, method, a summary of params (paths, hosts, program
names; no file contents or secrets) and the outcome. If the audit write
fails, the call is refused. Installs, updates, approvals, disables and
uninstalls are written to `<data>/Plugins/audit.log`. Both logs rotate at
5 MiB, keeping one old file.

## 13. Later

- **Kill list** (with the marketplace): a signed list of plugin keys and
  content hashes, refreshed every 6 hours; a listed plugin is turned off and
  cannot be installed or rolled back to.
- **Signing**: catalog releases signed (minisign) over the content hash, so
  a plugin's publisher is authenticated, not only its transport.
- **Native sandbox**: an optional macOS Seatbelt profile for `native`
  plugins that declare they need no more than their capabilities.

## 14. What this does not protect against

- **A `native` plugin can do anything your account can**: read your files and
  keys, use the network, start programs. Its capabilities limit only what it
  asks SOCode to do. Install `native` plugins only from authors you trust;
  the consent screen says "Full access" for this reason.
- **An `mcpServers` or `languageServers` entry runs with the user's
  privileges**, which is why those points need the `native` tier.
- **A code-only update of a `native` plugin** runs without asking (§6).
- **QuickJS bugs** could let a `script` plugin reach another `script` plugin
  in the shared host process; they cannot reach the app process.
- **Side channels** (timing, CPU load) between plugins are not addressed.
