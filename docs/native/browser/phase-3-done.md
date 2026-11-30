# Phase 3 — completion note (2026-11-22)

Status: done. Decisions are in `context.md` (K43–K53).

## What was done
- **Action effects (K45).** These tools also say what happened in their responses:
  - Covered: click, fill, type, press, scroll and upload.
  - Waiting: at most 5 s if a navigation starts; then 100 ms of DOM quiet (at most 750 ms).
    Quiet is measured with a MutationObserver in an isolated world the page cannot see.
  - Report: URL/title change, new tab, download, console errors and dialog.
  - Delta: at most 40 lines; beyond that it says "take a snapshot".
  - If nothing changed on the page, no second snapshot is taken.
- **Delta snapshot, `expect_url` (K46).**
  - `browser_snapshot {delta:true}` returns only what changed.
  - Every page tool has `expect_url`. If the page is wrong, the tool does nothing and
    returns `browser_expected_url_mismatch`.
- **Control model (K48).** The pure logic is in `browser/control.rs`. The app's input monitor
  distinguishes clicks, keys, scroll and mouse movement.
  - While the agent is active, a user click or key takes control; scroll does not.
  - Control returns to the agent via the "Give back to agent" button or after 16 s of quiet.
  - Meanwhile the agent's input tools return `browser_user_control`.
- **Presence UI (K47).**
  - A dot in the accent color appears on the tab icon.
  - The toolbar shows "Agent · <session>". While the user has control, a countdown and the
    button are also shown.
  - Both go away 20 s after the agent's last command.
  - Redraws are done with a timer, with no per-frame query.
- **Grab (K49).**
  - Opening: toolbar button, **⌥⌘G**, or "Send to Agent" in the context menu. Exit with Esc.
  - The picker runs in a layer the page cannot see; the picking click does not reach the page.
  - Information collected:
    - selector,
    - a11y role/name,
    - nearby text,
    - style summary,
    - ≤4 KB of HTML,
    - React component chain and source file,
    - cropped image.
  - Secrets are scrubbed both in the page and in Rust.
  - Delivery: to the chat of the agent that opened the tab, otherwise to the focused chat; as a
    `.md` and an image attachment.
- **New tools (K50, K51).**
  - `browser_pdf`, `browser_upload` and `browser_download` were added.
  - Paths are accepted only inside the project folder, after symlinks and `..` are resolved.
  - `browser_screenshot`'s `path` is also restricted to the project folder.
- **Overlay hook (K44).**
  - Everything drawn in GPUI's deferred layer, and tooltips, automatically report a cover when
    they intersect the page. These are menus, popovers, modals and anchored elements.
  - The vendored `gpui-pre` is patched: ~50 lines, marked "SOCode".
  - The drag preview is outside this hook; it must call `cover` itself.
- **Startup deadlock.**
  - Cause: a lock-order conflict between `setlocale` and `fork()` in macOS libc.
    Chromium allocates memory while calling `setlocale` inside `cef_initialize`. At the same time,
    background threads were doing `fork` (git, providers).
  - Fix: `setlocale(LC_ALL, "")` on the first line of `main`, while the app is single-threaded.
  - C test program: 30/30 deadlocked without the fix, 0/30 with it.
- **Battery Saver (K52).**
  - "Browser battery saver" in Settings → General; on by default.
  - Turning it off writes 0 to Chromium's `battery_saver_mode.state` value.
- **Docked DevTools.**
  - While DevTools has focus, shortcuts go to DevTools. The only ones that stay with the app are
    ⌘W, ⌥⌘I, ⌘1–9, ⇧⌘[ / ⇧⌘] and ⌘Q.
  - The dock menu is disabled: CEF provides no hook for it.
  - Web links opened by DevTools open as normal tabs.
  - DevTools dialogs are shown separately with a "DevTools says" title; agents do not see
    them.
  - Whether it is open, and its height, are saved per pane.
- **External CDP.**
  - Restored but not yet loaded tabs are also listed as targets.
  - When Playwright connects, these tabs are loaded.
- **Phase 2's small defects.**
  - `browser_scroll` now reports the element's own scroll position.
  - `0 B` sizes are fixed.
  - If the main document request's method is unknown, it shows `?` instead of a wrong `GET`.

## Deviations from the plan
- **Grab's shortcut is ⌥⌘G.** ⇧⌘G is already "find previous".
- **Esc was not made a page shortcut.** If it had been, it would never reach web pages. In Grab
  mode, the picker and the app catch Esc.
- **Tabs opened by an agent's click open in the background.** Including `target=_blank`, unless the
  user has taken control. Reason: a tab opening in front was taking over the user's view.

## Tests
- `monocode-core`: 1319 tests.
- `monocode-cef`: 14 tests.
- `monocode-gpui`: 1 failure out of 1338 tests in the full serial run. The remaining failure is
  `editor_analysis::…large_tsx…`, known since Phase 2.
  - A settings test (CDP default) depended on ordering; fixed. The full suite was not
    re-run after the fix.
- Clippy is clean with `-D warnings`.

## Verification in the real app
The `native-dev` bundle, a temporary data folder and local test pages were used. Local test
pages: form, upload, download, grab, React dev build, effects.
- **Passed:**
  - Effects: in a background tab too; the isolated world works in CEF.
  - Delta and `expect_url`.
  - PDF.
  - Upload: including a hidden input opened by script.
  - Download: 7 consecutive downloads into the project folder.
  - Grab: cropping is pixel-accurate at 100% and 150% zoom; the React component chain and source
    file were captured.
  - DevTools height being restored.
  - Playwright seeing 11 restored tabs.
  - Battery Saver.
  - 20 launches: no deadlock.
- **Found and fixed end to end:**
  - When only text changed, it said "nothing changed".
  - A tab opened by an agent click came to the front.
  - After the third download there were no more downloads; Chromium's multiple-download permission
    was blocking them.
  - Upload to a hidden file input did not work.
  - At 150% zoom, the screenshot and crop were taken from the wrong place.
- **User's manual verification (2026-11-23).** The `native-dev` app was opened with a separate data
  folder. The user tried the visible parts of Phase 3 and said "works properly":
  - badge and label,
  - a real click taking control, and "Give back to agent",
  - the overlay switching to the last frame,
  - the Grab picker,
  - docked DevTools.

## Measurements
- **Click time, including effects.** A click that does not change the page or adds a single element:
  median ~167 ms (Phase 2: ~160 ms). In a background tab 168–183 ms. A click that navigates:
  ~59 ms.
- **Cropping, device ratio 2.** A 240×120 CSS card is 480×240 at 100%; 720×360 at 150%. Position exact.
- **Launch.** Launch–snapshot–quit cycle ~6 s; quit 0.1 s.

## Handed over to Phase 4 / separate work
- **Process left over after quit (separate work, app-wide).** Under heavy fork load it remained in 7
  of 50 launches.
  - This is a fork child: before `exec`, inside `xpc_atfork_child`, it hangs on Chromium's allocator
    lock and holds the profile.
  - Fix: `posix_spawn` instead of `fork` in `monocode-core/src/process.rs`. For that,
    `pre_exec` must be removed and `PATH` + a bare program name must not be used.
- **DevTools.** With docked DevTools open, the page viewport measured ~48 px shorter than the layout
  gives it (434 / 482). Whether it is a real gap was not verified.
- **Docked DevTools' context menu.** "Send to Agent" appears there too but does nothing.
- **Download destination.** A download the agent starts with a plain `browser_click` goes to
  `~/Downloads`. This is by design; only `browser_download` downloads into the project. A download
  started by a popup may not go through the folder redirection.
- **Smooth scroll.** The likely cause of the long frames in programmatic smooth scroll is the message
  pump timer's delay; not measured.
- **Tooltip side effect.** While a tooltip hangs over the page, the page switches to the last frame
  (as per K44).

## Developer hooks
Not user-facing.
- `MONOCODE_BROWSER_GRAB_DEV=<file>`: `grab <pane> <x> <y>`, `pick <pane>`, `zoom <pane> <percent>`.
- From Phase 2: `MONOCODE_BROWSER_OPEN`, `MONOCODE_BROWSER_AGENT_DEV`,
  `MONOCODE_BROWSER_OPEN_DEVTOOLS`.
