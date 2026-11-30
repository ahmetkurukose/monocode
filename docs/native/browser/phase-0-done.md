# Phase 0 — completion note (2026-11-20)

Status: done, awaiting user approval. Architecture and decisions: `context.md`.

## What was done
- **WebKit browser removed** (`4e09fa10`): panes, settings page, agent MCP tools,
  self-tests, the reload-on-save watcher and the core bridge. Monos HTML keeps its own WKWebView
  sandbox; `objc2-web-kit` remains only with the features it uses.
- **`crates/monocode-cef`**: Chromium layer independent of GPUI.
  - `runtime`: lazy CEF startup (main thread), NSApp adaptation for `CefAppProtocol`,
    `external_message_pump` + CFRunLoop source/timer (common modes, guarded against
    reentrancy).
  - `view`: Alloy style, child NSView page; address, title, loading/back/forward, progress,
    load error and popup events over a channel.
  - `monocode-cef-helper`: a ~560 KB helper that starts the sandbox and loads the framework.
- **Build and packaging** (`d295a460` and this phase):
  - The crate is in the native workspace; the app depends on it on macOS.
  - The CEF SDK is resolved once per checkout (`.cargo/config.toml`); the native scripts
    share `~/Library/Caches/Monocode/cef-sdk`.
  - `bundle-native-macos.sh`: copies the framework from the SDK and signs it, creates the five
    `<App> Helper*.app` bundles, signs inside-out.
  - CI: on macOS the helper is built and ninja is installed.
- **Browser pane** (`browser.rs`, `shell/browser_panes.rs`):
  - The group strip's "+" menu → **New Browser**; the page becomes a tab in that group.
    The pane borrows the project of its owner session (like
    terminal panes); if there is no owner, an invisible owner session is opened.
  - Toolbar: back, forward, reload/stop, address field (URL, host, localhost/IP or search).
    Loading bar and error line.
  - Globe icon and page title in the tab; address and title are saved to the workspace, and on
    restore the page is loaded again. Saved pages from the WebKit era open in Chromium.
  - Visibility: each page marks the frame it was drawn in; the last-drawn sweeper hides
    those not drawn in that frame (background tab) and pages covered by a menu, modal or
    notification card (`Host::set_shown` → `WasHidden`, Chromium throttles them).
- **Chromium sandbox on**: GPU, network, storage and renderer processes are sandboxed
  (no `--no-sandbox`).

## Deviations from the plan
- **K7–K9 revised: CEF ships with the app, it is not downloaded.** The download manager was
  written and worked (resumable download, SHA-1 verification, extraction). However, Chromium's
  macOS sandbox only lets helpers read from the running app's bundle; a framework outside the
  bundle could not be loaded, and since the GPU process could not start, Chromium terminated
  the app. A separate runtime bundle via `main_bundle_path` was also tried, with the same
  result. The user chose embedding over disabling the sandbox. The download code was removed
  (in history at `bfa3c1ac`).
- `disable-library-validation` is no longer needed: the framework is signed with our identity.
- CEF startup happens not in the first frame but right after it; the pane first shows
  "Starting Chromium…".

## Measurements
- **Startup**: warm < 1 s; ~2.5 s on the first launch of a freshly copied bundle.
- **Memory** (single page; Wikipedia and GitHub):

  | Process | Memory |
  |---|---|
  | Main process (including GPUI) | 191–279 MB |
  | GPU | 86–106 MB |
  | Network | 64–66 MB |
  | Storage | ~50 MB |
  | Renderer | 71–206 MB, plus a spare renderer Chromium keeps |
- **Size**: native-dev bundle 481 MB (framework ~300 MB). Release DMG not measured.
- **Packaging**: first packaging ~7 s, ~2.5 s when the framework has not changed.

## Deferred
- **Scroll fps and input latency measurement**: not done because there is no input
  automation. Should be tried by hand (scrolling a long page on a ProMotion display; side by
  side with Chrome).
- `cef::shutdown()` is not called; helper processes exit together with the main process.
  Clean shutdown in Phase 1 (close pages → shutdown).
- Multiple tabs inside a pane, popups opening in a new tab (for now in the same page),
  DevTools and zoom buttons (API ready), shortcut mapping via `OnPreKeyEvent` → Phase 1.
- Windows and Linux (the stub says "not supported") → Phase 6.

## Known issues
- **Overlay**: if a menu, modal or notification card covers the page, the page is hidden
  entirely (no image of the last frame is shown). Tooltips and other overlays that do not use
  these three helpers stay beneath the page (§4.6, stage 1/2).
- The `MONOCODE_BROWSER_OPEN=<url>` developer hook opens a page at startup (for measurement);
  it is not a permanent feature.
- `example.com` is unreachable from this network (with curl too); the page correctly waits in
  the loading state. The problem is not in the browser.
- 3 tests in `monocode-gpui` were already failing before this phase
  (`many_blank_tabs_fit_…`, `worktree_tabs_cycle_close_…`, `copies_keep_running_sessions_…`);
  1 test (`a_feature_knows_its_projects_…`) fails intermittently in the full suite.
