# Plugins: protocol

The protocol connects `PluginService` (the host) with a worker: the
`plugin-host` process for `script` plugins, or a `native` plugin's own
process. Both use the same messages. The `web` tier does not use this
protocol; its pages talk only to the document bridge ([ui.md](ui.md)).

Types live in `socode_plugins::protocol`; the TypeScript and Go SDKs are
generated from them.

## 1. Framing

Messages travel over the worker's stdin (host → worker) and stdout
(worker → host), framed like LSP and DAP, with the same code as
`monocode_core::code::wire`:

```
Content-Length: 73\r\n
\r\n
{"v":1,"kind":"req","id":1,"method":"storage.get","params":{"key":"x"}}
```

- `Content-Length` counts bytes of UTF-8 JSON. No other headers are read.
- stderr is not protocol. Each line becomes a plugin log line (8 KiB per line).
- A frame larger than the limits in §9 closes the connection and counts as a
  crash.

For `script` plugins, `plugin-host` multiplexes many plugins over one pipe.
Each frame then carries `"plugin": "<key>"` at the top level. The host refuses
a frame whose plugin key the host did not start in that process. Plugin code
never sees or sets this field: the SDK inside `plugin-host` adds it.

On that pipe, `init` for a key starts the plugin's runtime and `shutdown`
ends it; `plugin-host` answers other requests for a key it does not run with
`unavailable` (and `shutdown` with `{}`). When it ends a runtime on its own,
it tells the app with an event, after which the app treats the plugin as
crashed:

```json
{"v":1,"kind":"evt","event":"plugin.exited","payload":{"reason":"it used more than 64 MiB of memory"},"plugin":"local.todo"}
```

`plugin-host` itself exits when its stdin closes; the app closes it after its
last plugin stops.

## 2. Envelope

```json
{"v":1,"kind":"req","id":12,"method":"terminal.open","params":{"cwd":"."}}
{"v":1,"kind":"res","id":12,"result":{"terminal":"t-4"}}
{"v":1,"kind":"res","id":12,"error":{"code":"capability_denied","message":"terminal:open is not granted","retryable":false}}
{"v":1,"kind":"evt","event":"workspace.changed","payload":{"project":"/Users/me/app"}}
{"v":1,"kind":"cancel","id":12}
```

| Field | Rule |
|---|---|
| `v` | Envelope version, `1`. A different value closes the connection. |
| `kind` | `req`, `res`, `evt` or `cancel`. |
| `id` | Unsigned integer, chosen by the sender of the `req`, unique per direction while pending. The host's ids and the worker's ids are independent: host request 3 and worker request 3 can be pending at once. |
| `method` / `params` | Present on `req`. `params` is an object or absent. |
| `result` / `error` | Exactly one on `res`. |
| `event` / `payload` | Present on `evt`. Events have no reply. |

Unknown top-level fields are refused (`invalid_params` for a request, a
logged drop for anything else).

## 3. Errors

`error` is `{ "code", "message", "retryable", "retryAfterMs"? , "data"? }`.
The set of codes is closed; a worker sending another code has it rewritten to
`action_failed`.

| Code | Meaning | Retryable |
|---|---|---|
| `invalid_params` | Params do not match the method's schema. | no |
| `unknown_method` | No such method, or not available in this API version. | no |
| `capability_denied` | The plugin does not have the capability, or the target is outside its scope. | no |
| `consent_required` | The plugin's consent is missing or stale. | no |
| `not_permitted` | The method is not available on this tier or surface, or needs a user gesture that did not happen. | no |
| `not_found` | The target (terminal, view, key, file) does not exist. | no |
| `conflict` | Stale version, e.g. a document edit against an old version. | yes |
| `timeout` | The deadline passed. | yes |
| `rate_limited` | Over a message, byte or prompt budget. `retryAfterMs` is set. | yes |
| `too_large` | A message or value is over its size limit. | no |
| `unavailable` | The target is temporarily unavailable (worker restarting, app shutting down). | yes |
| `cancelled` | The caller cancelled. | no |
| `action_failed` | The handler failed for another reason. `message` is safe to show; internal details go to the log only. | no |

## 4. Handshake

The host starts the worker and sends `init` as a request. Nothing else may be
sent before `ready` is answered.

```json
{"v":1,"kind":"req","id":1,"method":"init","params":{
  "protocol": 1,
  "encodings": ["json"],
  "app": { "name": "SOCode", "version": "0.1.0" },
  "pluginApi": 1,
  "plugin": {
    "key": "cagdas.launchpad",
    "version": "0.1.0",
    "root": "/Users/me/Library/Application Support/Monocode/Plugins/cagdas.launchpad/9f2c…",
    "dataDir": "/Users/me/Library/Application Support/Monocode/Plugin Data/cagdas.launchpad",
    "development": false
  },
  "capabilities": [{ "kind": "terminal:open" }, { "kind": "notifications:show" }, { "kind": "agent:tools" }],
  "settings": { "namespace": "socradar" },
  "theme": { "scheme": "dark" },
  "locale": "tr-TR"
}}
```

| `init` field | Meaning |
|---|---|
| `protocol` | Envelope and framing version. |
| `encodings` | Payload encodings the host accepts, in order of preference. Today `["json"]`. |
| `pluginApi` | Host API major version the host serves to this plugin (the manifest's `pluginApi`). |
| `plugin.root` | The plugin's install folder (read-only by convention; for `native` plugins this is not enforced). |
| `plugin.dataDir` | A folder the plugin owns; created before `init`. |
| `plugin.development` | `true` for a development folder. SDKs may log more. |
| `capabilities` | What is granted. Informational: the host checks every call again. |
| `settings` | Current values of the plugin's declared settings. |
| `methods` | The host methods served (so `host.has` needs no round trip). |
| `script` | `script` plugins only, read by `plugin-host`: `{ "main": "<absolute path of the bundle>", "memoryMiB": 64 }`. The bundle must lie inside `plugin.root` (symlinks resolved) and be at most 1 MiB. |

The worker answers:

```json
{"v":1,"kind":"res","id":1,"result":{
  "protocol": 1,
  "encoding": "json",
  "sdk": { "name": "socode-plugin-go", "version": "0.1.0" },
  "handlers": {
    "commands": ["release.start"],
    "events": ["workspace.changed"],
    "views": ["launchpad"],
    "agentTools": ["pod_logs"],
    "hooks": []
  }
}}
```

The host compares `handlers` with the manifest. A handler the manifest does
not declare kills the worker (it counts as a crash). A declared handler that
is missing is logged; calls to it fail with `unknown_method`.

`init` must be answered within 10 s.

## 5. Host → worker

### Lifecycle

| Message | Kind | Payload | Notes |
|---|---|---|---|
| `shutdown` | req | `{ "reason": "quit" \| "idle" \| "disabled" \| "update" \| "restart" }` | The worker should flush and answer; it is killed 2 s later regardless. |
| `data.changed` | evt | `{ "area": "settings" \| "storage" \| "secrets", "keys": [..] }` | A value changed outside the worker (settings page, another surface). |
| `theme.changed` | evt | `{ "scheme": "dark" \| "light" }` | For plugins that format text differently per scheme. |

### Work

| Message | Kind | Params | Result |
|---|---|---|---|
| `command.invoke` | req | `{ "command", "args"?, "context": { "project"?, "file"? } }` | `{ "message"? }` shown as a notice when present |
| `event.deliver` | req | `{ "event", "payload" }` | `{}`. Answered so the host can bound concurrent deliveries (64 pending per worker). |
| `hook.run` | req | `{ "hook", "payload", "deadlineMs" }` | `{ "decision": "continue" \| "deny", "reason"?, "changes"? }`. Only fields the hook declares mutable are applied. |
| `tool.call` | req | `{ "tool", "input", "session"? }` | `{ "content": [...], "isError"? }` (MCP tool result shape) |
| `view.open` | req | `{ "contribution", "view", "area", "state"?, "props"?, "visible" }` | `{}`; the worker then sends `ui.render` for `view` |
| `view.visibility` | evt | `{ "view", "visible" }` | Hidden views may stop sending renders. |
| `view.close` | evt | `{ "view" }` | The worker forgets the view; late messages for it are dropped. |
| `ui.event` | req | see §7 | `{}` |
| `ui.ack` | evt | `{ "view", "rev", "accepted", "retryAfterMs"? }` | see §7 |
| `ui.resync` | evt | `{ "view" }` | A patch's `base` did not match; the worker sends a full `ui.render`. |

`contribution` is the bare id of a mode or panel (`launchpad`, `pods`), unique across both within a plugin;
`view` is the host's id for one open instance of it. The same contribution can be
open twice (two windows), with two `view` ids. The names match [ui.md](ui.md) §2.

## 6. Worker → host

| Message | Kind | Purpose |
|---|---|---|
| host methods (`terminal.open`, `storage.get`, …) | req | See [host-api.md](host-api.md). |
| `log` | evt | `{ "level": "debug" \| "info" \| "warn" \| "error", "message", "fields"? }`, 8 KiB per message. Goes to the plugin's log ring (200 lines on the card, full in `plugin logs`). |
| `ui.render` / `ui.patch` | evt | See §7. |
| `stream.data` / `stream.end` | evt | See §8. |
| `progress` | evt | `{ "id", "title", "fraction"?, "done"? }`, shown in the footer while a long command runs. |
| `view.saveState` | evt | `{ "view", "state" }`, at most 64 KiB of JSON kept with the surface and given back in the next `view.open`. |
| `view.setFlags` | evt | `{ "view", "disabled": [command ids] }`: commands that are off in that view; their bindings fall through (see [ui.md](ui.md) §2). |

## 7. UI messages (summary)

[ui.md](ui.md) owns the tree format, the component catalog and the edit
protocol. On the wire:

| Message | Direction | Payload |
|---|---|---|
| `ui.render` | worker → host, evt | `{ "view", "rev", "tree" }`: whole tree. Used first and whenever the plugin prefers it. |
| `ui.patch` | worker → host, evt | `{ "view", "rev", "base", "ops": [...] }`: operations on nodes addressed by key path, against revision `base`. A patch whose `base` is not the latest accepted revision is refused and the host sends `ui.resync`; the SDK then sends a full render. |
| `ui.event` | host → worker, req | `{ "view", "rev", "cb", "args", "edit"? }`: a control's callback fired against the revision on screen. |
| `ui.ack` | host → worker, evt | `{ "view", "rev", "accepted", "retryAfterMs"? }`: sent after the host validated a render or patch. The SDK keeps callback tables until a newer revision is acknowledged. |
| `ui.error` | worker → host, evt | `{ "view", "message", "stack"? }`: the plugin failed to render. The last good tree stays, with an error band. |

## 8. Streams

Streams carry continuous data the host draws without it entering the tree:
log lines, process output, table rows.

```
worker                                   host
  ── req  stream.open {kind:"log", title:"api-7f9c logs"} ──►
  ◄─ res  {stream:"s-3"}
  ── evt  stream.data {stream:"s-3", seq:1, lines:[...]} ──►
  ── evt  stream.data {stream:"s-3", seq:2, lines:[...]} ──►
  ◄─ evt  stream.credit {stream:"s-3", bytes:1048576}
  ── evt  stream.end {stream:"s-3", reason:"done"} ──►
```

| Message | Kind | Payload |
|---|---|---|
| `stream.open` | worker req | `{ "kind": "log" \| "table" \| "bytes", "title"?, "capacity"? }` → `{ "stream" }`. `capacity` is the ring size in lines or rows (default 100 000, at most 1 000 000). |
| `stream.data` | worker evt | `log`: `{ "stream", "seq", "lines": [{ "text", "level"?, "ts"? }] }`. `table`: `{ "stream", "seq", "ops": [{ "op": "upsert" \| "remove", "key", "cells"? }] }`. `bytes`: `{ "stream", "seq", "data" }` (base64, for terminal-like output). |
| `stream.end` | worker evt | `{ "stream", "reason": "done" \| "error", "message"? }` |
| `stream.cancel` | either evt | `{ "stream" }`. From the host: nobody is viewing it any more and the worker should stop producing. From the worker: discard it. |
| `stream.credit` | host evt | `{ "stream", "bytes" }`. Flow control, see below. |

- **Batching.** SDKs collect data for 16 ms (one frame) before sending a
  `stream.data`. A log producing 5 000 lines a second becomes about 60
  messages a second.
- **Ordering.** `seq` increases by one per message; a gap closes the stream
  with an error in the view.
- **Backpressure.** Each stream starts with 1 MiB of credit. The host returns
  credit as it applies data. A worker out of credit buffers or drops (SDKs
  drop the oldest lines and send a `{ "text": "… N lines dropped" }` marker),
  so a fast producer cannot fill the host's memory or the pipe.
- **Binding.** A `LogView`, `Table` or `Terminal` component names the stream
  by id in its props. Several views may show the same stream.
- **Lifetime.** A stream ends when the worker ends it, when it is cancelled,
  or when the worker exits. Its buffer stays visible until the view closes.

## 9. Limits and timeouts

| Limit | Value | When exceeded |
|---|---|---|
| Frame size, request | 64 KiB | `too_large` |
| Frame size, result | 1 MiB | `too_large` |
| `ui.render` / `ui.patch` | 512 KiB | render refused, `ui.ack accepted:false` |
| Throughput per plugin | 2 MiB/s and 500 messages/s, measured over 10 s | `rate_limited` with `retryAfterMs`; sustained abuse restarts the worker |
| Pending requests per direction | 256 | `rate_limited` |
| `init` | 10 s | the start counts as a failure |
| `command.invoke` | 30 s | `timeout`, the call is cancelled |
| `event.deliver` | 5 min, 64 pending | over 64 pending, further events to that worker are dropped and logged on its card |
| `hook.run` | 200 ms (`editor.save.before`), 500 ms (`agent.*`), sent as `deadlineMs` | the plugin is skipped, or the action denied if the hook declared `onError: "deny"` |
| `tool.call` | 120 s | `timeout` returned to the agent |
| Host method default | 30 s, per method in the spec | `timeout` |

## 10. Cancellation

- **Host → worker.** When a host request times out, or the user or agent
  abandons it (closes the view, stops the agent), the host sends
  `cancel {id}`. The SDK aborts the handler's context (`AbortSignal` in TS,
  `context.Context` in Go). The worker still answers, with `cancelled` or
  whatever it had; the host ignores late answers.
- **Worker → host.** A worker cancels its own host call the same way. The host
  checks for cancellation immediately before the side effect, so a cancelled
  `terminal.open` that has not opened yet does not open.
- **Exit.** When a worker exits, every host call it had in flight is aborted
  and every request the host had sent it fails with `unavailable`.

## 11. Encodings and versions

- **Encoding.** `init.encodings` lists what the host accepts; the worker
  picks one in its answer. Only `json` exists today. A binary encoding
  (MessagePack) can be added later by listing it; frames keep the same
  envelope.
- **`protocol`** changes only if framing or the envelope changes. A worker
  answering an unknown `protocol` is stopped with a "needs SOCode x.y" error.
- **`pluginApi`** is the host API major. The host serves the major the
  manifest asks for, while it still supports it; within a major, methods and
  optional fields are only added.
- **`since`.** Every method and optional field has the app version that
  introduced it. `plugin validate` warns about methods newer than
  `engines.socode`.
- **Feature detection.** `host.has(method)` in the SDKs is answered from a
  table sent in `init` (`methods: [...]`, omitted above for brevity), so
  checking costs no round trip.

## 12. Example transcripts

Host lines start with `→` (host to worker), worker lines with `←`. Framing
headers are left out.

### A native Go plugin starting

```
(host spawns bin/launchpad-plugin-darwin-arm64 with the allowlisted environment)
→ {"v":1,"kind":"req","id":1,"method":"init","params":{"protocol":1,"encodings":["json"],"pluginApi":1,
    "plugin":{"key":"cagdas.launchpad","version":"0.1.0","root":"…/Plugins/cagdas.launchpad/9f2c…",
    "dataDir":"…/Plugin Data/cagdas.launchpad","development":false},
    "capabilities":[{"kind":"terminal:open"},{"kind":"notifications:show"},{"kind":"agent:tools"}],
    "settings":{"namespace":"socradar"},"theme":{"scheme":"dark"},"locale":"tr-TR",
    "methods":["terminal.open","notifications.show","storage.get","storage.set","stream.open"]}}
← {"v":1,"kind":"evt","event":"log","payload":{"level":"info","message":"connecting to cluster gke-prod"}}
← {"v":1,"kind":"res","id":1,"result":{"protocol":1,"encoding":"json",
    "sdk":{"name":"socode-plugin-go","version":"0.1.0"},
    "handlers":{"commands":["release.start"],"events":[],"views":["launchpad"],
    "agentTools":["pod_logs"],"hooks":[]}}}
(state: running)
→ {"v":1,"kind":"req","id":2,"method":"view.open","params":{"contribution":"launchpad","view":"v-1","area":"mode","visible":true}}
← {"v":1,"kind":"res","id":2,"result":{}}
← {"v":1,"kind":"evt","event":"ui.render","payload":{"view":"v-1","rev":1,"tree":{"type":"Tabs","key":"root","props":{"value":"dashboard","onChange":{"$cb":"c1"}},"children":[…]}}}
→ {"v":1,"kind":"evt","event":"ui.ack","payload":{"view":"v-1","rev":1,"accepted":true}}
```

### A command call

```
(user runs "Launchpad: Start release" from the palette)
→ {"v":1,"kind":"req","id":3,"method":"command.invoke","params":{"command":"release.start","context":{"project":"/Users/me/socradar"}}}
← {"v":1,"kind":"req","id":1,"method":"notifications.show","params":{"title":"Release","body":"Running tests on origin/master"}}
→ {"v":1,"kind":"res","id":1,"result":{}}
← {"v":1,"kind":"evt","event":"progress","payload":{"id":"rel-1","title":"Release: tests","fraction":0.1}}
…
← {"v":1,"kind":"res","id":3,"result":{"message":"Release pipeline started"}}
```

### A log stream

```
(user presses "l" on a pod row; the plugin opens a stream and shows it)
→ {"v":1,"kind":"req","id":9,"method":"ui.event","params":{"view":"v-1","rev":14,"cb":"c42","args":{"key":"api-7f9c"}}}
← {"v":1,"kind":"req","id":2,"method":"stream.open","params":{"kind":"log","title":"api-7f9c"}}
→ {"v":1,"kind":"res","id":2,"result":{"stream":"s-3"}}
← {"v":1,"kind":"res","id":9,"result":{}}
← {"v":1,"kind":"evt","event":"ui.patch","payload":{"view":"v-1","rev":15,"base":14,"ops":[
    {"op":"insert","parent":"main","index":1,"node":{"type":"LogView","key":"logs","props":{"stream":"s-3","follow":true}}}]}}
→ {"v":1,"kind":"evt","event":"ui.ack","payload":{"view":"v-1","rev":15,"accepted":true}}
← {"v":1,"kind":"evt","event":"stream.data","payload":{"stream":"s-3","seq":1,"lines":[
    {"text":"GET /health 200 1ms","level":"info","ts":"2026-11-28T10:00:00Z"},
    {"text":"GET /v1/assets 200 34ms","level":"info","ts":"2026-11-28T10:00:00Z"}]}}
← {"v":1,"kind":"evt","event":"stream.data","payload":{"stream":"s-3","seq":2,"lines":[…]}}
→ {"v":1,"kind":"evt","event":"stream.credit","payload":{"stream":"s-3","bytes":1048576}}
(user closes the log pane)
→ {"v":1,"kind":"evt","event":"stream.cancel","payload":{"stream":"s-3"}}
```
