#!/usr/bin/env bash
# Run SOCode from this checkout with a separate development database.
#   scripts/dev.sh [app arguments]
# Type r then Enter to rebuild and restart; Ctrl+C (or q) to stop. A failed
# build keeps the running app. File saves do not trigger builds.
set -uo pipefail
cd "$(dirname "$0")/.."

manifest=crates/monocode-gpui/Cargo.toml
profile=native-dev
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-8}"
target="${CARGO_TARGET_DIR:-crates/monocode-gpui/target}"
mac=0
if [ "$(uname -s)" = Darwin ]; then
  mac=1
  export CEF_PATH="${CEF_PATH:-$HOME/Library/Caches/Monocode/cef-sdk}"
  # Its own name in the Dock, next to the installed app.
  export SOCODE_APP_NAME="${SOCODE_APP_NAME:-SOCode Dev}"
fi

# What the bundle is told about data: the app's own flags decide at launch.
data_mode=dev-data
for arg in "$@"; do
  case "$arg" in
    --dev-data) data_mode=dev-data ;;
    --monocode-data) data_mode=monocode-data ;;
  esac
done

say() { printf '[dev] %s\n' "$*"; }

build() {
  say 'Building… (the current app stays open)'
  if [ "$mac" = 1 ]; then
    cargo build --manifest-path "$manifest" --locked --profile "$profile" \
      -p monocode-gpui -p monocode-cef -p monocode-core \
      --bin monocode-gpui --bin monocode-cef-helper --bin monocode-pty-exec || return 1
    bash scripts/bundle-macos.sh "$profile" "$target" "" "$data_mode" || return 1
    executable="$target/$profile/$SOCODE_APP_NAME.app/Contents/MacOS/monocode-gpui"
  else
    cargo build --manifest-path "$manifest" --locked --profile "$profile" -p monocode-gpui || return 1
    executable="$target/$profile/monocode-gpui"
  fi
}

app_pid=
control=

stop_app() {
  [ -n "$app_pid" ] || return 0
  if kill -0 "$app_pid" 2>/dev/null; then
    # The app's own quit: it saves and stops its providers.
    printf 'quit\n' >&3 2>/dev/null || true
    for _ in $(seq 1 100); do
      kill -0 "$app_pid" 2>/dev/null || break
      sleep 0.1
    done
    if kill -0 "$app_pid" 2>/dev/null; then
      say 'App did not finish shutting down within 10s; terminating it.'
      kill -KILL "$app_pid" 2>/dev/null || true
    fi
  fi
  wait "$app_pid" 2>/dev/null || true
  exec 3>&- 2>/dev/null || true
  rm -f "$control"
  app_pid=
}

start_app() {
  control="$(mktemp -u "${TMPDIR:-/tmp}/socode-dev.XXXXXX")"
  mkfifo "$control"
  MONOCODE_DEV_RELOAD=1 "$executable" "$@" < "$control" &
  app_pid=$!
  # Held open, so the app's input ends only when it is told to quit.
  exec 3> "$control"
}

finish() {
  trap - INT TERM
  stop_app
  exit 0
}
trap finish INT TERM

if build; then
  start_app "$@"
  say 'Ready. Type r then Enter to rebuild and restart.'
else
  say 'Build failed. Fix the error, then type r to retry.'
fi
while IFS= read -r line; do
  case "$line" in
    r|R)
      if build; then
        stop_app
        start_app "$@"
        say 'Ready. Type r then Enter to rebuild and restart.'
      else
        say 'Build failed. Keeping the current app; type r to retry.'
      fi
      ;;
    q|Q) break ;;
  esac
done
finish
