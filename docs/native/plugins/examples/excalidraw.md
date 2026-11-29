# Example: Excalidraw

A `web` plugin: an HTML editor for `.excalidraw` drawings and for
`.excalidraw.svg` and `.excalidraw.png` images that carry their drawing, plus a
"New Excalidraw drawing" entry. It is the P1 test: the CEF page per editor,
the `socode-plugin://` scheme, the document bridge, `newFiles`, and Orca
compatibility.

The editor itself comes from Orca's plugin
([stablyai/orca-plugins, `plugins/excalidraw`](https://github.com/stablyai/orca-plugins/tree/main/plugins/excalidraw),
MIT): Excalidraw 0.18 built into `editor/` as ES module chunks, fonts and a
stylesheet, with its document sync in `build/src/scene-sync.js`. There are two
ways to run it in SOCode.

## 1. As an Orca plugin (compatibility)

```sh
monocode-gpui plugin install https://github.com/stablyai/orca-plugins/tree/main/plugins/excalidraw
```

The installer resolves the tree URL to the repository, the ref and the path
`plugins/excalidraw`, pins the commit, and finds `orca-plugin.json` instead of
`socode-plugin.json`. The key is `stablyai.orca-excalidraw` (publisher from the
repository owner, id from the manifest).

What SOCode reads from Orca's manifest:

| Orca field | SOCode |
|---|---|
| `execution: "sandboxed-ui"` with only `customEditors` and `newFiles` | `web` tier |
| `customEditors[]` (`id`, `title`, `icon`, `extensions`, `entry`, `priority`, `contentKind`, `frame`) | the same fields; `frame: "isolated"` is always true in SOCode |
| `newFiles[]` (`id`, `title`, `extension`, `template`, `icon`) | the same fields |
| `capabilities: []` | no capabilities |
| `engines.orca` | ignored; compatibility is decided by the fields used |
| `cover`, `screenshots`, `license`, `repository` | shown on the plugin page |

An Orca manifest with a `main` worker, `panels`, `hooks`, `events` or any
capability other than none is refused with "Orca plugin uses features SOCode
does not run (worker, panels)". Data plugins (themes, terminal themes) are
also read; see [../manifest.md](../manifest.md).

The page runs with `window.orca` defined by the host (see
[../ui.md](../ui.md) §10): `orca.document.session` is SOCode's document
session, `orca.files.saveAs` is SOCode's save dialog, `orca.shell.openExternal`
opens links after the host asks, and `--orca-*` CSS variables carry SOCode's
theme. Excalidraw's build already avoids `eval` and remote fonts for Orca's CSP,
which is the same CSP SOCode uses, so the built `editor/` runs unchanged.

What does not carry over: nothing the Excalidraw editor uses. It calls no
`host` methods and no worker.

## 2. As a SOCode plugin

A fork with its own manifest, for when the plugin should follow SOCode's
release or add SOCode-only features:

```
socode-excalidraw/
├── socode-plugin.json
├── editor/            (built: index.html, image.html, assets/)
├── build/             (source, build.mjs, tests; node_modules not committed)
├── templates/
│   └── empty.excalidraw
├── images/
│   └── tab-icon.png
├── LICENSE
└── THIRD_PARTY_NOTICES.txt
```

```json
{
  "manifestVersion": 1,
  "id": "excalidraw",
  "name": "Excalidraw",
  "version": "2.5.0",
  "description": "Draw and edit .excalidraw diagrams, and .excalidraw.svg and .excalidraw.png images, in SOCode's editor.",
  "license": "MIT",
  "engines": { "socode": ">=0.16.0" },
  "execution": "web",
  "contributes": {
    "customEditors": [
      {
        "id": "excalidraw",
        "title": "Excalidraw",
        "icon": "images/tab-icon.png",
        "extensions": [".excalidraw", ".excalidraw.json"],
        "entry": "editor/index.html",
        "priority": "default"
      },
      {
        "id": "excalidraw-svg",
        "title": "Excalidraw",
        "icon": "images/tab-icon.png",
        "extensions": [".excalidraw.svg"],
        "entry": "editor/image.html",
        "priority": "default"
      },
      {
        "id": "excalidraw-png",
        "title": "Excalidraw",
        "icon": "images/tab-icon.png",
        "extensions": [".excalidraw.png"],
        "entry": "editor/image.html",
        "priority": "default",
        "contentKind": "bytes"
      }
    ],
    "newFiles": [
      {
        "id": "drawing",
        "title": "New Excalidraw drawing",
        "extension": ".excalidraw",
        "template": "templates/empty.excalidraw",
        "icon": "images/tab-icon.png"
      }
    ]
  }
}
```

The only source change is the bridge name: `build/src/scene-sync.js` and
`orca-file-access.js` call `window.socode` instead of `window.orca`. Both APIs
have the same shape, so a one-line alias at the entry
(`const host = window.socode ?? window.orca`) keeps one source for both apps.

`build/node_modules` must not be in the folder when it is loaded as a
development folder: the content hash covers every file and the limit is 2 000
files. Load a copy, or delete `node_modules` after building.

## 3. Matching files

When a file opens, SOCode picks the editor by the **longest** matching
extension: `diagram.excalidraw.svg` matches `.excalidraw.svg` (Excalidraw)
before `.svg` (SOCode's own preview). With `priority: "default"` the file
opens in Excalidraw; the pane header's toggle switches to Source and back,
and the choice is remembered per file type.

Two plugins claiming the same extension with `default` priority: the one
installed first wins, the other is offered in the toggle's menu.

## 4. The "+" menu

The tab group's "+" menu (`shell/group_strip.rs`, "New tab") lists the
built-in items, then one row per `newFiles` entry, after a separator:

```
New Session
New Terminal                 ⌘T
New Browser                  ⌘⇧B
──────────────
New Excalidraw drawing
──────────────
Open File…
```

The same entries are in the command palette ("New Excalidraw drawing") and in
the file explorer's context menu under New.

Choosing it asks for a name in a small input prefilled with
`drawing.excalidraw`, in the folder the action came from: the explorer folder
that was right-clicked, or the focused project's root. The host copies the
template there (adding `-2`, `-3` if the name exists) and opens the file in
its editor. Templates are at most 1 MiB and are copied byte for byte.

## 5. Saving and agents

The host keeps the buffer, as with any file:

- Edits mark the tab dirty; ⌘S or auto save writes the file after
  `editor.flush` (the editor posts its pending scene, with up to 1 s to do it).
- An agent that writes the `.excalidraw` file while the tab is clean: the
  canvas reloads with the agent's drawing.
- While the tab has unsaved edits: the host sends the outside content with the
  `ancestor` it started from, and Excalidraw's `merge` combines them by
  element id (the user's changed elements keep their change, the rest come
  from the agent). For PNG files (bytes) the host shows its file-changed
  banner instead.

This makes "draw an architecture diagram in `docs/arch.excalidraw`" a normal
agent task: the agent writes Excalidraw JSON, the user sees it appear on the
canvas, edits it, and saves.

## 6. Costs

- The plugin adds nothing at startup: its manifest is read from the lock
  cache.
- Each open drawing is one CEF renderer process, about the cost of a browser
  tab, freed when the tab closes.
- The page loads only from the plugin folder; the network is closed, so a
  drawing never fetches anything.
