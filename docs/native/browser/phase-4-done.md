# Phase 4 — completion note (2026-11-23)

Status: done. Decisions are in `context.md` (K54–K68). The code is on `browser/cef-spike` and
was merged into `AK/monocode_enhancements` (`8ae0ef71`).

## What was done

### Processes: no `fork`
- **Child processes.** Every child started by `monocode-core` is launched with `posix_spawn` on macOS
  (`process::spawn/output/status`).
  - std does not reset the signal mask in `posix_spawn`. So the calling thread's mask is
    cleared during the spawn.
  - A bare program name + a changed PATH made std fall back to `fork`. The program is now resolved
    to an absolute path on that PATH (`program_on_path`).
  - `pre_exec` was removed. Background priority is set with `setpriority` after the spawn.
- **Terminals (K68).** PTY children start through the small `monocode-pty-exec`: it takes the
  controlling terminal, resets signals and switches to the program with `execve`.
  - If the helper is missing, the app's own image initializer trampoline is the fallback path.
  - Build scripts, the bundle, CI and release workflows also build and package the helper.

### 4a
- **Phase 3 leftovers.**
  - The ~48 px difference in DevTools was not a real gap: with `ui_scale` at 90%, GPUI pixels and
    AppKit points had been compared.
  - "Send Selected Element to Agent" in the DevTools menu sends the element selected in Elements
    (`$0`, from DevTools' own CDP session).
  - A download started by a popup goes to the folder of the page that opened it.
  - Smooth scroll was measured, no problem: median 8.3 ms, 1 long frame in 1350 frames.
- **Audio and printing.**
  - Speaker icon on the tab, muting and a tab menu; the muted state is saved.
  - ⌘P and "Print…" open Chromium's printing; the macOS print panel appears.
- **Memory Saver and leases (K64).**
  - The pure policy is in `browser/lifecycle.rs`.
  - A discarded tab reloads when it is seen or when an agent uses it; the scroll position
    comes back.
  - The setting is in Settings → General: Off / 15 / 30 / 60 min / 4 h.
- **Battery Saver (K52).** Chromium's is off. On low battery, background tabs without a lease
  are frozen.
- **Site permissions (K63).**
  - Requests are asked in a banner that does not cover the page.
  - In an agent's background tab, requests are denied and reported to the agent as
    `permissionRequest`.
  - There is a site info button and a reset in Settings.
- **Certificates (K62).**
  - On local addresses, a self-signed certificate is accepted without asking.
  - On others a GPUI warning appears; "Proceed" is valid only for the session.
  - To the agent: `browser_cert_error`.
- **History (K55, K65).**
  - Per-project SQLite, 90-day retention.
  - ⌘Y window and address bar suggestions.
  - `browser_history` for the agent.
- **New tab (K66).**
  - A GPUI page; the CEF browser is not created until you navigate.
  - Content: the project's dev servers, recently opened, most visited.
  - In a browser tab, ⌘T now opens a new tab.

### 4b
- **Password vault (K56, K57, K60).**
  - Per profile, `Browser Passwords/<profile>.db`. Every value is encrypted with AES-256-GCM
    (`ring`); the key is in the Keychain.
  - "Save password?" banner; "Fill as …" and a key menu in the toolbar.
  - Settings → Passwords: Touch ID for show/copy/edit.
  - The agent fills with `browser_fill_login`; passwords are masked in all tool responses.
- **Import (K61).**
  - Cookies and passwords from Chrome, Arc and Brave; passwords enter the vault under the
    `merge_logins` rule.
  - Google and YouTube cookies, including country domains, are not imported.
- **QR passkey with a phone (K58, K59).**
  - Bluetooth permission and power state are checked; if there is a problem, a banner appears.
  - The agent sees `passkeyRequest` and can cancel it with `browser_dialog dismiss`.
  - The dev bundle is signed with the "Monocode Local Signing" certificate if it exists
    (`scripts/signing-cert.sh`).
  - `com.apple.security.device.bluetooth` was added to the distribution entitlements.
- **Microphone.** The page's `getUserMedia` is held, when there is no macOS decision, until the app
  asks the question itself first (`browser::media`).

## Deviations from the plan
- **Battery Saver freezes background tabs instead of lowering them to 30 fps.** A windowed view has no
  per-tab frame rate; Chromium's setting is also global.
- **Trampoline + separate helper for PTY.** The controlling terminal cannot be acquired with
  `posix_spawn` file actions (K68).
- **Autofill is in the toolbar; there is no dropdown over the page (K44).**
- **Division of work (K67).** Builds in worktrees filled the disk, even with a shared target. From
  mid-phase on, agents only wrote code; builds and tests were run in the main worktree.

## Deferred / handed over to Phase 5
- **1Password.** Phase 5's first extension. Once installed, our own save and fill offers will turn off
  (`password_extension_installed()`).
- **Partitioned (CHIPS) cookie import.** CEF 156's `CefCookie` has no partition key.
- **HTTP Basic auth passwords.** Neither imported nor saved.
- **Disk I/O throttling for background children.** There is no public API to set it for another process.

## Measurements
- **Memory Saver.** 10 tabs: helpers 1507 MB / 14 processes. With 8 discarded, 461 MB /
  6 processes.
- **Battery Saver.** With Chromium's forced on, the visible tab ran at 30.3 fps; with ours on, the
  visible tab ran at 119.6 fps, and the background tab's timer stopped for 65 s.
- **PTY exec step.** With the app itself ~270 ms warm, 4.6 s cold (debug, 367 MB).
  With `monocode-pty-exec` <10 ms.

## Tests
- On the merged code (with AK, `8ae0ef71`):
  - core 1460/1460, cef 21/21, script tests 32/32.
  - GPUI 1424/1425. The remaining `large_tsx…` is the failure known since Phase 2.
- Clippy `-D warnings`: Phase 4 code is clean. Four findings from AK remain (monday.com, PR
  dialog, database tests); this phase did not touch them.
- The bundle packaging test's fixture was fixed: the helper, `monocode-pty-exec` and the framework
  were missing (broken since Phase 1).

## Verification in the real app
- **What agents verified with the tools in separate bundles:**
  - certificate errors and local self-signed certificates;
  - background permission denial;
  - Memory Saver discard and reload;
  - audio state and persistence of muting;
  - ⌘P's print panel;
  - history recording and `browser_history`;
  - popup download;
  - DevTools measurement.
- **Tested only with tests:**
  - permission and certificate UI;
  - new tab page, ⌘Y and address suggestions;
  - password vault and autofill;
  - import UI;
  - Bluetooth and microphone banners;
  - the terminal in the bundle.
- **Awaiting the user's manual testing:**
  - signing certificate;
  - Gmail QR;
  - real import;
  - saving and filling passwords;
  - microphone;
  - terminal;
  - profile lock on quit.

## Known issues
- **QR and microphone** ask for permission again on every build without a stable signature. Because
  `SOCode.app` carries the same bundle id, the TCC entry conflicts (§11).
- **The microphone fix rests on a hypothesis.** That the audio service waits on the macOS prompt was
  inferred from logs and source, not verified live.
- **Blind spots of audio detection:** `new Audio()` not attached to the document, shadow DOM, Web Audio
  and out-of-process iframes.
- **A popup opened for a download** stays as an empty tab. Downloads from `noopener` links are not
  redirected.
- **Permission requests:**
  - Chromium shows only one permission prompt at a time.
  - macOS may ask during device enumeration before the background denial.
- **After a certificate error,** the tab's URL and title sometimes stay stale.
- **Password masking** does not cover cross-origin iframe inputs or transformed passwords (hash, base64).
  Screenshots are not masked either.
- **A discarded tab** loses its back/forward history.

## Developer hooks
Not user-facing.
- `MONOCODE_BROWSER_DISCARD_AFTER_SECS`, `MONOCODE_BROWSER_BATTERY_LOW=1`,
  `MONOCODE_BROWSER_CHROMIUM_BATTERY_SAVER=<0-3>`
- `MONOCODE_BROWSER_FIDO_LOG=1`: Chromium's device-log to `chromium.log`.
- `MONOCODE_PTY_EXEC=<path>`: location of the PTY exec helper (integration test).
- `MONOCODE_BROWSER_GRAB_DEV` now also takes the `selected`, `print`, `mute` and `audio` commands.
- From Phases 3 and 2: `MONOCODE_BROWSER_GRAB_DEV`, `MONOCODE_BROWSER_OPEN`,
  `MONOCODE_BROWSER_AGENT_DEV`, `MONOCODE_BROWSER_OPEN_DEVTOOLS`.
