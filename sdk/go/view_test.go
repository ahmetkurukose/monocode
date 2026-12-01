package socode

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"reflect"
	"strings"
	"testing"
	"time"
)

// responseAndEvent reads two messages, the response to id and the event,
// in either order.
func (f *fakeHost) responseAndEvent(id uint64, event string) (Message, Message) {
	f.t.Helper()
	var res, evt Message
	for i := 0; i < 2; i++ {
		m := f.next()
		switch {
		case m.Kind == KindResponse && m.ID == id:
			res = m
		case m.Kind == KindEvent && m.Event == event:
			evt = m
		default:
			f.t.Fatalf("want the response to %d and %s, got %+v", id, event, m)
		}
	}
	return res, evt
}

func (f *fakeHost) event(name string, payload any) {
	f.t.Helper()
	f.send(Message{Kind: KindEvent, Event: name, Payload: raw(f.t, payload)})
}

func (f *fakeHost) nextEvent(name string) Message {
	f.t.Helper()
	m := f.next()
	if m.Kind != KindEvent || m.Event != name {
		f.t.Fatalf("want a %s event, got %+v", name, m)
	}
	return m
}

func decode[T any](t *testing.T, raw json.RawMessage) T {
	t.Helper()
	var v T
	if err := json.Unmarshal(raw, &v); err != nil {
		t.Fatalf("cannot decode %s: %v", raw, err)
	}
	return v
}

type testNode struct {
	Type     string                     `json:"type"`
	Key      string                     `json:"key"`
	Props    map[string]json.RawMessage `json:"props"`
	Children []json.RawMessage          `json:"children"`
}

func (n testNode) child(t *testing.T, i int) testNode {
	t.Helper()
	return decode[testNode](t, n.Children[i])
}

func (n testNode) cb(t *testing.T, prop string) string {
	t.Helper()
	ref := decode[struct {
		CB string `json:"$cb"`
	}](t, n.Props[prop])
	if ref.CB == "" {
		t.Fatalf("prop %s is not a callback: %s", prop, n.Props[prop])
	}
	return ref.CB
}

type renderPayload struct {
	View string   `json:"view"`
	Rev  uint64   `json:"rev"`
	Tree testNode `json:"tree"`
}

type patchPayload struct {
	View string           `json:"view"`
	Rev  uint64           `json:"rev"`
	Base uint64           `json:"base"`
	Ops  []map[string]any `json:"ops"`
}

func counterPlugin(h *Host) error {
	h.View("panel", func(v *View) Renderer {
		count := 0
		name := ""
		return RenderFunc(func() *Node {
			return Stack(P{"key": "main", "gap": "s"},
				Heading(1, "Counter"),
				Text(fmt.Sprintf("Pressed %d times", count)).WithKey("count"),
				Button("Press", func() { count++ }).WithKey("press"),
				Input(name, func(s string) { name = s }).WithKey("name"),
				Text("A footer that makes the whole tree longer than any patch of it"),
			)
		})
	})
	return nil
}

func TestViewRendersPatchesAndResyncs(t *testing.T) {
	f := start(t, counterPlugin)
	ready := f.handshake()
	handlers := decode[struct {
		Handlers map[string][]string `json:"handlers"`
	}](t, ready.Result).Handlers
	if !reflect.DeepEqual(handlers["views"], []string{"panel"}) {
		t.Fatalf("views %v", handlers["views"])
	}

	f.request(2, "view.open", map[string]any{"contribution": "panel", "view": "v-1", "area": "right", "visible": true})
	if res := f.response(2); res.Error != nil || string(res.Result) != "{}" {
		t.Fatalf("view.open answered %+v", res)
	}
	first := decode[renderPayload](t, f.nextEvent("ui.render").Payload)
	if first.View != "v-1" || first.Rev != 1 || first.Tree.Type != "Stack" || first.Tree.Key != "main" || len(first.Tree.Children) != 5 {
		t.Fatalf("unexpected first render %+v", first)
	}
	press := first.Tree.child(t, 2).cb(t, "onPress")
	input := first.Tree.child(t, 3).cb(t, "onChange")
	f.event("ui.ack", map[string]any{"view": "v-1", "rev": 1, "accepted": true})

	// A press runs the callback and the view sends a patch.
	f.request(3, "ui.event", map[string]any{"view": "v-1", "rev": 1, "cb": press, "args": []any{}})
	res, evt := f.responseAndEvent(3, "ui.patch")
	if res.Error != nil {
		t.Fatalf("ui.event answered %+v", res.Error)
	}
	patch := decode[patchPayload](t, evt.Payload)
	if patch.Rev != 2 || patch.Base != 1 || len(patch.Ops) != 1 {
		t.Fatalf("unexpected patch %s", evt.Payload)
	}
	if op := patch.Ops[0]; op["op"] != "replace" || op["path"] != "main/count" || !strings.Contains(fmt.Sprint(op["node"]), "Pressed 1 times") {
		t.Fatalf("unexpected op %v", op)
	}

	// An edit is stamped on the control with the new value.
	f.request(4, "ui.event", map[string]any{"view": "v-1", "rev": 2, "cb": input, "args": "hello", "edit": 3})
	_, evt = f.responseAndEvent(4, "ui.patch")
	patch = decode[patchPayload](t, evt.Payload)
	if patch.Rev != 3 || patch.Base != 2 || len(patch.Ops) != 1 {
		t.Fatalf("unexpected patch %s", evt.Payload)
	}
	op := patch.Ops[0]
	set, _ := op["set"].(map[string]any)
	if op["op"] != "props" || op["path"] != "main/name" || set["value"] != "hello" || set["$edit"] != float64(3) {
		t.Fatalf("unexpected op %v", op)
	}

	// An event for a revision the SDK no longer knows is ignored.
	f.request(5, "ui.event", map[string]any{"view": "v-1", "rev": 99, "cb": press, "args": []any{}})
	if res := f.response(5); res.Error != nil {
		t.Fatalf("a stale event answered %+v", res.Error)
	}

	// After a resync the whole tree comes again, stamp included.
	f.event("ui.resync", map[string]any{"view": "v-1"})
	full := decode[renderPayload](t, f.nextEvent("ui.render").Payload)
	if full.Rev != 4 || string(full.Tree.child(t, 3).Props["$edit"]) != "3" {
		t.Fatalf("unexpected render after resync %+v", full)
	}

	// A refused patch also leads to a full render.
	f.request(6, "ui.event", map[string]any{"view": "v-1", "rev": 4, "cb": press, "args": []any{}})
	_, evt = f.responseAndEvent(6, "ui.patch")
	patch = decode[patchPayload](t, evt.Payload)
	f.event("ui.ack", map[string]any{"view": "v-1", "rev": patch.Rev, "accepted": false, "reason": "test"})
	full = decode[renderPayload](t, f.nextEvent("ui.render").Payload)
	if full.Rev != patch.Rev+1 || !strings.Contains(string(full.Tree.Children[1]), "Pressed 2 times") {
		t.Fatalf("unexpected render after a refusal %+v", full)
	}
}

func TestUnknownViewIsRefused(t *testing.T) {
	f := start(t, counterPlugin)
	f.handshake()
	f.request(2, "view.open", map[string]any{"contribution": "nope", "view": "v-1", "area": "mode", "visible": true})
	if res := f.response(2); res.Error == nil || res.Error.Code != CodeUnknownMethod {
		t.Fatalf("want unknown_method, got %+v", res)
	}
}

func TestRenderErrorsBecomeUIError(t *testing.T) {
	f := start(t, func(h *Host) error {
		h.View("broken", func(v *View) Renderer {
			return RenderErrFunc(func() (*Node, error) { return nil, errors.New("no cluster") })
		})
		h.View("panics", func(v *View) Renderer {
			return RenderFunc(func() *Node { panic("boom") })
		})
		return nil
	})
	f.handshake()
	f.request(2, "view.open", map[string]any{"contribution": "broken", "view": "v-1", "area": "mode", "visible": true})
	f.response(2)
	p := decode[map[string]any](t, f.nextEvent("ui.error").Payload)
	if p["view"] != "v-1" || p["message"] != "no cluster" {
		t.Fatalf("unexpected ui.error %v", p)
	}
	f.request(3, "view.open", map[string]any{"contribution": "panics", "view": "v-2", "area": "mode", "visible": true})
	f.response(3)
	p = decode[map[string]any](t, f.nextEvent("ui.error").Payload)
	if p["view"] != "v-2" || !strings.Contains(fmt.Sprint(p["message"]), "boom") {
		t.Fatalf("unexpected ui.error %v", p)
	}
}

func TestKeyedDiff(t *testing.T) {
	list := func(keys ...string) *Node {
		items := make([]*Node, len(keys))
		for i, k := range keys {
			items[i] = ListItem(k, "item "+k)
		}
		return Stack(nil, List(P{"key": "l"}, items...))
	}
	encode := func(n *Node) *wireNode {
		w, err := newEncoder(map[string]int64{}).root(n)
		if err != nil {
			t.Fatal(err)
		}
		return w
	}
	ops, ok := diffTrees(encode(list("a", "b", "c")), encode(list("c", "a", "d")))
	if !ok {
		t.Fatal("the trees should be patchable")
	}
	var got []string
	for _, op := range ops {
		switch op["op"] {
		case "remove":
			got = append(got, fmt.Sprintf("remove %v", op["path"]))
		case "move":
			got = append(got, fmt.Sprintf("move %v %v", op["path"], op["index"]))
		case "insert":
			got = append(got, fmt.Sprintf("insert %v %v %v", op["parent"], op["index"], op["node"].(*wireNode).key))
		default:
			got = append(got, fmt.Sprint(op))
		}
	}
	want := []string{"remove root/l/b", "move root/l/c 0", "insert root/l 2 d"}
	if !reflect.DeepEqual(got, want) {
		t.Fatalf("got %v, want %v", got, want)
	}

	if _, err := newEncoder(map[string]int64{}).root(Stack(nil, Text("x").WithKey("k"), Text("y").WithKey("k"))); err == nil {
		t.Fatal("duplicate sibling keys should fail")
	}
	a := newEncoder(map[string]int64{})
	a.root(Stack(nil, Button("Go", func() {}).WithKey("go")))
	b := newEncoder(map[string]int64{})
	b.root(Stack(nil, Text("before"), Button("Go", func() {}).WithKey("go")))
	if len(a.cbs) != 1 || !reflect.DeepEqual(mapKeys(a.cbs), mapKeys(b.cbs)) {
		t.Fatalf("callback ids should follow path|prop: %v %v", mapKeys(a.cbs), mapKeys(b.cbs))
	}
}

func mapKeys[V any](m map[string]V) []string { return sortedKeys(m) }

func TestStreamBatching(t *testing.T) {
	f := start(t, func(h *Host) error {
		h.Command("logs", func(ctx context.Context, _ json.RawMessage, _ CommandContext) (string, error) {
			s, err := h.OpenStream(ctx, StreamOptions{Title: "build"})
			if err != nil {
				return "", err
			}
			s.WriteLines("one", "two")
			s.WriteLog(LogLine{Text: "three", Level: "warn"})
			time.Sleep(100 * time.Millisecond)
			s.WriteLines("four")
			s.End(StreamDone)
			return s.ID(), nil
		})
		return nil
	})
	f.handshake()
	f.request(2, "command.invoke", map[string]any{"command": "logs", "context": map[string]any{}})
	call := f.next()
	if call.Method != "stream.open" || string(call.Params) != `{"kind":"log","title":"build"}` {
		t.Fatalf("unexpected call %+v", call)
	}
	f.send(Message{Kind: KindResponse, ID: call.ID, Result: json.RawMessage(`{"stream":"s-1"}`)})

	type data struct {
		Stream string    `json:"stream"`
		Seq    uint64    `json:"seq"`
		Lines  []LogLine `json:"lines"`
	}
	d := decode[data](t, f.nextEvent("stream.data").Payload)
	if d.Stream != "s-1" || d.Seq != 1 || len(d.Lines) != 3 || d.Lines[2].Text != "three" || d.Lines[2].Level != "warn" {
		t.Fatalf("unexpected first batch %+v", d)
	}
	d = decode[data](t, f.nextEvent("stream.data").Payload)
	if d.Seq != 2 || len(d.Lines) != 1 || d.Lines[0].Text != "four" {
		t.Fatalf("unexpected second batch %+v", d)
	}
	end := decode[map[string]any](t, f.nextEvent("stream.end").Payload)
	if end["stream"] != "s-1" || end["reason"] != "done" {
		t.Fatalf("unexpected end %v", end)
	}
	if res := f.response(2); !strings.Contains(string(res.Result), "s-1") {
		t.Fatalf("unexpected result %s", res.Result)
	}
}

func TestStreamDropsOldestWithoutCredit(t *testing.T) {
	f := start(t, func(h *Host) error {
		h.Command("flood", func(ctx context.Context, _ json.RawMessage, _ CommandContext) (string, error) {
			s, err := h.OpenStream(ctx, StreamOptions{Kind: StreamLog})
			if err != nil {
				return "", err
			}
			s.mu.Lock()
			s.credit = 0
			s.maxBuffer = 200
			s.mu.Unlock()
			for i := 0; i < 50; i++ {
				s.WriteLines(fmt.Sprintf("line %02d", i))
			}
			return "", nil
		})
		return nil
	})
	f.handshake()
	f.request(2, "command.invoke", map[string]any{"command": "flood", "context": map[string]any{}})
	call := f.next()
	f.send(Message{Kind: KindResponse, ID: call.ID, Result: json.RawMessage(`{"stream":"s-2"}`)})
	f.response(2)
	f.event("stream.credit", map[string]any{"stream": "s-2", "bytes": 1 << 20})
	d := decode[struct {
		Seq   uint64    `json:"seq"`
		Lines []LogLine `json:"lines"`
	}](t, f.nextEvent("stream.data").Payload)
	// Each line is 19 bytes buffered: 10 fit in 200, 40 were dropped.
	if d.Seq != 1 || len(d.Lines) != 11 || d.Lines[0].Text != "... 40 lines dropped" || d.Lines[10].Text != "line 49" {
		t.Fatalf("unexpected batch %+v", d)
	}
}

func TestTableSourceBatches(t *testing.T) {
	f := start(t, func(h *Host) error {
		pods := h.Table("pods")
		h.OnStart(func(context.Context) {
			pods.Upsert(TableRow{Key: "a", Cells: map[string]any{"name": "a"}})
			pods.Upsert(TableRow{Key: "b", Cells: map[string]any{"status": Cell{Text: "Running", Tone: "success"}}})
			pods.Remove("c")
		})
		return nil
	})
	f.handshake()
	p := f.nextEvent("table.patch").Payload
	want := `{"ops":[{"op":"upsert","rows":[{"key":"a","cells":{"name":"a"}},{"key":"b","cells":{"status":{"text":"Running","tone":"success"}}}]},{"keys":["c"],"op":"remove"}],"source":"pods"}`
	if string(p) != want {
		t.Fatalf("got %s\nwant %s", p, want)
	}
}
