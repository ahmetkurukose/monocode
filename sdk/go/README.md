# socode-plugin-go

The Go SDK for SOCode `native` plugins. It implements the plugin protocol
([protocol.md](../../docs/native/plugins/protocol.md)): Content-Length
framing on stdin and stdout, the `init` handshake, concurrent requests,
cancellation, shutdown, log events and typed host calls
([host-api.md](../../docs/native/plugins/host-api.md)). Standard library
only; Go 1.22 or newer.

A complete plugin is in [examples/plugins/hello-go](../../examples/plugins/hello-go).

## Use

The module is not published; point your plugin's `go.mod` at a checkout:

```
module my-plugin

go 1.22

require socode-plugin-go v0.0.0

replace socode-plugin-go => ../path/to/monocode/sdk/go
```

```go
package main

import (
	"context"
	"encoding/json"
	"fmt"

	socode "socode-plugin-go"
)

func main() {
	socode.Run(func(h *socode.Host) error {
		h.Command("say-hi", func(ctx context.Context, args json.RawMessage, c socode.CommandContext) (string, error) {
			var count int
			if _, err := h.Storage.Get(ctx, "count", &count); err != nil {
				return "", err
			}
			count++
			if err := h.Storage.Set(ctx, "count", count); err != nil {
				return "", err
			}
			return fmt.Sprintf("Hello (%d)", count), nil // shown as a notice
		})
		h.On("workspace.changed", func(ctx context.Context, payload json.RawMessage) error {
			h.Logger().Info("moved", "to", string(payload))
			return nil
		})
		h.OnShutdown(func() { /* flush caches */ })
		return nil
	})
}
```

- `Run(setup)` waits for `init`, calls `setup` to register handlers, answers
  `init` with them and serves until a `shutdown` request or the end of stdin,
  then exits 0. It exits 1 when `setup` returns an error or the host breaks
  the protocol. `Serve(ctx, r, w, setup)` does the same on any reader and
  writer and returns instead of exiting.
- Handlers: `Command(id, fn)`, `On(event, fn)`; callbacks `OnData(area,
  keys)` (`data.changed`), `OnTheme(scheme)`, `OnStart(ctx)` (runs once
  `init` is answered) and `OnShutdown()`. Register them only inside `setup`;
  registering later, or twice, panics. Every handler and callback must be
  declared in the manifest (commands in `contributes.commands`, events in
  `contributes.events`), or SOCode stops the plugin.
- Each host request runs on its own goroutine with a `context.Context` that
  is cancelled when SOCode cancels the call (`cancel`), when the call times
  out on the host's side, or when the plugin stops. Return `ctx.Err()` and
  the host receives `cancelled`.
- Errors: return an `*socode.Error` (`socode.NewError(socode.CodeNotFound,
  "...")`) to choose the code; any other error becomes `action_failed` with
  its text, which is shown to the user. A panicking handler answers
  `action_failed` and its stack goes to stderr.
- Host calls work from handlers and `OnStart`, concurrently, while other
  requests are in flight. Not from `setup` itself: SOCode accepts calls only
  once `init` is answered. A refused call returns an `*socode.Error`
  (`socode.HasCode(err, socode.CodeCapabilityDenied)`).
- Information from `init`: `h.Init()` (plugin key, version, root, data
  folder, development, capabilities, settings, theme, locale, methods),
  `h.Has(method)` (no round trip), `h.Scheme()`.
- Logging: `h.Log(socode.LogInfo, "...")`, `h.Logf(...)`, or `h.Logger()`
  (a `*slog.Logger` sending log events; debug records only for a plugin
  loaded from a development folder). Each line on stderr is a log line too.
  stdout is the protocol: `Run` points `os.Stdout` at stderr while it serves,
  so `fmt.Println` cannot break it, but programs you start inherit the real
  stdout unless you redirect theirs.

### Host methods

| Field | Methods |
|---|---|
| `h.Storage` | `Get`, `Set`, `Delete`, `Keys`; `h.Storage.Scope(socode.ScopeProject)` for the focused project's store |
| `h.Secrets` | `Get`, `Set`, `Delete` |
| `h.Settings` | `Get(key)`, `Values()` |
| `h.Notifications` | `Show` |
| `h.Clipboard` | `Write` (needs a user gesture) |
| `h.Workspace` | `ReadContext`, `OpenFile`, `Reveal`, `OpenURL` |
| `h.Project` | `List` |
| `h.StatusItem` | `Update` (items declared in `contributes.statusItems`) |
| `h.Terminal` | `Open`, `List`, `Send`, `Read`, `Focus`, `Close` |
| `h.Run` | `List`, `Start`, `Output`, `Stop` |
| `h.Code` | `Diagnostics`, `Symbols`, `Definition`, `References`, `Hover` |
| `h.Editor` | `Documents`, `Read`, `Edit`, `Decorate` |
| `h.Agents` | `Providers`, `Sessions`, `Launch`, `Send` |

Each needs its capability in the manifest. `h.Call(ctx, method, params,
&result)` calls any method by name. `fs.*`, `net.fetch` and `process.run`
are served to `script` plugins only; a native plugin uses `os`, `net/http`
and `os/exec` directly.

## Build

Build one binary per target into `bin/`, without cgo so it runs on any
machine of that target:

| Target | `GOOS` | `GOARCH` |
|---|---|---|
| `darwin-arm64` | `darwin` | `arm64` |
| `darwin-x64` | `darwin` | `amd64` |
| `linux-x64` | `linux` | `amd64` |
| `linux-arm64` | `linux` | `arm64` |

```
CGO_ENABLED=0 GOOS=darwin GOARCH=arm64 go build -trimpath -ldflags="-s -w" -o bin/my-plugin-darwin-arm64 .
```

[hello-go's Makefile](../../examples/plugins/hello-go/Makefile) builds all
four with `make`.

## Manifest

`main` maps each target to its binary
([manifest.md](../../docs/native/plugins/manifest.md) section 5). A target left out
shows the plugin as not available on that computer.

```json
{
  "manifestVersion": 1,
  "id": "my-plugin",
  "name": "My Plugin",
  "version": "0.1.0",
  "engines": { "socode": ">=0.16.0" },
  "execution": "native",
  "pluginApi": 1,
  "main": {
    "darwin-arm64": "bin/my-plugin-darwin-arm64",
    "darwin-x64": "bin/my-plugin-darwin-x64",
    "linux-x64": "bin/my-plugin-linux-x64",
    "linux-arm64": "bin/my-plugin-linux-arm64"
  },
  "contributes": {
    "commands": [{ "id": "say-hi", "title": "My Plugin: Say hi" }],
    "events": ["workspace.changed"]
  },
  "capabilities": [{ "kind": "storage:own" }, { "kind": "workspace:read" }]
}
```

Load it while you work on it with `monocode-gpui plugin dev watch <dir>`
([authoring.md](../../docs/native/plugins/authoring.md) section 4).

## Test

`go test ./...` in this folder runs the SDK's tests: they drive `Serve`
over in-memory pipes with a fake host. Test your own handlers the same way.

## Not yet

Views (`view.open`, `ui.*`), streams, agent tools (`tool.call`) and hooks
(`hook.run`) come with later phases; the SDK answers their requests with
`unknown_method`.
