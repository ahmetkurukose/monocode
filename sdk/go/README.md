# socode-plugin-go

The Go SDK for SOCode `native` plugins. It implements the plugin protocol
([protocol.md](../../docs/native/plugins/protocol.md)): Content-Length
framing on stdin and stdout, the `init` handshake, concurrent requests,
cancellation, shutdown, log events, views, sources, streams and typed host
calls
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
- Handlers: `Command(id, fn)`, `On(event, fn)`, `View(id, factory)`; callbacks `OnData(area,
  keys)` (`data.changed`), `OnTheme(scheme)`, `OnStart(ctx)` (runs once
  `init` is answered) and `OnShutdown()`. Register them only inside `setup`;
  registering later, or twice, panics. Every handler and callback must be
  declared in the manifest (commands in `contributes.commands`, events in
  `contributes.events`, views in `contributes.modes` or
  `contributes.panels`), or SOCode stops the plugin.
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

## Views

A plugin draws its modes and panels (`contributes.modes`,
`contributes.panels`) as a tree of host components
([ui.md](../../docs/native/plugins/ui.md)); SOCode draws them with its own
controls. Register a factory per contribution id in `setup`; each time the
host opens the surface the factory gets a `*socode.View` and returns a
`Renderer`:

```go
h.View("dashboard", func(v *socode.View) socode.Renderer {
	count := 0
	filter := ""
	return socode.RenderFunc(func() *socode.Node {
		return socode.Stack(socode.P{"gap": "m"},
			socode.Heading(1, "Dashboard"),
			socode.Text(fmt.Sprintf("Pressed %d times", count)).WithKey("count"),
			socode.Button("Press", func() { count++ }, socode.P{"tone": "accent"}).WithKey("press"),
			socode.Input(filter, func(s string) { filter = s }, socode.P{"placeholder": "Filter"}).WithKey("filter"),
			socode.Table("pods", columns, socode.P{"filter": filter}),
		)
	})
})
```

- **Nodes.** `socode.N(type, socode.P{...}, children...)` builds any
  component; helpers cover the common ones: `Stack`, `Row`, `Text`,
  `Heading`, `Badge`, `Button`, `Input`, `Switch`, `Select`, `Tabs`/`Tab`,
  `KeyValue`, `Callout`, `EmptyState`, `List`/`ListItem`, `Table`, `LogView`.
  Children are nodes or strings; nil children are skipped
  (`socode.If(cond, node)`). Give nodes a key (`.WithKey("k")` or
  `P{"key": "k"}`) wherever siblings come and go: keys keep patches small and
  callbacks, focus and scroll with the node. Unkeyed children are keyed by
  index (`#3`); the root is `root` unless keyed.
- **Callbacks.** A function in props becomes `{"$cb": id}` with an id that
  stays the same while the node keeps its path and prop. Accepted types:
  `func()`, `func(string)`, `func(bool)`, `func(float64)`,
  `func(json.RawMessage)`, `func(socode.Event)` and
  `func(socode.Event) error` (`Event` has the request's `Ctx`, the raw
  `Args`, `String`, `Bool`, `Number`, `Key`, `Keys` and `Decode`). A
  callback runs against the revision that was on screen when the user acted,
  and the view re-renders after it.
- **Rendering.** The first render is sent right after `view.open` is
  answered. `v.Update()` asks for another one from any goroutine; updates
  are coalesced to at most one render every 16 ms, and wait while the view
  is hidden. The SDK diffs the new tree against the last one sent and sends
  `ui.patch`, or `ui.render` when the patch would not be smaller, after a
  `ui.resync` and after a refused patch. Render and the view's callbacks
  never run at the same time; state changed from other goroutines needs a
  lock. Return nil from Render to keep the current tree.
- **Edits.** The host owns the value of inputs, switches, selects and tabs
  while the user types; the SDK stamps each control with the last edit its
  callback processed (`$edit`), so a render cannot overwrite newer keys.
- **Errors.** A panic in Render, an error from a `RenderErrFunc` or a tree
  over the limits (5 000 nodes, depth 64, 512 KiB, duplicate sibling keys)
  is sent as `ui.error`; the last good tree stays on screen.
- **View.** `v.ID()`, `v.Contribution()`, `v.Area()`, `v.Visible()`,
  `v.State()`/`v.DecodeState(&s)` (what `v.SaveState(s)` stored, at most
  64 KiB), `v.Props()`, `v.SetFlags(disabledCommands)`, `v.Context()` (ends
  when the view closes: tie tickers to it), `v.OnClose(fn)`,
  `v.OnVisibility(fn)`. A Renderer with a `Close()` method has it called
  when the view closes.

### Sources

Rows of a `Table` and items of a `Tree` travel apart from the tree, keyed,
batched for 16 ms (`table.patch`, `tree.patch`):

```go
pods := h.Table("pods") // the Table's "source" prop
pods.Upsert(socode.TableRow{Key: "api-7f9c", Cells: map[string]any{
	"name": "api-7f9c", "status": socode.Cell{Text: "Running", Tone: "success"}, "restarts": 0,
}})
pods.Remove("api-1a2b")
pods.Clear()

tree := h.Tree("workloads")
tree.Upsert(socode.TreeItem{Key: "deploy/api", Label: "api", HasChildren: true})
```

Sources can be filled from `setup` or `OnStart`, before any view shows
them; sending starts once `init` is answered.

### Streams

```go
s, err := h.OpenStream(ctx, socode.StreamOptions{Kind: socode.StreamLog, Title: "api logs"})
// socode.LogView(s.ID(), socode.P{"follow": true}) shows it
s.WriteLines("GET /health 200")
s.WriteLog(socode.LogLine{Text: "slow query", Level: "warn"})
s.OnCancel(func() { /* nobody views it any more */ })
s.End(socode.StreamDone) // or s.Fail(err)
```

Writes are batched for 16 ms into `stream.data` messages with increasing
`seq`. Each stream starts with 1 MiB of credit and the host returns more as
it draws; without credit a log stream keeps the newest 1 MiB and sends a
`... N lines dropped` line when credit comes back. Table streams
(`StreamTable`, `Upsert`/`Remove`) keep the last operation per key; bytes
streams (`StreamBytes`, `Bytes`, or use the stream as an `io.Writer`) keep
the newest 1 MiB. `s.Context()` ends when the stream ends or is cancelled.

## Not yet

Agent tools (`tool.call`) and hooks (`hook.run`) come with later phases;
the SDK answers their requests with `unknown_method`.
