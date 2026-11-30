# {{name}}

A SOCode `web` plugin: a custom editor for `.sample` files.

- `socode-plugin.json` declares the editor (`customEditors`) and a "New
  file" entry (`newFiles`) that copies `templates/empty.sample`.
- `editor/index.html` is the page; `editor/app.js` uses `window.socode` to
  read and edit the document. Inline scripts are blocked, so keep code in
  files next to the page.

Change `.sample` to your file type in both entries, then:

    monocode-gpui plugin dev add .
    monocode-gpui plugin validate .
