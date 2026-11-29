# Plugins: architecture

This page describes where each part of the plugin system lives, which process
it runs in, how a plugin moves through its lifecycle, and why the budgets have
the values they have. The contract is [design.md](design.md); this page must
agree with it.

## 1. Components

| Component | Where | Does |
|---|---|---|
| `socode-plugins` | `crates/socode-plugins` (lib `socode_plugins`) | Pure logic with no GPUI, CEF or SQLite: manifest types and strict parsing, the contribution table, tier rules, content hashing, consent fingerprint and access growth, lockfile, install staging, protocol types (envelope, error codes, framing), the host API spec table. Unit-tested on its own. |
| `PluginService` | `monocode-core` (`plugins` module) | UI-free service and single owner of plugin state: discovery, consent state, the reconciled set of approved contributions, worker supervision, routing of protocol messages, the host API gate and handlers, audit log. |
| GPUI side | `monocode-gpui` (`plugins` module, plus thin hooks) | Settings → Plugins, consent and review screens, the declarative tree renderer, streams drawn as `LogView`/`Terminal`, applying `data` contributions (palettes, keymap), registering into `code_shell` registries. |
| `plugin-host` | `monocode-gpui plugin-host` subcommand, dispatched in `main.rs` like `code-mcp` | One process that runs every `script` plugin: one thread and one `rquickjs` runtime per plugin, speaking the protocol to `PluginService` over stdio. |
| Native runner | `PluginService`, using `monocode_core::process` | Starts a `native` plugin's executable with `posix_spawn` (never `fork`, the process hosts Chromium), environment allowlist, stdio protocol. |
| Web tier | `monocode-cef` + GPUI file pane | One CEF page per open custom editor on `socode-plugin://<key>/`, own request context per plugin, network blocked, document bridge. |
| CLI | `monocode-gpui plugin <command>` | Authoring and management commands; talks to a running app over the same loopback pattern as the MCP bridges, or works offline for `validate`, `inspect`, `create`. |
| `monocode_plugins` MCP bridge | `monocode-core` | Authoring tools for agents and the tools plugins contribute (`agentTools`). Same loopback-plus-token pattern as `monocode_code`. |

The split follows the existing rule in [code.md](../code.md): new code lives in
its own modules; `shell.rs`, `file_editor.rs` and `settings` get thin hooks.

## 2. Processes and memory

```
SOCode app process ─────────────────────────────────────────────────────────
 │  Rust only. No plugin code runs here.
 │
 │  PluginService (monocode-core, background threads)
 │    discovery · consent · registries · gate · routing · supervision
 │        │  async_channel
 │        ▼
 │  GPUI main thread
 │    palettes/keymap from data plugins · plugin trees · streams · consent UI
 │
 ├── CEF renderer process ── one per open web editor tab, ends with the tab
 │
 ├── plugin-host process ── started by the first script plugin, exits when empty
 │      thread "plugin:local.todo"     QuickJS runtime  (64 MiB cap)
 │      thread "plugin:cagdas.stats"   QuickJS runtime  (64 MiB cap)
 │
 └── native plugin processes ── one per native plugin, started on first need
        cagdas.launchpad   (Go binary, own address space)
```

Why this shape:

- **Memory safety of the app.** QuickJS is C. Running it in the app would put
  every plugin's bugs in the same address space as the editor, the terminal
  and Chromium. In `plugin-host`, a heap corruption kills only that process.
- **Memory cost.** A QuickJS runtime with a bundled plugin is a few MB; a
  thread is cheap. One shared `plugin-host` costs one process for any number
  of `script` plugins. Node would cost 30–50 MB per process, so it is never
  the default.
- **Isolation where it is needed.** `native` plugins are arbitrary programs;
  they get their own process so a crash or a leak is theirs alone.
- **Web pages only while visible.** A CEF renderer is tens of MB. It exists
  only for an open custom-editor tab.

## 3. Plugin lifecycle

Each plugin has one state in `PluginService`:

```
             ┌──────────── disabled ◄──────────── (user disables, any state)
             │                 │ user enables
             ▼                 ▼
discovered ──► pending ──► approved ──► starting ──► running ──► idle-stopped
  (manifest      (consent     (contributions   (spawn,     (ready)        │
   parsed)        missing or   reconciled)      init)                     │
                  stale)                          │   crash / timeout     │
                                                  ▼                       │
                                               restarting ──(3 failures)──► errored
                                                  │                       │
                                                  └──────► starting ◄─────┘ (next trigger)
```

| State | Meaning | Contributions active |
|---|---|---|
| `discovered` | Manifest found and parsed; not yet checked against consent. Transient. | none |
| `pending` | No consent, or the stored fingerprint no longer matches. Shown as "Needs review". | none |
| `approved` | Consent matches. `data` contributions (themes, keybindings, skills, MCP servers) apply here; `data` and `web` plugins stay in this state. | all |
| `starting` | Worker spawned, waiting for `ready` (10 s). | all; calls queue |
| `running` | Worker answered `ready`. | all |
| `idle-stopped` | Worker stopped after 5 minutes without a call. The next trigger starts it again. | all |
| `restarting` | Worker exited unexpectedly; waiting out the backoff. | all; calls fail with `unavailable` |
| `errored` | 3 restarts failed. Stays until the user restarts it or its files change. | declarative ones (commands stay listed but fail) |
| `disabled` | User turned it off. | none |

`invalid` is not a state: a manifest that fails parsing is listed on the
Plugins page with its error and never enters the machine.

### Activation triggers

A worker (`script` or `native`) starts on the first of:

- a command it handles is invoked;
- an event it subscribed to fires;
- one of its views (mode, panel, settings page) is opened;
- an agent calls one of its `agentTools`;
- it is resident (below) and has just been approved.

Nothing starts at app launch except resident plugins, and even those start
after the first window is drawn.

### Residency

| Plugin | Rule |
|---|---|
| Has `hooks` | Resident: started after approval, never idle-stopped. A hook cannot wait for a cold start inside a 200 ms budget. |
| Has an open mode | Stays running while the app runs, even when the mode is hidden, so an informer-style cache stays warm. The mode's settings offer "stop when hidden", which applies the normal idle rule. |
| Has `statusItems` | Resident while any of its status items is shown. |
| Everything else | Stopped after 5 minutes without a call. The idle clock does not count time the Mac was asleep. |

### Supervision

- A worker that exits without being asked to restarts after 0.5 s, then 2 s,
  then 5 s. The fourth failure moves it to `errored`. A worker that ran
  cleanly for 5 minutes resets the count.
- `starting` has a 10 s deadline for `ready`; missing it counts as a failure.
- Before each start, `PluginService` re-checks consent and, for installed
  plugins, re-hashes the install folder. A mismatch moves the plugin to
  `pending` instead of starting it.
- On `ready`, the registered handlers are compared with the manifest. A
  handler the manifest does not declare kills the worker and counts as a
  failure.
- On app quit, workers get `shutdown` and 2 s to exit, then `SIGKILL`.
- A crash of `plugin-host` restarts the process and moves each of its plugins
  through `restarting` separately, so one plugin crashing the host repeatedly
  is the one that ends in `errored`.

### Limits inside `plugin-host`

| Limit | Value | Mechanism |
|---|---|---|
| Heap per runtime | 64 MiB default, up to 256 MiB if the manifest asks (`limits.memoryMiB`) | `Runtime::set_memory_limit` |
| Stack per runtime | 1 MiB | `Runtime::set_max_stack_size` |
| CPU per call | 250 ms of uninterrupted JS | `Runtime::set_interrupt_handler` checks a deadline set when a call enters JS; awaiting a host method ends the slice |
| Pending messages per plugin | 256 | further sends are refused with `rate_limited` |

An interrupted call fails with `timeout`; a plugin interrupted three times in
a minute is restarted. Out-of-memory in a runtime terminates that runtime
only.

## 4. Threads and data flow

The GPUI main thread never reads a pipe, parses a message or waits on a
plugin.

```
 worker                    PluginService (background)               GPUI main thread
 ──────                    ───────────────────────────               ────────────────
 stdout ──frames──► reader thread ─► parse + validate envelope
                                    ─► route: res → pending call
                                             req → gate → handler
                                             ui.* / stream.* ─► per-view inbox
                                                                     │ async_channel
                                                                     ▼
                                                    PluginView entity: keep latest
                                                    revision, apply once per frame,
                                                    cx.notify()
 stdin ◄──frames── writer thread ◄─ outbound queue ◄─ ui.event / host results
```

- One reader and one writer thread per worker connection. The reader parses
  JSON off the main thread and drops anything over the size limits before
  allocating a tree.
- UI messages are validated (schema, node and depth limits) on the background
  side. The main thread receives a ready-to-draw tree or patch.
- When several renders arrive within a frame, only the latest revision is
  kept. Older revisions are dropped and acknowledged as superseded.
- Streams append to a host-owned ring buffer on the background side; the view
  reads a snapshot of the visible range when it draws.
- Host method handlers that touch UI state (opening a tab, focusing a
  terminal) are posted to the main thread with `cx.spawn` and answered when
  done; handlers that do not (storage, secrets, fs) run on background threads.

## 5. Registering contributions

Contributions are not registered and unregistered one by one. After any
change (install, enable, disable, consent, file change in a development
folder), `PluginService` rebuilds the full set of approved contributions and
the GPUI side reconciles each registry against it:

| Contribution | Registry it reconciles into |
|---|---|
| `commands` | `code_shell::commands::register_commands` (one scope per plugin) |
| search modes (later) | `code_shell::commands::register_mode` |
| `statusItems` | `code_shell::chips::register` / `unregister` |
| `panels` (right panel) | `code_shell::panel_tabs::show` / `remove` |
| `panels` (dock) | `code_shell::dock::add_tab` |
| `settings` | `code_shell::settings::register` |
| worker processes | `code_shell::processes::register_with_stop` |
| `themes` | the palette table read by `settings/palettes.rs` and `theme.rs`, and the syntax palette next to `editor-palettes.json` |
| `keybindings` | the keymap rebuilt by `settings/keymap.rs` |
| `skills`, `mcpServers` | `monocode_core::skills` discovery and the provider launch configuration |
| `modes` | the mode list; pinned slots are stored by plugin key |

Each registry keys its entries by `plugin:<key>/<id>`. Reconciling removes
entries whose plugin is gone, adds new ones and replaces changed ones, so a
reload in a development folder is the same code path as an uninstall followed
by an install. A contribution that fails to load drops only that
contribution, with the error on the plugin's card; the plugin's other
contributions stay.

## 6. Performance budget, explained

| Path | Budget | Why this number |
|---|---|---|
| App startup | read the lockfile and cached `data` contributions; start no process | Startup is the cost every user pays every time. Parsed `data` contributions are cached per content hash, so a theme costs a file read, not a parse. |
| Keystroke in the editor | never waits | Typing latency is the one thing a plugin must never be able to affect. Completion and hover are requests whose late answers are dropped. |
| `editor.save.before` | 200 ms per plugin | Long enough for a formatter on a large file in a warm worker; short enough that ⌘S still feels immediate. |
| `agent.*.before` hooks | 500 ms per plugin | An agent tool call already takes seconds; half a second of policy check is invisible there, but a hung plugin must not stall the agent. |
| Command invocation | 30 s | Commands are user-initiated and may do real work (a release step). Longer work should report progress through a stream or status item. |
| UI tree apply | once per frame | GPUI draws at display refresh; applying more often than that is wasted work. |
| Hidden views | nothing drawn | A hidden Launchpad mode can receive thousands of pod and log updates a minute; drawing them would cost the visible mode its frames. |
| Log stream ring | 100 000 lines | About 10–20 MB of text, enough for an incident's worth of logs; the view draws only visible rows, so the size does not affect frame time. |
| Message size and rate | 64 KiB request, 1 MiB result, 2 MiB/s, 500 msg/s | Protects the reader thread and the main thread's apply step from a runaway plugin while leaving room for a busy log stream batched every 16 ms. |
| UI tree size | 5 000 nodes, depth 64, 512 KiB | A tree is for structure. Anything larger belongs in a `Table`, `LogView` or `Tree` data source, which the host virtualizes. |
| QuickJS call slice | 250 ms CPU | A plugin computing that long without awaiting is a bug or a loop; the interrupt keeps the plugin's thread available for its other calls. |

Each plugin's card in Settings → Plugins shows its memory (process RSS for
`native`, runtime heap for `script`), average and slowest response time, and
the number of missed hook deadlines, so a slow plugin is identified by name.
