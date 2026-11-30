# SOCode plugins

Plugins add themes, editors, commands, panels, whole modes and agent tools to
SOCode without changing the app. A plugin is a folder with a
`socode-plugin.json` manifest; what it may do depends on its **execution tier**:

| Tier | What it is | Example |
|---|---|---|
| `data` | JSON and assets only, no code runs | Dracula theme |
| `web` | an HTML editor in an isolated Chromium page with no network | Excalidraw |
| `script` | JavaScript in SOCode's shared plugin host, limited to the capabilities you grant | a status chip that counts open PRs |
| `native` | its own program (Go, Rust, Node, …) talking to SOCode over stdio, full user access | Launchpad GUI |

Plugin code never runs inside the app process, idle plugins cost nothing, and
every place a plugin can sit in a hot path has a hard deadline.

## Read in this order

1. [Design contract](design.md): goals, decisions, names, phases. The other
   pages expand it; when they disagree, this one wins.
2. [Architecture](architecture.md): processes, lifecycle, supervision,
   threading and the performance budget.
3. [Manifest](manifest.md): every field of `socode-plugin.json`.
4. [Contribution points](contribution-points.md): what a plugin can add and
   where it lands in SOCode, including the theme file format.
5. [Protocol](protocol.md): the framed JSON protocol between SOCode and
   `script`/`native` plugins, streams, cancellation and versioning.
6. [Host API](host-api.md): every method a plugin can call, with its
   capability and tiers.
7. [UI](ui.md): declarative views drawn by GPUI, the component catalog, data
   views (tables, logs, diffs, terminals) and the `web` tier editor bridge.
8. [Security](security.md): threat model per tier, capabilities, consent,
   updates and isolation.
9. [Packaging](packaging.md): install layout, hashes, lockfile, Git installs,
   native binaries and the future marketplace.
10. [Authoring](authoring.md): the author guide for people and agents: CLI,
    MCP tools, dev watch, checks, tests, SDKs and publishing.
11. [Orca comparison](orca-comparison.md): what was taken from Orca's plugin
    system, what changed, and Orca compatibility.

## Walkthroughs

- [Dracula for SOCode](examples/dracula.md): a `data` theme plugin.
- [Excalidraw](examples/excalidraw.md): a `web` custom editor with a "New
  Excalidraw drawing" entry in the + menu.
- [Launchpad](examples/launchpad.md): a `native` Go plugin with its own mode,
  live tables, log streams, pod shells and release gates.

## Status

| Phase | Scope | State |
|---|---|---|
| P0 | core crate, discovery, Settings → Plugins, `data` tier (themes, keybindings, command aliases, skills, MCP servers) | done; small follow-ups in [design.md](design.md) §14 |
| P1 | `web` tier, custom editors, new-file templates, Orca compatibility | done; small follow-ups in §14 |
| P2 | protocol, plugin host, native runner, host API, authoring CLI and MCP | in progress: protocol, native runner, `script` tier (QuickJS plugin host), commands, status items, events, idle stops, `fs`, `net`, `process.run`, `secrets`, `dev watch`, `logs`, `restart`, `dev emit` done; the rest of host API 1, MCP authoring tools, SDKs, settings values to do |
| P3 | declarative UI, modes, panels, streams, Go SDK | planned |
| P4 | agent tools, hooks, editor providers, language servers | planned |
| P5 | marketplace, updates, kill list, signing | planned |

### Trying P0

```sh
monocode-gpui plugin validate examples/plugins/dracula-theme
monocode-gpui plugin install examples/plugins/dracula-theme
```

Then Settings → Plugins lists it (press Reload if the app was running), and
Settings → Appearance → Workspace theme offers **Dracula**: app palette,
editor syntax and terminal colors, in dark and light. A development folder
(Settings → Plugins → Add development folder…) loads in place and asks to be
turned on first. In a development build the CLI uses the development data
folder; `--data-dir <folder>` picks another.
