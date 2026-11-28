# Building SOCode

The app is the Cargo workspace in `crates/monocode-gpui` (with
`crates/monocode-core`, `crates/monocode-cef`, `crates/socode-browser` and
`crates/socode-ai`). You need a stable Rust toolchain, and Xcode with its
macOS components on macOS. Node.js is not needed to build the app.

```sh
scripts/dev.sh     # run with a separate development database; r + Enter rebuilds
scripts/build.sh   # optimized build; on macOS also the SOCode.app bundle
```

On macOS the bundle is `crates/monocode-gpui/target/release/SOCode.app`.
Builds are signed with the local certificate `scripts/signing-cert.sh` makes
(run it once), or ad hoc when it is missing. They are not notarized, and the
app does not update itself: rebuild to update.

## Checks

```sh
cargo clippy --locked --manifest-path crates/monocode-gpui/Cargo.toml -p monocode-core -p monocode-gpui --profile native-dev
cargo test --locked --manifest-path crates/monocode-gpui/Cargo.toml -p monocode-core --profile native-dev
cargo test --locked --manifest-path crates/monocode-gpui/Cargo.toml -p monocode-gpui --profile native-dev -- --test-threads=1
```

## Embedded TypeScript

Two small bundles are committed under `crates/monocode-gpui/assets/` and only
need Node.js when their sources change: the editor's analysis
(`scripts/native-editor/src/`) and the settings arcade
(`scripts/native-settings/src/`).

```sh
cd scripts/native-editor
npm ci
npm run build      # rebuilds both bundles
npm test && npm run typecheck
```
