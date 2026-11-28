# Contributing

SOCode is early and I’m the only maintainer, so small and focused lands much faster than large and ambitious. Past that, the door is open - bug reports and fixes are genuinely welcome.

Please don’t open PRs that add a new provider right now. The existing harnesses still need to agree on a few patterns, and a new adapter would copy whatever is there today. See [New providers](#new-providers).

## Get it running

You need a current stable Rust toolchain, and at least one provider CLI installed and logged in. See [provider setup](docs/providers.md) and [building from source](docs/building.md).

```bash
scripts/dev.sh
```

## Where things live

- `crates/monocode-gpui/` - the app: windows, views and everything drawn
- `crates/monocode-core/` - services without UI: providers, storage, git
- `scripts/native-editor/` - TypeScript the editor embeds for languages without a Tree-sitter grammar; rebuild with `npm run build` in `scripts/native-editor`
- `scripts/native-settings/` - TypeScript of the settings arcade; rebuilt by the same command

See the [native guide](docs/native/README.md).

## Before you push

Run the checks in [building](docs/building.md#checks).

## New providers

I’m pausing new harnesses until the current ones share the same patterns - session lifecycle, catalog probes, usage, approvals, and how slash commands and skills are wired. A PR that adds another provider will be closed for now, even if the work is good. Fixes, tests, and protocol bugs on Claude, Codex, Cursor, Grok, OpenCode, Antigravity, Pi, omp, fx, Hermes Agent, and Devin are still the best kind of contribution.

When the pause lifts, this section goes away.

## Pull requests

Keep a PR to one thing, and say what changed and why. The [PR template](.github/pull_request_template.md) covers the rest. If it changes the UI, a before/after screenshot helps a lot.

For anything that moves product direction - a new surface, new provider behavior, a refactor that changes the shape of the app - open an issue first. That’s not gatekeeping, I’d just rather you hear “I’m already halfway through that” before you write it than after. New providers are the exception: don’t send the adapter, even from an issue, until the pause above is gone.

I might close a PR, ask you to shrink it, or end up implementing the idea differently. That’s a call about scope and timing, not about you or the quality of your work.

Be kind: [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). Security reports: [SECURITY.md](SECURITY.md).
