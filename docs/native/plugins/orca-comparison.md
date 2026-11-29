# Plugins: what we took from Orca

Orca (`stablyai/orca`, checked out at `~/Dev/_ext/orca`) is an Electron IDE
for coding agents with a full plugin system. SOCode's design was made after
reading its plugin code (`src/{main,shared}/plugins/`, about 900 files) and its
authoring guides (`skill-guides/orca-plugin-authoring/`). This page records
what we copy, what we change and what we leave out, and why.
[design.md](design.md) is the contract.

## 1. Taken as is

| Orca idea | Where in Orca | Why we keep it |
|---|---|---|
| **Execution ladder** (`data < declarative < sandboxed-ui < trusted-worker`): a plugin declares one, validation refuses contributions above it | `shared/plugins/contributions/plugin-execution-profile.ts` | One axis decides authority, consent wording and runtime. Ours is `data < web < script < native`. |
| **Contribution policy table**: one table lists every point with its minimum tier and whether approval binds to file contents | `shared/plugins/contributions/plugin-contribution-points.ts` | Validation, consent, update growth and docs all iterate it, so a new point cannot skip consent. |
| **Reserved contribution keys** that must be empty until built | same | Lets a point ship later as an additive change. |
| **Fingerprint consent**: approval is a hash of tier, capabilities, authority-bearing contributions and code; the approval must name the fingerprint shown | `shared/plugins/approval/plugin-consent-fingerprint.ts` | "Approve what you reviewed": no race between screen and click. |
| **Access growth on update**: only new access asks again; a changed source repository always asks | `shared/plugins/approval/plugin-update-access-growth.ts` | Updates stay quiet when nothing new is asked, and loud when it is. |
| **Dev folders bind their real path, not their bytes** | `main/plugins/discovery/plugin-discovery.ts` | Saving code does not prompt; one approved folder never approves another. |
| **Content-addressed installs**: `<key>/<hash>/`, a `current` pointer, provenance written before the pointer moves, rehash after copy, one rollback version | `main/plugins/installation/plugin-install-staging.ts`, `plugin-install-publication.ts` | Crash-safe installs and trivial rollback. |
| **Tree hash**: SHA-256 over sorted, length-framed paths and contents with a domain tag; byte-wise sort | `shared/plugins/artifacts/plugin-content-hash.ts` | Same hash on every machine; names the install folder. |
| **Publisher derived from the source**, reserved publishers only from the official catalog | `shared/plugins/installation/plugin-publisher-derivation.ts` | A manifest cannot claim to be someone else. |
| **`since` on every manifest field** and an enforced `engines` floor at authoring time | `shared/plugins/manifest/plugin-engine-floor.ts` | An older app can say "needs version x" instead of failing to parse. |
| **Strict parsing** (unknown keys refused) | `plugin-manifest.ts` (v2 `.strict()`) | Unknown keys must not smuggle in behavior. We use `deny_unknown_fields`. |
| **One RPC envelope** (`req / res / evt / cancel`), per-direction ids, closed error codes with `retryable`, cancellation both ways | `shared/plugins/frames/plugin-protocol.ts` | Small, debuggable, maps to serde enums. |
| **Host API spec table** as the single source (capability, surfaces, mutation, gesture, `since`, schemas); gate, typings and docs generated from it | `shared/plugins/workers/plugin-host-api.ts` | Docs and SDKs cannot drift from the gate. |
| **Re-check approval before each side effect** (`assertActive`) and **audit before mutate, fail closed** | `main/plugins/workers/host-api/plugin-host-methods.ts` | A revocation during an awaited call takes effect. |
| **Supervision**: ready handshake, 3 restarts with backoff then `errored`, idle reap, resident workers only for hooks | `main/plugins/workers/worker-supervision/` | Proven policy; we keep the numbers. |
| **Undeclared handler kills the worker** | `plugin-worker-controller.ts` | The manifest stays the truth about what a plugin does. |
| **Hooks as an ordered chain** with deadlines, only declared fields mutable, fail-open by default with opt-in `onError: "deny"` | `shared/plugins/workers/plugin-hook-chain.ts` | Lets plugins steer agents without risking a stuck app. |
| **Declarative UI tree** `{type, key, props, children}` with `{$callback}` placeholders, plain-JSON props, closed versioned component catalog, per-component schemas, "degrade, don't refuse" | `shared/plugins/declarative/` | GPUI can draw it directly; forward compatible. We shorten the placeholder to `{$cb}`. |
| **Revision-bound callbacks with acks**: an event names the revision on screen | `declarative/runtime/declarative-renderer.ts` | The user's click cannot run a handler from a render they never saw. |
| **`$edit` controlled-input protocol**: the host owns input values, a plugin's value applies only after it has seen the latest edit | `renderer/.../plugin-declarative-host-value.ts` | Typing never waits for a plugin and never jumps back. |
| **Host-owned heavy widgets** with data-only props (virtualized table, lazy tree, relative time, markdown, code view) | `renderer/src/components/plugins/declarative/` | Small plugin code and traffic. |
| **Semantic styling only** (`tone`, `size`, `gap`, `variant`) | same | Native theming for free. |
| **Gesture grants from host-drawn controls** with a 500 ms "has not moved" rule | `plugin-declarative-gesture-stability.ts` | A plugin cannot slide a button under the pointer. |
| **Document bridge for custom editors**: the host owns buffer, dirty state and save; edits carry `baseVersion`, stale ones get `conflict` | `shared/plugins/frames/plugin-custom-editor-bridge.ts` | Save, ⌘S and outside changes behave the same in every editor. |
| **Mock host validated against the real spec, recording refusals** | `shared/plugins/declarative/testing/testing-host.ts` | Tests that pass are trustworthy. |
| **Headless `check` with a text summary**, and `shot` for pixels | `cli/plugins/authoring/plugin-panel-check-script.ts`, `main/plugins/view/` | Agents can verify UI without vision. |
| **`dev watch` NDJSON** for a background terminal, including an `approval` event that never self-approves | `cli/plugins/dev-watch/` | The best agent authoring loop we have seen. |
| **Stub skill plus a guide served by the app for its own version**; references generated from the source with a CI staleness check | `skills/orca-plugin-authoring/SKILL.md`, `config/scripts/skills/bundle-generation/` | Agents read docs literally; generated docs cannot rot. |
| **Errors carry the next step** (the exact re-run command with `--approve`) | `cli/plugins/plugin-approval-rerun.ts` | Agents recover without guessing. |
| **Consent drawn on chrome plugins cannot theme**; update review shows only what is new | `renderer/.../review/PluginInstallConsent.tsx`, `PluginUpdateReview.tsx` | The decision surface cannot be restyled by the thing being decided on. |

## 2. Changed

| Orca | SOCode | Why |
|---|---|---|
| A trusted worker is a Node child process per plugin (`child_process.fork`), 30–50 MiB each | `script` plugins share one `plugin-host` process: one QuickJS runtime and thread each, a few MiB, memory cap and CPU deadline | Memory and startup. The user's first rule is no slowdown and low memory; most plugin code is light. |
| Capabilities are advisory against the worker: it can use `fs`, `net` and `child_process` directly | For `script`, capabilities are enforced with scopes (paths, hosts, programs): QuickJS has no I/O except host methods | We can make the promise real for the tier most plugins use. Orca's schema left room for scopes but never built them. |
| `native` access does not exist; the trusted worker is always Node | `native` runs any executable (Go, Rust, Node…) with the same protocol, shown as "Full access" | Launchpad is 19 000 lines of Go; real plugins reuse real codebases. |
| Every components panel runs in a hidden Chromium guest just to evaluate JS | Views are rendered by the plugin's own worker (`script` or `native`) and sent as trees; no Chromium for panels | One renderer process per panel is too much memory for a native app. |
| Every render sends the full tree | First render whole, then keyed patches; logs and table rows flow as host-owned streams, never inside the tree | A pod list changing every second and 100 000 log lines must not resend everything. |
| No streaming primitive; long output is polled | `stream.open / data / end / cancel`, batched in 16 ms windows by the SDKs | Logs, terminals and live tables. |
| HTML panels in isolated webviews, plus a srcdoc iframe fallback | HTML only for `web` custom editors, in CEF with a per-plugin request context and no network; panels are always declarative | Panels draw natively and match the theme; HTML stays where it is unavoidable. |
| Right sidebar panels are the biggest UI surface | Adds `modes` (a whole app area, pinned by the user to ⌃1–⌃4), plus right panel, dock and title-tab panels | The Launchpad GUI is an app, not a panel. |
| `agentHarnesses`, `skills`, `mcpServers` reserved, not built | `skills`, `mcpServers` (P0) and `agentTools`, agent `hooks` (P4) built | SOCode is an agent environment; this is where plugins pay off most. |
| Agent hooks only for Claude Code's tool events | Hooks run in SOCode's own permission path (`--permission-prompt-tool stdio`) for every provider that supports it | We already sit between agent and tool. |
| Worker env from an allowlist only | Allowlist plus variables the manifest lists in `env`, shown on consent | Launchpad needs `KUBECONFIG`; other plugins should not see shell tokens. |
| Host transpiles TS/TSX with sucrase; no build step | Authors bundle with esbuild (Node on the author's machine only) | Adds no transpiler to the app. We may add an in-app transpiler (oxc) later. |
| Plugin id format `<publisher>.<id>`, catalog-first | Same keys; local folder and Git first, catalog later as one more source | One author today, public marketplace later, no format change. |
| Keybinding conflicts between plugins disable all of them | Plugin keybindings live in the plugin view's key context; conflicts in a shared context go to the first installed, the other is reported | Friendlier; most plugin keys are scoped anyway. |
| Whole-tree rehash before every worker spawn | Hash once at install; the install folder is read-only to the app; rehash on spawn only for development folders and after an update | Same guarantee at lower cost. |

## 3. Dropped for now

| Orca feature | Why not yet |
|---|---|
| Multiple catalogs, community catalog seeding, catalog approval fingerprints, takeover guards | One catalog is enough until there are other publishers. |
| 12-hour hold before auto-installing a release from a non-official catalog | Only matters with third-party catalogs. |
| Kill list | Comes with the marketplace (P5). |
| Two manifest versions, two catalog formats, legacy field names | We start at version 1 with no history. |
| Ten scaffold templates | Four (`theme`, `editor`, `script`, `native-go`) cover the first plugins. |
| `--act` scripted input for screenshots, `--scenario` replay shots, status-bar and window shots | `check` scenarios and a plain `shot` first. |
| Frame console log de-duplication and source-mapped frame logs | Web editors log through the document bridge; revisit if noisy. |
| srcdoc iframe fallback for browser clients | SOCode has no browser client. |
| Language packs, icon themes, fonts, VM recipes, automation contributions | No current need; fonts and icon themes are easy `data` points later. |
| Install counts, author pages, hero art, "also listed by" | Marketplace polish. |
| Vitest auto-detection and "Electron as Node" test runner | We run the author's test command or the built-in runner. |

## 4. Orca compatibility

SOCode reads `orca-plugin.json` for a limited set of contributions, so
existing Orca themes and editors work without porting:

| Orca contribution | Supported | Mapping |
|---|---|---|
| `themes` | yes | Orca's CSS tokens (`--background`, `--card`, `--primary`, …) map onto SOCode's palette (`surface`, `panel`, `solid`, `content`, `accent`); `tokenColors` map onto the 11 syntax keys by scope |
| `terminalThemes` | yes | ANSI and terminal colors as is |
| `syntaxes` | later | needs a TextMate engine or a Tree-sitter equivalent (open in [design.md](design.md) §6) |
| `customEditors` | yes | `web` tier; `window.orca.document` bridge with Orca's `getText` / `getBytes` / `edit` / `onDidChange` shape over the same document session |
| `newFiles` | yes | the + menu |
| `icon`, `cover`, `screenshots` | yes | plugin page |
| `commands`, `keybindings` | aliases only | commands with `action` naming an Orca built-in are ignored (different actions) |
| `panels`, `statusBarItems`, `settings`, `events`, `hooks`, `main` (workers) | no | Orca workers depend on worktrees, automations and Node; such plugins show "Orca worker plugins are not supported" |

- An Orca plugin's tier is mapped: `data` → `data`, `sandboxed-ui` with only
  custom editors → `web`, anything with `main` → refused.
- Its publisher is derived the same way (Git owner, or `local`).
- The consent fingerprint is computed from the mapped contributions, so
  approval rules are the same as for native SOCode plugins.
- Proven by Excalidraw (`stablyai/orca-plugins/plugins/excalidraw`) and the
  Dracula theme from the same repository.
