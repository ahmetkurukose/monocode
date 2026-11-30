# Phase 5 — completion note (2026-11-24)

Status: done. Decisions are in `context.md`: K60, K69, K70. The code is on `browser/cef-spike` and
was merged into `AK/monocode_enhancements` (`e08b8a8d`).

## What was done
- **Two spikes, with Proton Pass.**
  - **Hybrid** (`browser/ext-spike-hybrid`): used Chromium's extension system with
    `--load-extension`. It partly worked:
    - `tabs.query` and `windows` do not see our tabs.
    - Extension pages cannot be opened in embedded (Alloy) tabs.
    - CEF has no API for installing and updating.
  - **Our own layer** (`browser/ext-spike-own`): all four success criteria passed. This became the
    phase's architecture (K69).
- **Extension layer (5a).** Chromium's extension system is not used; the layer is generic, meaning
  there is no extension-specific code.
  - **Installation:** download from the Web Store, CRX3 signature verification, install, uninstall,
    enable/disable.
  - **Updates:** 60 s after launch and every 5 hours. A version that asks for new permissions waits
    for approval.
  - **`mcext://` scheme:** web pages can access only the files the extension allows
    (web_accessible_resources); the manifest CSP is enforced.
  - **Background:** a dedicated worker in a hidden page. It restarts when it crashes.
  - **Content scripts:** via CDP into the isolated and MAIN worlds, including cross-origin iframes.
  - **`chrome.*`:** APIs go through a single callback/promise adapter and are answered with our
    tab model.
  - **Cross-origin fetch:** through a streaming proxy with the profile's cookies.
  - **Site → extension messaging:** `externally_connectable` works.
  - **UI:** toolbar button and badge, a popup that opens below the button,
    Settings → Extensions.
  - **K60:** while an enabled password manager extension is present, our own password manager does
    not offer to save or fill.
- **Proton Pass:** verified with the user's real sign-in (2026-11-24).
- **Skill:** `.claude/skills/browser-extension/SKILL.md`. Steps for adding a new extension:
  - take an API inventory, fill the gaps in the shim and dispatcher, tests;
  - verify in the real app with the dev hook;
  - leave account-bound checks to the user;
  - known pitfalls.

## Deviations from the plan
- **The architecture is our own layer, not the hybrid model.** The reason is the spike results above (K69).
- **The phase closed with Proton Pass.** The targeted 20–30 extensions were not done within the phase;
  from now on they will be added as separate work using the skill.

## Deferred
- **Other extensions:** 1Password, Bitwarden (both in the `PASSWORD_MANAGERS` list),
  an ad blocker, React DevTools and others.
- **Pieces not yet written:** `declarativeNetRequest`, `sidePanel`, `contextMenus`,
  `notifications`, `identity`, blocking `webRequest`, XHR in the fetch proxy, a real service
  worker lifecycle.

## Measurements (Proton Pass 1.44.0)
- **Background ready time:** 170–180 ms cold, 43–82 ms warm.
- **Extension host:** renderer ~90 MB RSS. With the extension disabled, the app tree dropped from
  837 MB to 789 MB.

## Tests
- On the merged code (`e08b8a8d`):
  - core 1506/1506, cef 21/21.
  - GPUI 1432/1433. The remaining `large_tsx…` is the failure known since Phase 2.
- The shim test (QuickJS) verifies that each of 420 methods calls its callback exactly once and sets
  `lastError` on error.

## Known issues
- **Fetch proxy:** only `fetch` goes through, not XHR; `redirect: manual` does not return opaque.
- **Content script scope:** files run in their own function scope; there is no sharing of top-level
  `var`s between files.
- **OPFS:** does not work on the `mcext://` scheme. Proton falls back to IndexedDB.
- **`permissions.request`:** of the optional permissions only `privacy` is granted; the others are
  denied.
- **External CDP clients:** can see the extension's isolated world contexts; Chrome behaves the
  same way.

## Developer hooks
- **`MONOCODE_BROWSER_EXT_DEV=<dir>`:** writes `state.json`, takes commands from the `cmd` file:
  - install and update: `install`, `updates`;
  - enable/disable and uninstall: `enable`, `uninstall`;
  - experimenting: `popup`, `eval`, `crash`.
- **`MONOCODE_NATIVE_DATA_DIR`:** puts the log under `<data>/Logs/`. `MONOCODE_NATIVE_LOG_DIR`
  chooses the log folder separately.
- **Scripts:** `run.sh`, `cdp.mjs` and `mcp.mjs` under `scripts/browser-extensions/`.
