# Browser: a full Chromium-based browser — context and decisions

Status: decision document; Phases 0–3 done. Started: 2026-11-20. Branch: `browser/cef-spike`.
This document collects the **why** of the work, **all decisions** made, the technical **details** and the **phase plan**
(§12). Phase completion and the rule for keeping this document current are in §13.
Research reports are under `research/` (in English):

| Report | Contents |
|---|---|
| `research/01-orca-features.md` | The 181 features of Orca's browser, in 20 groups, their sources and who they serve |
| `research/02-orca-core-architecture.md` | Orca's embedding, session, tab, layout and IPC architecture |
| `research/03-orca-agent-cdp-network.md` | Agent control, CDP proxy, snapshot, element grab, cookie import, screencast |
| `research/04-orca-full-browser-subsystems.md` | Extensions, passwords, passkeys, permissions, downloads, dialogs, discard |
| `research/05-rust-chromium-embedding-options.md` | Options for embedding Chromium in Rust/GPUI, CEF details, Atlas/Dia/Arc comparison |

---

## 1. Problem statement

The SOCode native app (Rust + GPUI, `crates/monocode-gpui`, shared services in
`crates/monocode-core`) gets a **full-featured, Chromium-based browser**.

- The existing WebKit-based browser is **removed completely**. The design does not refer to it
  or reuse its details; we act as if writing from scratch.
- The reference product is **Orca** (`stablyai/orca`, Electron 43, version examined 1.4.259 /
  repo `45aa8730`). The features of Orca's browser are copied in phases.
- First a **developer browser** (localhost, DevTools, testing by the agent), then a
  **fully functional browser** (passwords, extensions, profiles, import).
- First goal: open an **extremely fast** Chromium tab inside SOCode
  (same frame rate and input latency as Chrome, 120 Hz ProMotion).

## 2. Decision list

| # | Topic | Decision |
|---|---|---|
| K1 | Engine | **CEF** (Chromium Embedded Framework), from Rust via the `cef` crate (tauri-apps/cef-rs). Target version CEF 156.x (Chromium 156). |
| K2 | Installed Chrome | The user's installed Google Chrome is **not driven**. Like Orca: our own embedded Chromium + **import** from Chrome (cookies, passwords, extensions). An optional "connect to external Chrome with a separate profile" mode later, not a priority. |
| K3 | Drawing (compositing) | The main surface is a **native child view** (macOS NSView). **OSR** (offscreen rendering → GPUI texture) only where GPUI must draw over the page (overlays, tab previews, agent markers) and on Linux/Wayland. |
| K4 | Extensions | In the first phases, embedded tabs are **accepted to have no** extensions/Chrome password manager/permission bubble. Goal: a chosen set of **20–30 extensions** works (not the whole Chrome API surface). |
| K5 | Priority | Dev browser first, then the full browser. |
| K6 | Agent layer | Agent tools are designed **from scratch after Orca's command set**, built on in-process **CDP** (not injected JS). Also, for external tools, a per-tab **Chrome-compatible CDP endpoint** (dev-browser `--connect`, agent-browser, Playwright, chrome-devtools-mcp). agent-browser is not bundled with the app. |
| K7 | CEF distribution | **Revised (Phase 0, 2026-11-20):** the CEF framework ships **inside the app bundle** (`Contents/Frameworks`). The first decision was "downloaded separately"; because Chromium's macOS sandbox only lets helper processes read from the running app's bundle, a downloaded framework could not load with the sandbox on (a separate runtime bundle via `main_bundle_path` was also tried and did not work). Embedding was chosen over turning off the sandbox. |
| K8 | Download timing | **Void** (K7): no download. CEF starts when the first page is shown (lazy). |
| K9 | Framework source | **Revised:** the framework comes from the CEF SDK that `cef-dll-sys` downloads during the build (Spotify minimal distribution); the bundle script copies it and signs it with our identity. **Revised (2026-11-27):** the bundled framework is a build of the same CEF version with H.264/AAC/HEVC enabled (`scripts/fetch-cef-codecs.sh`, source `qinuoyun/bottreas-cef`, SHA-256 pinned); for an unpinned version it falls back to the Spotify framework. The app is still compiled against the Spotify SDK (headers and API hashes are the same). |
| K10 | Version lock | The app is **locked to a single, exact CEF version** (API hash; `cef = "=156.7.0"`). A CEF upgrade = crate upgrade + new app version. |
| K11 | WebKit | **Removed completely**, not kept as a fallback. |
| K12 | Platform | **macOS, Windows, Linux** will be supported. Implementation order: **macOS first**, the others later. The architecture is built for all three platforms from the start. |
| K13 | Validation test | **No** separate pre-test for MDM/EDR (Iru, SentinelOne); issues will show during development. |
| K14 | Tabs (Phase 1) | **Every browser page is a tab of a tab group** (`docs/native/tab-groups.md`; no separate tab strip inside the pane, no separate title tab either). A new page goes into the group the router chooses (the focused group). Popups and `target=_blank` are added as tabs in the opening page's group, right behind it; a page opened in the background does not steal focus and waits as a hidden tab. |
| K15 | Profile | **A single shared profile by default**; a project that wants it turns on an **isolated profile** in settings (separate `CefRequestContext`, `Profiles/<project>`). |
| K16 | Overlay | While a menu/modal/notification covers the page, the page's **last frame** (CDP `Page.captureScreenshot`) is drawn in GPUI; the native view is not hidden but moved outside the window (in a hidden view Chromium stops drawing and no image can be taken). The permanent solution is OSR in Phase 3. |
| K17 | Shortcuts | While the page has focus, the app's ⌘/⌃ shortcuts win; **editing shortcuts (⌘C/V/X/A/Z, ⇧⌘Z) stay with the page**. ⌘F is our find in page, ⌘R reloads the page, ⌘L the address bar, ⌘+/−/0 page zoom. |
| K18 | DevTools | **Revised (Phase 1):** separate window. The docked form was tried; on macOS CEF cannot open DevTools in Alloy style ("Alloy style is not supported for this browser") and Chrome style cannot be placed inside a host view: `ShowDevTools` with a child view stopped at a CHECK and closed the app. **Revised (Phase 2):** docked DevTools arrived (K28); the separate window is only a fallback. |
| K19 | Link routing | localhost and project ports open in the SOCode browser, others in the system browser; a setting can choose "everything in SOCode"; **⇧-click opens the other side**. |
| K20 | Restore | The previous session's tabs load **when they become visible** (lazy). A discarded tab loads the same way (K64). |
| K21 | Agent scope (Phase 2) | The agent sees and drives the browser tabs **in its session's project** and **the ones it opened**; other projects' tabs are invisible. |
| K22 | Agent profile | A tab the agent opens uses **the project's profile** by default (logins included); with `isolated: true` a **temporary in-memory profile** (empty `cache_path`, deleted on close). |
| K23 | Background tab | An invisible tab the agent drives lives in a **visible view moved outside the window**, as with overlays (drawing and screenshots continue). Real headless in Phase 3 with OSR. **Addendum (2026-11-27):** after a command finishes it draws for 20 s more (AGENT_ACTIVE); `browser_tab_keep_visible` / `browser_tab_open keep_visible` keeps the tab visible until released, until the tab closes, or until it goes unused for 30 min. While the window is not on screen Chromium counts pages as "occluded" (hidden) and says so only when the state changes: a kept tab is told `WasShown` again once a second. On a page just out of hiding, a command waits until `visibilityState` is "visible" (≤1 s). |
| K24 | Phase 2 tool set | tabs (list/open/close/show), goto/back/forward/reload, wait (text/url/selector/load), snapshot (interactive/selector/depth), click/fill/type/press/scroll, screenshot, eval, console, network, **dialog**. The rest in Phase 3 (Playwright can already do it through the external CDP endpoint). |
| K25 | Approval | The tool that is not on the allow list and asks for user approval: **`browser_eval`** (and later cookie/storage writes). The rest are free (the `db_execute` model). |
| K26 | External CDP endpoint | An endpoint **per profile, at browser level**: multiple targets, `Target.createTarget` opens a new tab (Playwright `connectOverCDP`, dev-browser `browser.newPage()`). Always our proxy; CEF `remote_debugging_port` is off. Loopback, random token, requests with an `Origin` header refused, Host check. |
| K27 | Endpoint distribution | Turned on and off in settings; **on by default** (2026-11-22, user decision; it was off in the first version, saved settings are switched to on once). Given to agent sessions SOCode starts via env (`MONOCODE_BROWSER_CDP`), not written to argv; also a **copy** button in settings. No fixed port (9222). |
| K28 | Docked DevTools | **Done (Phase 2):** the DevTools frontend (`devtools://devtools/bundled/devtools_app.html?ws=…`) sits below the page in its own Alloy view, connected to the proxy's page endpoint with an **internal token** (only the `devtools://devtools` origin; works even when the external CDP setting is off). The separate window is the fallback. |
| K29 | Phase 1 leftovers | **In parallel** with the agent work, on a separate track: `cef::shutdown`, `window.opener`, unowned popup, measurement. Focus to dialogs on the agent track (together with the dialog tool). |
| K30 | Testing | Unit (snapshot fixtures, proxy guard) + GPUI tests + **end to end with real CEF**: a local test page, scenarios with the MCP tools, a Playwright `connectOverCDP` smoke test. |
| K31 | Snapshot format | Indented text: `[@e3] button "Save"`, landmarks `[Main Content]`, state suffixes at line end (`checked`, `value="…"`, `focused`, `disabled`, `expanded`). Not JSON. |
| K32 | Snapshot size | Default `interactive` (interactive elements, headings, landmarks); `full` optional. Both **30 KB**; where cut, a hint "narrow with `selector`/`depth`". |
| K33 | Stale ref | Refs are bound to the document identity (main frame loader id). If a node disappeared in the same document, recovery by **role + name + nth**; after navigation `browser_stale_ref`. |
| K34 | User ↔ agent | If the user gave input to a tab in the last 2 s, the agent's input action returns `browser_user_active`; a running action is not interrupted. User input is never blocked. |
| K35 | Queue | FIFO per tab; CDP calls on the main thread. Timeout per command 30 s (`wait` at most 120 s). If the tab closes/crashes, pending commands immediately get `browser_page_gone`. |
| K36 | Console/network | A ring buffer on every page **from opening** (console 500, network 300 entries; no bodies, `Network.getResponseBody` on demand). |
| K37 | Screenshot | MCP image content; default viewport, JPEG, longest side ≤1568 px; `full_page` and `path` (write to file) optional. |
| K38 | Shared CDP session | **Revised (Phase 2):** the page's raw DevTools channel is single and shared (`CdpClient`), but each external client and the DevTools frontend open **their own session** to the page over the channel (`Target.attachToTarget` to itself, flatten). Reason: V8 ignores a second `Runtime.enable`, and Playwright would hang. The shared session is only a fallback (then `*.disable` is swallowed). `Emulation.*` is still page-wide: a client's settings also affect the internal tools and the user. A client's `Target.setAutoAttach` is forced to `waitForDebuggerOnStart:false, flatten:true` and cannot be turned off. |
| K39 | Agent tab placement | The **group containing the session's chat**, in the background (does not steal focus); if the chat is not visible, the focused group. |
| K40 | URL policy | **Revised (2026-11-27):** allow list: http/https, `about:blank`, data, blob, and **`file:` inside the project folder (and `<project>-worktrees`)**: a `file:` URL, an absolute path, `~/` or a path relative to the project (`dist/index.html?x=1#a`); symlinks are resolved and the boundary checked that way, another machine's `file://host/…` address is refused. Others (`chrome:`, `devtools:`, `javascript:`, `view-source:`, `file:` outside the project) get `browser_url_refused`. The user can type an absolute/`~/` path in the address bar; the file editor shows "Open in Browser" on HTML/SVG files (saves and opens; if the project has a tab on that file it comes forward and reloads). |
| K40a | Screen size | **(2026-11-27)** `browser_resize`: gives the page a fixed screen via CDP `Emulation.setDeviceMetricsOverride` (width × height, DPR, mobile, touch, user agent) or a preset (iphone-14, pixel-7, android-small 360×640 …); independent of the tab's size, persists across navigations; re-applied before a command on a new CDP client; removed with `reset`. The toolbar shows the size, and clicking it lets the user reset. On a touch screen a left click is an `Input.dispatchTouchEvent` tap: `Emulation.setEmitTouchEventsForMouse` locked up input in CEF. `browser_swipe` sends touchstart/move/end. A hidden page does not respond to touch: the tool says `browser_page_hidden`; a page the agent keeps is told `WasShown` once a second against Chromium's own occlusion check (K23). The screenshot response gives the CSS px → image px ratio. |
| K40b | Small rough edges | **(2026-11-27)** `browser_query`: by selector, count, text, form value (password masked), checked/disabled, visibility, box, requested attributes and computed styles; it runs a fixed reader function, not agent code, so it needs no approval (per K25 `browser_eval` stays approval-gated). A ref click first tests the point with `DOM.getNodeForLocation`: if it is not the element (or its `label`), it re-measures 6 times at 150 ms intervals until layout settles; if still covered it clicks and reports what covers it. `browser_screenshot` crops a single element with `ref`/`selector` (+`padding`). `browser_wait` looks for text/selector in same-origin frames, in every frame in the same process (isolated world, `file:` included) and in OOPIF sessions. `browser_network` filters: `host`, `path` (full segment or glob), `method`, `status` (404/4xx/failed). |
| K41 | MCP server | Named `monocode_browser`, tools `browser_*`; same pattern as the `db`/`code` bridges (loopback listener + session token + `browser-mcp` stdio subcommand), but every call goes to the **main thread**. Fixed error codes: `browser_no_page`, `browser_page_gone`, `browser_stale_ref`, `browser_no_ref`, `browser_user_active`, `browser_dialog_open`, `browser_timeout`, `browser_url_refused`, `browser_cdp_error`, `browser_not_started`, `browser_cert_error` (K62: untrusted certificate; the agent cannot proceed), `browser_no_login` (K57: for `browser_fill_login` there is no saved login for the site, the profile is temporary, the vault is locked or the password manager is off). |
| K42 | iframe | Phase 2: same-origin iframes in the snapshot; OOPIF (cross-origin) as a separate session via `Target.setAutoAttach` flatten, ref → `sessionId`. |
| K43 | Phase 3 scope | OSR left Phase 3. Phase 3 = agent improvements + Grab + PDF/upload/download + items carried over from Phase 2. |
| K44 | Overlay | No OSR; the "last frame" (K16) is permanent. **A single hook** in GPUI's overlay layer (deferred/anchored): every overlay that intersects the page reports cover by itself, tooltips included. OSR is tied to the Linux/Wayland phase (Phase 6). |
| K45 | Action effects | click/fill/type/press/scroll **always** return their effects: if a navigation starts, 50 ms grace + at most 5 s to settle, then 100 ms of DOM quiet (at most 750 ms). Content: URL/title change, new tab/popup, download, console errors, dialog, **at most 40 lines of delta**; beyond that it says "take a snapshot". |
| K46 | Delta snapshot | `browser_snapshot {delta: true}` optional; the baseline is the page's last snapshot. `expect_url` is an optional guard on every page tool (`browser_expected_url_mismatch`). |
| K47 | Presence UI | On a tab the agent uses, a **tab badge** + in the toolbar an "Agent is using · <session>" label and a control button; removed 20 s after the last command. **No** cursor animation or glow. |
| K48 | Control | While the agent is active (last command ≤20 s), the user's **click or key press** on the page takes control (scrolling and mouse movement do not). The agent's input tools return `browser_user_control` (saying when to retry). Control returns to the agent with the "Give back to agent" button or when the user leaves it alone for **16 s**. Replaces K34's 2 s rule. |
| K49 | Grab | Toolbar button + shortcut + right-click "Send to agent". The selected element goes to the chat composer as a **pill**: to the session of the agent that opened the tab, otherwise to the focused chat. Contents: selector, a11y role/name, nearby text, computed style summary, ≤4 KB HTML, React component name + source file, cropped image. Secrets (password field values, token-like attributes) are scrubbed. |
| K50 | New tools | `browser_pdf`, `browser_upload`, `browser_download` as local tools. HAR and intercept only via external CDP (Playwright). |
| K51 | File boundary | Upload only files in the project folder; download and PDF write only into the project folder. |
| K52 | Battery Saver | **Revised (Phase 4, 2026-11-23):** on low battery only **background tabs** slow down (the plan said 30 fps; in the implementation they are frozen, see below); the visible tab and the tab the agent drives stay at full speed. Can be turned off in Settings → Browser. **Implementation (Phase 4):** Chromium's Battery Saver is global (it caps all frame sinks at 30 fps, the visible page included) and a windowed view has no per-tab frame rate (`set_windowless_frame_rate` is OSR only). So Chromium's is always off (`battery_saver_mode.state` = 0). A hidden tab already draws no frames at all; our Battery Saver, on low battery (IOKit early warning <22% or Low Power Mode), **freezes** a background tab with no lease that has been idle for 1 min (`Page.setWebLifecycleState frozen`), and unfreezes it when shown or touched by the agent. |
| K53 | Phase 3 division of work | **Revised (Phase 4, K67):** ~~Parallel agents edit in separate worktrees but build with one shared `CARGO_TARGET_DIR` (disk).~~ Verification: end-to-end agent on the merged branch + a round with the tools in the user's app. |
| K54 | Phase 4 split | **4a**: Phase 3 leftovers, Memory Saver/throttle, basic features (permissions, certificates, history, new tab, audio, printing). **4b**: password manager, autofill, passkey (hybrid), import. The first task is the `posix_spawn` switch (§11 "Process left after exit"). |
| K55 | Data scope | Passwords and site permissions are **global** (per profile). History is recorded **per project**, searchable globally. |
| K56 | Password vault | A single **encrypted SQLite** file; the key in the Keychain, unlocked with a single approval/Touch ID (no Keychain item per entry). **Implementation (Phase 4):** per profile `<data>/Browser Passwords/<profile>.db` (next to Chromium's folder, like history; no temporary profile). Site and username in the clear, password per value AES-256-GCM (`ring`; random nonce, the row's origin as AAD), a key check value in the file. The key is random 256 bits, a single generic-password item in the Keychain (service `dev.usemono.gpui.browser-passwords`, account by data folder), read once per run in the background (when Chromium starts, if there are entries). Refusal/cancel → no crash, passwords "unavailable", reason and "Try again" in the band/Settings; if vaults exist but the key does not, no new key is written. Before show/copy/edit, LocalAuthentication (Touch ID or account password), valid for 5 min; a copied password is cleared from the clipboard after 2 min. Saving: `watch.js` in an isolated world (submit + password field → successful if the form goes away in the same document or the next document shows no password field for 2.5 s; failed if the form comes back; in two-step sign-in the username is held for 5 min), a "Save / Never for this site / ×" band below the toolbar, a changed password gets "Update". Autofill: when a login field gets focus, "Fill as …" in the toolbar (K44: no dropdown opening over the page), a key icon in the address bar lists the site's logins; filling via CDP in an isolated world (value as an argument, `input`/`change` events). |
| K57 | Agent ↔ passwords | The agent **can fill a saved login but cannot see it**: password values are masked in snapshot, console, network, Grab and `browser_eval` results. **Implementation (Phase 4):** `browser_fill_login {ref?, username?}` (an input tool, results are K45 effects). All responses of the page tools (errors, effects/delta included) are masked as `••••` with the site's saved passwords and the passwords the user typed on that page (plain, JSON-escaped, URL-encoded forms); the snapshot never shows a password field's value; Grab text is masked; clients of the external CDP endpoint do not hear the app's `__monocode…` binding calls. A transformed password (hash, base64) is not masked. |
| K58 | Passkey | Only **QR with a phone (hybrid/caBLE)**. USB keys and platform passkeys (Touch ID / iCloud Keychain, Apple's `web-browser.public-key-credential` entitlement) are out of scope. A `CBManager.authorization` check before the QR; no permission/Bluetooth off → an "Open Settings" band on the page; to the agent `bluetooth_denied` in `passkeyRequest`. 1Password/iCloud passkeys on the phone work this way. |
| K59 | Dev signing | A fixed local certificate (`MONOCODE_NATIVE_LOCAL_SIGNING`) is the default for developer builds: with ad-hoc signing, TCC permissions (Bluetooth, camera, microphone) and Keychain "Always Allow" are dropped on every build. |
| K60 | Password extension | **Revised (start of Phase 5, 2026-11-23):** the mandatory first extension of Phase 5 is **Proton Pass** (1Password later). The architecture (§8 hybrid / our own layer) is chosen by trying both paths with Proton Pass: whichever works and is more comfortable. While the extension is installed, our own password manager shows no save/suggestion (can be turned on in settings; `password_extension_installed()`). |
| K61 | Import | **Chrome, Arc, Brave** together; cookies + passwords. Started manually, one-off; re-importing merges. No automatic sync. **Phase 4:** passwords go into the target profile's vault with the `merge_logins` rule (origin + username; the one with a different and newer password wins, on a tie the saved one stays), "never save" sites into the vault's list; if the vault cannot be opened, "read but not saved: <reason>". |
| K62 | Certificates | Self-signed is accepted automatically on `localhost`, `*.localhost`, `*.local`, loopback, private and link-local IPs (and `0.0.0.0`). Elsewhere a GPUI warning instead of the page ("Back to safety" / "Proceed (unsafe)"); the exception is host + certificate fingerprint, only while the app is open, not written to disk. "Not secure" in the address bar. To the agent `browser_cert_error`. |
| K63 | Permissions ↔ agent | In the agent's background tab permission requests are **denied** by default and reported to the agent (`permissionRequest`, `denied_background`); in the tab the user is looking at, the question goes to the user (a band below the toolbar that does not cover the page). The agent cannot grant permissions. Decisions per profile in `Profiles/<profile>/monocode-site-permissions.json`. |
| K64 | Memory Saver | Not discarded: tabs playing audio, active, last used by the agent (lease), with an unsubmitted form, with DevTools open. Agent and visibility **throttle leases** are the same mechanism. **Implementation (Phase 4):** `browser/lifecycle.rs` (pure policy). Leases: visible/covered/drawn outside the window for the agent, a running command or a connected external CDP, the agent in the last 20 s, DevTools, capture, an ongoing download, a pending dialog, a pinned tab; asked of the page (right before discard/freeze, isolated world): playing media, a hand-edited form not `submit`ted, a `beforeunload` listener, no answer. Setting: Settings → Browser "Browser memory saver" (Off/15/30/60/240 min, default 30). Discard: the CEF browser closes, the tab keeps URL/title/zoom/scroll, it reloads via the K20 path when seen or when the agent uses it (`browser_tabs` says "discarded"); back/forward history is lost. |
| K65 | History ↔ agent | The agent sees only the history of **its session's project** (`browser_history`). |
| K66 | New tab | The project's running dev servers (open ports), recently opened, most visited. |
| K67 | Build location | **No builds at all** in agent worktrees (cargo check/test included). A shared `CARGO_TARGET_DIR` did not work: cargo compiles workspace crates separately per source path, each worktree added its own copies and the disk filled up three times. Parallel agents only write code in worktrees; builds and tests are run on the merged branch, in the main worktree. |
| K68 | PTY start | On macOS terminal children are started without `fork`: `posix_spawn` (`SETSID`, `CLOEXEC_DEFAULT`) starts the small `monocode-pty-exec`; it makes the PTY its controlling terminal (`TIOCSCTTY`) and `execve`s the program. Because `posix_spawn` file actions run before setsid, the controlling terminal cannot be acquired directly. If the helper is missing, the app's own image initializer trampoline is the fallback (~270 ms, helper <10 ms). In the bundle at `Contents/MacOS/monocode-pty-exec`. |
| K69 | Extension architecture | **Our own extension layer (§8 b, the Orca model).** Spikes (2026-11-23, Proton Pass): hybrid (`--load-extension`) worked for content scripts/storage/messaging, but `tabs.query`/`windows` do not see Alloy tabs, extension pages cannot open top-level in Alloy, there is no install/update API, and it relies on undocumented behavior (`browser/ext-spike-hybrid`). Our own layer (`browser/ext-spike-own`): `mcext://` scheme, `chrome.*` shim, the background as a worker in a hidden page, content scripts via CDP into isolated/MAIN world, APIs on the main thread with our tab model; all four success criteria passed. Choice: independent of CEF upgrades, agent and UI fully ours; the cost is compatibility work per extension. **Implementation (Phase 5a):** core `browser/extensions` (CRX3 verification, zip, manifest+i18n, match patterns, WAR decision `access.rs`, SQLite `storage`, `tabs` model, Web Store/Omaha, permission warnings, `shim.js` + `external.js`), cef `extensions.rs` (the `mcext` scheme in every process, a factory per profile, streamed responses, a `CefURLRequest` fetch proxy: streaming + abort + the profile's cookies with `credentials: include`), gpui `browser/extensions/` (serve, instance, dispatch, pages, tabs, toolbar) + Settings → Browser. Scope: an extension is installed into the app once (`<data>/Browser Extensions/<id>/<version>/`); each profile runs its own instance (the shared profile when the engine starts, an isolated project profile with its first page; data in `Browser Extensions/Data/<profile>/<id>/`, sign-in per profile); temporary agent profiles never run them. Background: a dedicated worker in a hidden Alloy page, restarts at most 5 times in 5 min after a crash; `onInstalled` when the profile first sees the version, `onStartup` on every launch (listeners added late still hear it within 15 s). Bridge: a per-run token only in the shim; `__mcext/*` only for the extension's own contexts; web pages only WAR. Content scripts via CDP into an extension-specific isolated world (binding only there, `__monocodeExt_*`) and the MAIN world; OOPIFs via auto-attach sessions, held until the scripts are ready. `externally_connectable`: MAIN world `external.js` ↔ isolated world relay (DOM event). Every async method from a single adapter (callback + promise + `lastError`); a QuickJS test calls 420 methods. Popup: a separate borderless window (K44), CEF auto-resize (25×25–800×600), closes on blur/Esc/`window.close()`. Updates: 60 s after launch and every 5 hours; a version that adds new warnings waits for approval. Installing/removing extensions is closed to the agent. Development hook `MONOCODE_BROWSER_EXT_DEV` (state.json, command file; `scripts/browser-extensions/`). |
| K70 | Phase 5 order | **Done (2026-11-24):** Proton Pass verified with the user's sign-in; skill `.claude/skills/browser-extension/`. First **Proton Pass** is verified end to end (the user's real sign-in, vault, in-field filling, popup); then other extensions. At the end of the phase, a **skill file** is written from the experience: the method for adding a new extension to this layer (API inventory, shim, tests, known pitfalls). |

## 3. Reference: what Orca does and what we take

On the desktop Orca shows each page as an Electron `<webview>`; in headless mode an
offscreen `BrowserWindow`. There is no external Chrome backend; it never drives the installed Chrome.

### 3.1 Design decisions to take
1. **Persistent `pageId`**: the page identity is independent of the live renderer. Identity, tab and history
   are kept through lazy creation, discard, crash recovery and profile changes.
2. **The view is never recreated**: when a tab moves between splits only its position changes;
   if the UI unmounts, the view is "parked". In GPUI: the page owner is outside the view tree,
   layout only gives a position.
3. **Event-driven bounds sync**: window events trigger the sync, no work is done when idle.
4. **Single authority**: a central host always creates a new page with URL/profile/policy;
   the policy is set up before the first navigation.
5. **Two-stage discard** (Memory Saver): idle time measured with an awake clock; not discarded while loading,
   while DevTools/an agent is attached, with an unsaved form, while playing audio; comes back with the same id.
6. **Counted throttle lease**: screencast, agent and capture turn off background throttling;
   it turns back on when the last lease ends.
7. **Correct tab visibility**: a background tab really becomes `hidden`.
8. **Popup policy in the center**: normal opens become tabs; OAuth/named popups get a separate window
   that keeps the opener; a rate limit on gestureless script opens (4 tabs / 2 s);
   a tab the agent opens does not steal focus.
9. **A single shortcut table**: app shortcuts are caught before the page, the rest go to the page;
   except IME composition, AltGr and keys injected by the agent.
10. **One screencast per page, many subscribers, credit-based flow control** (remote/mobile view).

### 3.2 Orca's agent layer (details: `research/03`)
- Uses the Vercel `agent-browser` CLI; in front of each tab a token-protected, loopback
  **CDP proxy** that presents itself as a single-page Chrome: it answers discovery locally,
  swallows `Page.bringToFront`, runs screenshot/PDF/navigation/input through its own path,
  and forwards the rest to the debugger.
- A ready but unused **snapshot engine** in the repo (`src/main/browser/cdp/snapshots/snapshot-engine.ts`):
  accessibility tree + interactive roles + a `cursor:pointer`/`onclick` DOM scan,
  ref → DOM node id, iframes separate. **Reference for the Rust port.**
- Command set: tab list/create/switch/close, goto/back/forward/reload, wait (text/url/selector/load),
  snapshot (`--interactive`, `--delta`, `--selector`, `--depth`), screenshot (`--annotate`),
  full-screenshot, pdf, click/fill/type/select/check/hover/focus/drag/upload/scroll/keypress,
  coordinate mouse, eval, dialog, device/viewport, cookie, storage, console, network,
  HAR capture, intercept.
- **Action effects**: after each action it waits for navigation to settle; returns the snapshot diff,
  new tabs/popups/downloads/console errors. `--expect-url` blocks the operation on the wrong page.
- **Agent presence**: agent commands detected from the connection mark the page "agent is using"
  (ends 20 s after the last command); badge, glow, animated cursor;
  before a click the cursor moves to the target (≤1.5 s handshake). User focus is given back,
  agent input is refused during IME, agent keys cannot trigger app shortcuts,
  file pickers/printing are blocked on a page the agent drives, a user click takes control back.
- **Element grab**: closed shadow root + top-layer popover overlay; selector, paths, nearby text,
  attributes with secrets scrubbed, a11y role/name, computed style, ≤4 KB HTML, React component
  name and source file, PNG cropped to the element (≤2 MB). Goes to the agent as a Markdown "annotation"
  (≤20 per page); the agent reads them with `tab annotations`.

### 3.3 Orca's full-browser subsystems (details: `research/04`)
- **Extensions** (~27 thousand lines): a fake `chrome.webstorePrivate` for "Add to Chrome" in the
  Web Store; CRX3 download (Google hosts only) + a port of Chromium's `crx_verifier`;
  updates every 5 hours, holding back an update that adds a new permission warning.
  Written by them: action toolbar + popup, sidePanel, contextMenus, commands, windows, tabs,
  declarativeNetRequest (full port), webRequest (observation), webNavigation, cookies, downloads,
  notifications, permissions, management, storage.sync (local), native messaging.
  Unsupported: identity, MV2, history, bookmarks, tabGroups, debugger, proxy.
- **Passwords**: a vault per profile, each password sealed separately with the OS keychain; a port of Chromium's password form
  parser; save prompts from a successful-login heuristic; its own autofill dropdown;
  Touch ID; CSV import from 9 password managers and Chromium `Login Data` import.
- **Passkey**: USB FIDO keys, its own account picker.
- **Certificates**: a self-signed exception only on local dev hosts, bound to the tab and the certificate,
  5 min; a guard that prevents leaking to other tabs.
- **Permissions**: asked per origin (camera, microphone, location, notifications, clipboard read, MIDI,
  window-management, idle, local-network); silently granted (fullscreen, pointer lock,
  storage access, file system access); the rest (screen sharing included) denied; a single queue.
- **Downloads**: a non-colliding name in `~/Downloads`; the agent can request a download to a path.
- **Dialogs**: alert/confirm/prompt, HTTP auth, opening an external app → its own in-pane prompts.
- **Cookie import**: Chrome, Edge, Arc, Brave, Vivaldi, Chromium, Comet, Helium, Firefox, Safari.
  On macOS Keychain `"<Browser> Safe Storage"` → PBKDF2-SHA1 (salt `saltysalt`, 1003 rounds,
  16 bytes) → AES-128-CBC (IV 16 spaces); a 32-byte SHA256(host) prefix is dropped; `v20`
  app-bound cookies cannot be decrypted. Google cookies are deliberately not imported. One-off.

### 3.4 What Orca does not have
No bookmarks; no printing for the user (PDF for the agent); no platform passkeys; no screen
sharing; no browser MCP server (CLI + skill).

## 4. Target architecture

### 4.1 Why CEF, why a child view
- None of Atlas (OWL), Dia/Arc or Orca draws pixels offscreen and copies them; all of them
  show Chromium's own compositor output as a native view/layer.
- Child view = the same presentation path as Chrome.app: GPU process → `CAContext` → `CALayerHost`;
  no copy, in sync with the display, 120 Hz. IME, VoiceOver, drag and drop, cursors, `<select>`
  and color picker popups, context menus, fullscreen video for free.
- The cost: GPUI cannot draw **over** the page. GPUI overlays that intersect the page need a
  solution (see 4.6).
- A Chromium build of our own (the Atlas/Dia model) needs 2–4 Chromium engineers and constant maintenance;
  out of scope for now.

### 4.2 The reality of CEF "styles"
- CEF 156 always uses the Chrome bootstrap; the style is chosen per browser.
- **Alloy style**: content layer + CEF callbacks, supports OSR and a native parent.
  **No Chrome extension API**, no Chrome permission prompt, no password/autofill bubble,
  no print preview with a native parent on macOS.
- **Chrome style**: extension API, permission bubbles, autofill/password UI, download UI, device
  pickers. But it requires a CEF Views window (the window belongs to CEF), no OSR; on macOS a native parent
  is not supported (CEF issue #3294, open since 2022).
- **Result**: embedded tabs are Alloy style. A Chrome-style window only as a separate surface
  when needed (extension management, DevTools etc.). Open question to verify in the Phase 5 spike: do extension
  content scripts run in Alloy tabs that share the same profile with a Chrome-style window?
  (If yes, a hybrid extension model is possible.)

### 4.3 Process and file layout (macOS)
```
SOCode.app (GPUI, Rust)               ← the CEF browser process lives here (UI thread = main thread)
 └─ Contents/Frameworks/
     ├─ SOCode Helper.app             (utility/network)
     ├─ SOCode Helper (GPU).app       (allow-jit)
     ├─ SOCode Helper (Renderer).app  (allow-jit)
     ├─ SOCode Helper (Plugin).app
     └─ SOCode Helper (Alerts).app
   Helpers = a single small Rust binary (`monocode-cef-helper`, ~560 KB): starts the sandbox,
   loads the framework, `cef::execute_process`. Helper names carry the app's display
   name (`<App> Helper (Renderer).app`); Chromium derives the variants from the main helper name.

     └─ Chromium Embedded Framework.framework   (~250–300 MB, signed by us)

<data directory>/Browser/     ← root_cache_path (by data mode: dev / prod separate)
     ├─ Profiles/default/
     ├─ Profiles/<project-id>/       (per-project isolation)
     └─ (agent sessions: empty cache_path = in memory, deleted on close)
```
- `CefSettings`: `root_cache_path` as above; `framework_dir_path` points to the framework
  inside the bundle; `browser_subprocess_path` the helper; sandbox on;
  `remote_debugging_port = 0` (CDP in process); `windowless_rendering_enabled` only if OSR
  is used.
- On macOS the `cef` crate does not link the framework at build time; it loads it by path at runtime
  (`cef_load_library`). The build needs the CEF SDK (headers + `libcef_dll_wrapper` + framework);
  cmake + ninja installed. The SDK is kept at `CEF_PATH`: default
  `crates/monocode-gpui/target/cef-sdk` (`.cargo/config.toml`); the native scripts use
  `~/Library/Caches/Monocode/cef-sdk`, shared by all checkouts.
- CEF starts **lazily**: when the first browser pane is shown, after that frame (the pane first
  shows "Starting Chromium…"). Measured: warm start < 1 s; ~2.5 s on the first launch of a freshly
  copied bundle.

### 4.4 NSApp and the message loop (macOS)
- GPUI creates NSApp (`GPUIApplication`). CEF requires NSApp to conform to `CefAppProtocol`;
  otherwise `cef_initialize` crashes on a CHECK. Solution: add
  `isHandlingSendEvent`/`setHandlingSendEvent:` via the Objective-C runtime, swizzle `sendEvent:`,
  declare protocol conformance. Reference: `bokuweb/gpui-cef` `platform/cef/nsapp.rs` (MIT/Apache).
- `external_message_pump = 1`: `OnScheduleMessagePumpWork(delay)` records a deadline and
  signals a `CFRunLoopSource` on the main run loop; the source sets up a `CFRunLoopTimer` and
  calls `cef::do_message_loop_work()`. A 60 Hz fallback timer. A guard against re-entrancy in nested
  loops (menu, modal). gpui-cef measurement: median ~0.2–1 ms (the old 60 Hz timer ~15 ms).
- On Windows/Linux `multi_threaded_message_loop = 1` (CEF on its own UI thread) is preferred.

### 4.5 Tab, pane and page model
- The browser is a pane in SOCode's pane system: a tab of a tab group, in the same group as chat/file/
  terminal or in a split next to it (`docs/native/tab-groups.md`). Multiple pages are not a separate strip
  inside the pane but tabs in the group's own strip.
- Each tab is a `CefBrowser`; state (URL, title, favicon, loading, history, can_go_back/
  forward) from `CefDisplayHandler`/`CefLoadHandler`.
- Persistent `pageId`; the page owner (host) is outside the GPUI view tree; layout only gives bounds.
- The view of an inactive tab is hidden → throttling via Chromium occlusion (to be verified in
  Phase 0/1). In OSR, `WasHidden(true)` + begin frame stops.
- Discard policy (3.1/5) + `DISPATCH_SOURCE_TYPE_MEMORYPRESSURE`.
- Popups: `CefLifeSpanHandler::OnBeforePopup` → a new tab or a window that keeps the opener.
- Persistence: pane and tab list in the workspace (URL, title, profile, zoom); on restore, tabs
  sleep and load when they become visible.

### 4.6 Input, focus, shortcuts, overlays
- **Child view**: AppKit events go straight to Chromium's view (scroll phases,
  momentum, IME included).
- **Shortcuts**: `CefKeyboardHandler::OnPreKeyEvent`; if the key matches a SOCode keybinding
  it returns `true` and is dispatched to GPUI, otherwise it goes to the page. `OnKeyEvent` for keys
  the page did not consume.
- **Focus**: GPUI ↔ page switching via `CefBrowserHost::SetFocus` + `makeFirstResponder:`.
- **Overlay**: a two-stage solution for GPUI menus/modals/dialogs/drags that intersect the page:
  first hide the view and show an image of the last frame in GPUI; then (once OSR arrives)
  move the page onto an OSR surface for the duration of the overlay or draw the overlays with OSR.
- **OSR path** (Linux/Wayland and overlay surfaces): GPUI mouse/scroll/key events →
  `SendMouse*/SendKeyEvent`; IME → GPUI `EntityInputHandler` ↔ `ImeSetComposition/
  ImeCommitText/ImeFinishComposingText`; astral characters via `ImeCommitText`.
- **Agent input**: CDP `Input.dispatchMouseEvent/KeyEvent/insertText`; independent of the UI path,
  also works in background tabs, `isTrusted=true`.

### 4.7 OSR details (when needed)
- `shared_texture_enabled = 1` + `SetAsWindowless(parent)`; `OnAcceleratedPaint` provides a shared
  texture (macOS IOSurface, Windows D3D11 shared handle, Linux dmabuf). The texture cannot be held
  outside the callback → a GPU copy into an app-owned ring of 2–3 slots.
- macOS: IOSurface → `MTLTexture` → ring → `CVPixelBuffer` → GPUI `surface()`.
- **GPUI patch required**: the vendored `gpui-pre-apple/src/metal_renderer.rs` `draw_surfaces`
  only accepts NV12 and asserts on BGRA → a BGRA branch + `surface_bgra_fragment` shader.
  An equivalent patch for the Windows (DirectX) and Linux (Vulkan) renderers.
- Frame timing: `external_begin_frame_enabled` + GPUI display link → `SendExternalBeginFrame`.
- Cost: ~1 frame of extra latency; accessibility, drag and drop, the popup layer and cursors are left to us.
- The `cef` crate's `accelerated_osr` feature includes texture import on all three platforms (wgpu based;
  to be adapted to GPUI).

## 5. CEF distribution and updates

- The framework ships inside the app bundle (K7). Source: the SDK `cef-dll-sys` downloads for
  the build; `scripts/bundle-macos.sh` reads the version from `Cargo.lock` and the architecture from the
  binary and copies it into `Contents/Frameworks`. The framework is copied and signed again only when its source or signing
  identity changes (in the dev loop ~2.5 s → ~7 s the first time).
- Codecs (K9 revision): Spotify builds have no H.264/AAC (X/Twitter videos do not
  play). The bundle script uses `scripts/fetch-cef-codecs.sh` to download the
  `proprietary_codecs=true ffmpeg_branding=Chrome` build of the same version, verifies its SHA-256
  against the pin in the script and puts it under `$CEF_PATH/<version>/cef_macos_<arch>_codecs/`;
  only the framework changes. When CEF is upgraded, a pin for the new version must be added;
  otherwise the framework without codecs is bundled, with a warning. `MONOCODE_CEF_CODECS=0` forces the one without codecs.
- Version: the app is locked to a single CEF version (K10); upgrading is done together with the `cef`/`cef-dll-sys` crate
  version.
- Size: the app bundle grows by ~250–300 MB (~100–130 MB compressed in the DMG).
- The download manager of the first design (`monocode-cef::install`) was removed with the K7 revision;
  its code is in the git history (`bfa3c1ac`).

### 5.1 Signing and security
- Signing from the inside out: the framework's `Libraries/*.dylib`s → framework → five helpers →
  app. Because the framework is also signed with our identity,
  `disable-library-validation` is **not needed**.
- **Local build** (ad-hoc or `MONOCODE_NATIVE_LOCAL_SIGNING`): no hardened runtime.
- **Fixed local signature (K59, 2026-11-23):** if `MONOCODE_NATIVE_SIGNING_IDENTITY` is not given,
  `scripts/bundle-macos.sh` looks for the "Monocode Local Signing" identity
  (`MONOCODE_NATIVE_LOCAL_IDENTITY`) in the keychain and, if found, signs with it (by its SHA-1 hash);
  otherwise it signs ad-hoc and prints that TCC permissions and "Always Allow" are dropped on every build.
  `scripts/signing-cert.sh` creates the certificate once (self-signed, 10 years,
  codeSign only; macOS asks for the password for `security add-trusted-cert -p codeSign`). The TCC record
  is bound to the designated requirement (`identifier "dev.usemono.gpui" and certificate leaf = H"…"`),
  which does not change from build to build. Because there is no team identity, the keychain is still `use-mock-keychain`.
- **TCC responsibility:** an app launched from a terminal (dev-native included) is recorded in TCC under *the launching
  app*: in the tccd log, all microphone/camera queries of dev builds were
  `responsible=/Applications/SOCode.app` (same bundle id, `dev.usemono.gpui`). Permission tests
  must be done in a bundle opened via Finder/`open`. All copies carrying the same bundle id
  (the installed `SOCode.app`, `SOCode.app`, dev builds) share **a single record** in TCC: as long as one
  stays ad-hoc ("designated => cdhash H…"), on every switch tccd says "Failed to match existing code
  requirement" and the permission is asked again. They must all be signed with the same local certificate.
- TCC for helpers: Chromium's helper processes (the audio service included) are recorded in TCC under the main app
  (tccd: `responsible=…/MacOS/monocode-gpui`, `accessing=dev.usemono.gpui.helper`);
  helper Info.plists need no usage strings, and helpers need no device entitlements (Chrome's
  `helper-Info.plist` and helper entitlements also contain only JIT).
- **Distribution build** (Developer ID, `--options runtime`): the app uses
  `crates/monocode-gpui/macos/Entitlements.plist` (camera, microphone, location and, for K58,
  `device.bluetooth`; like Chrome's `app-entitlements.plist`), the helpers
  `crates/monocode-cef/macos/Helper.entitlements` (`allow-jit`,
  `allow-unsigned-executable-memory`).
- **Keychain (2026-11-22):** Chromium keeps the cookie/storage key in our own item
  (`keychain_service_name` = "SOCode Browser Safe Storage"); CEF's default
  "Chromium Safe Storage" is the item of the user's installed Chromium and is not used. In builds
  signed without a team identity (ad-hoc) the keychain is not used at all (`use-mock-keychain`):
  since the permission is bound to the signature's hash, every build asked for the login password and held the page.
- The Chromium sandbox is **on**: GPU, network (`network`), storage (`service`) and renderer processes
  run sandboxed (verified in Phase 0).
- **Corporate environment note** (the developer's machine): Kandji/Iru MDM, SentinelOne EDR,
  strict Gatekeeper (`AllowIdentifiedDevelopers=0`, `DisableOverride=1`), no content filter.
  Since the framework ships with the app and with our signature, there is no separate situation
  for Gatekeeper; the only risk is SentinelOne's behavioral heuristics. No pre-test (K13).
  In Phase 0, sandboxed Chromium ran without problems on this machine.

## 6. Agent layer

### 6.1 Local tools (the default for agents inside SOCode)
- Via SOCode's MCP server; available to all Claude, Codex and ACP providers without
  setup. The tool set is built **from scratch** after Orca's command set (3.2):
  tabs, navigation, waiting, snapshot (interactive/delta/selector/depth), screenshot,
  element actions (by ref), coordinate mouse, keyboard, eval, dialog, viewport/device,
  cookie/storage, console, network, HAR, intercept, upload/download, PDF.
- **Refs**: the snapshot engine ported to Rust (CDP `Accessibility.getFullAXTree` +
  DOM scan), ref → backend node id; iframe/OOPIF support.
- **Action effects** + `expect_url` guard + a command queue per tab + stable error codes.
- **CDP**: `CefBrowserHost::SendDevToolsMessage` + `AddDevToolsMessageObserver`; a single session
  per tab, shared with reference counting; Runtime/Network/Log/Page/Input/Accessibility/DOM.
- **Presence and focus protection**: all the behaviors in 3.2.

### 6.2 CDP endpoint for external tools
- A WebSocket per tab (or per profile) protected by **loopback + random token**; requests with an `Origin`
  header are refused; `/json/version`, `/json/list` discovery is answered locally and
  only the allowed tab(s) are visible.
- `Page.bringToFront` and focus-stealing commands are swallowed; input goes through our own focus protection path;
  screenshot/PDF through our own path.
- Goal: **dev-browser `--connect`**, agent-browser, Playwright `connectOverCDP`,
  chrome-devtools-mcp work without changes. Turning on the endpoint is a user setting.

### 6.3 Tool comparison (rationale for the decision)
| | agent-browser | dev-browser | SOCode local tools |
|---|---|---|---|
| Model | Separate commands, a11y snapshot + `@eN` refs | The agent writes a Playwright script (QuickJS sandbox), named persistent pages | Separate tools + refs + delta + effects |
| Strength | Token savings, step-by-step verification | Multi-step flow in a single turn, the power of Playwright | Integrated with the UI (presence, focus, grab), no setup, all providers |
| Place in our app | Optional via the CDP endpoint | Optional via the CDP endpoint | Default |

## 7. Target feature catalog (summary)

Full list in `research/01-orca-features.md` (181 features). Groups:
1. Tabs, panes, layout
2. Navigation, address bar, search, new tab page, history
3. Link routing from terminal/chat/markdown
4. Profiles, sessions, cookies, identity
5. Chrome Web Store extensions (goal: a chosen 20–30)
6. Passwords, passkeys, HTTP auth
7. Site permissions
8. Certificates
9. Downloads and uploads
10. DevTools
11. Find, zoom, viewport, printing and PDF
12. Context menu and clipboard
13. Grab, Annotate, Draw (feedback to the agent)
14. Agent control
15. Screenshot, console and network logging
16. Remote browser (draw locally / stream from a server)
17. Phone browser
18. HTML document preview
19. Dictation and input
20. Other and reliability (Memory Saver, muting audio, etc.)

## 8. Extension strategy (K4)
- The target set is 20–30 extensions; the list will be decided with the user. The `chrome.*` APIs
  each extension needs are extracted from its manifest and only those are supported.
- Paths (chosen by the spike result):
  a. **Hybrid**: installation/management via a Chrome-style CEF window sharing the same profile, content
     scripts in the embedded tabs (the open question in 4.2).
  b. **Our own extension layer** (the Orca model): CRX3 download + verification, manifest
     rewriting, API bridges, toolbar/popup/side panel in GPUI.
  c. Long term, contributing to CEF #3294 or our own Chromium build.
- Orca logic that can be ported directly: CRX3 verifier, Web Store install/update
  protocol, declarativeNetRequest engine, native messaging host lookup.

## 9. Platforms (K12)
- **macOS** (first): NSView child, IOSurface OSR, CFRunLoop pump, `.app` helpers.
- **Windows** (later): HWND child (`SetAsChild`), D3D11 shared handle OSR,
  `multi_threaded_message_loop`, helper = the same exe or a separate exe, bootstrap for the sandbox.
- **Linux** (later): child window on X11; **OSR mandatory on Wayland** (CEF windowed cannot be embedded
  in Wayland); dmabuf OSR; `multi_threaded_message_loop`.
- Platform-specific code behind `#[cfg]`; the engine abstraction (host, drawing mode, pump) covers all three
  platforms from the start.

## 10. To be removed (K11)
- All code, settings, tests, self-tests, MCP tools and WebKit dependencies of the WebKit-based
  browser. The design in this document replaces it. App infrastructure such as the pane system, workspace
  persistence, shortcuts, settings and the MCP server (the parts unrelated to the
  engine) is connected to the new browser.

## 11. Risks and open questions
| Topic | Note |
|---|---|
| Extensions | **Decided (K69), implemented in Phase 5a.** Remaining risks: API compatibility per extension; the background is a dedicated worker, not a service worker (no SW-specific APIs, OPFS does not work on a custom scheme → Proton falls back to IDB); content script files run in their own function scope (no top-level `var` sharing between files); the fetch proxy covers only `fetch` (not XHR), `redirect: manual` is not opaque; `webRequest` is observation only, `onAuthRequired` cannot block; no `declarativeNetRequest`, `sidePanel`, `contextMenus`, `notifications`, `identity`; external CDP clients can see the extension's isolated world contexts (as in Chrome). Measurement (Proton Pass 1.44.0): background ready in 80–180 ms, the hidden page's renderer ~90 MB RSS. |
| Overlay | GPUI cannot draw over a child view. Phase 1: last-frame image (K16); tooltips and overlays that do not use the shared helpers still stay below the page. Permanent solution in Phase 3 (OSR). |
| Hidden tab throttling | The view of a background tab is hidden and `WasHidden` is called. Phase 2: a tab the agent drives is not hidden but draws outside the window (K23); with the window off screen, Chromium was seen to hide the visible tab too, and this was solved the same way. |
| DevTools docking | **Solved (Phase 2, K28):** the frontend in our own Alloy view, via the CDP proxy. |
| Battery Saver | **Solved (K52, revised in Phase 4):** Chromium's is off, background tabs freeze on low battery. Measurement: with Chromium's Battery Saver forced (`state` 3) the visible and agent tabs ran at 30.3 fps; with it off, 120 fps. At 7% battery a background tab's 1 s `setInterval` stopped for 65 s (frozen), the visible tab ran at 119.6 fps. Developer hooks: `MONOCODE_BROWSER_DISCARD_AFTER_SECS`, `MONOCODE_BROWSER_BATTERY_LOW=1`, `MONOCODE_BROWSER_CHROMIUM_BATTERY_SAVER=<0-3>`. |
| Memory Saver | Measurement (K64): 10 tabs (visible + 7 Wikipedia + form + local page), helpers 1507 MB / 14 processes; with 8 discarded, 461 MB / 6 processes. Main process 245 → 249 MB. |
| Passkey QR (hybrid) | **Phase 4b diagnosis (2026-11-23):** BLE scanning happens in Chromium's *browser* process (the main app, `device/bluetooth` CoreBluetooth `CBCentralManager`); the TCC subject and Info.plist key are the main app's, not the helpers'. Hybrid needs no API key or feature flag (tunnel `cable.ua5v.com`/`cable.auth.com`, the phone chooses). Chromium `v2_discovery.cc`: if the permission is "undetermined" when the request starts, scanning does not start; when the user picks the phone the permission is requested, and even if granted, scanning never starts for that request because classic Bluetooth power did not change → the QR appears, the phone reads it, it does not connect. With ad-hoc signing the permission reverts to undetermined on every build (tccd: "Failed to match existing code requirement for subject dev.usemono.gpui"), so this first request always goes this way. Remedy: a fixed signature (K59) + retrying after the permission is granted. Verified in the source (Chromium main, 2026-11-23): `device/fido/cable/v2_discovery.cc` `OnGetAdapter` does not start scanning if the permission is not `kAllowed`, after which only `AdapterPoweredChanged` starts it; on macOS that too only arrives when classic Bluetooth power changes (`bluetooth_adapter_mac.mm` `PollAdapter`), not when the permission changes. In an unsigned process (no `SecTaskCopySigningIdentifier`) the permission is assumed "granted"; an ad-hoc signed bundle counts as signed. The tunnel server is fixed (`v2_constants.h` `kTunnelServer`), no API key needed. Band/agent: `browser_passkeys.rs` (no permission/off: "Open Settings"; not yet asked: "grant permission, then retry"), `passkeys.rs`; for diagnosis `MONOCODE_BROWSER_FIDO_LOG=1` (Chromium's device-log into `chromium.log`). |
| Microphone "hang" | **Phase 4b diagnosis (2026-11-23):** `getUserMedia({audio})` first makes Chromium's audio service (a helper) touch the microphone (device list/input parameters, before the permission is asked: `MediaStreamManager::DevicesEnumerated` → `PostRequestToUI`); if the macOS permission is undetermined, `coreaudiod` opens the TCC prompt *at that moment* (tccd: `AUTHREQ_PROMPTING service=kTCCServiceMicrophone`, requester coreaudiod, responsible process the main app) and the audio service waits inside CoreAudio until the prompt is answered: CEF's permission callback (`permissions.rs`) is never called, and the page's next camera request (the renderer handles `getUserMedia`s in order) waits too. TCC prompts are also shown one at a time: in the tccd log the microphone prompt waited ~1 min behind an unanswered Bluetooth prompt. **Fix:** `monocode_core::browser::media` holds `getUserMedia` in the page's main world; if there is no macOS decision, the app (`browser_sites.rs` `on_media_ask`) asks the question itself (main process, `AVCaptureDevice requestAccess`), meanwhile the band below the toolbar says "macOS asks whether SOCode may use the microphone", after the answer the call continues and Chromium's audio service no longer waits in TCC. In an agent tab the user cannot see, macOS is not asked and the request is denied (`denied_background`, K63). If unanswered for 60 s, the call continues as before. Also, `tcc::consent` now loads AVFoundation itself (if it was not loaded, it used to say "granted" without asking). With ad-hoc signing it is asked again on every build; with a fixed signature (K59), once. |
| Same bundle id | `/Applications/SOCode.app` is ad-hoc signed and carries `dev.usemono.gpui`: SOCode, MonoCode and dev builds share a single record in TCC and invalidate each other's Bluetooth/microphone permission. The fixed signature (K59) must be applied to all of them, or the identities separated. |
| Platform passkey | Without Apple's browser entitlement, Touch ID / iCloud Keychain and macOS system passkey providers (1Password included) cannot be used; out of scope. |
| Startup deadlock | **Solved (Phase 3):** a `setlocale` ↔ `fork()` lock ordering conflict; `setlocale` at the start of `main` while single-threaded. |
| Process left after exit | **Fix implemented (Phase 4):** none of the app's children `fork` on macOS (`process.rs` wrappers, PTYs K68). The 50-launch load test from Phase 3 was not repeated. Cost: the disk I/O restriction (`setiopolicy_np`) on background children is gone, only nice ≥10. |
| Memory | Phase 2 measurement (`phase-2-done.md`): helpers 482 MB with 1 tab, 1077 MB with 5 tabs (Chrome: 612 / 1063). Phase 0 measurement (Wikipedia/GitHub, one page): GPU 86–106 MB, network 64–66 MB, storage ~50 MB, renderer 71–206 MB (Chromium also keeps a spare renderer). Main process (GPUI included) 191–279 MB. |
| EDR | The framework now ships with the app and with our signature; the download-related risk is gone. |
| Sandbox ↔ distribution | **Solved (K7 revision):** the sandbox only allows reading from the app bundle; the framework was embedded. |
| Version tracking | CEF releases about every 4 weeks; an upgrade cadence is needed for security patches. |
| Size | The app bundle grows by ~250–300 MB (~100–130 MB in the DMG). |
| Chrome Web Store | It has not been verified that CWS installation works in CEF, even in Chrome style. |

## 12. Phase plan

6 phases for macOS (0–5), then a platform phase (6) and an optional phase (7). No phase starts
before the previous one is finished; user approval is obtained at the start of each phase.

### Phase 0 — Core infrastructure and removing WebKit
- The WebKit browser's code, settings, tests, self-tests and MCP tools are deleted completely.
- `cef` crate integration, the `monocode-cef-helper` binary, `.app` helper bundles, build
  scripts and signing (§4.3, §5.1).
- ~~CEF download manager~~ (written, then removed with the K7 revision; replaced by embedding the framework
  in the bundle, §5).
- NSApp `CefAppProtocol` adaptation, CFRunLoop message pump, lazy CEF start (§4.4).
- A single Chromium tab in a pane (child NSView) + performance measurement (scroll fps, input
  latency, memory).

### Phase 1 — Dev browser core (done, `phase-1-done.md`)
- Multiple pages = multiple tabs in a tab group (K14), persistent `pageId` (pane id), address bar,
  back/forward/reload/stop.
- Shared profile + option for an isolated profile per project (K15), workspace persistence, lazy restore (K20).
- Shortcut routing (K17; `OnPreKeyEvent` was not needed on macOS, an NSEvent monitor is enough), focus,
  IME; first overlay solution (last frame, K16).
- DevTools (separate window, K18), find in page, zoom, popup policy, JS/HTTP auth dialogs,
  downloads.
- Terminal/chat/markdown link routing, localhost dev server detection (K19).

### Phase 2 — Agent foundations (done, `phase-2-done.md`)
- In-process CDP layer, a command queue per tab (§6.1).
- New MCP tool set (after the Orca command set) + the a11y snapshot engine ported to Rust.
- Trusted input (`isTrusted=true`), console, network, screenshot, eval.
- Token-protected CDP endpoint for external tools (dev-browser `--connect`, Playwright) (§6.2).
- Carried over from Phase 1: docked DevTools (CDP frontend, K18), a clean `cef::shutdown` on exit,
  `window.opener` on every popup, the unclaimed popup leak, focus to dialogs on return,
  scroll fps / input latency measurement (`phase-1-done.md`).

### Phase 3 — Advanced agent and developer features (done, `phase-3-done.md`; decisions K43–K53)
- Carried over from Phase 2: Battery Saver setting (K52), startup deadlock, long frames on programmatic scroll, docked DevTools gaps, small defects (`phase-2-done.md`).
- Action effects (K45), delta snapshot and `expect_url` (K46).
- Presence UI (K47) and control model (K48).
- Grab (K49).
- PDF, upload, download (K50, K51).
- Overlay hook (K44).
- ~~OSR~~ → Phase 6 (K43, K44).

### Phase 4 — Full browser (done, `phase-4-done.md`; decisions K54–K68)
- **First:** `fork` → `posix_spawn` in `monocode-core/src/process.rs` (process left after shutdown).
- **4a**
  - Carried over from Phase 3: ~48 px view offset in docked DevTools, "Send to Agent" in the DevTools right-click menu, folder routing for popup downloads, programmatic scroll (`phase-3-done.md`).
  - Memory Saver (discard) and throttle leases (K64); Battery Saver only in the background (K52).
  - Site permissions (K63), certificate exception (K62), history (K55, K65), new tab page (K66), muting audio, printing.
- **4b**
  - Password manager (K56, K57), autofill, vault lock with Touch ID.
  - Fix for QR passkey with a phone (hybrid) + Bluetooth permission flow (K58, K59).
  - Cookie and password import from Chrome/Arc/Brave (K61, §3.3).

### Phase 5 — Extensions (done, `phase-5-done.md`; decisions K60, K69, K70)
- ~~Two spikes with Proton Pass~~ → done, the winner is our own layer (K69).
- **5a (K70):** Proton Pass on our own layer; verified with the user's sign-in (2026-11-24).
- **Skill:** the method for adding a new extension, `.claude/skills/browser-extension/SKILL.md`.
- **Afterwards (separate tasks, with the skill):** the other extensions on the list (1Password, Bitwarden, ad blocker, React DevTools …). Big missing pieces: `declarativeNetRequest`, `sidePanel`, `contextMenus`, `notifications`, `identity`, blocking `webRequest`.

### Phase 6 — Windows and Linux
- Windows: HWND child view + D3D11 OSR. Linux: X11 child view, OSR on Wayland (§9).
- `multi_threaded_message_loop`, CEF packaging and helpers per platform, GPUI DirectX/Vulkan
  renderer patches.

### Phase 7 — Optional
- Remote and mobile browser (screencast protocol, §3.1 item 10).
- ~~Signed CEF distribution from our own CDN~~ (void: CEF ships with the app, K7).

## 13. Phase completion and document maintenance

When each phase is finished:
1. A `phase-<N>-done.md` is written in this folder (e.g. `phase-0-done.md`, `phase-1-done.md`).
   Its contents, as short bullet points:
   - What was done (features and important technical changes)
   - Deviations from the plan and their reasons
   - Deferred items / items handed over to the next phase
   - Measurements (if any: performance, memory, size)
   - Known issues
2. **This document (`context.md`) is updated**: decisions changed or newly made in the phase are recorded
   in §2; places in the architecture/download/agent sections that no longer match reality are corrected;
   resolved risks and answered open questions in §11 are updated; in §12 the phase's status
   is marked and the items of the following phases are revised if needed.
3. User approval is obtained before starting the next phase.

### Phase status
| Phase | Status | Completion document |
|---|---|---|
| 0 | Done | `phase-0-done.md` |
| 1 | Done | `phase-1-done.md` |
| 2 | Done | `phase-2-done.md` |
| 3 | Done | `phase-3-done.md` |
| 4 | Done (2026-11-23) | `phase-4-done.md` |
| 5 | Done (2026-11-24) | `phase-5-done.md` |
| 6 | Not started | — |
| 7 | Not started | — |

## 14. Source repositories (local clones, temporary)
- Orca: `/tmp/orca-research/orca` (`stablyai/orca` @ `45aa8730`)
- gpui-cef: `/tmp/orca-research/ext/gpui-cef` (`bokuweb/gpui-cef`, CEF 151, OSR, MIT/Apache)
- cef-rs: `/tmp/orca-research/ext/cef-rs` (`tauri-apps/cef-rs`, `cef` 156.7.0)
