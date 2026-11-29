# Example: Launchpad GUI

A `native` plugin: SOCRadar's Launchpad (GKE workloads, logs, builds, guided
releases) as a SOCode mode. It is the P2–P3 test: the protocol, a Go plugin
process, modes, the declarative UI with live tables, log streams, diffs and
terminals, keybindings in a view context, and agent tools in P4.

Launchpad today is a Go TUI (`socradar/external-tools/launchpad`, Bubble Tea,
about 19 000 lines). Its rule is "the UI never touches the network on a
keypress — everything renders from in-memory informer caches". The plugin
keeps that rule: the Go backend keeps its caches, and SOCode draws from what
the backend sends.

## 1. What is kept and what is replaced

| Package | In the plugin |
|---|---|
| `internal/config` (embedded defaults, `~/.config/launchpad/launchpad.yaml`) | kept |
| `internal/kube` (workload informers, lazily started per-workload pod informers, actions, rollout) | kept |
| `internal/logs` (follow streams, prefetch, bounded rings, merge) | kept; rings feed plugin streams |
| `internal/logfmt` (line colouring) | dropped: `LogView` highlights with `highlight: "auto"` |
| `internal/release` (test → merge → build → deploy engine, gates, persisted state, rollback, Slack notes) | kept |
| `internal/gh`, `internal/review` (review queue, PR timeline, shared cache) | kept |
| `internal/diff`, `internal/syntax` (diff parsing, alignment, word diff, highlighting) | parsing kept for the pending-release panel; drawing moves to `DiffView` |
| `internal/gcloud` (token check, `gcloud auth login`) | kept; the prompt becomes a `Callout` with a Sign in button |
| `internal/metrics` | kept |
| `internal/ui` (Bubble Tea screens, overlays, diff renderer, tables) | replaced by `internal/gui`, built on the Go SDK |
| `cmd/launchpad` | kept (the TUI still builds); a new `cmd/launchpad-plugin` is the plugin entry |

Both binaries share everything below `internal/ui`, so the TUI and the GUI
cannot drift on behaviour.

## 2. Package

```
launchpad/
├── cmd/launchpad/            (the TUI, unchanged)
├── cmd/launchpad-plugin/     (plugin entry)
├── internal/gui/             (screens as declarative trees)
├── plugin/
│   ├── socode-plugin.json
│   ├── bin/                  (built by make plugin; not committed)
│   └── images/icon.png
└── Makefile                  (make plugin → plugin/bin/launchpad-plugin-darwin-{arm64,x64})
```

`plugin/socode-plugin.json`:

```json
{
  "manifestVersion": 1,
  "id": "launchpad",
  "name": "Launchpad",
  "version": "0.1.0",
  "description": "SOCRadar cloud control: workloads, logs, builds and guided releases.",
  "engines": { "socode": ">=0.16.0" },
  "execution": "native",
  "pluginApi": 1,
  "main": {
    "darwin-arm64": "bin/launchpad-plugin-darwin-arm64",
    "darwin-x64": "bin/launchpad-plugin-darwin-x64"
  },
  "env": ["KUBECONFIG", "CLOUDSDK_CONFIG", "CLOUDSDK_ACTIVE_CONFIG_NAME", "USE_GKE_GCLOUD_AUTH_PLUGIN"],
  "contributes": {
    "modes": [
      { "id": "launchpad", "title": "Launchpad", "icon": "rocket" }
    ],
    "commands": [
      { "id": "screen.dashboard", "title": "Launchpad: Dashboard" },
      { "id": "screen.release", "title": "Launchpad: Release" },
      { "id": "screen.workloads", "title": "Launchpad: Workloads" },
      { "id": "screen.builds", "title": "Launchpad: Builds" },
      { "id": "screen.scripts", "title": "Launchpad: Scripts" },
      { "id": "logs.open", "title": "Launchpad: Pod logs" },
      { "id": "logs.merged", "title": "Launchpad: Workload logs" },
      { "id": "shell.open", "title": "Launchpad: Shell into pod" },
      { "id": "workload.restart", "title": "Launchpad: Rollout restart" },
      { "id": "release.start", "title": "Launchpad: Start release" },
      { "id": "release.dry-run", "title": "Launchpad: Start dry-run release" },
      { "id": "release.approve", "title": "Launchpad: Approve gate" },
      { "id": "release.cancel", "title": "Launchpad: Cancel release" }
    ],
    "keybindings": [
      { "key": "1", "command": "screen.dashboard", "when": "view:launchpad" },
      { "key": "2", "command": "screen.release", "when": "view:launchpad" },
      { "key": "3", "command": "screen.workloads", "when": "view:launchpad" },
      { "key": "4", "command": "screen.builds", "when": "view:launchpad" },
      { "key": "5", "command": "screen.scripts", "when": "view:launchpad" },
      { "key": "l", "command": "logs.open", "when": "view:launchpad" },
      { "key": "shift-l", "command": "logs.merged", "when": "view:launchpad" },
      { "key": "s", "command": "shell.open", "when": "view:launchpad" },
      { "key": "r", "command": "workload.restart", "when": "view:launchpad" },
      { "key": "n", "command": "release.start", "when": "view:launchpad" },
      { "key": "y", "command": "release.dry-run", "when": "view:launchpad" },
      { "key": "enter", "command": "release.approve", "when": "view:launchpad" },
      { "key": "shift-c", "command": "release.cancel", "when": "view:launchpad" }
    ],
    "statusItems": [
      { "id": "release", "text": "Release", "icon": "rocket", "command": "screen.release" }
    ],
    "agentTools": [
      { "name": "workloads_list", "title": "List workloads",
        "description": "Workloads in the namespace with their health and replica counts.", "readOnly": true },
      { "name": "pod_logs", "title": "Pod logs",
        "description": "Recent log lines of one pod.", "readOnly": true,
        "inputSchema": { "type": "object", "properties": { "pod": { "type": "string" }, "lines": { "type": "integer" } }, "required": ["pod"] } },
      { "name": "release_status", "title": "Release status",
        "description": "The running or last release: stage, gates and images.", "readOnly": true },
      { "name": "review_queue", "title": "Review queue",
        "description": "Pull requests waiting for review before the next release.", "readOnly": true },
      { "name": "workload_restart", "title": "Restart a workload",
        "description": "Rollout-restart a deployment. Asks the user every time.", "readOnly": false,
        "inputSchema": { "type": "object", "properties": { "workload": { "type": "string" } }, "required": ["workload"] } }
    ]
  },
  "capabilities": [
    { "kind": "terminal:open" },
    { "kind": "notifications:show" },
    { "kind": "clipboard:write" },
    { "kind": "storage:own" },
    { "kind": "agent:tools" }
  ]
}
```

The consent screen shows "Full access — runs its own program with your
permissions", the four environment variables, the agent tools (with
`workload_restart` marked as asking every time), and the mode.

`enter` is bound to `release.approve`, but the plugin keeps that command
disabled with `view.setFlags { disabled: ["release.approve"] }` except while
a rollout gate waits. While it is disabled the key falls through to the
view, so `enter` keeps its normal meaning (open the selected row) and
approves only at a gate. Agents see the tools as `launchpad__pod_logs` and so
on.

## 3. Process lifecycle

1. SOCode starts the binary the first time it is needed: the mode opened, a
   Launchpad command run from the palette, or an agent calling one of its
   tools. Nothing runs at app start.
2. The SDK answers `init` with `ready`, listing its commands, tools and
   views. A handler the manifest does not declare kills the plugin, so the two
   lists must match.
3. `OnActivate` builds what `cmd/launchpad` builds today: config, the kube
   `State` (workload informers only; pod informers start lazily as rows
   expand), the log mux, the release engine, the review cache, the metrics
   poller. The gcloud token check runs here too.
4. Modes keep their worker warm: once the mode has been opened, the process
   stays until SOCode quits, so the informer caches stay warm and switching
   back to the mode is instant. The user can change this to "stop when
   hidden" on the plugin page (`plugins.keepWarm.<key>`).
5. While the mode is hidden the host draws nothing for it. The SDK tells the
   view (`Visible()`), and `internal/gui` stops re-rendering on cache events;
   informers keep running. On show, one render brings the screen up to date.
6. On quit SOCode sends `shutdown`; the plugin has 2 s (the SDK cancels the
   root context, the release engine has already persisted its state to
   `release-state.json`).

### Busy: no updates in the middle of a release

```go
engine.OnStateChange(func(s release.Snapshot) {
    if s.Running {
        host.SetBusy(true, "Release running: "+s.Stage)
    } else {
        host.SetBusy(false, "")
    }
})
```

While busy, SOCode does not restart or update the plugin: a plugin update
waits ("Launchpad will update after the release"), "Restart" on the plugin
card asks for confirmation, and quitting SOCode shows "A release is running in
Launchpad" with Quit anyway / Cancel. A crash is still a crash; the engine's
persisted state is what lets the user resume with `Z`.

## 4. The Go SDK

The Go SDK (`socode-plugin-go`, generated from the host API spec) speaks the
protocol over stdin/stdout. Sketch of the entry:

```go
package main

import (
    "context"

    "launchpad/internal/gui"
    socode "socode-plugin-go"
    "socode-plugin-go/ui"
)

func main() {
    p := socode.New()

    var app *gui.App
    p.OnActivate(func(ctx context.Context, host *socode.Host) error {
        var err error
        app, err = gui.NewApp(ctx, host) // config, kube.State, logs, release engine, review cache
        return err
    })

    p.Mode("launchpad", func(v *socode.View) {
        app.Attach(v) // renders on open, on cache events and on user events
    })

    p.Command("screen.workloads", func(ctx context.Context, c socode.CommandCall) (any, error) {
        app.Show(c.View, gui.Workloads)
        return nil, nil
    })
    p.Command("logs.open", func(ctx context.Context, c socode.CommandCall) (any, error) {
        return nil, app.OpenLogs(ctx, c.View, c.FocusPath) // the selected pod from the focused row
    })

    p.Tool("pod_logs", gui.PodLogsTool(&app))
    p.Tool("workload_restart", gui.RestartTool(&app))

    p.Run() // blocks; exits on shutdown or when stdin closes
}
```

A view renders by building a tree; the SDK diffs it against the last one and
sends `ui.patch` (or `ui.render` the first time and after `ui.resync`):

```go
func (a *App) render(v *socode.View) ui.Node {
    return ui.Stack(ui.P{"gap": "none", "height": "fill"},
        ui.Tabs(ui.P{"value": a.screen, "onChange": v.Cb(a.setScreen)},
            ui.Tab(ui.P{"id": "dashboard", "title": "Dashboard", "icon": "gauge"}, a.dashboard(v)),
            ui.Tab(ui.P{"id": "release", "title": "Release", "icon": "rocket",
                "badge": a.releaseBadge()}, a.release(v)),
            ui.Tab(ui.P{"id": "workloads", "title": "Workloads", "icon": "box"}, a.workloads(v)),
            ui.Tab(ui.P{"id": "builds", "title": "Builds", "icon": "hammer"}, a.builds(v)),
            ui.Tab(ui.P{"id": "scripts", "title": "Scripts", "icon": "terminal"}, a.scripts(v)),
        ),
    )
}
```

`v.Cb(fn)` registers a callback and returns its `{"$cb": id}`; the id is
derived from the node path and prop, so it stays the same across renders.
Rendering is coalesced by the SDK: many cache events in one frame produce one
patch.

## 5. Screens

### Dashboard

```go
func (a *App) dashboard(v *socode.View) ui.Node {
    h := a.kube.Health()
    return ui.Scroll(nil,
        ui.Grid(ui.P{"columns": 4, "gap": "m", "padding": "m"},
            ui.Card(ui.P{"title": "Cluster", "tone": a.clusterTone()},
                ui.KeyValue(ui.P{"items": a.clusterItems()})),
            statCard("Running", h.Running, "success"),
            statCard("Pending", h.Pending, "warning"),
            statCard("Failing", h.Failing, "danger"),
        ),
        ui.Heading(ui.P{"level": 2}, "Problem pods"),
        ui.Table(ui.P{"source": "problems", "columns": podColumns, "selection": "single",
            "onActivate": v.Cb(a.openPod), "emptyText": "No problem pods"}),
        a.activeReleaseCard(v),
    )
}
```

The `problems` table's rows come from `kube.State` events as `table.patch`
upserts and removes, not from the render, so a pod changing state costs one
row message.

When the gcloud token is gone, the Cluster card is replaced by a `Callout`
(`tone: "warning"`, "Cluster credentials have expired") with a **Sign in**
button that runs `gcloud auth login` (the plugin starts it itself: `native`
plugins run programs directly) and shows its progress.

### Workloads

| TUI | GUI |
|---|---|
| grouped pod tree, `enter`/`space` expand | `Tree` on source `workloads`: deployments, statefulsets and jobs as parents with `hasChildren`; `onExpand` starts that workload's pod informer and upserts its pods |
| `?` fuzzy filter | an `Input` with `"filterFor": "workloads"`: the host filters as the user types |
| `l` / `L` pod logs / merged workload logs | opens a `LogView` in a `Split` below the tree, bound to a stream fed by the log mux |
| `s` shell | `Terminal` with `command: ["kubectl", "exec", "-it", pod, "-n", ns, "--", "sh"]` and `openInDock: true` |
| `r` restart, `S` scale, `x` delete, `E` sweep failed | `ui.confirm` (restart, delete, sweep) and `ui.dialog` with an `Input` (scale) |
| `d` describe, `e` events | `CodeView` (YAML) and a `Table` of events in a dialog |
| `c` copy | `clipboard.write` |

Logs, step by step:

```go
func (a *App) OpenLogs(ctx context.Context, v *socode.View, path string) error {
    pod := a.podAt(path)
    s, err := a.host.Streams.Open(ctx, socode.StreamLines)
    if err != nil {
        return err
    }
    // The mux already holds a ring for this pod (prefetched around the cursor);
    // replay it, then follow. The SDK batches Write calls in 16 ms windows.
    a.logs.Follow(ctx, pod, func(lines []string) { s.Write(lines...) })
    a.logPane = ui.LogView(ui.P{"stream": s.ID(), "follow": true, "highlight": "auto",
        "maxLines": 100000})
    v.Rerender()
    return nil
}
```

Launchpad's speculative prefetch (the pods around the cursor) stays: the
plugin hears `onSelectionChange` from the tree and prefetches as it does now,
so `l` opens with lines already there.

### Builds

A `Table` of builder pods (source `builds`) with status, age and digest
columns. `enter` opens the pre-captured build log in a `LogView`; `c` copies
the digest; `D` asks with `ui.confirm` ("Deploy <digest> to <service>?") and
calls the same deploy path the release engine uses.

### Scripts

A `List` of saved scripts from the config. `t` on a script opens a
`Terminal` (in the dock) running:

```
kubectl exec -it <pod> -n <ns> -- tmux new-session -A -s lp-<name> <script>
```

so the tmux session survives closing the terminal, exactly as in the TUI
(`ctrl+b d` detaches; running `t` again re-attaches).

### Release: review desk

```go
ui.Split(ui.P{"direction": "horizontal", "sizes": []string{"45%", "55%"}, "resizable": true},
    ui.Stack(nil,
        ui.Toolbar(nil,
            ui.Input(ui.P{"kind": "search", "placeholder": "Filter pull requests", "filterFor": "queue"}),
            ui.IconButton(ui.P{"icon": "refresh", "label": "Refresh", "onPress": v.Cb(a.refreshQueue)}),
        ),
        ui.Table(ui.P{"source": "queue", "columns": queueColumns, "selection": "single",
            "onActivate": v.Cb(a.openPR)}),
    ),
    a.pendingRelease(v), // KeyValue per RELEASE/* branch, watched-path Callouts
)
```

- Opening a pull request shows its state, a `Tree` of changed files and a
  `Markdown` view of the conversation (description, comments, reviews,
  commits) in a `Split`; choosing a file opens a `DiffView` with the PR's
  unified patch (`gh pr diff`), so the review uses SOCode's own diff view:
  split or unified, word highlighting, hunk navigation.
- `m` merge and `M` admin merge go through `ui.confirm`; a PR that cannot be
  merged shows the reason in a `Callout` and only offers `M`.
- `u` update master shows the changed files in a `Table` after the
  fast-forward, or a notification "Already up to date".

### Release: while it runs

```go
ui.Stack(ui.P{"gap": "m", "padding": "m"},
    ui.Steps(ui.P{"items": a.pipelineSteps()}), // test, merge, build, deploy scheduler/cloud/worker
    ui.Row(nil,
        ui.Switch(ui.P{"label": "Auto-pilot", "checked": snap.AutoPilot, "onChange": v.Cb(a.setAutoPilot)}),
        ui.Button(ui.P{"label": "Cancel release", "tone": "danger", "variant": "outline",
            "disabled": !snap.Cancellable, "onPress": v.Cb(a.cancel)}),
        ui.Button(ui.P{"label": "Roll back", "tone": "danger", "variant": "ghost",
            "hidden": !snap.Deployed, "onPress": v.Cb(a.rollback)}),
    ),
    ui.LogView(ui.P{"stream": a.releaseStream, "follow": true}),
)
```

A rollout gate is a modal confirm, not a key the user might press by accident:

```go
func (a *App) onGate(g release.Gate) {
    a.view.SetFlags(socode.Flags{Disabled: nil}) // release.approve on
    go func() {
        ok, _ := a.host.UI.Confirm(a.ctx, socode.Confirm{
            View:    a.view.ID(),
            Title:   "Deploy " + g.Service + "?",
            Message: g.Summary, // rollout status of the previous step, images to apply
            Confirm: "Deploy",
            Tone:    "accent",
        })
        a.view.SetFlags(socode.Flags{Disabled: []string{"release.approve"}})
        if ok {
            a.engine.Approve()
        }
    }()
}
```

`enter` (bound to `release.approve`, enabled only while a gate waits) approves the
same gate. With auto-pilot on, the engine approves on its own and no dialog
opens. The footer status item shows the stage ("Release: deploy cloud
2/3") while a release runs, and a notification fires when it finishes or
fails.

## 6. Agent tools (P4)

The plugin gives agents read access to the cluster through SOCode's
`monocode_plugins` MCP bridge, answered from the warm caches, so a tool call
costs no extra cluster traffic:

| Tool | Answer |
|---|---|
| `workloads_list` | workloads with ready/desired counts, restarts and problem pods |
| `pod_logs` | the last N lines (at most 2 000) of a pod from the ring, optionally filtered by a substring |
| `release_status` | the running or last release: stage, gates, failures, the pending-release summary |
| `review_queue` | the review queue rows: branch, author, checks, review state |
| `workload_restart` | a rollout restart; `readOnly: false`, so SOCode asks the user on every call |

```go
p.Tool("pod_logs", func(ctx context.Context, in struct {
    Pod   string `json:"pod"`
    Lines int    `json:"lines"`
    Grep  string `json:"grep,omitempty"`
}) (any, error) {
    return app.logs.Tail(in.Pod, clamp(in.Lines, 1, 2000), in.Grep), nil
})
```

Releases are not given to agents: starting, approving and cancelling stay
with the user.

## 7. Environment and credentials

`native` plugins get an allowlisted environment (`PATH`, `HOME`, `USER`,
`LANG`, `LC_*`, `TZ`, `TMPDIR`, `SSH_AUTH_SOCK`) plus the variables named in
`env`. Launchpad needs:

- `kubectl`, `git`, `gh`, `gke-gcloud-auth-plugin` (and optionally `claude`)
  on `PATH`. SOCode passes the login shell's `PATH`, the one terminals get.
- `KUBECONFIG` and the `CLOUDSDK_*` variables when they are set; when they are
  not, the tools find `~/.kube/config` and `~/.config/gcloud` through `HOME`.
- `gh` reads its own credentials from `~/.config/gh`; `github.account` in the
  config still picks the account.

The plugin's own data (UI state such as the open screen and splitter sizes)
goes to `storage`; Launchpad's config and `release-state.json` stay in
`~/.config/launchpad/`, shared with the TUI.

## 8. Building and loading

```sh
make plugin                               # builds plugin/bin/launchpad-plugin-darwin-{arm64,x64}
monocode-gpui plugin validate plugin/
monocode-gpui plugin dev load plugin/     # asks for approval once (native: full access)
monocode-gpui plugin dev watch plugin/    # rebuild with make plugin; the watch restarts the process
monocode-gpui plugin check plugin/        # text summary of each screen
```

Settings → Modes then offers "Launchpad" for a free slot; pinned to ⌃3, it is
one key away like the Dev and Browser modes.
