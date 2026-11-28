#!/usr/bin/env bash
# Build SOCode: the optimized app, and on macOS its bundle.
#   scripts/build.sh            release build (uses your installed app data)
# Needs only a Rust toolchain (and Xcode on macOS).
set -euo pipefail
cd "$(dirname "$0")/.."

manifest=crates/monocode-gpui/Cargo.toml
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}"
if [ "$(uname -s)" = Darwin ]; then
  # One Chromium SDK for every checkout instead of one per worktree.
  export CEF_PATH="${CEF_PATH:-$HOME/Library/Caches/Monocode/cef-sdk}"
  # The bundle carries Chromium's helper processes and the terminal's exec
  # step beside the app. Naming one --bin limits every package to the named
  # ones, so the app's is named too.
  cargo build --manifest-path "$manifest" --locked --release \
    -p monocode-gpui -p monocode-cef -p monocode-core \
    --bin monocode-gpui --bin monocode-cef-helper --bin monocode-pty-exec
  target="${CARGO_TARGET_DIR:-crates/monocode-gpui/target}"
  if [ -n "${CARGO_BUILD_TARGET:-}" ]; then
    target="$target/$CARGO_BUILD_TARGET"
  fi
  bash scripts/bundle-macos.sh release "$target"
else
  cargo build --manifest-path "$manifest" --locked --release -p monocode-gpui
  echo "Executable: ${CARGO_TARGET_DIR:-crates/monocode-gpui/target}/release/monocode-gpui"
fi
