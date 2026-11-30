# @socode/plugin

TypeScript types for SOCode **script** plugins: the `socode` object your
`activate` function receives, every host method SOCode serves (host API 1),
the events and their payloads, and the error codes.

The package holds types only. Import it with `import type`; nothing from it
ends up in your bundle. The JSX factory and view helpers arrive later.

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

Point the manifest's `main` at the bundle (`"main": "dist/main.js"`). Once
views land, the same config gains `jsx: "automatic"` and
`jsxImportSource: "@socode/plugin"`. Pure JavaScript npm packages bundle
fine; packages that need Node built-ins will not load.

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
