# @socode/plugin

TypeScript types for SOCode **script** plugins: the `socode` object your
`activate` function receives, every host method SOCode serves (host API 1),
the events and their payloads, the error codes, and plugin views: the
component catalog v1 as typed JSX, tables, trees and log streams.

The runtime part is tiny: each component's name as a constant (`Button` is
`"Button"`) and JSX functions that forward to the plugin host's own runtime.
A plugin without views can keep using `import type`.

The contract behind these types is in `docs/native/plugins/`:
[host-api.md](../../docs/native/plugins/host-api.md) (methods, events,
capabilities), [protocol.md](../../docs/native/plugins/protocol.md) (error
codes) and [authoring.md](../../docs/native/plugins/authoring.md).

## Use it without installing

The package is not published. Point your plugin at this folder:

```json
{
  "devDependencies": {
    "@socode/plugin": "file:../path/to/socode/sdk/typescript",
    "esbuild": "^0.24.0",
    "typescript": "^5.6.0"
  }
}
```

or copy `index.d.ts` into your project and reference it from
`tsconfig.json` (`"paths": { "@socode/plugin": ["./types/index.d.ts"] }`).

A `tsconfig.json` that matches what the plugin host runs (ES2023, no DOM, no
Node):

```json
{
  "compilerOptions": {
    "target": "ES2023",
    "lib": ["ES2023"],
    "module": "ESNext",
    "moduleResolution": "Bundler",
    "strict": true,
    "noEmit": true,
    "types": []
  },
  "include": ["src"]
}
```

`console`, `setTimeout`, `setInterval`, `clearTimeout`, `clearInterval` and
`queueMicrotask` are declared by this package. There is no `fetch`, `fs`,
`process` or DOM: use the host methods instead.

## Build

SOCode does not transpile or resolve imports. Bundle `src/main.ts` into one
ES module (1 MiB at most) with esbuild:

```js
// build.mjs
import { build } from "esbuild";
await build({
  entryPoints: ["src/main.ts"],
  bundle: true,
  format: "esm",
  platform: "neutral",
  target: "es2023",
  outfile: "dist/main.js",
});
```

Point the manifest's `main` at the bundle (`"main": "dist/main.js"`). Pure
JavaScript npm packages bundle fine; packages that need Node built-ins will
not load.

For views written in JSX (`.tsx`), add the automatic JSX runtime:

```js
// build.mjs
import { build } from "esbuild";
await build({
  entryPoints: ["src/main.ts"],
  bundle: true,
  format: "esm",
  platform: "neutral",
  target: "es2023",
  jsx: "automatic",
  jsxImportSource: "@socode/plugin",
  outfile: "dist/main.js",
});
```

and the same to `tsconfig.json`: `"jsx": "react-jsx"`,
`"jsxImportSource": "@socode/plugin"`. Without JSX, `socode.ui.h(type,
props, ...children)` makes the same elements.

## Example

```ts
import type { Activate, CommandHandler, Socode } from "@socode/plugin";

let socode: Socode;

const count: CommandHandler = async (_args, context) => {
  const { value } = await socode.storage.get({ key: "count" });
  const next = (typeof value === "number" ? value : 0) + 1;
  await socode.storage.set({ key: "count", value: next });
  await socode.statusItem.update({ id: "count", text: `Count ${next}`, tone: "success" });
  return `Counted ${next} in ${context.project ?? "no project"}`;
};

const activate: Activate = (host) => {
  socode = host;
  socode.commands.handle("count", count);
  socode.events.on("editor.saved", ({ path, language }) => {
    console.log(`saved ${path} (${language})`);
  });
};

export default activate;
```

- `activate` (the default export, or an export named `activate`) registers
  command handlers and event listeners. Registering after it returns throws.
  An exported `deactivate` runs on shutdown.
- Every host method is `socode.<namespace>.<method>(params)` and returns a
  promise; `socode.call("storage.get", { key })` is the same call by name.
- A command handler's string result (or `{ message }`) is shown as a notice.
- `socode.plugin`, `socode.settings.values`, `socode.theme`,
  `socode.locale` and `socode.capabilities` are filled before `activate`
  runs.

The [hello example](examples/hello) is a complete plugin.

## Views

A mode or panel declared in the manifest (`contributes.modes`,
`contributes.panels`) is drawn by a view handler registered in `activate`.
The handler's render function returns a tree of catalog components
(docs/native/plugins/ui.md §7); SOCode draws them with its own controls.

```tsx
// src/main.tsx
import type { Activate, View } from "@socode/plugin";
import { Button, Input, LogView, Stack, Table, Toolbar } from "@socode/plugin";

const activate: Activate = (socode) => {
  const pods = socode.ui.table("pods");
  pods.upsert([{ key: "api-1", cells: { name: "api-1", status: { text: "Running", tone: "success" } } }]);

  socode.views.handle("pods", (view: View) => {
    let query = "";
    const logs = socode.streams.open({ kind: "log", title: "events" });
    const timer = setInterval(() => logs.write({ text: "tick", level: "info" }), 1000);
    return {
      render: () => (
        <Stack gap="s" padding="s">
          <Toolbar>
            <Input value={query} placeholder="Filter" filterFor="pods" onChange={(v) => (query = v)} />
            <Button label="Refresh" icon="refresh" onPress={() => view.update()} />
          </Toolbar>
          <Table source={pods} columns={[{ id: "name", title: "Pod" }, { id: "status", title: "Status", kind: "badge" }]} />
          <LogView key="logs" stream={logs} follow />
        </Stack>
      ),
      dispose: () => {
        clearInterval(timer);
        logs.end();
      },
    };
  });
};

export default activate;
```

- **Renders.** `view.update()` renders again at the next 16 ms frame;
  several calls coalesce. Every callback run from the view (`onPress`,
  `onChange`, ...) renders afterwards on its own. The first render goes out
  right after `view.open`; the SDK diffs later renders against the tree
  SOCode accepted and sends only the changes. Hidden views render once shown.
- **Keys.** Children without `key` are keyed by position (`#0`, `#1`, ...);
  give list items a stable `key`. Two siblings with one key are an error.
- **Callbacks** keep their id while they stay at the same place and prop,
  and run against the revision the user saw.
- **Values** (`Input`, `Switch`, `Tabs`, `Select`, ...) belong to SOCode:
  typing shows at once, your `onChange` hears about it, and a render that
  is older than the user's last change does not overwrite it.
- **Errors.** A render that throws keeps the last good tree on screen with
  an error band; the message goes to the plugin log.
- **State.** `view.saveState(json)` (64 KiB) comes back as `view.state` the
  next time the surface opens. `view.setFlags([...commandIds])` greys out
  commands in this view.
- **Function components** are plain functions of their props; there are
  no hooks: keep state in closures or modules and call `view.update()`.

### Tables, trees and logs

Big or fast data never goes through the tree:

- `socode.ui.table(id)` and `socode.ui.tree(id)` give a source with
  `upsert`, `remove` and `clear`. Changes are sent once per frame and SOCode
  keeps, sorts, filters (an `Input` with `filterFor`) and virtualizes the
  rows. Pass the source (or its id) as the component's `source`.
- `socode.streams.open({ kind: "log" | "table" | "bytes" })` returns a
  stream at once; pass it as `LogView`'s `stream` (views render again when
  the host has opened it). `write` lines (strings or `{ text, level, ts }`),
  `end()` when done, and stop producing in `oncancel`. Data is batched per
  frame with flow control: a producer faster than SOCode can draw loses its
  oldest buffered lines, replaced by a "N lines dropped" line.

## Capabilities

Each method needs the capability listed in host-api.md §2 and §3, declared
in the manifest's `capabilities` and approved by the user. SOCode checks it
on every call, whatever `socode.capabilities` says:

- Without the capability the promise rejects with a `SocodeError` whose
  `code` is `capability_denied`. The same code means the target is outside
  the capability's scope: a path outside `fs:read`/`fs:write` `paths`, a host
  outside `net` `hosts`, a program not in `process:run` `programs`.
- `statusItem.update` needs no capability but only accepts ids from the
  manifest's `statusItems` (`not_found` otherwise).
- Events are only delivered when the plugin lists them in
  `contributes.events` and holds their capability (`editor.saved` needs
  `editor:read`; `theme.changed` needs none).
- `socode.host.has("terminal.open")` tells whether this SOCode serves a
  method at all; a method it does not serve rejects with `unknown_method`.

```ts
try {
  await socode.fs.readText({ path: "${project}/package.json" });
} catch (error) {
  if (error instanceof socode.SocodeError && error.code === "capability_denied") {
    socode.log.warn("fs:read for ${project} is not granted");
  } else {
    throw error;
  }
}
```

`SocodeError` has `code` (one of `ErrorCode`), `message`, `retryable` and,
for `rate_limited`, `retryAfterMs`. Throw one from a command handler to
answer with a specific code:
`throw new socode.SocodeError({ code: "not_found", message: "No such file." })`.
