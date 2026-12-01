// Package socode is the Go SDK for SOCode native plugins. A native plugin is
// a program SOCode starts; it speaks the plugin protocol
// (docs/native/plugins/protocol.md) on stdin and stdout, and every line it
// writes to stderr becomes a log line.
//
//	func main() {
//		socode.Run(func(h *socode.Host) error {
//			h.Command("say-hi", sayHi)
//			return nil
//		})
//	}
package socode

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"os"
	"runtime/debug"
	"slices"
	"sort"
	"sync"
)

// CommandContext is where the user was when a command ran.
type CommandContext struct {
	Project string `json:"project,omitempty"`
	File    string `json:"file,omitempty"`
}

// CommandFunc handles command.invoke. args is the command's arguments as
// sent (nil when there are none). A non-empty message is shown as a notice.
// ctx is cancelled when the host cancels the call (after 30 s, or when the
// user abandons it) or the plugin stops.
type CommandFunc func(ctx context.Context, args json.RawMessage, c CommandContext) (message string, err error)

// EventFunc handles one event the manifest subscribes to (event.deliver).
type EventFunc func(ctx context.Context, payload json.RawMessage) error

// InitInfo is what the host sent in init (protocol.md section 4).
type InitInfo struct {
	Protocol     int                        `json:"protocol"`
	Encodings    []string                   `json:"encodings"`
	App          AppInfo                    `json:"app"`
	PluginAPI    int                        `json:"pluginApi"`
	Plugin       PluginInfo                 `json:"plugin"`
	Capabilities []Capability               `json:"capabilities"`
	Settings     map[string]json.RawMessage `json:"settings"`
	Theme        Theme                      `json:"theme"`
	Locale       string                     `json:"locale"`
	Methods      []string                   `json:"methods"`
}

// AppInfo names the app hosting the plugin.
type AppInfo struct {
	Name    string `json:"name"`
	Version string `json:"version"`
}

// PluginInfo describes the running plugin.
type PluginInfo struct {
	Key         string `json:"key"`
	Version     string `json:"version"`
	Root        string `json:"root"`
	DataDir     string `json:"dataDir"`
	Development bool   `json:"development"`
}

// Capability is one granted capability. The list is informational: the host
// checks every call again.
type Capability struct {
	Kind string `json:"kind"`
}

// Theme is the app's color scheme, "dark" or "light".
type Theme struct {
	Scheme string `json:"scheme"`
}

// Host is the plugin's side of the connection: register handlers on it in
// the setup function given to Run, and call host methods from handlers.
// The typed fields wrap the host methods a native plugin may call; Call
// covers any other.
type Host struct {
	Storage       StorageAPI
	Secrets       SecretsAPI
	Settings      SettingsAPI
	Notifications NotificationsAPI
	Clipboard     ClipboardAPI
	Workspace     WorkspaceAPI
	Project       ProjectAPI
	StatusItem    StatusItemAPI
	Terminal      TerminalAPI
	Run           RunAPI
	Code          CodeAPI
	Editor        EditorAPI
	Agents        AgentsAPI

	out      *FrameWriter
	stderr   io.Writer
	base     context.Context
	stopBase context.CancelFunc

	// Written by the serving goroutine before ready is closed, read-only
	// afterwards.
	info    InitInfo
	methods map[string]bool
	started bool

	mu         sync.Mutex
	sealed     bool
	commands   map[string]CommandFunc
	events     map[string]EventFunc
	views      map[string]ViewFactory
	ui         *uiHub
	onData     []func(area string, keys []string)
	onTheme    []func(scheme string)
	onStart    []func(ctx context.Context)
	onShutdown []func()
	scheme     string
	nextID     uint64
	pending    map[uint64]chan Message
	running    map[uint64]context.CancelFunc
	logger     *slog.Logger

	ready        chan struct{}
	done         chan struct{}
	shutdownDone chan struct{}
	doneOnce     sync.Once
	hooksOnce    sync.Once
	shutdownOnce sync.Once
}

func newHost(ctx context.Context, w io.Writer) *Host {
	base, stop := context.WithCancel(ctx)
	h := &Host{
		out:          NewFrameWriter(w),
		stderr:       os.Stderr,
		base:         base,
		stopBase:     stop,
		commands:     map[string]CommandFunc{},
		events:       map[string]EventFunc{},
		views:        map[string]ViewFactory{},
		ui:           newUIHub(),
		pending:      map[uint64]chan Message{},
		running:      map[uint64]context.CancelFunc{},
		ready:        make(chan struct{}),
		done:         make(chan struct{}),
		shutdownDone: make(chan struct{}),
	}
	h.Storage = StorageAPI{h: h}
	h.Secrets = SecretsAPI{h: h}
	h.Settings = SettingsAPI{h: h}
	h.Notifications = NotificationsAPI{h: h}
	h.Clipboard = ClipboardAPI{h: h}
	h.Workspace = WorkspaceAPI{h: h}
	h.Project = ProjectAPI{h: h}
	h.StatusItem = StatusItemAPI{h: h}
	h.Terminal = TerminalAPI{h: h}
	h.Run = RunAPI{h: h}
	h.Code = CodeAPI{h: h}
	h.Editor = EditorAPI{h: h}
	h.Agents = AgentsAPI{h: h}
	return h
}

// Run serves the plugin protocol on stdin and stdout and exits: with 0
// after a shutdown request or when stdin closes, with 1 when setup fails or
// the host breaks the protocol.
//
// setup runs once init arrives; it registers handlers and returns. It must
// not call host methods itself (they are allowed once init is answered):
// use OnStart for work at start. While Run serves, os.Stdout points at
// stderr, so a stray fmt.Println becomes a log line instead of breaking the
// protocol.
func Run(setup func(*Host) error) {
	stdout := os.Stdout
	os.Stdout = os.Stderr
	if err := Serve(context.Background(), os.Stdin, stdout, setup); err != nil {
		fmt.Fprintf(os.Stderr, "socode: %v\n", err)
		os.Exit(1)
	}
	os.Exit(0)
}

type frame struct {
	msg Message
	err error
}

// Serve is Run on any reader and writer, returning instead of exiting: nil
// after a shutdown request or at the end of r, an error when setup fails,
// the host breaks the protocol, or ctx ends. Tests and programs that embed
// a plugin use it directly.
func Serve(ctx context.Context, r io.Reader, w io.Writer, setup func(*Host) error) error {
	if setup == nil {
		setup = func(*Host) error { return nil }
	}
	h := newHost(ctx, w)
	defer h.close()
	frames := make(chan frame)
	go h.readLoop(NewFrameReader(r), frames)
	for {
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-h.shutdownDone:
			return nil
		case f := <-frames:
			if f.err != nil {
				h.close()
				if errors.Is(f.err, io.EOF) {
					h.runShutdownHooks()
					return nil
				}
				return f.err
			}
			if err := h.dispatch(f.msg, setup); err != nil {
				return err
			}
		}
	}
}

// readLoop reads frames until the input ends or breaks; this is what lets
// responses to host calls arrive while handlers run.
func (h *Host) readLoop(fr *FrameReader, out chan<- frame) {
	for {
		var f frame
		body, err := fr.ReadFrame()
		if err != nil {
			f.err = err
		} else if err := json.Unmarshal(body, &f.msg); err != nil {
			f.err = fmt.Errorf("not a protocol message: %w", err)
		} else if f.msg.V != Envelope {
			f.err = fmt.Errorf("envelope version %d is not %d", f.msg.V, Envelope)
		}
		select {
		case out <- f:
		case <-h.done:
			return
		}
		if f.err != nil {
			return
		}
	}
}

// close ends the connection: pending host calls fail with unavailable and
// every handler's context is cancelled.
func (h *Host) close() {
	h.doneOnce.Do(func() {
		close(h.done)
		h.stopBase()
	})
}

func (h *Host) dispatch(m Message, setup func(*Host) error) error {
	if !h.started {
		return h.handshake(m, setup)
	}
	switch m.Kind {
	case KindResponse:
		h.mu.Lock()
		reply := h.pending[m.ID]
		delete(h.pending, m.ID)
		h.mu.Unlock()
		if reply != nil {
			reply <- m
		}
	case KindRequest:
		h.serveRequest(m)
	case KindEvent:
		h.hostEvent(m)
	case KindCancel:
		h.mu.Lock()
		cancel := h.running[m.ID]
		h.mu.Unlock()
		if cancel != nil {
			cancel()
		}
	default:
		fmt.Fprintf(h.stderr, "socode: dropped a message of kind %q\n", m.Kind)
	}
	return nil
}

type handlerLists struct {
	Commands   []string `json:"commands"`
	Events     []string `json:"events"`
	Views      []string `json:"views"`
	AgentTools []string `json:"agentTools"`
	Hooks      []string `json:"hooks"`
}

type readyResult struct {
	Protocol int    `json:"protocol"`
	Encoding string `json:"encoding"`
	SDK      struct {
		Name    string `json:"name"`
		Version string `json:"version"`
	} `json:"sdk"`
	Handlers handlerLists `json:"handlers"`
}

// handshake answers init (protocol.md section 4). Requests before it are answered
// with unavailable; events before it are dropped.
func (h *Host) handshake(m Message, setup func(*Host) error) error {
	if m.Kind != KindRequest {
		return nil
	}
	if m.Method != "init" {
		return h.respond(m.ID, nil, NewError(CodeUnavailable, "The plugin has not answered init yet."))
	}
	var info InitInfo
	if !isNull(m.Params) {
		if err := json.Unmarshal(m.Params, &info); err != nil {
			_ = h.respond(m.ID, nil, Errorf(CodeInvalidParams, "init: %v", err))
			return fmt.Errorf("bad init: %w", err)
		}
	}
	if len(info.Encodings) > 0 && !slices.Contains(info.Encodings, "json") {
		_ = h.respond(m.ID, nil, NewError(CodeInvalidParams, "socode-plugin-go speaks only the json encoding"))
		return fmt.Errorf("the host does not accept json (it offered %v)", info.Encodings)
	}
	h.info = info
	h.methods = make(map[string]bool, len(info.Methods))
	for _, name := range info.Methods {
		h.methods[name] = true
	}
	h.mu.Lock()
	h.scheme = info.Theme.Scheme
	h.mu.Unlock()

	if _, err := h.protect("setup", func() (any, error) { return nil, setup(h) }); err != nil {
		wire := toWireError(err)
		_ = h.respond(m.ID, nil, wire)
		return fmt.Errorf("setup failed: %w", err)
	}

	var ready readyResult
	ready.Protocol = ProtocolVersion
	ready.Encoding = "json"
	ready.SDK.Name = SDKName
	ready.SDK.Version = SDKVersion
	h.mu.Lock()
	h.sealed = true
	ready.Handlers = handlerLists{
		Commands:   sortedKeys(h.commands),
		Events:     sortedKeys(h.events),
		Views:      sortedKeys(h.views),
		AgentTools: []string{},
		Hooks:      []string{},
	}
	starts := slices.Clone(h.onStart)
	h.mu.Unlock()

	if err := h.respond(m.ID, ready, nil); err != nil {
		return err
	}
	h.started = true
	close(h.ready)
	for _, fn := range starts {
		go h.guard("OnStart", func() { fn(h.base) })
	}
	return nil
}

func sortedKeys[V any](m map[string]V) []string {
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sort.Strings(keys)
	return keys
}

// serveRequest runs a host request on its own goroutine, so a handler
// waiting on a host call does not hold up other requests.
func (h *Host) serveRequest(m Message) {
	var run func(ctx context.Context) (any, error)
	var after func() // runs once the request is answered without an error
	switch m.Method {
	case "shutdown":
		go func() {
			h.runShutdownHooks()
			_ = h.respond(m.ID, struct{}{}, nil)
			h.shutdownOnce.Do(func() { close(h.shutdownDone) })
		}()
		return
	case "init":
		_ = h.respond(m.ID, nil, NewError(CodeInvalidParams, "init was already answered"))
		return
	case "command.invoke":
		var p struct {
			Command string          `json:"command"`
			Args    json.RawMessage `json:"args"`
			Context CommandContext  `json:"context"`
		}
		if err := unmarshalParams(m.Params, &p); err != nil {
			_ = h.respond(m.ID, nil, Errorf(CodeInvalidParams, "command.invoke: %v", err))
			return
		}
		h.mu.Lock()
		fn := h.commands[p.Command]
		h.mu.Unlock()
		if fn == nil {
			_ = h.respond(m.ID, nil, Errorf(CodeUnknownMethod, "the plugin has no command %q", p.Command))
			return
		}
		args := nonNull(p.Args)
		run = func(ctx context.Context) (any, error) {
			message, err := fn(ctx, args, p.Context)
			if err != nil {
				return nil, err
			}
			return struct {
				Message string `json:"message,omitempty"`
			}{message}, nil
		}
	case "event.deliver":
		var p struct {
			Event   string          `json:"event"`
			Payload json.RawMessage `json:"payload"`
		}
		if err := unmarshalParams(m.Params, &p); err != nil {
			_ = h.respond(m.ID, nil, Errorf(CodeInvalidParams, "event.deliver: %v", err))
			return
		}
		h.mu.Lock()
		fn := h.events[p.Event]
		h.mu.Unlock()
		if fn == nil {
			_ = h.respond(m.ID, nil, Errorf(CodeUnknownMethod, "the plugin has no handler for %q", p.Event))
			return
		}
		run = func(ctx context.Context) (any, error) {
			return struct{}{}, fn(ctx, p.Payload)
		}
	case "view.open":
		var p viewOpenParams
		if err := unmarshalParams(m.Params, &p); err != nil {
			_ = h.respond(m.ID, nil, Errorf(CodeInvalidParams, "view.open: %v", err))
			return
		}
		var v *View
		run = func(context.Context) (any, error) {
			opened, err := h.openView(p)
			if err != nil {
				return nil, err
			}
			v = opened
			return struct{}{}, nil
		}
		// The first render follows the answer (protocol.md section 5).
		after = func() { v.render() }
	case "ui.event":
		var p struct {
			View string          `json:"view"`
			Rev  uint64          `json:"rev"`
			CB   string          `json:"cb"`
			Args json.RawMessage `json:"args"`
			Edit *int64          `json:"edit"`
		}
		if err := unmarshalParams(m.Params, &p); err != nil {
			_ = h.respond(m.ID, nil, Errorf(CodeInvalidParams, "ui.event: %v", err))
			return
		}
		v := h.viewByID(p.View)
		if v == nil {
			// A late event for a closed view is dropped.
			_ = h.respond(m.ID, struct{}{}, nil)
			return
		}
		var edit int64
		if p.Edit != nil {
			edit = *p.Edit
		}
		run = func(ctx context.Context) (any, error) {
			return struct{}{}, v.handleEvent(ctx, p.Rev, p.CB, nonNull(p.Args), edit)
		}
	default:
		_ = h.respond(m.ID, nil, Errorf(CodeUnknownMethod, "%s is not handled by %s %s", m.Method, SDKName, SDKVersion))
		return
	}

	ctx, cancel := context.WithCancel(h.base)
	h.mu.Lock()
	h.running[m.ID] = cancel
	h.mu.Unlock()
	go func() {
		result, err := h.protect(m.Method, func() (any, error) { return run(ctx) })
		h.mu.Lock()
		delete(h.running, m.ID)
		h.mu.Unlock()
		cancel()
		_ = h.respond(m.ID, result, err)
		if err == nil && after != nil {
			h.guard(m.Method, after)
		}
	}()
}

// hostEvent handles the lifecycle events the host sends (protocol.md section 5).
// Callbacks run on their own goroutine.
func (h *Host) hostEvent(m Message) {
	switch m.Event {
	case "data.changed":
		var p struct {
			Area string   `json:"area"`
			Keys []string `json:"keys"`
		}
		if err := unmarshalParams(m.Payload, &p); err != nil {
			return
		}
		h.mu.Lock()
		fns := slices.Clone(h.onData)
		h.mu.Unlock()
		if len(fns) > 0 {
			go h.guard("OnData", func() {
				for _, fn := range fns {
					fn(p.Area, p.Keys)
				}
			})
		}
	case "theme.changed":
		var p Theme
		if err := unmarshalParams(m.Payload, &p); err != nil {
			return
		}
		h.mu.Lock()
		h.scheme = p.Scheme
		fns := slices.Clone(h.onTheme)
		h.mu.Unlock()
		if len(fns) > 0 {
			go h.guard("OnTheme", func() {
				for _, fn := range fns {
					fn(p.Scheme)
				}
			})
		}
	default:
		h.uiEvent(m)
	}
}

func (h *Host) runShutdownHooks() {
	h.hooksOnce.Do(func() {
		h.mu.Lock()
		fns := slices.Clone(h.onShutdown)
		h.mu.Unlock()
		for _, fn := range fns {
			h.guard("OnShutdown", fn)
		}
	})
}

// protect runs fn, turning a panic into an action_failed error (its stack
// goes to stderr).
func (h *Host) protect(what string, fn func() (any, error)) (result any, err error) {
	defer func() {
		if r := recover(); r != nil {
			fmt.Fprintf(h.stderr, "socode: %s panicked: %v\n%s", what, r, debug.Stack())
			result, err = nil, NewError(CodeActionFailed, "The plugin failed.")
		}
	}()
	return fn()
}

func (h *Host) guard(what string, fn func()) {
	_, _ = h.protect(what, func() (any, error) { fn(); return nil, nil })
}

func unmarshalParams(raw json.RawMessage, into any) error {
	if isNull(raw) {
		return nil
	}
	return json.Unmarshal(raw, into)
}

// marshalObject encodes a result; nil and null become {}.
func marshalObject(v any) (json.RawMessage, error) {
	if v == nil {
		return json.RawMessage("{}"), nil
	}
	raw, err := json.Marshal(v)
	if err != nil {
		return nil, err
	}
	if isNull(raw) {
		return json.RawMessage("{}"), nil
	}
	return raw, nil
}

func (h *Host) write(m Message) error {
	body, err := json.Marshal(m)
	if err != nil {
		return err
	}
	return h.out.WriteFrame(body)
}

// respond answers a host request with result, or with err when it is not
// nil. A result over 1 MiB is replaced with too_large.
func (h *Host) respond(id uint64, result any, err error) error {
	m := Message{V: Envelope, Kind: KindResponse, ID: id}
	if err != nil {
		m.Error = toWireError(err)
	} else if raw, merr := marshalObject(result); merr != nil {
		fmt.Fprintf(h.stderr, "socode: a result could not be encoded: %v\n", merr)
		m.Error = NewError(CodeActionFailed, "The plugin's answer could not be encoded.")
	} else {
		m.Result = raw
	}
	werr := h.write(m)
	if errors.Is(werr, ErrFrameTooLarge) {
		m.Result = nil
		m.Error = NewError(CodeTooLarge, "The plugin's answer is over 1 MiB.")
		werr = h.write(m)
	}
	return werr
}

// sendEvent sends a worker -> host event.
func (h *Host) sendEvent(event string, payload any) error {
	select {
	case <-h.done:
		return NewError(CodeUnavailable, "The connection to SOCode is closed.")
	default:
	}
	raw, err := json.Marshal(payload)
	if err != nil {
		return err
	}
	return h.write(Message{V: Envelope, Kind: KindEvent, Event: event, Payload: raw})
}

// --- registration ---

func (h *Host) checkOpen(kind, id string) {
	if h.sealed {
		panic(fmt.Sprintf("socode: %s %q registered after setup returned; register handlers in the function given to Run", kind, id))
	}
}

// Command registers the handler for a command the manifest declares in
// contributes.commands. Registering a command the manifest does not declare
// makes the host stop the plugin.
func (h *Host) Command(id string, fn CommandFunc) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.checkOpen("command", id)
	if fn == nil {
		panic(fmt.Sprintf("socode: command %q has a nil handler", id))
	}
	if _, dup := h.commands[id]; dup {
		panic(fmt.Sprintf("socode: command %q registered twice", id))
	}
	h.commands[id] = fn
}

// On registers the handler for an event the manifest subscribes to in
// contributes.events (workspace.changed, editor.saved, ...).
func (h *Host) On(event string, fn EventFunc) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.checkOpen("event", event)
	if fn == nil {
		panic(fmt.Sprintf("socode: event %q has a nil handler", event))
	}
	if _, dup := h.events[event]; dup {
		panic(fmt.Sprintf("socode: event %q registered twice", event))
	}
	h.events[event] = fn
}

// OnData registers a callback for data.changed: a settings, storage or
// secrets value changed outside the plugin. area is "settings", "storage"
// or "secrets".
func (h *Host) OnData(fn func(area string, keys []string)) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.checkOpen("callback", "OnData")
	h.onData = append(h.onData, fn)
}

// OnTheme registers a callback for theme.changed; scheme is "dark" or
// "light".
func (h *Host) OnTheme(fn func(scheme string)) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.checkOpen("callback", "OnTheme")
	h.onTheme = append(h.onTheme, fn)
}

// OnStart registers work that runs on its own goroutine once init is
// answered, when host methods may be called. ctx ends when the plugin stops.
func (h *Host) OnStart(fn func(ctx context.Context)) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.checkOpen("callback", "OnStart")
	h.onStart = append(h.onStart, fn)
}

// OnShutdown registers a callback that runs before the plugin exits: on a
// shutdown request (before it is answered; the host kills the plugin 2 s
// after asking) or when stdin closes (host calls then fail).
func (h *Host) OnShutdown(fn func()) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.checkOpen("callback", "OnShutdown")
	h.onShutdown = append(h.onShutdown, fn)
}

// --- information ---

// Init returns what the host sent in init.
func (h *Host) Init() InitInfo {
	return h.info
}

// Has reports whether the host serves method, from the table sent in init
// (no round trip). A method the host serves may still be refused for this
// plugin's tier or capabilities.
func (h *Host) Has(method string) bool {
	return h.methods[method]
}

// Scheme returns the app's current color scheme, "dark" or "light".
func (h *Host) Scheme() string {
	h.mu.Lock()
	defer h.mu.Unlock()
	return h.scheme
}

// --- host calls ---

// Call calls a host method and decodes its result into result (a pointer,
// or nil to discard it). params is encoded as a JSON object; nil sends
// none. A refused call returns an *Error; when ctx ends first the call is
// cancelled on the host and ctx.Err() is returned. Calls work from any
// goroutine, concurrently, once init is answered.
func (h *Host) Call(ctx context.Context, method string, params, result any) error {
	select {
	case <-h.ready:
	default:
		return NewError(CodeUnavailable, "Host methods can be called once init is answered: call them from a handler or OnStart, not from setup.")
	}
	select {
	case <-h.done:
		return NewError(CodeUnavailable, "The connection to SOCode is closed.")
	default:
	}
	var raw json.RawMessage
	if params != nil {
		encoded, err := json.Marshal(params)
		if err != nil {
			return Errorf(CodeInvalidParams, "%s: %v", method, err)
		}
		if !isNull(encoded) {
			if encoded[0] != '{' {
				return Errorf(CodeInvalidParams, "%s: params must be a JSON object", method)
			}
			raw = encoded
		}
	}

	reply := make(chan Message, 1)
	h.mu.Lock()
	h.nextID++
	id := h.nextID
	h.pending[id] = reply
	h.mu.Unlock()
	forget := func() {
		h.mu.Lock()
		delete(h.pending, id)
		h.mu.Unlock()
	}

	body, err := json.Marshal(Message{V: Envelope, Kind: KindRequest, ID: id, Method: method, Params: raw})
	if err != nil {
		forget()
		return Errorf(CodeInvalidParams, "%s: %v", method, err)
	}
	if len(body) > MaxRequestBytes {
		forget()
		return Errorf(CodeTooLarge, "%s: a request is at most 64 KiB", method)
	}
	if err := h.out.WriteFrame(body); err != nil {
		forget()
		return Errorf(CodeUnavailable, "%s: %v", method, err)
	}

	select {
	case res := <-reply:
		if res.Error != nil {
			return res.Error
		}
		if result != nil && !isNull(res.Result) {
			if err := json.Unmarshal(res.Result, result); err != nil {
				return fmt.Errorf("socode: %s answered something unexpected: %w", method, err)
			}
		}
		return nil
	case <-ctx.Done():
		forget()
		_ = h.write(Message{V: Envelope, Kind: KindCancel, ID: id})
		return ctx.Err()
	case <-h.done:
		forget()
		return NewError(CodeUnavailable, "The connection to SOCode closed.")
	}
}
