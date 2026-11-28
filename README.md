<h1 align="center">SOCode</h1>

<p align="center">
  <strong>A GUI for your coding agents.</strong>
</p>

SOCode is a native Rust + GPUI desktop app for working with coding agents:
Claude Code, Codex, Cursor, Grok Build, OpenCode, Antigravity, Pi, omp, fx,
Hermes Agent and Devin. If they are installed and signed in, SOCode can run
them. Tabs are sessions; the composer is the input. SOCode does not sell tokens.

- Keep conversations organized by project, with split panes side by side.
- Use separate Git worktrees for parallel tasks; commit, update and review changes in the app.
- A browser pane, a database view, run and debug tools, all reachable by the agents.
- Continue a Claude Code conversation from your phone with `/rc` (Remote Control).
- Monos: agents that work across your projects, keep a memory and run scheduled tasks.

## Build

You need a stable Rust toolchain, and Xcode on macOS. Nothing else.

```sh
scripts/dev.sh     # run from this checkout with a separate development database
scripts/build.sh   # build the optimized app (crates/monocode-gpui/target/release/SOCode.app)
```

In the development terminal, type `r` then Enter to rebuild and restart.
Run `scripts/signing-cert.sh` once so macOS keeps what you allowed the app
(keychain, camera, Bluetooth) from one build to the next.

See [building](docs/building.md) and the [app guide](docs/native/README.md).

## Guides

- [Provider setup](docs/providers.md)
- [Agent access with /operator](docs/agent-access.md)

## Origin and license

SOCode began as a fork of [MonoCode](https://github.com/hardbeat920/monocode)
and has since gone its own way. [MIT](LICENSE). Provider names and logos are
trademarks of their owners. See [NOTICE](NOTICE).
