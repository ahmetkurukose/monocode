# Example: Dracula for SOCode

A `data` plugin: no code, three colour sets. It is the P0 test of the plugin
system: manifest parsing, the content hash, one-click approval, and themes
loaded at run time instead of compiled into `settings/palettes.rs`.

## 1. Folder

```
socode-dracula/
├── socode-plugin.json
├── themes/
│   └── dracula.json
├── images/
│   └── cover.png        (optional, shown on the plugin page)
├── README.md
└── LICENSE
```

The folder name does not have to match the id; the id comes from the
manifest and the publisher from where it is installed (`local` for a folder).
Installed from a folder, the key is `local.dracula-theme`; from
`github.com/<owner>/socode-dracula`, it is `<owner>.dracula-theme`.

## 2. Manifest

```json
{
  "manifestVersion": 1,
  "id": "dracula-theme",
  "name": "Dracula for SOCode",
  "version": "1.0.0",
  "description": "Dracula's dark palette (and Alucard, its light one) for the app, the editor and the terminal.",
  "license": "MIT",
  "engines": { "socode": ">=0.16.0" },
  "execution": "data",
  "contributes": {
    "themes": [
      { "id": "dracula", "title": "Dracula", "path": "themes/dracula.json" }
    ]
  },
  "cover": { "path": "images/cover.png", "alt": "SOCode with the Dracula theme" }
}
```

`data` plugins declare no `capabilities`, `main` or `pluginApi`; the validator
refuses them if present.

## 3. Theme file

A theme gives one or both variants. Each variant has three parts, and each
part maps to what SOCode draws today:

| Part | Keys | Lands in |
|---|---|---|
| `app` | `surface`, `panel`, `solid`, `content`, `accent` | the workspace palette (`settings/palettes.rs` `Palette`) |
| `syntax` | `keyword`, `callable`, `string`, `type`, `tag`, `number`, `comment`, `property`, `meta`, `invalid`, `heading` | the editor syntax colours (`assets/editor-palettes.json`) |
| `terminal` | `background`, `foreground`, `cursor`, `selection`, `ansi` (16 colours, normal then bright) | the terminal dock and title terminals |

`app` is required in a variant; `syntax` and `terminal` fall back to the
built-in default theme's values for that variant when absent. Colours are
`#rrggbb`.

`themes/dracula.json`:

```json
{
  "themeVersion": 1,
  "variants": {
    "dark": {
      "app": {
        "surface": "#282a36",
        "panel": "#21222c",
        "solid": "#343746",
        "content": "#f8f8f2",
        "accent": "#bd93f9"
      },
      "syntax": {
        "keyword": "#ff79c6",
        "callable": "#50fa7b",
        "string": "#f1fa8c",
        "type": "#8be9fd",
        "tag": "#ff79c6",
        "number": "#bd93f9",
        "comment": "#6272a4",
        "property": "#ffb86c",
        "meta": "#50fa7b",
        "invalid": "#ff5555",
        "heading": "#bd93f9"
      },
      "terminal": {
        "background": "#282a36",
        "foreground": "#f8f8f2",
        "cursor": "#f8f8f2",
        "selection": "#44475a",
        "ansi": [
          "#21222c", "#ff5555", "#50fa7b", "#f1fa8c",
          "#bd93f9", "#ff79c6", "#8be9fd", "#f8f8f2",
          "#6272a4", "#ff6e6e", "#69ff94", "#ffffa5",
          "#d6acff", "#ff92df", "#a4ffff", "#ffffff"
        ]
      }
    },
    "light": {
      "app": {
        "surface": "#fffbeb",
        "panel": "#ffffff",
        "solid": "#ffffff",
        "content": "#1f1f1f",
        "accent": "#644ac9"
      },
      "syntax": {
        "keyword": "#a3144d",
        "callable": "#14710a",
        "string": "#846e15",
        "type": "#036a96",
        "tag": "#a3144d",
        "number": "#644ac9",
        "comment": "#6c664b",
        "property": "#a34d14",
        "meta": "#14710a",
        "invalid": "#cb3a2a",
        "heading": "#644ac9"
      },
      "terminal": {
        "background": "#fffbeb",
        "foreground": "#1f1f1f",
        "cursor": "#1f1f1f",
        "selection": "#cfcfde",
        "ansi": [
          "#1f1f1f", "#cb3a2a", "#14710a", "#846e15",
          "#644ac9", "#a3144d", "#036a96", "#fffbeb",
          "#6c664b", "#d74c3d", "#198d0c", "#9e841a",
          "#7862d0", "#bf185a", "#047fb4", "#ffffff"
        ]
      }
    }
  }
}
```

Limits: 16 KiB per theme file, 64 themes per plugin. Unknown keys are refused,
so a typo (`"accnet"`) fails validation instead of silently using the
default.

The built-in themes (Default, Harbor, Moss, Ember, …) move to the same format
in P0 and ship as files inside the app, so plugin themes and built-in themes go
through one loader.

## 4. Check and load it

```sh
monocode-gpui plugin validate ~/Dev/socode-dracula
# ok  local.dracula-theme 1.0.0  data
#     themes: dracula (dark, light)
#     content hash: 3f9c…e1

monocode-gpui plugin dev load ~/Dev/socode-dracula
```

`dev load` adds the folder to Settings → Plugins → Development folders (the
same can be done from that page with "Add folder…"). A `data` plugin needs no
review: it is enabled at once. Saving `dracula.json` while the folder is
loaded reloads the theme in place; an invalid save keeps the last good theme
and puts the error, with its line and column, on the plugin's card and in
`monocode-gpui plugin logs local.dracula-theme`.

An agent does the same through MCP: `plugin_validate`, then `plugin_dev_load`.
For a `data` plugin no approval is needed, so the agent can finish the loop
alone.

## 5. Pick it

- **Settings → Appearance → Theme** lists built-in themes first, then plugin
  themes with the plugin's name under the title ("Dracula — Dracula for
  SOCode"). The choice is stored in `Preferences.workspace_theme` as
  `plugin:local.dracula-theme/dracula`.
- **A project's appearance** (`project_theme.rs`) lists the same themes, so
  one project can be Dracula while the rest keep the default.
- The light or dark variant follows the app's appearance setting. A theme
  with only `dark` is used for dark and falls back to the default theme's
  light variant.
- If the plugin is disabled or removed, the setting stays but the app draws
  the default theme; re-enabling the plugin brings Dracula back.

## 6. Publish it

Commit the folder to a Git repository and tag the version (`v1.0.0`). Anyone
can then install it with:

```sh
monocode-gpui plugin install <owner>/socode-dracula@v1.0.0
```

The install pins the tag's commit and records the content hash in
`<data>/Plugins/plugins.lock.json`. When the marketplace exists, the same
repository is listed there without changes.
