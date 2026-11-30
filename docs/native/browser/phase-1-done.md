# Phase 1 — completion note (2026-11-21)

Status: done. Architecture and decisions are in `context.md` (K14–K20).

## What was done
- **Tabs (K14).** Each page is a tab in a tab group; the tab model comes from the
  `tab-unified-window-management` work (`docs/native/tab-groups.md`). Popups,
  `target=_blank`, middle-click and ⌘-click open a new tab next to the opener:
  - One opened by a gesture comes to the front; others open in the background.
  - Script popups without a gesture: at most 4 per page per 2 seconds.
  - `window.close()` closes only its own tab.
- **OAuth popups.** For `window.open` calls that specify a size, `window.opener` is preserved:
  - The popup is created in a hidden view in `OnBeforePopup`.
  - When the new tab opens, the view is moved there.
- **Profiles (K15).** A single shared profile by default.
  - The project menu has an "Isolated browser profile" option.
  - When the option is on, the project gets its own `CefRequestContext` (`Profiles/<name>-<hash>`).
  - When it changes, the project's open pages are reopened in the new profile.
- **Shortcuts (K17).** While a page has focus, ⌘/⌃ shortcuts go to the app. Those that stay with the page:
  - Editing: ⌘C/V/X/A/Z, ⇧⌘Z.
  - Arrow keys.
  - Emacs keys (⌃A/E/…).
  - Every key while composing with an IME.

  The decision is a pure function in `shell/shortcuts.rs` (`native_keeps`) and is tested. On
  macOS CEF's `OnPreKeyEvent` was not needed; the existing NSEvent monitor sees every key
  before Chromium.
- **Browser shortcuts.**
  - ⌘L: address bar.
  - ⌘R: reload; ⇧⌘R: reload without cache.
  - ⌘F, ⌘G, ⇧⌘G: find in page.
  - ⌘+/−/0: page zoom.
  - ⌥⌘I: DevTools.
- **Find in page.** GPUI find bar: "n / m" counter, previous/next, Esc.
- **Zoom.** Per site, following Chromium's rule; Chrome's preset percentages. Saved per pane
  and restored on reopen.
- **DevTools (K18).** Separate window: toolbar button and ⌥⌘I. A docked mode was written, then
  removed (below).
- **Overlay (K16).** While a menu, modal or notification covers the page, the page's last
  frame is shown.
  - The image is taken with CDP `Page.captureScreenshot`.
  - Capture time: when covering starts and 500 ms after each load.
  - Sharp on Retina.
  - The texture is returned to the GPU atlas when it changes and when the page closes.
- **Downloads.**
  - Saved to `~/Downloads` without a dialog; on a name clash it becomes `name (1).ext`.
  - The toolbar has a progress indicator; its list has cancel and Show in Finder.
- **HTTP auth and JS dialogs.** Basic/Digest sign-in and `alert`, `confirm`, `prompt`,
  `beforeunload` open as GPUI modals, queued in order. Credentials are not written to the
  log.
- **Link routing (K19).** The decision is a pure function in `shell/browser_links.rs`:
  `opens_in_app`.
  - localhost, `*.localhost`, `*.local`, loopback and the machine's own IPs open in SOCode;
    others open in the system browser.
  - Clicking with ⇧ does the opposite.
  - Settings → General → "Open all links in SOCode".
  - Where it applies: terminal links, markdown and response links, the transcript menu, the
    run chip's "Open in the browser" option.
  - OAuth sign-ins, the PR flow and `file://` stay in the system browser.
- **Restore (K20).** The previous session's tabs load when they become visible.
- **Address bar and focus.** The address and find fields take the keyboard back from
  Chromium no matter which way they get focus. Clicking the active browser pane no longer
  gives focus back to the page.

## Deviations from the plan
- **Tabs (K14).** Originally "each page a separate title tab"; adapted to the tab group model.
- **DevTools (K18): not docked, a separate window.** Docked DevTools crashed the app on every
  open and click. The cause:
  - On macOS CEF cannot open DevTools in Alloy style ("Alloy style is not supported for this
    browser") and switches to Chrome style.
  - A Chrome style view cannot be placed inside a host view; `ShowDevTools` with a child view
    stops at a CHECK.
  - Opening in a hidden window and moving the view did not crash, but what was moved was a
    Chrome style view expecting its own window; it was not considered reliable.
  - The way back to docked DevTools: load the DevTools frontend in our own Alloy page via the
    CDP endpoint in Phase 2.
  - The saved "DevTools open" state is no longer read (tested).
- **Overlay (K16).** The covered page is not hidden but moved outside the window: in a hidden
  view Chromium stops drawing and no image can be captured.
- **Base of the link work.** The link routing agent had worked on the old base (on top of the
  WebKit browser). A second agent moved the behavior to the new code; the old `LinkQueue` was
  rebuilt and split per window.

## Tests
- `monocode-gpui`: 1295 tests passed (serial, `--test-threads=1`).
- `monocode-core`: 1196 tests passed.
- Clean with Clippy `-D warnings`.
- New tests in this phase:
  - shortcut rule, zoom steps, find counter
  - overlay placement and texture return
  - popup limit and tab placement
  - download names, profile identity
  - link decision (6 unit, 5 GPUI tests)
  - clicking the address field preserving focus
- When the `monocode-gpui` tests run fully in parallel they interfere with each other and
  stall the test process. This package should be run serially, like the project's own script.
- Fixed racy test: `code_insight::diagnostics_land_per_server…`. The test counted without
  waiting for the server to receive `didClose`.

## Manual verification
- **Verified:** page loading, typing in the address bar, DevTools in a separate window.
- **Not yet tried by hand** (checked with unit and GPUI tests):
  - overlay last frame
  - the OAuth popup passing the sign-in back via `window.opener`
  - downloads
  - HTTP auth and JS dialogs
  - isolated profile
  - zoom being restored on reopen
  - IME
  - routing of terminal links

## Handed over to Phase 2
- Docked DevTools (CDP frontend).
- Clean `cef::shutdown` on exit. Currently helper processes exit together with the main process.
- `window.opener` should also be preserved for plain `window.open` and middle-click.
- A popup whose opener closes before it is claimed lives on hidden until the app quits.
- When returning to a tab with an open dialog, focus goes to the page instead of the dialog.
- Scroll fps and input latency measurement (since Phase 0).
- The placeholder code for Windows and Linux has not been compiled.

## Known issues
- **Overlay.** Tooltips and overlays that do not use the shared modal/popover/notification
  helpers stay beneath the page.
- **Shortcut side effect.** While a page has focus, ⌘↑/↓ and ⇧⌘←/→ do not switch session or
  project; they are left to the page for the cursor in text fields.
- **Memory.** Every visible page keeps a full-resolution last frame; about 25 MB for a large
  Retina pane.
- **Developer hook.** `MONOCODE_BROWSER_OPEN=<url>` opens a page at startup. Kept for
  measurement and manual testing; not a user-facing feature.
