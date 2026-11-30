# {{name}}

A SOCode `script` plugin: plain JavaScript run in QuickJS, no build step.

- `socode-plugin.json` declares the command `hello` and the status item
  `status`.
- `main.js` exports `activate(socode)`, which registers the command handler.

Develop it against the running app:

    monocode-gpui plugin dev watch .
    monocode-gpui plugin logs .

A development folder asks for the user's approval before it runs; the watch
prints the fingerprint and the command to approve it.

To write TypeScript instead, bundle `src/main.ts` into one ES module with
esbuild and point `main` at the bundle (see the authoring guide).
