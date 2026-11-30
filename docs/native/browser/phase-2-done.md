# Phase 2 — completion note (2026-11-21)

Status: done. Decisions are in `context.md` (K21–K42; K18 and K28 updated).

## What was done
- **CDP layer.** Each page has a single raw DevTools channel (`monocode-cef/src/devtools.rs`).
  All of the page's CDP users share the channel: agent tools, external clients,
  DevTools. The sharing is done by the `CdpClient` multiplexer (`monocode-core/src/browser/cdp.rs`):
  - it renumbers ids,
  - returns each response to whoever asked,
  - distributes events to all subscribers,
  - immediately returns an error to every pending call when the page closes or crashes.
- **Main-thread job queue.** The bridge and the proxy listen on their own threads. Each job
  goes to the main thread as a `Job` and runs with the app's `Host` (`browser/mod.rs`,
  `shell/browser_agent.rs`).
- **MCP server `monocode_browser` (K41).**
  - Pattern: the same as the `code`/`db` bridges. Loopback listener, per-session token,
    `browser-mcp` stdio subcommand.
  - Where it is connected: Claude, Codex, ACP. The session environment is provided in `runtime.rs`.
  - Approval: `browser_eval` is not on the allow list; the user is asked every time (K25).
  - Images are returned as MCP image content.
- **Tool set (K24).** 20 tools: `browser_tabs`, `_tab_open/close/show`, `_goto/back/forward/reload`,
  `_wait`, `_snapshot`, `_click/fill/type/press/scroll`, `_screenshot`, `_eval`, `_console`,
  `_network`, `_dialog`. Common to all of them:
  - per-tab FIFO and timeouts (K35),
  - user-active guard (K34),
  - dialog guard,
  - 30 KB limit,
  - stable error codes (K41).
- **Snapshot engine.** A Rust port of Orca's engine (`browser/tools/snapshot.rs`):
  - In addition to the accessibility tree, a DOM scan for clickable elements.
  - Same-origin iframes are in the snapshot; cross-origin iframes via a separate session (K42).
  - `@eN` refs are preserved in later snapshots of the same document.
  - A lost ref is recovered by role + name + order; after navigation, `browser_stale_ref` (K33).
- **Page log (K36).** Console (500) and network (300) ring buffers from the start.
  The main document of a new tab is added to the log from its response even if the start of
  the request was missed.
- **App side.**
  - Scope: the project's and the agent's own tabs (K21).
  - Placement of the agent's tab: the chat's group, in the background (K39).
  - `isolated` tab: temporary in-memory profile (`Profile::Ephemeral`), not saved (K22).
  - A tab that has never been shown is loaded in the background when needed.
  - `keep_drawn` (K23): an invisible tab the agent is driving keeps drawing outside the window.
    The same applies to the visible tab when the window is minimized or on another Space.
  - Page ids are never given to any other page for as long as the app runs.
- **External CDP endpoint (K26, K27).** Per project, a browser-level proxy
  (`browser/proxy/`).
  - Security: loopback, token, `Origin`/`Host` guards.
  - Discovery: `/json/*`.
  - Target emulation: `setAutoAttach`, `createTarget`, `closeTarget`; tab targets for
    Puppeteer.
  - Sessions: each external client opens **its own DevTools session** on the page
    (`Target.attachToTarget` to the page itself). The shared session is only a fallback.
  - Settings → General: "Allow external CDP connections" and "Copy endpoint". Given to
    sessions via the `MONOCODE_BROWSER_CDP` env.
- **Docked DevTools (K18, K28).** The DevTools frontend (`devtools://devtools/bundled/devtools_app.html`)
  opens below the page, in its own Alloy view.
  - Connection: to the proxy's page-level endpoint, with an internal token. This token only
    accepts the `devtools://devtools` origin and works even when the external CDP setting is off.
  - Elements, Console, Network, Sources work.
  - The divider can be dragged.
  - The separate window is only a fallback.
- **Phase 1 leftovers.**
  - Clean `cef::shutdown` on exit (waits at most 2 s; exit < 0.3 s, no helpers left behind).
  - `window.opener` on every popup opened by script.
  - Ownerless popups close with their opener or after 10 s.
  - When returning to a tab with an open dialog, focus goes to the dialog.
- **Developer hooks.** Not user-facing.
  - `MONOCODE_BROWSER_AGENT_DEV=<file>`: writes the bridge env and the CDP endpoint to a file.
  - `MONOCODE_BROWSER_OPEN_DEVTOOLS=1`: opens docked DevTools.

## Deviations from the plan
- **The external client's session (K38).** The plan was to share the page's single session.
  In practice V8 ignores a second `Runtime.enable` on an already enabled `Runtime`;
  Playwright's `page.evaluate` would hang. Since CEF allows attaching to the page itself, each
  client gets a separate session. The consequences:
  - `*.disable` calls do not touch our log.
  - When a client disconnects, its scripts and bindings end.
  - `Emulation.*` is still page-wide; a viewport etc. set by a client also affects our tools
    and the user.
- **`target=_blank`.** Since CEF does not report `noopener`, these links are also created as
  popups and taken into a tab; previously the address was opened from scratch. Closer to
  Chrome; the new tab appears slightly later.
- **URL policy (K40).** An allow list instead of a deny list: http/https, `about:blank`, data,
  blob. `javascript:` is rejected too; otherwise the `browser_eval` approval could be bypassed.
- **Extra tools.** The plan was 17 tools. With tab show/close and back/forward as separate
  tools it became 20.

## Tests
- `monocode-core`: 1279+ tests, 86 under `browser::`.
- `monocode-cef`: 11 tests.
- `monocode-gpui`: the full set was run serially. The only failure is `editor_analysis::parity_tests::large_tsx_analysis…`
  (QuickJS "dead lock", `App.tsx` analysis). Phase 2 does not touch this test's inputs; it
  should be looked at separately.
- Clean with Clippy `-D warnings` (three crates).

## Verification in the real app (K30)
All trials were done with the `native-dev` bundle and a temporary data folder. Test page:
form, dialogs, console error, same-origin and cross-origin iframes.
- **MCP scenario.** All 20 tools passed, including iframes. Others that passed:
  - ⌘A/C/V
  - screenshot of a background tab (JPEG, ≤1568 px, 40–60 KB)
  - alert/confirm/prompt
  - stale ref
  - isolated profile
  - `file://` rejection
  - tab closing during a wait (`browser_page_gone`, 1.5 s)
- **Playwright `connectOverCDP`.** Passed: `goto`, `fill`, `check`, `selectOption`, `click`, `evaluate`,
  cross-origin frame, dialog, `screenshot`, `newPage`, `close`. The script took ~350 ms.
  `browser.close()` does not close the app's tabs.
- **Puppeteer `connect({browserURL})`.** Passed.
- **Load test.** 4 MCP clients + a tab open/close loop + Playwright at the same time, 246 calls:
  no errors, no panics.
- **Found and fixed end to end:**
  - `networkidle` never finished.
  - `browser_eval` failed on `window`/DOM nodes.
  - Snapshot on a never-shown tab captured a half-loaded document.
  - A Puppeteer click hung for 30 s while the window was off screen.
  - Tab ids were being reused.
  - A new tab's main document was not getting into the log.
- **Not verified by eye** (no screen recording/keystroke permission on the machine):
  - the agent's tab opening behind the chat without stealing focus,
  - clicking and typing in docked DevTools.

## Measurements
MacBook Pro M4 Pro, built-in 120 Hz ProMotion display, macOS 26.6.2. Test page: 1500 lines
(~10.5k DOM nodes), 982×709 @2×. Driven via CDP:
- `Input.synthesizeScrollGesture` (12,000 px, 3000 px/s),
- 120/s wheel,
- 60 `keyDown`.

Comparison: Chrome 157 (temporary profile). SOCode uses CEF 156.

| Battery Saver off | SOCode | Chrome |
|---|---|---|
| Idle rAF | 120.0 fps, p95 9.7 ms | 120.0 fps, p95 9.7 ms |
| Scroll gesture | 118.3 / 113.9 fps; 14 / 50 of ~1000 frames longer than 1.5× | 119.9 / 120.0 fps; 1 / 0 |
| Wheel | 120 fps, no long frames | 120 fps, no long frames |
| `keyDown` round trip (no-op difference) p50 | ~0.65 ms | ~0.6–0.75 ms |
| `event.timeStamp` → handler p50 / p95 | 0.3 / 0.4–0.5 ms | 0.3 / 0.4–0.5 ms |

Key latency was measured with CDP input; macOS's real input path was not measured.

| Memory (RSS, MB) | SOCode | Chrome |
|---|---|---|
| 1 tab | main 290 (the whole app); helpers 482 (5 processes) | main 292; helpers 612 (7 processes) |
| 5 tabs | main 305; helpers 1077 (9 processes) | main 304; helpers 1063 (12 processes) |

**Battery Saver.** When the battery is below 20%, Chromium's Battery Saver locks pages to
30 fps **in both Chrome and SOCode**. SOCode has no setting to turn this off (see open decisions).

## After close-out (2026-11-22, trial in the user's app)
- `browser_goto` to an unreachable server fell into the 30 s timeout; it now says "did not
  respond" after 20 s, and reports Chromium's error page with its error code.
- `browser_network` printed `data:` URLs without truncating; the size was wrong for failed requests.
- External CDP connections are on by default (K27 revised).
- Keychain: Chromium asked for the "Chromium Safe Storage" item of the user's Chromium.app,
  and in ad-hoc builds asked for the login password on every launch and locked the page. Our
  own item + a mock keychain in ad-hoc builds (§5.1).

## Handed over to Phase 3
- Battery Saver policy (awaiting a user decision).
- 1–5% long frames in programmatic smooth scroll (~0% in Chrome); not profiled. Wheel is the
  same as Chrome.
- A main document request added to the log from its response always appears as `GET`. A form
  POST going to a new tab appears wrong. Popups CEF opens itself are in the same situation.
- When `browser_scroll` scrolls by ref it reports the page's position, not the element's; some
  document sizes appear as `0 B`.
- Restored tabs that have not loaded do not appear as targets in external CDP until they load.
- **Docked DevTools gaps:**
  - In the panel, ⌘F/⌘P go to the app.
  - The dock side menu does not work.
  - The panel's dialogs/downloads/popups appear as if they were the page's.
  - Its open state is not saved.
- In the Phase 3 plan: delta snapshot, action effects, `expect_url`, agent presence UI,
  Grab/Annotate, HAR, intercept, upload/download, PDF, OSR.

## Known issues
- **Occasional hang at startup.** In 2 of ~15 launches the main thread waited on a malloc lock
  inside `cef_initialize` while another thread was exiting. Sample stack
  `/tmp/mcverify/cef-init-deadlock-sample.txt` (temporary). Also, in one launch a second app
  process remained after the exit hook and held the profile.
- Pane ids are per window; since there is a single main window today, there are no collisions.
- "Copy endpoint" in the external CDP setting works with session 0 if the focused pane is not
  the project's session.
- An isolated tab and a popup opened from it share the same temporary profile. When one closes
  the profile is released; the next popup gets a new, empty profile.
- A 2 s UI hang report appears while Chromium starts (unrelated to the agent layer).
