package socode

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"strings"
	"sync/atomic"
	"testing"
	"time"
)

// fakeHost plays SOCode's side of the protocol over in-memory pipes.
type fakeHost struct {
	t      *testing.T
	in     *io.PipeWriter // host -> worker
	out    *FrameWriter
	frames chan Message // worker -> host
	served chan error
}

func start(t *testing.T, setup func(*Host) error) *fakeHost {
	t.Helper()
	inR, inW := io.Pipe()
	outR, outW := io.Pipe()
	f := &fakeHost{
		t:      t,
		in:     inW,
		out:    NewFrameWriter(inW),
		frames: make(chan Message, 64),
		served: make(chan error, 1),
	}
	go func() {
		err := Serve(context.Background(), inR, outW, setup)
		outW.Close()
		f.served <- err
	}()
	go func() {
		defer close(f.frames)
		r := NewFrameReader(outR)
		for {
			body, err := r.ReadFrame()
			if err != nil {
				return
			}
			var m Message
			if err := json.Unmarshal(body, &m); err != nil {
				t.Errorf("the worker sent a bad frame %q: %v", body, err)
				return
			}
			f.frames <- m
		}
	}()
	t.Cleanup(func() {
		inW.Close()
		outR.Close()
	})
	return f
}

func raw(t *testing.T, v any) json.RawMessage {
	t.Helper()
	b, err := json.Marshal(v)
	if err != nil {
		t.Fatal(err)
	}
	return b
}

func (f *fakeHost) send(m Message) {
	f.t.Helper()
	m.V = Envelope
	body, err := json.Marshal(m)
	if err != nil {
		f.t.Fatal(err)
	}
	if err := f.out.WriteFrame(body); err != nil {
		f.t.Fatal(err)
	}
}

func (f *fakeHost) request(id uint64, method string, params any) {
	f.t.Helper()
	f.send(Message{Kind: KindRequest, ID: id, Method: method, Params: raw(f.t, params)})
}

// next returns the worker's next message, skipping log events.
func (f *fakeHost) next() Message {
	f.t.Helper()
	for {
		select {
		case m, ok := <-f.frames:
			if !ok {
				f.t.Fatal("the worker closed its output")
			}
			if m.Kind == KindEvent && m.Event == "log" {
				continue
			}
			return m
		case <-time.After(5 * time.Second):
			f.t.Fatal("timed out waiting for the worker")
		}
	}
}

func (f *fakeHost) response(id uint64) Message {
	f.t.Helper()
	m := f.next()
	if m.Kind != KindResponse || m.ID != id {
		f.t.Fatalf("want the response to %d, got %+v", id, m)
	}
	return m
}

func initParams() map[string]any {
	return map[string]any{
		"protocol":  1,
		"encodings": []string{"json"},
		"app":       map[string]any{"name": "SOCode", "version": "0.1.0"},
		"pluginApi": 1,
		"plugin": map[string]any{
			"key":         "local.test",
			"version":     "0.1.0",
			"root":        "/tmp/plugin",
			"dataDir":     "/tmp/data",
			"development": true,
		},
		"capabilities": []map[string]any{{"kind": "storage:own"}},
		"settings":     map[string]any{"namespace": "socradar"},
		"theme":        map[string]any{"scheme": "dark"},
		"locale":       "en-US",
		"methods":      []string{"storage.get", "storage.set"},
	}
}

func (f *fakeHost) handshake() Message {
	f.t.Helper()
	f.request(1, "init", initParams())
	res := f.response(1)
	if res.Error != nil {
		f.t.Fatalf("init failed: %v", res.Error)
	}
	return res
}

func (f *fakeHost) waitServed() error {
	f.t.Helper()
	select {
	case err := <-f.served:
		return err
	case <-time.After(5 * time.Second):
		f.t.Fatal("Serve did not return")
		return nil
	}
}

func TestHandshake(t *testing.T) {
	f := start(t, func(h *Host) error {
		h.Command("say-hi", func(context.Context, json.RawMessage, CommandContext) (string, error) {
			return "", nil
		})
		h.Command("a-first", func(context.Context, json.RawMessage, CommandContext) (string, error) {
			return "", nil
		})
		h.On("workspace.changed", func(context.Context, json.RawMessage) error { return nil })
		info := h.Init()
		if info.Plugin.Key != "local.test" || info.Plugin.DataDir != "/tmp/data" || !info.Plugin.Development {
			return fmt.Errorf("unexpected plugin info %+v", info.Plugin)
		}
		if info.Theme.Scheme != "dark" || string(info.Settings["namespace"]) != `"socradar"` {
			return fmt.Errorf("unexpected init %+v", info)
		}
		if !h.Has("storage.get") || h.Has("made.up") {
			return errors.New("Has does not follow init's methods")
		}
		if err := h.Call(context.Background(), "storage.get", nil, nil); !HasCode(err, CodeUnavailable) {
			return fmt.Errorf("a call from setup should be refused, got %v", err)
		}
		h.Log(LogInfo, "starting")
		return nil
	})
	f.request(1, "init", initParams())

	log := <-f.frames
	if log.Kind != KindEvent || log.Event != "log" || !strings.Contains(string(log.Payload), "starting") {
		t.Fatalf("want the log line sent from setup first, got %+v", log)
	}
	res := f.response(1)
	if res.Error != nil {
		t.Fatalf("init failed: %v", res.Error)
	}
	var ready struct {
		Protocol int    `json:"protocol"`
		Encoding string `json:"encoding"`
		SDK      struct {
			Name    string `json:"name"`
			Version string `json:"version"`
		} `json:"sdk"`
		Handlers map[string][]string `json:"handlers"`
	}
	if err := json.Unmarshal(res.Result, &ready); err != nil {
		t.Fatal(err)
	}
	if ready.Protocol != 1 || ready.Encoding != "json" || ready.SDK.Name != "socode-plugin-go" || ready.SDK.Version != SDKVersion {
		t.Fatalf("unexpected ready answer %s", res.Result)
	}
	if got := strings.Join(ready.Handlers["commands"], ","); got != "a-first,say-hi" {
		t.Fatalf("commands %q", got)
	}
	if got := strings.Join(ready.Handlers["events"], ","); got != "workspace.changed" {
		t.Fatalf("events %q", got)
	}
	for _, list := range []string{"views", "agentTools", "hooks"} {
		if !bytes.Contains(res.Result, []byte(`"`+list+`":[]`)) {
			t.Fatalf("%s should be an empty list in %s", list, res.Result)
		}
	}
}

func TestRequestsBeforeInitAreRefused(t *testing.T) {
	f := start(t, nil)
	f.request(4, "command.invoke", map[string]any{"command": "x"})
	if res := f.response(4); res.Error == nil || res.Error.Code != CodeUnavailable {
		t.Fatalf("want unavailable, got %+v", res)
	}
	f.handshake()
}

func TestCommandCallsTheHost(t *testing.T) {
	f := start(t, func(h *Host) error {
		h.Command("count", func(ctx context.Context, args json.RawMessage, c CommandContext) (string, error) {
			var n int
			found, err := h.Storage.Get(ctx, "n", &n)
			if err != nil {
				return "", err
			}
			if !found {
				return "", errors.New("no value")
			}
			return fmt.Sprintf("%d in %s with %s", n+1, c.Project, args), nil
		})
		return nil
	})
	f.handshake()
	f.request(7, "command.invoke", map[string]any{
		"command": "count",
		"args":    []int{1},
		"context": map[string]any{"project": "/p"},
	})

	call := f.next()
	if call.Kind != KindRequest || call.Method != "storage.get" {
		t.Fatalf("want a storage.get request, got %+v", call)
	}
	var params map[string]any
	if err := json.Unmarshal(call.Params, &params); err != nil || params["key"] != "n" || len(params) != 1 {
		t.Fatalf("unexpected params %s", call.Params)
	}
	f.send(Message{Kind: KindResponse, ID: call.ID, Result: json.RawMessage(`{"value":41}`)})

	res := f.response(7)
	var result struct {
		Message string `json:"message"`
	}
	if err := json.Unmarshal(res.Result, &result); err != nil || result.Message != "42 in /p with [1]" {
		t.Fatalf("unexpected result %s (%v)", res.Result, res.Error)
	}
}

func TestHostErrorsReachTheHost(t *testing.T) {
	f := start(t, func(h *Host) error {
		h.Command("save", func(ctx context.Context, _ json.RawMessage, _ CommandContext) (string, error) {
			return "", h.Storage.Set(ctx, "n", 1)
		})
		return nil
	})
	f.handshake()
	f.request(2, "command.invoke", map[string]any{"command": "save", "context": map[string]any{}})
	call := f.next()
	if call.Method != "storage.set" || !strings.Contains(string(call.Params), `"value":1`) {
		t.Fatalf("unexpected call %+v", call)
	}
	f.send(Message{Kind: KindResponse, ID: call.ID, Error: NewError(CodeCapabilityDenied, "storage:own is not granted")})
	res := f.response(2)
	if res.Error == nil || res.Error.Code != CodeCapabilityDenied {
		t.Fatalf("want capability_denied, got %+v", res)
	}
}

func TestRequestsRunConcurrently(t *testing.T) {
	f := start(t, func(h *Host) error {
		h.Command("slow", func(ctx context.Context, _ json.RawMessage, _ CommandContext) (string, error) {
			_, err := h.Storage.Get(ctx, "n", nil)
			return "slow", err
		})
		h.Command("fast", func(context.Context, json.RawMessage, CommandContext) (string, error) {
			return "fast", nil
		})
		return nil
	})
	f.handshake()
	f.request(2, "command.invoke", map[string]any{"command": "slow", "context": map[string]any{}})
	call := f.next()
	if call.Method != "storage.get" {
		t.Fatalf("unexpected %+v", call)
	}
	// While slow waits on its host call, fast is answered.
	f.request(3, "command.invoke", map[string]any{"command": "fast", "context": map[string]any{}})
	if res := f.response(3); !strings.Contains(string(res.Result), "fast") {
		t.Fatalf("unexpected %s", res.Result)
	}
	f.send(Message{Kind: KindResponse, ID: call.ID, Result: json.RawMessage(`{"value":null}`)})
	if res := f.response(2); !strings.Contains(string(res.Result), "slow") {
		t.Fatalf("unexpected %s", res.Result)
	}
}

func TestCancel(t *testing.T) {
	started := make(chan struct{})
	f := start(t, func(h *Host) error {
		h.Command("wait", func(ctx context.Context, _ json.RawMessage, _ CommandContext) (string, error) {
			close(started)
			<-ctx.Done()
			return "", ctx.Err()
		})
		return nil
	})
	f.handshake()
	f.request(3, "command.invoke", map[string]any{"command": "wait", "context": map[string]any{}})
	select {
	case <-started:
	case <-time.After(5 * time.Second):
		t.Fatal("the handler did not start")
	}
	f.send(Message{Kind: KindCancel, ID: 3})
	res := f.response(3)
	if res.Error == nil || res.Error.Code != CodeCancelled || res.Error.Retryable {
		t.Fatalf("want cancelled, got %+v", res)
	}
}

func TestEvents(t *testing.T) {
	changed := make(chan string, 1)
	f := start(t, func(h *Host) error {
		h.On("workspace.changed", func(_ context.Context, payload json.RawMessage) error {
			return Errorf(CodeNotFound, "nothing at %s", payload)
		})
		h.OnData(func(area string, keys []string) {
			changed <- area + ":" + strings.Join(keys, ",")
		})
		return nil
	})
	f.handshake()
	f.request(2, "event.deliver", map[string]any{"event": "workspace.changed", "payload": map[string]any{"project": "/p"}})
	if res := f.response(2); res.Error == nil || res.Error.Code != CodeNotFound {
		t.Fatalf("want not_found, got %+v", res)
	}
	f.send(Message{Kind: KindEvent, Event: "data.changed", Payload: json.RawMessage(`{"area":"settings","keys":["namespace"]}`)})
	select {
	case got := <-changed:
		if got != "settings:namespace" {
			t.Fatalf("unexpected %q", got)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("OnData was not called")
	}
}

func TestUnknownMethod(t *testing.T) {
	f := start(t, nil)
	f.handshake()
	f.request(2, "tool.call", map[string]any{"tool": "x", "input": map[string]any{}})
	if res := f.response(2); res.Error == nil || res.Error.Code != CodeUnknownMethod {
		t.Fatalf("want unknown_method, got %+v", res)
	}
	f.request(3, "command.invoke", map[string]any{"command": "missing", "context": map[string]any{}})
	if res := f.response(3); res.Error == nil || res.Error.Code != CodeUnknownMethod {
		t.Fatalf("want unknown_method, got %+v", res)
	}
}

func TestShutdown(t *testing.T) {
	var flushed atomic.Bool
	f := start(t, func(h *Host) error {
		h.OnShutdown(func() { flushed.Store(true) })
		return nil
	})
	f.handshake()
	f.request(9, "shutdown", map[string]any{"reason": "quit"})
	res := f.response(9)
	if res.Error != nil || string(res.Result) != "{}" {
		t.Fatalf("unexpected shutdown answer %+v", res)
	}
	if err := f.waitServed(); err != nil {
		t.Fatalf("Serve returned %v", err)
	}
	if !flushed.Load() {
		t.Fatal("OnShutdown did not run")
	}
}

func TestEndOfInput(t *testing.T) {
	var flushed atomic.Bool
	f := start(t, func(h *Host) error {
		h.OnShutdown(func() { flushed.Store(true) })
		return nil
	})
	f.handshake()
	f.in.Close()
	if err := f.waitServed(); err != nil {
		t.Fatalf("Serve returned %v", err)
	}
	if !flushed.Load() {
		t.Fatal("OnShutdown did not run")
	}
}

func TestSetupFailure(t *testing.T) {
	f := start(t, func(*Host) error { return errors.New("no config") })
	f.request(1, "init", initParams())
	res := f.response(1)
	if res.Error == nil || res.Error.Code != CodeActionFailed || res.Error.Message != "no config" {
		t.Fatalf("want action_failed, got %+v", res)
	}
	if err := f.waitServed(); err == nil {
		t.Fatal("Serve should fail when setup fails")
	}
}

func TestFrames(t *testing.T) {
	var buf bytes.Buffer
	w := NewFrameWriter(&buf)
	if err := w.WriteFrame([]byte(`{"a":1}`)); err != nil {
		t.Fatal(err)
	}
	if buf.String() != "Content-Length: 7\r\n\r\n{\"a\":1}" {
		t.Fatalf("unexpected frame %q", buf.String())
	}
	if err := w.WriteFrame(make([]byte, MaxFrameBytes+1)); !errors.Is(err, ErrFrameTooLarge) {
		t.Fatalf("want ErrFrameTooLarge, got %v", err)
	}

	in := "Content-Type: x\r\ncontent-length: 2\r\n\r\n{}" +
		fmt.Sprintf("Content-Length: %d\r\n\r\n", MaxFrameBytes+1)
	r := NewFrameReader(strings.NewReader(in))
	if body, err := r.ReadFrame(); err != nil || string(body) != "{}" {
		t.Fatalf("got %q, %v", body, err)
	}
	if _, err := r.ReadFrame(); !errors.Is(err, ErrFrameTooLarge) {
		t.Fatalf("want ErrFrameTooLarge, got %v", err)
	}
	if _, err := NewFrameReader(strings.NewReader("")).ReadFrame(); err != io.EOF {
		t.Fatalf("want io.EOF, got %v", err)
	}
}

func TestMessagesCarryOnlyTheirKindsFields(t *testing.T) {
	cases := map[string]Message{
		`{"v":1,"kind":"req","id":3,"method":"storage.keys"}`:                                      {Kind: KindRequest, ID: 3, Method: "storage.keys"},
		`{"v":1,"kind":"res","id":0,"result":{}}`:                                                  {Kind: KindResponse},
		`{"v":1,"kind":"evt","event":"log","payload":{"level":"info"}}`:                            {Kind: KindEvent, Event: "log", Payload: json.RawMessage(`{"level":"info"}`)},
		`{"v":1,"kind":"cancel","id":5}`:                                                           {Kind: KindCancel, ID: 5},
		`{"v":1,"kind":"res","id":2,"error":{"code":"timeout","message":"late","retryable":true}}`: {Kind: KindResponse, ID: 2, Error: NewError(CodeTimeout, "late")},
	}
	for want, m := range cases {
		got, err := json.Marshal(m)
		if err != nil {
			t.Fatal(err)
		}
		if string(got) != want {
			t.Errorf("got %s, want %s", got, want)
		}
	}
}

func TestLogger(t *testing.T) {
	f := start(t, func(h *Host) error {
		h.OnStart(func(context.Context) {
			h.Logger().With("pod", "api 7").Debug("tailing", "lines", 3)
		})
		return nil
	})
	f.handshake()
	select {
	case m := <-f.frames:
		want := `{"level":"debug","message":"tailing pod=\"api 7\" lines=3"}`
		if m.Event != "log" || string(m.Payload) != want {
			t.Fatalf("got %+v, want payload %s", m, want)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("no log event")
	}
}
