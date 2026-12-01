package socode

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"runtime/debug"
	"strconv"
	"sync"
	"time"
)

// renderInterval is the shortest time between two renders of a view (one
// frame): Update calls in between are coalesced.
const renderInterval = 16 * time.Millisecond

// maxCallbackTables is how many revisions' callbacks a view keeps.
const maxCallbackTables = 32

// maxStateBytes is the most view.saveState carries.
const maxStateBytes = 64 << 10

// Renderer draws a view: Render returns the whole tree, and the SDK sends
// the host only what changed. Render and the view's callbacks never run at
// the same time, but other goroutines that change what Render reads must
// synchronize with it. Returning nil keeps the tree on screen.
//
// A Renderer that also has a Close() or Close() error method has it called
// when the view closes.
type Renderer interface {
	Render() *Node
}

// RenderFunc is a Renderer from a function.
type RenderFunc func() *Node

// Render calls f.
func (f RenderFunc) Render() *Node { return f() }

// RenderErrFunc is a Renderer from a function that can fail: an error is
// reported to the host with ui.error and the last good tree stays.
type RenderErrFunc func() (*Node, error)

// Render calls f.
func (f RenderErrFunc) Render() *Node {
	n, err := f()
	if err != nil {
		panic(renderError{err})
	}
	return n
}

type renderError struct{ err error }

// ViewFactory builds the Renderer of a newly opened view.
type ViewFactory func(v *View) Renderer

// Event is a callback's input: the arguments the host sent (ui.md section
// 4: a scalar, a list or one flat object) and the request's context.
type Event struct {
	Ctx  context.Context
	View *View
	Args json.RawMessage
	// Edit is the value control's edit id (ui.md section 6), or 0.
	Edit int64
}

// Decode decodes the arguments into v.
func (e Event) Decode(v any) error {
	if isNull(e.Args) {
		return nil
	}
	return json.Unmarshal(e.Args, v)
}

// String returns the argument as text: a string argument, the first item
// of a list, or the single (or "value") field of an object.
func (e Event) String() string {
	raw := scalarArg(e.Args)
	var s string
	if json.Unmarshal(raw, &s) == nil {
		return s
	}
	if isNull(raw) {
		return ""
	}
	return string(bytes.TrimSpace(raw))
}

// Bool returns the argument as a boolean (see String for where it is
// taken from).
func (e Event) Bool() bool {
	raw := scalarArg(e.Args)
	var b bool
	if json.Unmarshal(raw, &b) == nil {
		return b
	}
	b, _ = strconv.ParseBool(e.String())
	return b
}

// Number returns the argument as a number (see String).
func (e Event) Number() float64 {
	raw := scalarArg(e.Args)
	var f float64
	if json.Unmarshal(raw, &f) == nil {
		return f
	}
	f, _ = strconv.ParseFloat(e.String(), 64)
	return f
}

// Key returns the "key" field of an object argument ({ key } from a table
// or tree activation).
func (e Event) Key() string {
	var p struct {
		Key string `json:"key"`
	}
	_ = json.Unmarshal(e.Args, &p)
	return p.Key
}

// Keys returns the "keys" field of an object argument ({ keys } from a
// selection change).
func (e Event) Keys() []string {
	var p struct {
		Keys []string `json:"keys"`
	}
	_ = json.Unmarshal(e.Args, &p)
	return p.Keys
}

// scalarArg picks the value a func(string)/func(bool) callback receives.
func scalarArg(raw json.RawMessage) json.RawMessage {
	raw = bytes.TrimSpace(raw)
	if len(raw) == 0 {
		return nil
	}
	switch raw[0] {
	case '[':
		var list []json.RawMessage
		if json.Unmarshal(raw, &list) == nil {
			if len(list) == 0 {
				return nil
			}
			return scalarArg(list[0])
		}
	case '{':
		var obj map[string]json.RawMessage
		if json.Unmarshal(raw, &obj) == nil {
			for _, name := range []string{"value", "checked", "text", "key", "id"} {
				if v, ok := obj[name]; ok {
					return v
				}
			}
			if len(obj) == 1 {
				for _, v := range obj {
					return v
				}
			}
		}
	}
	return raw
}

// View is one open surface of a mode or panel the plugin contributes
// (ui.md section 2). The SDK makes it when the host opens the surface and
// hands it to the view's factory.
type View struct {
	h            *Host
	id           string
	contribution string
	area         string
	state        json.RawMessage
	props        json.RawMessage
	ctx          context.Context
	cancel       context.CancelFunc
	renderer     Renderer

	// turn serializes renders and callbacks.
	turn sync.Mutex

	mu           sync.Mutex
	visible      bool
	closed       bool
	dirty        bool
	needFull     bool
	timer        *time.Timer
	lastRender   time.Time
	notBefore    time.Time
	rev          uint64
	acked        uint64
	lastFull     uint64
	base         *wireNode
	tables       map[uint64]*revTable
	edits        map[string]int64
	onClose      []func()
	onVisibility []func(bool)
}

type revTable struct {
	cbs   map[string]*callback
	patch bool
}

// ID is the host's id of this open surface ("v12").
func (v *View) ID() string { return v.id }

// Contribution is the id of the mode or panel in the manifest.
func (v *View) Contribution() string { return v.contribution }

// Area is where the view shows: "mode", "right", "dock", "tab", ...
func (v *View) Area() string { return v.area }

// State is what the plugin last saved with SaveState for this surface, or
// nil.
func (v *View) State() json.RawMessage { return v.state }

// DecodeState decodes State into into and reports whether there was one.
func (v *View) DecodeState(into any) bool {
	if isNull(v.state) {
		return false
	}
	return json.Unmarshal(v.state, into) == nil
}

// Props are the props the host opened the view with, or nil.
func (v *View) Props() json.RawMessage { return v.props }

// Visible reports whether the view is on screen. While it is hidden,
// Update waits until it shows again.
func (v *View) Visible() bool {
	v.mu.Lock()
	defer v.mu.Unlock()
	return v.visible
}

// Context ends when the view closes or the plugin stops: tie the view's
// goroutines (tickers, watchers) to it.
func (v *View) Context() context.Context { return v.ctx }

// Host returns the plugin's host.
func (v *View) Host() *Host { return v.h }

// OnClose registers fn to run when the view closes.
func (v *View) OnClose(fn func()) {
	v.mu.Lock()
	defer v.mu.Unlock()
	v.onClose = append(v.onClose, fn)
}

// OnVisibility registers fn to run when the view is shown or hidden.
func (v *View) OnVisibility(fn func(visible bool)) {
	v.mu.Lock()
	defer v.mu.Unlock()
	v.onVisibility = append(v.onVisibility, fn)
}

// Update asks for a render. Calls are coalesced: the view renders at most
// once every 16 ms, and not while it is hidden (it renders when it shows
// again). Safe from any goroutine.
func (v *View) Update() {
	v.mu.Lock()
	defer v.mu.Unlock()
	v.scheduleLocked()
}

func (v *View) scheduleLocked() {
	if v.closed {
		return
	}
	v.dirty = true
	if !v.visible && !v.needFull {
		return
	}
	if v.timer != nil {
		return
	}
	now := time.Now()
	wait := renderInterval - now.Sub(v.lastRender)
	if later := v.notBefore.Sub(now); later > wait {
		wait = later
	}
	if wait < 0 {
		wait = 0
	}
	v.timer = time.AfterFunc(wait, v.flush)
}

func (v *View) flush() {
	v.mu.Lock()
	v.timer = nil
	if !v.dirty || v.closed {
		v.mu.Unlock()
		return
	}
	v.dirty = false
	v.mu.Unlock()
	v.render()
}

// SaveState stores up to 64 KiB of JSON with the surface; the host gives it
// back in State the next time the surface opens.
func (v *View) SaveState(state any) error {
	raw, err := json.Marshal(state)
	if err != nil {
		return Errorf(CodeInvalidParams, "view state: %v", err)
	}
	if len(raw) > maxStateBytes {
		return NewError(CodeTooLarge, "view state is over 64 KiB")
	}
	return v.send("view.saveState", struct {
		View  string          `json:"view"`
		State json.RawMessage `json:"state"`
	}{v.id, raw})
}

// SetFlags sets the plugin's commands that are off in this view (their
// keybindings fall through to the view); it replaces the previous list.
func (v *View) SetFlags(disabled []string) error {
	if disabled == nil {
		disabled = []string{}
	}
	return v.send("view.setFlags", struct {
		View     string   `json:"view"`
		Disabled []string `json:"disabled"`
	}{v.id, disabled})
}

func (v *View) send(event string, payload any) error {
	v.mu.Lock()
	closed := v.closed
	v.mu.Unlock()
	if closed {
		return NewError(CodeNotFound, "The view is closed.")
	}
	return v.h.sendEvent(event, payload)
}

// render draws the tree and sends it as a render or a patch.
func (v *View) render() {
	v.turn.Lock()
	defer v.turn.Unlock()
	if v.ctx.Err() != nil {
		return
	}
	root, err := v.callRender()
	if err != nil {
		v.sendError(err.message, err.stack)
		return
	}
	if root == nil {
		return
	}

	v.mu.Lock()
	if v.closed {
		v.mu.Unlock()
		return
	}
	enc := newEncoder(v.edits)
	tree, terr := enc.root(root)
	if terr != nil {
		v.mu.Unlock()
		v.sendError(terr.Error(), "")
		return
	}
	treeJSON, jerr := json.Marshal(tree)
	if jerr != nil {
		v.mu.Unlock()
		v.sendError(jerr.Error(), "")
		return
	}
	if len(treeJSON) > maxTreeBytes {
		v.mu.Unlock()
		v.sendError(fmt.Sprintf("the tree is %d KiB, over the 512 KiB limit", len(treeJSON)>>10), "")
		return
	}
	for path := range v.edits {
		if !enc.seen[path] {
			delete(v.edits, path)
		}
	}

	var event string
	var payload any
	rev := v.rev + 1
	patch := false
	if !v.needFull && v.base != nil {
		if ops, ok := diffTrees(v.base, tree); ok {
			if len(ops) == 0 {
				// Same tree: the newest closures answer the next events.
				if t := v.tables[v.rev]; t != nil {
					t.cbs = enc.cbs
				}
				v.lastRender = time.Now()
				v.mu.Unlock()
				return
			}
			opsJSON, oerr := json.Marshal(ops)
			if oerr == nil && len(opsJSON) < len(treeJSON) {
				patch = true
				event = "ui.patch"
				payload = struct {
					View string          `json:"view"`
					Rev  uint64          `json:"rev"`
					Base uint64          `json:"base"`
					Ops  json.RawMessage `json:"ops"`
				}{v.id, rev, v.rev, opsJSON}
			}
		}
	}
	if !patch {
		event = "ui.render"
		payload = struct {
			View string          `json:"view"`
			Rev  uint64          `json:"rev"`
			Tree json.RawMessage `json:"tree"`
		}{v.id, rev, treeJSON}
		v.lastFull = rev
	}
	v.rev = rev
	v.base = tree
	v.needFull = false
	v.lastRender = time.Now()
	v.tables[rev] = &revTable{cbs: enc.cbs, patch: patch}
	for len(v.tables) > maxCallbackTables {
		oldest := rev
		for r := range v.tables {
			if r < oldest {
				oldest = r
			}
		}
		delete(v.tables, oldest)
	}
	v.mu.Unlock()

	if err := v.h.sendEvent(event, payload); err != nil {
		fmt.Fprintf(v.h.stderr, "socode: view %s: %v\n", v.id, err)
	}
}

type failure struct {
	message string
	stack   string
}

// callRender runs the Renderer, turning a panic into a failure.
func (v *View) callRender() (root *Node, f *failure) {
	defer func() {
		if r := recover(); r != nil {
			if re, ok := r.(renderError); ok {
				root, f = nil, &failure{message: re.err.Error()}
				return
			}
			stack := string(debug.Stack())
			fmt.Fprintf(v.h.stderr, "socode: view %s: Render panicked: %v\n%s", v.id, r, stack)
			root, f = nil, &failure{message: fmt.Sprintf("Render panicked: %v", r), stack: truncateUTF8(stack, 8<<10)}
		}
	}()
	return v.renderer.Render(), nil
}

func (v *View) sendError(message, stack string) {
	_ = v.h.sendEvent("ui.error", struct {
		View    string `json:"view"`
		Message string `json:"message"`
		Stack   string `json:"stack,omitempty"`
	}{v.id, truncateUTF8(message, 16<<10), stack})
}

// handleEvent runs the callback cb of revision rev (ui.event). An event
// for a revision whose table is gone, or an unknown callback, is ignored.
func (v *View) handleEvent(ctx context.Context, rev uint64, cb string, args json.RawMessage, edit int64) error {
	v.mu.Lock()
	var c *callback
	if t := v.tables[rev]; t != nil {
		c = t.cbs[cb]
	}
	v.mu.Unlock()
	if c == nil {
		return nil
	}
	err := func() error {
		v.turn.Lock()
		defer v.turn.Unlock()
		err := callCallback(c.fn, Event{Ctx: ctx, View: v, Args: args, Edit: edit})
		if edit > 0 {
			v.mu.Lock()
			if edit > v.edits[c.path] {
				v.edits[c.path] = edit
			}
			v.mu.Unlock()
		}
		return err
	}()
	v.Update()
	return err
}

func callCallback(fn any, e Event) error {
	switch f := fn.(type) {
	case func():
		f()
	case func(string):
		f(e.String())
	case func(bool):
		f(e.Bool())
	case func(float64):
		f(e.Number())
	case func(json.RawMessage):
		f(e.Args)
	case func(Event):
		f(e)
	case func(Event) error:
		return f(e)
	default:
		return errors.New("unsupported callback")
	}
	return nil
}

// ack handles ui.ack.
func (v *View) ack(rev uint64, accepted bool, reason string, retryAfterMs uint64) {
	v.mu.Lock()
	defer v.mu.Unlock()
	if accepted {
		if rev > v.acked {
			v.acked = rev
		}
		for r := range v.tables {
			if r < rev {
				delete(v.tables, r)
			}
		}
		return
	}
	if reason != "" {
		go v.h.Logf(LogWarn, "view %s: revision %d refused: %s", v.id, rev, reason)
	}
	if retryAfterMs > 0 {
		v.notBefore = time.Now().Add(time.Duration(retryAfterMs) * time.Millisecond)
	}
	if rev < v.lastFull {
		return // a newer full render already replaces it
	}
	t := v.tables[rev]
	delete(v.tables, rev)
	v.needFull = true
	if t == nil || t.patch {
		// The host still shows an older tree: send it the whole one.
		v.scheduleLocked()
	}
	// A refused full render waits for the next Update: rendering the same
	// tree again would be refused again.
}

// resync handles ui.resync: the next render is a full one, sent now.
func (v *View) resync() {
	v.mu.Lock()
	defer v.mu.Unlock()
	v.needFull = true
	v.scheduleLocked()
}

func (v *View) setVisible(visible bool) {
	v.mu.Lock()
	changed := v.visible != visible
	v.visible = visible
	if visible && v.dirty {
		v.scheduleLocked()
	}
	fns := append([]func(bool){}, v.onVisibility...)
	v.mu.Unlock()
	if changed {
		for _, fn := range fns {
			v.h.guard("OnVisibility", func() { fn(visible) })
		}
	}
}

func (v *View) close() {
	v.mu.Lock()
	if v.closed {
		v.mu.Unlock()
		return
	}
	v.closed = true
	if v.timer != nil {
		v.timer.Stop()
		v.timer = nil
	}
	v.tables = map[uint64]*revTable{}
	fns := append([]func(){}, v.onClose...)
	v.mu.Unlock()
	v.cancel()
	for _, fn := range fns {
		v.h.guard("OnClose", fn)
	}
	switch c := v.renderer.(type) {
	case interface{ Close() }:
		v.h.guard("Close", c.Close)
	case interface{ Close() error }:
		v.h.guard("Close", func() { _ = c.Close() })
	}
}

// --- host side ---

// View registers the factory of a mode or panel the manifest contributes
// (contributes.modes or contributes.panels, by id). Each time the host
// opens the surface the factory gets a new *View and returns its Renderer;
// the SDK sends the first render right away.
//
//	h.View("dashboard", func(v *socode.View) socode.Renderer {
//		count := 0
//		return socode.RenderFunc(func() *socode.Node {
//			return socode.Stack(nil,
//				socode.Text(fmt.Sprintf("Pressed %d times", count)),
//				socode.Button("Press", func() { count++ }),
//			)
//		})
//	})
//
// A callback that ran re-renders the view by itself; call v.Update after
// changing state from elsewhere.
func (h *Host) View(id string, factory ViewFactory) {
	h.mu.Lock()
	defer h.mu.Unlock()
	h.checkOpen("view", id)
	if factory == nil {
		panic(fmt.Sprintf("socode: view %q has a nil factory", id))
	}
	if _, dup := h.views[id]; dup {
		panic(fmt.Sprintf("socode: view %q registered twice", id))
	}
	h.views[id] = factory
}

type viewOpenParams struct {
	Contribution string          `json:"contribution"`
	View         string          `json:"view"`
	Area         string          `json:"area"`
	State        json.RawMessage `json:"state"`
	Props        json.RawMessage `json:"props"`
	Visible      *bool           `json:"visible"`
}

// openView builds the view for view.open; the caller sends the first render
// once the request is answered.
func (h *Host) openView(p viewOpenParams) (*View, error) {
	h.mu.Lock()
	factory := h.views[p.Contribution]
	h.mu.Unlock()
	if factory == nil {
		return nil, Errorf(CodeUnknownMethod, "the plugin has no view %q", p.Contribution)
	}
	if p.View == "" {
		return nil, NewError(CodeInvalidParams, "view.open: view is empty")
	}
	ctx, cancel := context.WithCancel(h.base)
	v := &View{
		h:            h,
		id:           p.View,
		contribution: p.Contribution,
		area:         p.Area,
		state:        nonNull(p.State),
		props:        nonNull(p.Props),
		ctx:          ctx,
		cancel:       cancel,
		visible:      p.Visible == nil || *p.Visible,
		needFull:     true,
		tables:       map[uint64]*revTable{},
		edits:        map[string]int64{},
	}
	r := factory(v)
	if r == nil {
		cancel()
		return nil, Errorf(CodeActionFailed, "view %q has no renderer", p.Contribution)
	}
	v.renderer = r
	h.ui.mu.Lock()
	old := h.ui.views[p.View]
	h.ui.views[p.View] = v
	h.ui.mu.Unlock()
	if old != nil {
		old.close()
	}
	return v, nil
}

func (h *Host) viewByID(id string) *View {
	h.ui.mu.Lock()
	defer h.ui.mu.Unlock()
	return h.ui.views[id]
}

// uiEvent handles the ui.* and view.* events from the host. It reports
// whether it knew the event.
func (h *Host) uiEvent(m Message) bool {
	switch m.Event {
	case "ui.ack":
		var p struct {
			View         string `json:"view"`
			Rev          uint64 `json:"rev"`
			Accepted     bool   `json:"accepted"`
			Reason       string `json:"reason"`
			RetryAfterMs uint64 `json:"retryAfterMs"`
		}
		if unmarshalParams(m.Payload, &p) == nil {
			if v := h.viewByID(p.View); v != nil {
				v.ack(p.Rev, p.Accepted, p.Reason, p.RetryAfterMs)
			}
		}
	case "ui.resync":
		var p struct {
			View string `json:"view"`
		}
		if unmarshalParams(m.Payload, &p) == nil {
			if v := h.viewByID(p.View); v != nil {
				v.resync()
			}
		}
	case "view.visibility":
		var p struct {
			View    string `json:"view"`
			Visible bool   `json:"visible"`
		}
		if unmarshalParams(m.Payload, &p) == nil {
			if v := h.viewByID(p.View); v != nil {
				go v.setVisible(p.Visible)
			}
		}
	case "view.close":
		var p struct {
			View string `json:"view"`
		}
		if unmarshalParams(m.Payload, &p) == nil {
			h.ui.mu.Lock()
			v := h.ui.views[p.View]
			delete(h.ui.views, p.View)
			h.ui.mu.Unlock()
			if v != nil {
				go v.close()
			}
		}
	case "stream.credit":
		var p struct {
			Stream string `json:"stream"`
			Bytes  int64  `json:"bytes"`
		}
		if unmarshalParams(m.Payload, &p) == nil {
			if s := h.streamByID(p.Stream); s != nil {
				go s.addCredit(p.Bytes)
			}
		}
	case "stream.cancel":
		var p struct {
			Stream string `json:"stream"`
		}
		if unmarshalParams(m.Payload, &p) == nil {
			if s := h.streamByID(p.Stream); s != nil {
				go s.cancelled()
			}
		}
	default:
		return false
	}
	return true
}

// uiHub is the host's view, stream and source state.
type uiHub struct {
	mu      sync.Mutex
	views   map[string]*View
	streams map[string]*Stream
	tables  map[string]*TableSource
	trees   map[string]*TreeSource
}

func newUIHub() *uiHub {
	return &uiHub{
		views:   map[string]*View{},
		streams: map[string]*Stream{},
		tables:  map[string]*TableSource{},
		trees:   map[string]*TreeSource{},
	}
}
