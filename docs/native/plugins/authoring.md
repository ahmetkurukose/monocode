# Plugins: authoring

How to write, run, test and ship a SOCode plugin, for people and for agents.
[design.md](design.md) is the contract; [manifest.md](manifest.md),
[host-api.md](host-api.md), [ui.md](ui.md) and [protocol.md](protocol.md) are
the references this guide points into.

All commands are subcommands of the app binary. In a terminal opened by
SOCode, `monocode-gpui` is on `PATH`; elsewhere, use the binary inside
`SOCode.app/Contents/MacOS/`. Every command takes `--json`; branch on
`error.code`, not on the message. Exit codes: `0` ok, `1` error, `2`
`plugin_invalid`, `3` `approval_required` or `approval_stale`, `4`
`check_failed`.

## 1. Pick a tier

Pick the lowest tier that does what you want. Each step up adds authority
the user has to approve and cost at run time.

| You want to… | Tier | Template |
|---|---|---|
| change colors (app, editor, terminal) | `data` | `theme` |
| add shortcuts or palette entries for built-in actions | `data` | `theme` (remove the theme) |
| give agents a skill | `data` | `theme` (remove the theme) |
| give agents an existing MCP server, or add a language server | `native` (no `main`: these start a program with your access) | `theme` (remove the theme, set `execution: "native"`) |
| edit a file type with a web app (a drawing, a diagram, a form) | `web` | `editor` |
| add commands, a panel, a mode, status items, agent tools or hooks, in JS/TS, with light work | `script` | `script` |
| reuse a Go or Rust codebase, keep large caches, call cloud CLIs, do heavy work | `native` | `native-go` |

Rules of thumb:

- `script` is the default for code. It starts in milliseconds, costs a few
  MiB, and its access is enforced to the paths, hosts and programs you list.
- Choose `native` when you need a real runtime: informers, big in-memory
  indexes, existing Go or Rust code, CPU-heavy work. QuickJS has no JIT and
  is 20–50 times slower than V8 on hot loops.
- A Node program is a valid `native` plugin (`"runtime": "node"`), but the
  user must have Node, and each process costs 30–50 MiB. Prefer Go or Rust.
- `web` is only for custom editors. Panels and modes are declarative.

## 2. Scaffold

```
monocode-gpui plugin create <dir> --template theme|editor|script|native-go [--id <id>] [--name <name>]
```

- Writes only into an empty folder (a `.git` folder is allowed) and never
  overwrites a file.
- The id defaults to the folder name. There is no `--publisher`: the
  publisher is `local` for a folder and the Git owner once installed from Git.
- Every template ships a `.gitattributes` with `* -text` (so the content hash
  is the same on every OS), a `.gitignore` (`node_modules/`, `.socode/`), a
  README and a passing test. Built output (`dist/`, `bin/`) is not ignored:
  the bundle or binaries are what the host runs, so they are committed.
- After writing, it validates the folder and prints the access the plugin
  would get, then `Next: monocode-gpui plugin dev load <dir>`.

`monocode-gpui plugin types <dir>` writes `.socode/types/` (host, UI, testing
`.d.ts` files and a `tsconfig.json` to extend), matching the installed app.
Run it again after updating SOCode.

### Layouts

`theme`:

```
dracula/
  socode-plugin.json        execution: data, contributes.themes
  themes/dracula.json       app palette, syntax colors, terminal colors
  README.md
```

`editor`:

```
excalidraw/
  socode-plugin.json        execution: web, customEditors + newFiles
  editor/index.html         the page; loads ./app.js
  editor/app.js             your bundled web app
  templates/empty.excalidraw
  images/tab-icon.png
```

`script`:

```
my-plugin/
  socode-plugin.json        execution: script, main: dist/main.js
  src/main.ts               activate(socode)
  src/views/panel.tsx       declarative view
  src/main.test.ts          mountWorker / mountView tests
  build.mjs                 esbuild config
  package.json              devDependencies only: esbuild, typescript, @socode/plugin
  tsconfig.json             extends .socode/types/tsconfig.json
  dist/main.js              the committed bundle
```

`native-go`:

```
launchpad/
  socode-plugin.json        execution: native, main: { "darwin-arm64": "bin/…", … }
  cmd/plugin/main.go        socode.Run(func(h *socode.Host) error { … })
  internal/…                your code
  views/                    view builders (Go structs → UI tree)
  Makefile                  build per target into bin/
  bin/                      built binaries (committed for local use; release assets for the catalog)
  plugin_test.go            sockettest host tests
```

## 3. SDKs and building

### TypeScript (`script`)

- `@socode/plugin` holds the types and a small runtime: the JSX factory,
  atoms, the `stream` helpers and log batching. It is generated from the host
  API spec, so its version follows the app's `pluginApi`.
- The host does not transpile. You bundle `src/main.ts` into one ES module
  with esbuild; Node is needed on your machine only, never on the user's.

```js
// build.mjs
import { build } from "esbuild";
await build({
  entryPoints: ["src/main.ts"],
  bundle: true,
  format: "esm",
  platform: "neutral",
  target: "es2023",
  jsx: "automatic",
  jsxImportSource: "@socode/plugin",
  outfile: "dist/main.js",
});
```

- QuickJS has no `fs`, `net`, `process`, timers beyond `setTimeout` and
  `setInterval`, or DOM. Use host methods (`socode.fs.read`,
  `socode.net.fetch`, `socode.process.run`), which check your capabilities.
  npm packages that need Node built-ins will not load; pure JS packages
  bundle fine.
- Bundle size limit is 1 MiB, in one file: the host does not resolve
  imports, so bundle everything into `main`. A plain ES module written by
  hand works too ([hello-script](../../../examples/plugins/hello-script)).
- `activate` (the default export, or an export named `activate`) registers
  handlers; registering after it returns is an error. `deactivate`, if
  exported, runs on shutdown. Each host method is
  `socode.<namespace>.<method>(params)` returning a promise
  (`socode.storage.get({ key })`); a refused call rejects with a
  `SocodeError` carrying `code`. `socode.settings.values`, `socode.plugin`,
  `socode.theme` and `socode.locale` come from `init`. `console.*` writes to
  the plugin's log.
- Entry point:

```ts
import type { Socode } from "@socode/plugin";

export default function activate(socode: Socode) {
  socode.commands.handle("hello.ping", async () => "pong");
  socode.views.handle("panel", () => import("./views/panel.tsx"));
}
```

### Go (`native`)

- `socode-plugin-go` implements the protocol (framing, handshake, cancel,
  streams with 16 ms batching) and typed host calls, generated from the same
  spec as the TypeScript types.
- Build per target with `GOOS`/`GOARCH` into `bin/`; the manifest maps
  targets to paths. A missing target means the plugin shows "Not available
  for this Mac" on that machine.

```go
func main() {
    socode.Run(func(h *socode.Host) error {
        h.Command("release.start", startRelease)
        h.View("launchpad", launchpadView)
        h.Tool("pod_logs", podLogs)
        return nil
    })
}
```

- stdout is the protocol. Write logs to stderr or with `h.Log`; anything
  else on stdout kills the plugin with a protocol error.

## 4. Develop

```
monocode-gpui plugin dev load <dir> [--approve spf1-…]
monocode-gpui plugin dev watch <dir> [--check] [--shot <out-dir> [--view <id>]] [--approve spf1-…]
monocode-gpui plugin dev reload [<dir>]
monocode-gpui plugin dev unload <dir>
```

Today `dev watch <dir>` runs without `--check`, `--shot` and `--approve`
(they come with views, P3), and `dev load`, `dev reload` and `dev unload`
are `dev add`, a save, and `dev remove`. These commands, `logs`, `restart`
and `dev emit` talk to the running app through a loopback port it
announces in `plugin-dev.json` in its data folder (readable by the user
alone, with a token); without a running app they fail with
`app_not_running`. Commands that change plugins (`install`, `enable`,
`disable`, `uninstall`, `dev add`/`remove`) make a running app reload at
once.

- `dev load` adds the folder to Settings → Plugins → Development folders.
  The first load asks the user to trust the folder (§7 of
  [security.md](security.md)); later code edits run without asking.
- `dev watch` loads the folder and prints NDJSON events until stopped. It is
  built to run in a background terminal an agent reads.

| Event | Fields | Meaning |
|---|---|---|
| `loaded` | `key`, `tier`, `contributions` | the plugin is registered |
| `reloaded` | `key`, `revision`, `changed` (files) | a save was picked up and applied |
| `log` | `key`, `level`, `source` (`worker`, `view:<id>`, `web`), `message`, `location` | a log line, with `file:line:col` when known |
| `status` | `key`, `state` (`running`, `stopped`, `errored`, `restarting`), `reason` | the process changed state |
| `check` | `ok`, `views` (text summaries), `refusals`, `errors` | `--check` ran after a reload |
| `shot` | `path`, `view` | `--shot` wrote a PNG |
| `approval` | `fingerprint`, `added` (access), `command` | a save added access; run `command` after the user agrees |
| `invalid` | `errors` (path + message) | the manifest or a file failed validation; the last good version stays loaded |
| `unloaded` | `key` | the folder was unloaded or the watch stopped |

- The watcher uses `fs_watch` in the app process and ignores `.socode/`,
  `node_modules/`, `.git/` and OS files.
- **What a reload does:**
  - `data`: colors, keybindings and templates are re-read; open views repaint.
  - `web`: open editor tabs reload their page; the document stays in the host
    and is sent again.
  - `script` and `native`: the process restarts; views keep their last tree
    on screen until the new process renders, and atoms marked `persist`
    survive.
  - A save that fails to load keeps the last good version and prints
    `invalid` or a `log` with the location.
  - A save that adds access prints `approval` and keeps the old access until
    the user approves.

Other development commands:

```
monocode-gpui plugin logs <key|dir> [--lines N] [--follow]                # works today
monocode-gpui plugin restart <key|dir>                                    # works today
monocode-gpui plugin open <key|dir> [--mode <id> | --panel <id> | --editor <file>]
monocode-gpui plugin dev emit <key|dir> <event> --data '<json>'        # fake an event (works today; the plugin must subscribe and hold its capability)
monocode-gpui plugin dev request <key|dir> <name> --data '<json>'      # call a handler as a view would
monocode-gpui plugin dev hook <key|dir> <hook> --data '<json>'         # run the hook chain, print the decision
monocode-gpui plugin dev tool <key|dir> <tool> --data '<json>'         # call an agent tool as an agent would
```

## 5. See what you drew

```
monocode-gpui plugin check [<dir>] [--view <id>] [--scenario <name>]
monocode-gpui plugin shot <key|dir> [--mode <id> | --panel <id> | --editor <file>] [--theme dark|light] [--width W] [--height H] [--out <file>]
```

- `check` validates the folder, starts the plugin against a mock host,
  renders each view once per scenario, and prints a **text summary** of what
  rendered: headings, buttons, tables with their column names and row
  counts, log views with their line counts, empty states, and every prop the
  host dropped or call it refused, with `file:line`. It needs no window.
- Scenarios live next to a view as `<view>.check.ts` (or `check.go` in Go):
  named fixtures of host answers (`{"agents.list": {...}}`) and stream
  contents.
- `shot` draws the view with the real GPUI renderer offscreen and writes a
  PNG. Use it when the text summary looks right but layout may not:
  overflow, alignment, truncation. It is slower than `check`; agents should
  run `check` on every save and `shot` when in doubt.

## 6. Test

```
monocode-gpui plugin test [<dir>]
```

- TypeScript: runs `*.test.ts` with the plugin's own test runner if
  `package.json` names one (`vitest`, `node --test`), otherwise with the
  built-in runner. Go: `go test ./...`.
- `@socode/plugin/testing` and `socode-plugin-go/sockettest` provide:
  - `mockHost({ capabilities, results, storage, settings, secrets })`: a host
    that validates every call against the **real** host API spec, refuses
    calls the listed capabilities do not allow, refuses gesture-gated calls
    without a press, and records every refusal in `refusals` even when your
    code caught the error.
  - `mountWorker(main, host)`: runs `activate`, with `command`, `emit`
    (payload checked against the event schema), `request`, `tool`,
    `hooks.fire` (returns the decision), `logs`, `deactivate`.
  - `mountView(view, host)`: renders a view with the host's own tree parser
    and edit protocol; `find` / `findAll` by type, text, label or test id;
    `press`, `type`, `toggle`, `select`, `sortBy`, `selectRows`, `scrollTo`;
    `summary()` (the same text as `check`) and `tree()`.
  - `stream(id)`: what a view's `LogView` or `Table` received.
- Tests that pass against the mock host pass against the app: both use the
  same spec and parser.

## 7. Validate and inspect

```
monocode-gpui plugin validate <dir | socode-plugin.json>
monocode-gpui plugin inspect <dir>
```

- `validate` never runs code. It checks unknown keys, size and file limits,
  contributions above the tier, `engines.socode` lower than the newest field
  used, files that do not exist, native targets that are missing, and host
  method names written as string literals in the bundle against the spec
  (an unknown method is an error; one newer than `engines.socode` is a
  warning).
- `inspect` prints contributions, requested access, the content hash and the
  fingerprint the user would approve.

## 8. Install and publish

```
monocode-gpui plugin install <dir | git-url | owner/repo[@ref]> [--ref <ref>] [--approve spf1-…]
monocode-gpui plugin update <key | --all>
monocode-gpui plugin uninstall <key>
monocode-gpui plugin enable <key> [--approve spf1-…]
monocode-gpui plugin disable <key>
monocode-gpui plugin list
```

- Git installs accept `https` and `ssh` URLs only, pin the resolved commit,
  and use your own Git credentials. Tokens inside URLs are refused.
- To publish today: validate, commit the built bundle or binaries, bump
  `version`, tag `v<version>`, push. Anyone can install with
  `owner/repo@v<version>`.
- With the marketplace (later): `monocode-gpui plugin release-entry <dir>`
  prints the catalog entry for `HEAD` (version, commit, content hash, tier,
  minimum SOCode, capabilities, contribution summary, native assets with
  SHA-256) to add to the catalog by pull request.
- Publish only when the user asks: it uses their Git identity.

## 9. Approval for agents

Agents can do every step above except approve.

1. `plugin_dev_load`, `plugin_install` or `plugin_enable` returns
   `approval_required` with `fingerprint` (`spf1-…`), `access` (one line per
   item, as the consent screen shows it) and `command` (the CLI command with
   `--approve` filled in).
2. The agent shows the access list to the user, and asks them to approve in
   the app or to run the command themselves.
3. If the plugin changed in between, the approval fails with
   `approval_stale` and the new access list.

Never pass a fingerprint the user has not seen, and never type an approval
command on the user's behalf.

## 10. MCP tools (`monocode_plugins`)

Served today by `monocode-gpui plugins-mcp`: `plugin_list`,
`plugin_create`, `plugin_validate`, `plugin_inspect`, `plugin_dev_load`,
`plugin_dev_reload`, `plugin_dev_unload`, `plugin_logs`, `plugin_status`,
`plugin_emit`, `plugin_install`, `plugin_enable`, `plugin_disable`. The
others (`plugin_check`, `plugin_shot`, `plugin_test`, `plugin_request`,
`plugin_hook`) come with views and hooks (P3–P4).

The same actions for agents, on the `monocode_plugins` MCP server SOCode
gives every session. Paths may be a folder or a plugin key.

| Tool | Params | Returns |
|---|---|---|
| `plugin_list` | — | installed and development plugins with state, tier, version |
| `plugin_create` | `dir`, `template`, `id?`, `name?` | files written, validation, access |
| `plugin_validate` | `path` | errors and warnings |
| `plugin_inspect` | `path` | contributions, access, content hash, fingerprint |
| `plugin_dev_load` | `dir` | `loaded`, or `approval_required` |
| `plugin_dev_reload` | `path` | `reloaded` or the load errors |
| `plugin_dev_unload` | `path` | — |
| `plugin_logs` | `path`, `lines?` (default 200), `since?` | log lines with source and location |
| `plugin_status` | `path` | state, last error, memory, response times, missed deadlines |
| `plugin_check` | `path`, `view?`, `scenario?` | text summaries, refusals, errors |
| `plugin_shot` | `path`, `target` (`mode:<id>`, `panel:<id>`, `editor:<file>`), `theme?`, `width?`, `height?` | PNG path |
| `plugin_test` | `path` | pass/fail per test with output |
| `plugin_emit` | `path`, `event`, `data` | delivery result |
| `plugin_request` | `path`, `name`, `data` | handler result |
| `plugin_hook` | `path`, `hook`, `data` | chain decision |
| `plugin_install` | `source`, `ref?` | installed, or `approval_required` |
| `plugin_enable` / `plugin_disable` | `key` | new state, or `approval_required` |

The tools that run code (`plugin_emit`, `plugin_request`, `plugin_hook`) only
work on approved plugins. `plugin_shot` writes into the session's project
folder. There is no tool that approves.

## 11. The `socode-plugin-authoring` skill

- A short stub skill is installed for Claude Code and Codex when the user
  turns on plugin authoring in Settings → Plugins. Its description triggers
  on "make, change, fix or ship a SOCode plugin" and on folders containing
  `socode-plugin.json`.
- The stub only says how to find the binary and to fetch the guide:
  `monocode-gpui plugin guide` (or the MCP resource
  `socode://plugins/guide`). The guide is served by the running app, so it
  always matches its version.
- The guide is short: the tier table (§1), the agent loop (§12), approval
  rules (§9), gotchas, and a "read when…" list of references
  (`monocode-gpui plugin guide --reference manifest|host-api|ui|protocol|testing|cli`).
- The references for manifest, host API, UI components, protocol, CLI and
  testing are generated from the source (the manifest schema, the host API
  spec, the component catalog, the CLI definitions), and CI fails when a
  generated reference is stale. Only the guide and the recipes are written
  by hand.

## 12. The agent loop

1. Read the guide; pick the tier and template from §1.
2. `plugin_create`, then implement.
3. Start `monocode-gpui plugin dev watch <dir> --check` in a background
   terminal and keep reading it.
4. On `approval`: stop and show the user the access; continue after they
   approve.
5. On each `reloaded` + `check`: read the text summary; fix errors,
   refusals and anything that does not match the intent. Call `plugin_shot`
   when layout matters, and look at the image.
6. Write tests with the mock host for commands, tools and hooks;
   `plugin_test` until green.
7. `plugin_validate`, then report to the user what the plugin does and what
   access it asks for. Publish only if asked.
