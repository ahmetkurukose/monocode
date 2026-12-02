# Plugins: UI

How a plugin puts things on screen. A `script` or `native` plugin describes its
views as a tree of host components, and GPUI draws them with SOCode's own
controls. A `web` plugin brings an HTML editor for a file type and talks to the
host only about that file. [design.md](design.md) §9 is the contract; this page
is the detail.

## 1. Surfaces

| Surface | Contribution | Where it shows | Lifetime |
|---|---|---|---|
| Mode | `modes` | a full window mode, pinned by the user to a ⌃1–⌃4 slot, or opened from Everywhere and the palette | open until the app quits, unless the user sets "stop when hidden" |
| Mode rail | `modes[].sidebar` | the rail beside the mode, above the mode bar: a second view of the mode with `area: "sidebar"` | as its mode |
| Right panel tab | `panels` with `"area": "right"` | a tab in the right panel strip (`panel_tabs`, stored by string key like `ExtraTab`) | while the tab is open |
| Dock tab | `panels` with `"area": "dock"` | a tab in the terminal dock (`code_shell::dock::add_tab`) | while the tab is open |
| Title tab | `panels` with `"area": "tab"` | a tab in a tab group, splittable like any pane | while the tab is open; reopened on restart from its side record |
| Settings page | `settings` | Settings → Plugins → the plugin's page | drawn by the host from the declared settings; no tree |
| Status item | `statusItems` | a row in the footer's one "Plugins" chip (`code_shell::chips`), with the plugin's name | text, tone and command; updated with `statusItem.update` |
| Dialog | `ui.dialog` host method | a modal over the view that opened it | until the plugin closes it or the user dismisses it |
| Confirm | `ui.confirm` host method | a modal with fixed host wording around the plugin's text | resolves `{ confirmed }` |
| Notification | `notifications.show` | SOCode's notice area | — |
| Custom editor | `customEditors` (`web` tier) | the file pane, with a toggle beside Source | while the file is open; see §10 |

Each open surface is a **view** with an id the host assigns (`v12`). A mode,
panel or dialog sends its own trees; one plugin can have several views open at
once.

Plugin views never add variants to saved enums. A mode is
`AppMode::Plugin(key)`, a title tab is a `TitleTab::Plugin` entry whose
plugin key, contribution id and state live in a side record, and a right panel
tab is an `ExtraTab` string. A removed plugin leaves a record that is skipped
on load.

## 2. View lifecycle

Host → plugin events:

| Event | Payload | Meaning |
|---|---|---|
| `view.open` | `{ view, contribution, area, state }` | a surface opened; `state` is what the plugin last saved with `view.saveState` |
| `view.visibility` | `{ view, visible }` | the view was hidden or shown (mode switched, tab behind another) |
| `view.close` | `{ view }` | the surface closed; pending callbacks are dropped |
| `ui.event` | see §4 | the user did something |
| `ui.ack` | `{ view, rev, accepted, reason? }` | a render or patch was applied, or refused |
| `ui.resync` | `{ view }` | the host lost track (a patch did not apply); send a full `ui.render` |

Plugin → host messages:

| Message | Payload |
|---|---|
| `ui.render` | `{ view, rev, tree }` — a whole tree |
| `ui.patch` | `{ view, rev, base, ops }` — changes from revision `base` |
| `ui.error` | `{ view, message }` — the plugin failed to render; the last good tree stays |
| `view.saveState` | `{ view, state }` — up to 64 KiB of JSON the host keeps with the surface (selected tab, filter) |
| `view.setFlags` | `{ view, disabled: [command ids] }` — the plugin's commands that are off in this view right now. A disabled command is greyed in the palette, and its keybinding in this view falls through to the view's own handling (`enter` opens the selected row) instead of running it. Replaces the previous list. |

The plugin must answer `view.open` with a `ui.render` within 2 s, or the host
shows a "not responding" state with a Restart button. Until the first render
the host draws a skeleton.

### Hidden views

When `visible` is `false` the host keeps applying trees and patches to its
model (so the revision stays in step) but does not lay out or draw them, and
data views stop drawing. Stream data is still kept in the ring buffer. When
the view shows again it is drawn once from the current model. The SDKs pass
`visible` to the plugin so it can skip work (for example stop computing
renders), but a plugin that keeps rendering costs only the model update.

## 3. Nodes

```json
{
  "type": "Button",
  "key": "merge",
  "props": { "label": "Merge", "tone": "accent", "onPress": { "$cb": "c4f2" } },
  "children": []
}
```

- `type` names a component of the catalog (§7).
- `key` is the author's key or, if absent, the child index as `#3`. A node's
  **path** is its ancestors' keys and its own joined with `/`
  (`root/body/#0/merge`). Sibling keys must be unique; a duplicate refuses the
  render.
- `props` are plain JSON. A function becomes `{ "$cb": "<id>" }`; the SDKs
  give a callback the same id across renders while it stays at the same path
  and prop (a hash of `path|prop`).
- `children` is a list of nodes, or strings for components whose child policy
  is `text` or `inline`.

Multiple roots are wrapped in a `Stack`.

## 4. Revisions, callbacks and acks

Every `ui.render` and `ui.patch` carries `rev`, increasing per view. The
host applies at most one revision per frame: if several arrive between frames
it applies them in order but draws only the last. It never goes back to an
older revision.

The host acks each revision it applied (`ui.ack { accepted: true }`) or
refused (`accepted: false, reason`). A refused revision leaves the last good
tree on screen.

An event names the revision that was **on screen** when the user acted:

```json
{ "view": "v12", "rev": 41, "cb": "c4f2", "args": [], "edit": null }
```

The plugin resolves `cb` against the callback table of revision 41, not its
latest one, so a render the user has not seen cannot change what a click does.
The SDKs keep callback tables until the host acks a newer revision, at most 32
revisions back; an event for a dropped revision is ignored.

Handler arguments are plain JSON: a scalar, a list, or one flat object (for
example `{ "keys": ["pod-a"] }` for a table selection, `{ "key": "n1",
"expanded": true }` for a tree).

## 5. Patches

`ui.patch` applies to the tree at revision `base`. If the host's current
revision is not `base`, it refuses the patch and sends `ui.resync`; the plugin
answers with a full `ui.render`. The SDKs compute patches by diffing keyed
trees, so authors only ever render.

Operations, applied in order:

| Op | Fields | Effect |
|---|---|---|
| `replace` | `path`, `node` | replace the node at `path` (and its subtree) |
| `props` | `path`, `set`, `unset` | merge `set` into the node's props, remove the names in `unset` |
| `insert` | `parent`, `index`, `node` | insert `node` as child `index` of `parent` |
| `remove` | `path` | remove the node and its subtree |
| `move` | `path`, `parent`, `index` | move the node (keeping its subtree and host state, such as scroll and focus) |

```json
{ "view": "v12", "rev": 42, "base": 41, "ops": [
  { "op": "props", "path": "root/header/count", "set": { "text": "12 pods" } },
  { "op": "remove", "path": "root/problems/pod-7" },
  { "op": "insert", "parent": "root/problems", "index": 0,
    "node": { "type": "ListItem", "key": "pod-9", "props": { "title": "worker-5c9", "tone": "danger" } } }
]}
```

String children are changed by replacing their parent. A patch that leaves the
tree invalid (duplicate key, a component in a place its parent does not allow)
is refused whole.

Patches are for the tree. Rows of a `Table`, items of a `Tree` and lines of a
`LogView` do not live in the tree at all (§8).

## 6. Inputs: the `$edit` protocol

The host owns the value of every value control: `Input`, `Textarea`,
`Switch`, `Checkbox`, `Select`, `Radio`, `Slider`, `Tabs`, `Collapsible`,
and table and tree selection. Typing changes the host's value at once; the
plugin hears about it, it does not have to answer for the text to appear.

1. Each change gets an edit id, increasing per control, sent in `ui.event` as
   `edit`.
2. When the plugin renders after handling it, the SDK stamps the control with
   `"$edit": <last edit id it processed>`.
3. The host takes the plugin's `value` only when that stamp is at least the
   last edit it sent. An older stamp means the render is an echo from before
   the user's latest keys, and the host keeps what is on screen.

A control with `value` and no change callback is read-only. Enter in an
`Input` with `onSubmit` submits the text on screen.

## 7. Component catalog v1

Shared vocabulary:

- `tone`: `neutral`, `accent`, `success`, `warning`, `danger`, `muted`.
- `size`: `s`, `m`, `l`. `gap` and `padding`: `none`, `xs`, `s`, `m`, `l`, `xl`.
- `icon`: a name from SOCode's icon set (`plug`, `rocket`, `terminal`, `globe`,
  …). An unknown name draws a fallback glyph.
- `width`/`height`: a number of pixels, a percentage string (`"40%"`), `"fill"`
  or `"auto"`; layout components and the data and heavy views (`List`,
  `Table`, `Tree`, `LogView`, `CodeView`, `DiffView`, `Terminal`) take them.
- Callback arguments are sent as a list: `[]` for a press, `[value]` for a
  change, `[{ keys }]` / `[{ key }]` for selections and activation; the SDKs
  pass a list's items as the handler's arguments.
- `Table` and `List`: `selection` is the mode (`none`/`single`/`multi`); the
  plugin's selected keys go in `selected`.
- Every component accepts `key`, `testId`, `tooltip` and `hidden`.

### Layout

| Component | Props | Children |
|---|---|---|
| `Stack` | `gap`, `padding`, `align` (`start`/`center`/`end`/`stretch`), `width`, `height` | any |
| `Row` | as `Stack`, plus `justify` (`start`/`center`/`end`/`between`), `wrap` | any |
| `Grid` | `columns` (number or list of widths), `gap`, `padding` | any |
| `Split` | `direction` (`horizontal`/`vertical`), `sizes` (list), `resizable`, `onResize` | 2–4 |
| `Tabs` | `value`, `onChange` | `Tab` only |
| `Tab` | `id`, `title`, `icon`, `badge` | any |
| `Toolbar` | `gap` | inline controls |
| `Card` | `title`, `subtitle`, `tone`, `padding`, `onPress` | any |
| `Separator` | `direction` | none |
| `Scroll` | `direction` (`vertical`/`horizontal`/`both`), `height`, `stickToBottom` | any |
| `Collapsible` | `title`, `open`, `onToggle` | any |
| `Field` | `label`, `help`, `error` | one control |

### Content

| Component | Props | Children |
|---|---|---|
| `Text` | `tone`, `size`, `weight` (`regular`/`medium`/`bold`), `mono`, `truncate`, `selectable` | text |
| `Heading` | `level` (1–3) | text |
| `Badge` | `tone`, `icon` | text |
| `Icon` | `name`, `tone`, `size` | none |
| `Code` | — (inline monospace) | text |
| `Link` | `href` (`https`/`http`/`mailto`, opened with the host's consent) or `onPress` | text |
| `Markdown` | `source` (GFM, at most 64 KiB), `onLink` | none |
| `KeyValue` | `items` (`[{ key, value, tone?, mono? }]`), `columns` | none |
| `Callout` | `tone`, `title`, `icon` | inline |
| `EmptyState` | `icon`, `title`, `description` | inline actions |
| `RelativeTime` | `at` (ISO 8601 or epoch ms), `style` (`short`/`long`) — redrawn by the host | none |
| `Progress` | `value` (0–1) or none for indeterminate, `tone`, `label` | none |
| `Steps` | `items` (`[{ id, title, state: pending/running/done/failed/skipped, detail? }]`) | none |
| `Spinner` | `size` | none |
| `Image` | `src` (a PNG, JPEG, WebP or SVG file inside the plugin), `alt`, `width`, `height` | none |

### Forms and actions

| Component | Props |
|---|---|
| `Button` | `label`, `icon`, `tone`, `variant` (`solid`/`outline`/`ghost`), `disabled`, `loading`, `onPress`, `shortcut` (display only) |
| `IconButton` | `icon`, `label` (accessible name, required), `tone`, `disabled`, `onPress` |
| `Input` | `value`, `placeholder`, `onChange`, `onSubmit`, `kind` (`text`/`search`/`number`/`password`), `disabled`, `autoFocus` |
| `Textarea` | `value`, `placeholder`, `rows`, `onChange`, `disabled` |
| `Switch` / `Checkbox` | `checked`, `label`, `onChange`, `disabled` |
| `Select` | `value`, `options` (`[{ value, label, icon? }]`), `onChange`, `placeholder`, `searchable` |
| `Radio` | `value`, `options`, `onChange`, `direction` |
| `Slider` | `value`, `min`, `max`, `step`, `onChange` |
| `Menu` | `items` (`[{ id, label, icon?, shortcut?, tone?, separator? }]`), `onSelect`; children: the trigger |

### Data

| Component | Props |
|---|---|
| `List` | `selectable` (`none`/`single`/`multi`), `selection`, `onSelectionChange`, `emptyText`; children: `ListItem` |
| `ListItem` | `title`, `subtitle`, `icon`, `tone`, `badge`, `trailing` (text), `onPress`, `onContextMenu` (returns menu items) |
| `Table` | see §8.1 |
| `Tree` | see §8.2 |

### Heavy host views

| Component | Props |
|---|---|
| `LogView` | see §8.3 |
| `DiffView` | see §8.4 |
| `Terminal` | see §8.5 |
| `CodeView` | `text` (at most 1 MiB) or `stream`, `language` (a SOCode language id or file name), `lineNumbers`, `highlightLines`, `wrap`, `onLineClick` |

A plugin can ask what the running host supports: the `init` handshake carries
`ui.catalog` (the catalog version) and the SDKs offer `ui.has(component,
prop?)`.

## 8. Host-owned data

Big or fast-changing data never goes through the tree. The tree holds a
component with a `source` or `stream` id; the data travels separately, and the
host keeps it, virtualizes it and draws only what is visible.

### 8.1 Table

```json
{ "type": "Table", "key": "pods", "props": {
  "source": "pods",
  "columns": [
    { "id": "name", "title": "Pod", "width": "fill", "sortable": true },
    { "id": "status", "title": "Status", "width": 110, "kind": "badge" },
    { "id": "restarts", "title": "Restarts", "width": 80, "align": "end", "sortable": true },
    { "id": "age", "title": "Age", "width": 80, "kind": "relativeTime" }
  ],
  "sort": { "column": "name", "direction": "asc" },
  "selection": "multi",
  "filter": "worker",
  "onSortChange": { "$cb": "s1" },
  "onSelectionChange": { "$cb": "s2" },
  "onActivate": { "$cb": "s3" },
  "onContextMenu": { "$cb": "s4" },
  "emptyText": "No pods"
}}
```

Rows are sent with `table.patch` on the `source` id, not in the tree:

```json
{ "source": "pods", "ops": [
  { "op": "upsert", "rows": [{ "key": "worker-5c9", "cells": {
      "name": "worker-5c9", "status": { "text": "CrashLoop", "tone": "danger" },
      "restarts": 14, "age": "2026-11-28T09:12:00Z" } }] },
  { "op": "remove", "keys": ["worker-77a"] },
  { "op": "clear" }
]}
```

- A cell is a string, a number, or `{ text, tone?, icon?, mono? }`.
  `kind: "relativeTime"` cells are redrawn by the host.
- `upsert` replaces rows by key; order follows the sort. With `sort` set and
  `"sortMode": "host"` (the default) the host sorts by the cell values;
  `"sortMode": "plugin"` keeps the order the plugin sent and only reports
  `onSortChange`.
- `filter` (a string) is a host-side fuzzy filter over the visible columns,
  so typing in a filter `Input` reaches the table without a round trip
  through the plugin if the `Input` sets `"filterFor": "pods"`.
- Selection is host-owned (§6). `onActivate` fires on Enter or double click
  with `{ key }`.
- Paging: `"hasMore": true` and `onLoadMore` ask the plugin for more rows when
  the user scrolls near the end.
- Limits: 200 000 rows per source, 64 columns, 4 KiB per cell.

The host draws rows with GPUI's `uniform_list`, so 100 000 rows cost the same
to draw as 30.

### 8.2 Tree

`Tree` has `source`, `selection`, `onSelectionChange`, `onActivate`,
`onExpand`, `onContextMenu`, `filter` and `filterFor`. Items are sent with
`tree.patch`:

```json
{ "source": "workloads", "ops": [
  { "op": "upsert", "items": [
    { "key": "deploy/cloud", "parent": null, "label": "socradar-cloud", "icon": "box",
      "badge": { "text": "3/3", "tone": "success" }, "hasChildren": true, "expanded": true },
    { "key": "pod/cloud-7d9f", "parent": "deploy/cloud", "label": "cloud-7d9f", "trailing": "2m" }
  ]},
  { "op": "remove", "keys": ["pod/cloud-1a2b"] }
]}
```

An item with `hasChildren` and no children loaded calls `onExpand { key }`,
and the plugin answers with an `upsert` for that parent. Keyboard navigation
(arrows, Home/End, type-ahead, Left/Right to collapse and expand) is the
host's.

### 8.3 LogView

```json
{ "type": "LogView", "key": "logs", "props": {
  "stream": "s7", "follow": true, "wrap": false, "highlight": "auto",
  "search": "timeout", "maxLines": 100000, "onFollowChange": { "$cb": "f1" }
}}
```

- The plugin opens a stream (`stream.open { kind: "lines" }` → `s7`) and
  sends lines with `stream.data { id, lines: [...] }`. The SDKs batch lines in
  16 ms windows.
- The host keeps a ring buffer of `maxLines` (default 100 000, at most
  1 000 000) and drops the oldest. Lines longer than 16 KiB are cut.
- `follow` keeps the view at the bottom; scrolling up turns it off and
  reports `onFollowChange`.
- `highlight`: `auto` colours timestamps, levels, numbers, URLs and quoted
  strings; `ansi` honours ANSI colour codes in the lines; `none` draws plain
  text.
- `search` highlights matches; the host's own find bar (⌘F while the view is
  focused) searches the whole buffer.
- A stream can feed several views. `stream.end` keeps the lines; a new stream
  id starts empty.

### 8.4 DiffView

`DiffView` draws with SOCode's diff view (`diff_view.rs` over
`monocode_core::diff`), so a plugin gets the same split and unified layouts,
word highlighting, syntax colours and hunk navigation as the app's own
review.

```json
{ "type": "DiffView", "key": "diff", "props": {
  "files": [
    { "path": "app/api/users.py", "old": "…", "new": "…" },
    { "path": "app/models.py", "patch": "@@ -10,7 +10,8 @@ …" }
  ],
  "layout": "split", "file": "app/api/users.py",
  "onFileChange": { "$cb": "d1" }, "onLineComment": { "$cb": "d2" }
}}
```

- Each file gives either `old` and `new` text, or a unified `patch`. A whole
  multi-file unified diff can be sent as `{ "patch": "<git diff output>" }`.
- Large diffs (over 256 KiB) are sent through a stream: `"stream": "s9"` with
  `stream.data { id, text }` chunks; the host draws once `stream.end`
  arrives.
- `layout` is `split` or `unified`; the host switches to unified on narrow
  views. Navigation keys are the app's own.
- `onLineComment` reports `{ path, side, line, text }` if the plugin wants
  comments.

### 8.5 Terminal

`Terminal` is SOCode's terminal emulator (alacritty) in the view.

```json
{ "type": "Terminal", "key": "shell", "props": {
  "command": ["kubectl", "exec", "-it", "cloud-7d9f", "--", "sh"],
  "cwd": "~", "env": { "KUBECONFIG": "…" }, "title": "cloud-7d9f",
  "onExit": { "$cb": "t1" }
}}
```

- With `command`, the host runs it in a PTY (`process::pty`) the way it runs
  dock terminals, with the plugin's environment (the allowlist plus its `env`
  requests). This needs the `terminal:open` capability. Closing the view ends
  the process; `onExit` reports `{ code }`.
- With `"stream": "s3"` instead, the terminal is a read-only display of a
  byte stream the plugin sends (ANSI included), for output the plugin
  produces itself.
- `"openInDock": true` makes the host open the command in a dock terminal
  tab instead of inside the view, which is what a user who wants to keep the
  shell usually wants.

## 9. Keys, focus and theme

### Keybindings

Each plugin view has its own GPUI key context, `plugin:<key>/<contribution>`.
A plugin's `keybindings` name that context in `when`:

```json
{ "key": "l", "command": "logs.open", "when": "view:launchpad" }
```

- Bindings with `when: "view:…"` work only while that view has focus, so
  single keys (`l`, `s`, `1`–`5`) never reach the editor or a terminal.
- A text control inside the view takes keys first: typing `l` in a filter
  `Input` types an `l`.
- `when` is exactly `view:<id>`, where `<id>` is one of the plugin's modes or
  panels; there are no other conditions. To make a binding depend on state,
  the plugin disables the command with `view.setFlags` (§2).
- Global bindings (no `when`) need a modifier; the validator refuses a global
  single key.
- Every plugin binding appears in Settings → Keybindings under the plugin's
  name and can be rebound or turned off (`settings/keymap.rs`).
- A command run from a key reaches the plugin as `command.invoke` with the
  view id and the focused node's path, so `l` on a selected pod knows the pod.

### Theme

Plugins never send colours. `tone`, `size`, `gap` and `variant` map to
SOCode's theme tokens, so a plugin view follows the workspace theme, a
project's appearance and light or dark mode with no work. The plugin learns
only `colorScheme` (`light`/`dark`) from `init` and `theme.changed`, for the
rare case it draws an image.

## 10. Web tier: custom editors

A `web` plugin contributes `customEditors`: an HTML page that edits files of
given types inside SOCode's file pane.

```json
"customEditors": [{
  "id": "excalidraw",
  "title": "Excalidraw",
  "icon": "images/tab-icon.png",
  "extensions": [".excalidraw", ".excalidraw.json"],
  "entry": "editor/index.html",
  "priority": "default",
  "contentKind": "text"
}]
```

- `priority: "default"` opens matching files in the editor; `"option"` opens
  them in Source with the editor one click away. The pane header always has a
  toggle between the editor and Source.
- `contentKind` is `text` (UTF-8) or `bytes`.
- One CEF page per open editor tab; it exists only while the tab is open.

### Isolation

- **Origin**: `socode-plugin://<key>/<path>`, served from the installed plugin
  folder. Paths are confined to the plugin root; `__socode/` is reserved for
  files the host injects.
- **Request context**: one CEF request context per plugin, with its own cache
  folder under `<data>/Plugin Data/<key>/web/`, so `localStorage` and
  IndexedDB persist per plugin and never mix with browser profiles.
- **Network**: every request outside the plugin's origin, `data:` and `blob:`
  is cancelled in the resource handler. No popups, no navigation away, no
  downloads, every permission prompt denied, no DevTools except for
  development folders.
- **CSP**: `default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; worker-src
  'self' blob:; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:;
  font-src 'self' data:; connect-src 'self' data: blob:; frame-src 'none';
  object-src 'none'; base-uri 'none'; form-action 'none'`.
- **Bridge**: the page gets `window.socode` through a CEF process message
  channel. Messages are capped at 64 KiB except document content (at most
  64 MiB), and at 120 messages per 10 s.

### Document bridge

The host keeps the file: its buffer, dirty state, ⌘S, auto save, the
unsaved-changes prompt and outside changes (an agent writing the file). The
page never sees the file's path.

The API has the same shape as Orca's `orca.document`, so editors written for
Orca run with a thin alias (below).

```ts
type Content = { kind: 'text'; text: string } | { kind: 'bytes'; bytes: ArrayBuffer }
type Doc = { version: number; readOnly: boolean; content: Content; fileType?: string; ancestor?: Content }

socode.document.get(): Promise<Doc>
socode.document.onDidChange(handler: (doc: Doc) => void): Disposable
socode.document.applyEdit({ baseVersion, content }): Promise<null>   // rejects: conflict | too_large | not_permitted
socode.document.session({ decode?, encode?, merge?, debounceMs? }): Promise<Session>
socode.on('editor.flush', () => Promise<void> | void)
socode.on('theme', ({ colorScheme }) => …)
socode.locale
socode.files.saveAs({ suggestedName, mimeType, data })               // needs a click; never reveals the path
socode.shell.openExternal(url)                                         // http, https, mailto; asks per host
```

- **Versions**: `version` rises with each document the host sends (open, an
  outside change, a merge), not with the page's own edits. An edit names the
  version it was made against; a stale `baseVersion` is refused with
  `conflict`.
- **Edits** carry the whole new content. The host marks the tab dirty, keeps
  undo in the page (⌘Z reaches it), and rate-limits edits to 60 per 10 s.
- **Save**: on ⌘S or auto save the host sends `editor.flush`, waits up to 1 s
  for the page to post pending edits, then writes the buffer.
- **Outside changes**: when the file changes on disk and the tab is clean, the
  host sends the new document. When the tab has unsaved edits and the page
  registered a `merge`, the host sends the outside content with `ancestor` (the
  disk content those edits started from) and the session calls
  `merge(ancestor, outside, mine)`; without `merge`, the host shows its
  file-changed banner and the user picks.
- **Theme**: the host sets `dark` or `light` on `<html>` and injects a small
  set of CSS variables (`--socode-background`, `--socode-foreground`,
  `--socode-panel`, `--socode-accent`, `--socode-border`, `--socode-muted`,
  `--socode-danger`, `--socode-font-sans`, `--socode-font-mono`, `--socode-radius`)
  baked into the served page so the first paint matches, and updates them in
  place on a theme change.

### Orca compatibility

For a plugin installed from an `orca-plugin.json` (see
[examples/excalidraw.md](examples/excalidraw.md)) the host also defines
`window.orca` before any page script runs:

| `window.orca` | Maps to |
|---|---|
| `document` (`get`, `onDidChange`, `applyEdit`, `session`) | `socode.document` |
| `on('theme' \| 'editor.document' \| 'editor.flush')` | the same events |
| `locale`, `api` | SOCode's locale; `api` reports the Orca API level the shim implements |
| `files.saveAs`, `shell.openExternal` | `socode.files`, `socode.shell` |
| `host.call`, `host.has` | `has` answers `false`; `call` rejects with `unavailable` |
| `plugin`, `storage`, `settings`, `secrets` | present; calls reject with `unavailable` |

The `--orca-*` CSS variables Orca editors read (`--orca-background`,
`--orca-foreground`, `--orca-card`, `--orca-primary`, `--orca-border`,
`--orca-muted`, `--orca-accent`, `--orca-destructive` and their
`-foreground` pairs, `--orca-radius`, `--orca-font-sans`, `--orca-font-mono`)
are set from the same theme values. The served origin for an Orca plugin is
still `socode-plugin://`; Orca's `orca-plugin-frame://` paths inside the page
are relative, so they resolve against it.

## 11. Validation and limits

The host parses every tree and patch before touching its model.

| Limit | Value |
|---|---|
| Nodes per view | 5 000 |
| Depth | 64 |
| Serialized tree | 512 KiB |
| Text per string | 16 KiB (1 KiB for labels and titles) |
| Props per node | 32 |
| Event arguments | 8 |
| Renders and patches | one applied per frame, 120 per second accepted |
| Callback tables kept | 32 revisions |

Degrade, do not refuse, where it is safe:

- An unknown prop or enum value is dropped, with a warning in the plugin log.
- An unknown component draws an "Unsupported" placeholder with its name.
- A node missing a required prop becomes the placeholder.

Refuse the whole revision when the structure is wrong: a duplicate sibling
key, a child where the parent's policy forbids it (`Tab` outside `Tabs`,
`ListItem` outside `List`, an interactive control inside a pressable
`ListItem`), a limit exceeded, or a `$cb` that is not a string. The parser is
iterative, so a hostile depth cannot overflow the host's stack.

## 12. Headless rendering for authors

`monocode-gpui plugin check` and the `plugin_check` MCP tool start the
plugin against the real host API spec, open each declared view (and each
named scenario in `<entry>.check.json`, a list of `view.open` states and
events to replay), and print what would be drawn as text:

```
view launchpad (mode) rev 3, 214 nodes
  Tabs [Dashboard*, Release, Workloads, Builds, Scripts]
  Heading "Cluster"  KeyValue 4 items
  Table pods: 6 columns, 31 rows, sort name asc, 0 selected
  LogView s7: 1 204 lines, follow
  warnings: Button "Merge": unknown prop "colour" dropped
```

It also reports refused renders, host calls the plugin's capabilities would
refuse, and exceptions with their source position. Agents read this after
every change; it needs no window.

`monocode-gpui plugin shot <key> --view <contribution> [--theme light|dark]
[--width 1200 --height 800] --out shot.png` draws the view off screen with
GPUI and writes a PNG, for when the layout itself is in question.
