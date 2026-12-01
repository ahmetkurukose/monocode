// Hello Go: a SOCode native plugin written with the Go SDK (sdk/go). It does
// what hello-native does in Python: a command, a counter in its storage, a
// status item and a notification. It also contributes a mode, "Hello Go",
// drawn with host components: a heading, facts, a button calling the same
// counter, a table filled at start and a log fed by a ticker stream.
package main

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"runtime"
	"sync"
	"time"

	socode "socode-plugin-go"
)

func main() {
	fmt.Fprintln(os.Stderr, "Hello Go started")
	socode.Run(func(h *socode.Host) error {
		h.Command("say-hi", func(ctx context.Context, _ json.RawMessage, c socode.CommandContext) (string, error) {
			_, message, err := sayHi(ctx, h, c)
			return message, err
		})

		// The table's rows travel apart from the tree; the host keeps them
		// for every view that shows the "targets" source.
		targets := h.Table("targets")
		h.OnStart(func(context.Context) {
			targets.Upsert(
				socode.TableRow{Key: "darwin-arm64", Cells: map[string]any{"target": "darwin-arm64", "goos": "darwin", "goarch": "arm64", "status": built("darwin", "arm64")}},
				socode.TableRow{Key: "darwin-x64", Cells: map[string]any{"target": "darwin-x64", "goos": "darwin", "goarch": "amd64", "status": built("darwin", "amd64")}},
				socode.TableRow{Key: "linux-x64", Cells: map[string]any{"target": "linux-x64", "goos": "linux", "goarch": "amd64", "status": built("linux", "amd64")}},
				socode.TableRow{Key: "linux-arm64", Cells: map[string]any{"target": "linux-arm64", "goos": "linux", "goarch": "arm64", "status": built("linux", "arm64")}},
			)
		})

		h.View("hello", func(v *socode.View) socode.Renderer {
			return newDashboard(h, v)
		})
		return nil
	})
}

// built marks the target this binary runs on.
func built(goos, goarch string) socode.Cell {
	if goos == runtime.GOOS && goarch == runtime.GOARCH {
		return socode.Cell{Text: "running", Tone: "success"}
	}
	return socode.Cell{Text: "built", Tone: "muted"}
}

// sayHi counts a greeting in storage and shows it in the status item and a
// notification. It returns the new count and the command's message.
func sayHi(ctx context.Context, h *socode.Host, c socode.CommandContext) (int, string, error) {
	var count int
	if _, err := h.Storage.Get(ctx, "count", &count); err != nil {
		return 0, "", err
	}
	count++
	if err := h.Storage.Set(ctx, "count", count); err != nil {
		return 0, "", err
	}
	if err := h.StatusItem.Update(ctx, socode.StatusItemUpdate{
		ID:   "count",
		Text: fmt.Sprintf("Hello (%d)", count),
	}); err != nil {
		return 0, "", err
	}
	project := c.Project
	if project == "" {
		project = "no project"
	}
	if _, err := h.Notifications.Show(ctx, socode.Notification{
		Title: "Hi!",
		Body:  fmt.Sprintf("Said hi %d times, in %s.", count, project),
	}); err != nil {
		return 0, "", err
	}
	h.Logf(socode.LogInfo, "said hi (%d)", count)
	return count, fmt.Sprintf("Hello from a Go plugin (%d)", count), nil
}

// dashboard is the "hello" mode. Render and the callbacks never overlap,
// but the ticker goroutine changes state too, so it is behind mu.
type dashboard struct {
	h *socode.Host
	v *socode.View

	mu     sync.Mutex
	count  int
	ticks  int
	stream string
	busy   bool
	failed string
}

func newDashboard(h *socode.Host, v *socode.View) *dashboard {
	d := &dashboard{h: h, v: v}
	go d.load()
	go d.tick()
	return d
}

// load reads the counter once the view is open.
func (d *dashboard) load() {
	var count int
	if _, err := d.h.Storage.Get(d.v.Context(), "count", &count); err != nil {
		d.h.Logf(socode.LogWarn, "reading the counter: %v", err)
		return
	}
	d.mu.Lock()
	d.count = count
	d.mu.Unlock()
	d.v.Update()
}

// tick opens a log stream for the view and writes a line every second
// until the view closes or nobody shows the stream any more.
func (d *dashboard) tick() {
	ctx := d.v.Context()
	s, err := d.h.OpenStream(ctx, socode.StreamOptions{Kind: socode.StreamLog, Title: "Hello Go ticks", Capacity: 1000})
	if err != nil {
		d.h.Logf(socode.LogWarn, "opening the tick stream: %v", err)
		return
	}
	d.mu.Lock()
	d.stream = s.ID()
	d.mu.Unlock()
	d.v.Update()

	ticker := time.NewTicker(time.Second)
	defer ticker.Stop()
	for {
		select {
		case <-ctx.Done():
			s.End(socode.StreamDone)
			return
		case <-s.Context().Done():
			return
		case now := <-ticker.C:
			d.mu.Lock()
			d.ticks++
			n := d.ticks
			d.mu.Unlock()
			level := "info"
			if n%10 == 0 {
				level = "warn"
			}
			s.WriteLog(socode.LogLine{Text: fmt.Sprintf("tick %d", n), Level: level, TS: now.UTC().Format(time.RFC3339)})
			if n%5 == 0 && d.v.Visible() {
				d.v.Update()
			}
		}
	}
}

// sayHi is the button's callback: the same counter as the command. The
// host calls run on their own goroutine, so the view redraws with the
// button loading meanwhile (a callback holds the view's renders until it
// returns).
func (d *dashboard) sayHi() {
	d.mu.Lock()
	if d.busy {
		d.mu.Unlock()
		return
	}
	d.busy = true
	d.failed = ""
	d.mu.Unlock()
	go func() {
		count, _, err := sayHi(d.v.Context(), d.h, socode.CommandContext{})
		d.mu.Lock()
		d.busy = false
		if err != nil {
			d.failed = err.Error() // shown in the view
		} else {
			d.count = count
		}
		d.mu.Unlock()
		d.v.Update()
	}()
}

func (d *dashboard) Render() *socode.Node {
	d.mu.Lock()
	defer d.mu.Unlock()
	info := d.h.Init()
	logs := socode.EmptyState("terminal", "Opening the log", "")
	if d.stream != "" {
		logs = socode.LogView(d.stream, socode.P{"follow": true, "highlight": "auto", "height": 200})
	}
	return socode.Stack(socode.P{"key": "root", "gap": "m", "padding": "l"},
		socode.Heading(1, "Hello Go").WithKey("title"),
		socode.KeyValue(
			socode.KV{Key: "Plugin", Value: info.Plugin.Key, Mono: true},
			socode.KV{Key: "Version", Value: info.Plugin.Version},
			socode.KV{Key: "Color scheme", Value: d.h.Scheme()},
			socode.KV{Key: "Said hi", Value: fmt.Sprintf("%d times", d.count), Tone: "accent"},
			socode.KV{Key: "Ticks", Value: fmt.Sprint(d.ticks)},
		).WithKey("facts"),
		socode.Row(socode.P{"key": "actions", "gap": "s", "align": "center"},
			socode.Button("Say hi", d.sayHi, socode.P{"key": "say-hi", "tone": "accent", "icon": "plug", "loading": d.busy}),
			socode.If(d.failed != "", socode.Badge(d.failed, "danger").WithKey("error")),
		),
		socode.Text("Build targets", socode.P{"weight": "medium"}).WithKey("targets-title"),
		socode.Table("targets", []socode.Column{
			{ID: "target", Title: "Target", Width: "fill"},
			{ID: "goos", Title: "GOOS", Width: 90},
			{ID: "goarch", Title: "GOARCH", Width: 90},
			{ID: "status", Title: "Status", Width: 100, Kind: "badge"},
		}, socode.P{"key": "targets", "sort": map[string]string{"column": "target", "direction": "asc"}, "emptyText": "No targets"}),
		socode.Text("Ticks", socode.P{"weight": "medium"}).WithKey("logs-title"),
		logs.WithKey("logs"),
	)
}
