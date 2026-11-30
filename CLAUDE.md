# SOCode

SOCode is a native Rust + GPUI app (`crates/monocode-gpui/`, shared services in
`crates/monocode-core/`, Chromium in `crates/monocode-cef/`, browser logic in
`crates/socode-browser/` and `crates/socode-ai/`). It began as a fork of
MonoCode and goes its own way now: there is no web frontend, no updater and no
release pipeline.

## Names

What people see is "SOCode". Internal identifiers keep the earlier name on
purpose, because data, keychain items and website sign-ins hang on them: crate
and binary names (`monocode-gpui`), the bundle identifier (`dev.usemono.gpui`),
`MONOCODE_*` environment variables, data directories, keychain services and
the agents' MCP server names (`monocode_browser`, …). Do not rename those
without a migration.

## Language

English only, everywhere in the repository, with no exceptions: code,
identifiers, comments, user-facing strings, commit messages, docs and test
data. Never write any other language, not even a word or an alias (no
Turkish keywords, units or tags). Non-ASCII characters may appear only as
test fixtures that exercise encoding (`ş` as a two-byte, one-UTF-16-unit
letter, for example), never as words or sentences.

This rule covers what is written into the repository, not the conversation:
always reply in chat in the language the user writes in.

## Build

`scripts/build.sh` builds the app and, on macOS, `SOCode.app`;
`scripts/dev.sh` runs it with a separate development database. Both need only
Rust. Format only the files you touch (`rustfmt --edition 2024`, `--edition
2021` in `crates/monocode-core`): `cargo fmt --all` rewrites files that were
never formatted.

## Embedded TypeScript

The editor runs TypeScript from `scripts/native-editor/src/` as an embedded
bundle for languages without a Tree-sitter grammar in
`crates/monocode-gpui/src/editor_syntax.rs`, and the settings arcade comes from
`scripts/native-settings/src/`. After changing either, run `npm run build` in
`scripts/native-editor` and commit the bundles under
`crates/monocode-gpui/assets/`, or the app will not see the change.
