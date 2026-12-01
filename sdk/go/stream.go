package socode

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"fmt"
	"strings"
	"sync"
	"time"
)

// Stream kinds (protocol.md section 8).
const (
	StreamLog   = "log"   // lines for a LogView
	StreamTable = "table" // keyed rows
	StreamBytes = "bytes" // raw output for a Terminal display
)

// Stream end reasons.
const (
	StreamDone  = "done"
	StreamError = "error"
)

const (
	// streamCredit is the credit each stream starts with.
	streamCredit = 1 << 20
	// streamBuffer is the most a stream keeps waiting for credit before
	// it drops the oldest lines or bytes.
	streamBuffer = 1 << 20
	// streamChunk is the most one stream.data carries.
	streamChunk = 256 << 10
	// maxLineBytes is where the host cuts a line.
	maxLineBytes = 16 << 10
)

// StreamOptions describe a stream to open.
type StreamOptions struct {
	Kind     string `json:"kind"`               // StreamLog (the default), StreamTable or StreamBytes
	Title    string `json:"title,omitempty"`    // shown by the host
	Capacity int    `json:"capacity,omitempty"` // ring size in lines or rows (host default 100 000)
}

// LogLine is one line of a log stream.
type LogLine struct {
	Text  string `json:"text"`
	Level string `json:"level,omitempty"` // "debug", "info", "warn", "error"
	TS    string `json:"ts,omitempty"`    // ISO 8601
}

// Stream sends continuous data the host draws outside the tree: log lines
// for a LogView, rows, or bytes for a Terminal (protocol.md section 8).
// Writes are batched for 16 ms and sent in order; when the host has not
// returned enough credit the stream buffers up to 1 MiB, then drops the
// oldest lines (with a "... N lines dropped" marker) or bytes. Table rows
// are kept by key, so they are never dropped. Methods are safe from any
// goroutine; writes after End or a cancel are ignored.
type Stream struct {
	h      *Host
	id     string
	kind   string
	ctx    context.Context
	cancel context.CancelFunc

	mu        sync.Mutex
	seq       uint64
	credit    int64
	maxBuffer int
	timer     *time.Timer
	done      bool

	lines     []json.RawMessage
	lineBytes int
	dropped   int

	rowOrder []string
	rows     map[string]json.RawMessage

	data         []byte
	droppedBytes int

	onCancel []func()
}

// OpenStream opens a stream (stream.open). Name its ID in a LogView,
// Table or Terminal prop to show it. ctx bounds the request only; the
// stream lives until End, a cancel, or the plugin stopping.
func (h *Host) OpenStream(ctx context.Context, opts StreamOptions) (*Stream, error) {
	if opts.Kind == "" {
		opts.Kind = StreamLog
	}
	var res struct {
		Stream string `json:"stream"`
	}
	if err := h.Call(ctx, "stream.open", opts, &res); err != nil {
		return nil, err
	}
	if res.Stream == "" {
		return nil, NewError(CodeActionFailed, "stream.open answered without a stream id")
	}
	sctx, cancel := context.WithCancel(h.base)
	s := &Stream{
		h:         h,
		id:        res.Stream,
		kind:      opts.Kind,
		ctx:       sctx,
		cancel:    cancel,
		credit:    streamCredit,
		maxBuffer: streamBuffer,
		rows:      map[string]json.RawMessage{},
	}
	h.ui.mu.Lock()
	h.ui.streams[s.id] = s
	h.ui.mu.Unlock()
	return s, nil
}

func (h *Host) streamByID(id string) *Stream {
	h.ui.mu.Lock()
	defer h.ui.mu.Unlock()
	return h.ui.streams[id]
}

// ID is the stream's id, for a LogView's "stream" prop.
func (s *Stream) ID() string { return s.id }

// Kind is the stream's kind.
func (s *Stream) Kind() string { return s.kind }

// Context ends when the stream ends, is cancelled, or the plugin stops:
// stop producing then.
func (s *Stream) Context() context.Context { return s.ctx }

// OnCancel registers fn to run when the host cancels the stream (nobody
// views it any more).
func (s *Stream) OnCancel(fn func()) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.onCancel = append(s.onCancel, fn)
}

// WriteLines appends plain lines to a log stream.
func (s *Stream) WriteLines(lines ...string) {
	out := make([]LogLine, len(lines))
	for i, l := range lines {
		out[i] = LogLine{Text: l}
	}
	s.WriteLog(out...)
}

// WriteLog appends lines with a level or timestamp to a log stream.
func (s *Stream) WriteLog(lines ...LogLine) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.done {
		return
	}
	for _, l := range lines {
		l.Text = truncateUTF8(l.Text, maxLineBytes)
		raw, err := json.Marshal(l)
		if err != nil {
			continue
		}
		s.lines = append(s.lines, raw)
		s.lineBytes += len(raw) + 1
	}
	for s.lineBytes > s.maxBuffer && len(s.lines) > 1 {
		s.lineBytes -= len(s.lines[0]) + 1
		s.lines = s.lines[1:]
		s.dropped++
	}
	s.scheduleLocked()
}

// Upsert sets the cells of the row key in a table stream.
func (s *Stream) Upsert(key string, cells map[string]any) {
	raw, err := json.Marshal(struct {
		Op    string         `json:"op"`
		Key   string         `json:"key"`
		Cells map[string]any `json:"cells"`
	}{"upsert", key, cells})
	if err != nil {
		return
	}
	s.rowOp(key, raw)
}

// Remove removes rows of a table stream.
func (s *Stream) Remove(keys ...string) {
	for _, key := range keys {
		raw, _ := json.Marshal(struct {
			Op  string `json:"op"`
			Key string `json:"key"`
		}{"remove", key})
		s.rowOp(key, raw)
	}
}

func (s *Stream) rowOp(key string, raw json.RawMessage) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.done {
		return
	}
	if _, pending := s.rows[key]; !pending {
		s.rowOrder = append(s.rowOrder, key)
	}
	s.rows[key] = raw
	s.scheduleLocked()
}

// Bytes appends raw output to a bytes stream.
func (s *Stream) Bytes(data []byte) {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.done || len(data) == 0 {
		return
	}
	s.data = append(s.data, data...)
	if over := len(s.data) - s.maxBuffer; over > 0 {
		s.data = append(s.data[:0], s.data[over:]...)
		s.droppedBytes += over
	}
	s.scheduleLocked()
}

// Write makes a stream an io.Writer: a bytes stream takes p as is, a log
// stream splits it into lines (a final newline ends the last one).
func (s *Stream) Write(p []byte) (int, error) {
	if s.kind == StreamLog {
		text := strings.TrimSuffix(string(p), "\n")
		s.WriteLines(strings.Split(text, "\n")...)
	} else {
		s.Bytes(p)
	}
	return len(p), nil
}

// End sends what is buffered (credit or not) and ends the stream with
// reason StreamDone or StreamError. The host keeps showing its data.
func (s *Stream) End(reason string) {
	s.end(reason, "")
}

// Fail ends the stream with StreamError and err's text.
func (s *Stream) Fail(err error) {
	msg := ""
	if err != nil {
		msg = err.Error()
	}
	s.end(StreamError, msg)
}

func (s *Stream) end(reason, message string) {
	if reason == "" {
		reason = StreamDone
	}
	s.mu.Lock()
	if s.done {
		s.mu.Unlock()
		return
	}
	s.done = true
	if s.timer != nil {
		s.timer.Stop()
		s.timer = nil
	}
	for s.pendingLocked() {
		if !s.sendLocked(true) {
			break
		}
	}
	_ = s.h.sendEvent("stream.end", struct {
		Stream  string `json:"stream"`
		Reason  string `json:"reason"`
		Message string `json:"message,omitempty"`
	}{s.id, reason, message})
	s.mu.Unlock()
	s.forget()
}

// Discard tells the host to drop the stream (stream.cancel from the
// plugin) and stops it.
func (s *Stream) Discard() {
	s.mu.Lock()
	if s.done {
		s.mu.Unlock()
		return
	}
	s.done = true
	s.clearLocked()
	s.mu.Unlock()
	_ = s.h.sendEvent("stream.cancel", struct {
		Stream string `json:"stream"`
	}{s.id})
	s.forget()
}

func (s *Stream) forget() {
	s.cancel()
	s.h.ui.mu.Lock()
	if s.h.ui.streams[s.id] == s {
		delete(s.h.ui.streams, s.id)
	}
	s.h.ui.mu.Unlock()
}

// cancelled handles stream.cancel from the host.
func (s *Stream) cancelled() {
	s.mu.Lock()
	if s.done {
		s.mu.Unlock()
		return
	}
	s.done = true
	s.clearLocked()
	fns := append([]func(){}, s.onCancel...)
	s.mu.Unlock()
	s.forget()
	for _, fn := range fns {
		s.h.guard("OnCancel", fn)
	}
}

func (s *Stream) clearLocked() {
	if s.timer != nil {
		s.timer.Stop()
		s.timer = nil
	}
	s.lines, s.lineBytes, s.dropped = nil, 0, 0
	s.rowOrder, s.rows = nil, map[string]json.RawMessage{}
	s.data, s.droppedBytes = nil, 0
}

func (s *Stream) addCredit(n int64) {
	s.mu.Lock()
	defer s.mu.Unlock()
	s.credit += n
	if !s.done && s.pendingLocked() {
		s.scheduleLocked()
	}
}

func (s *Stream) pendingLocked() bool {
	return len(s.lines) > 0 || s.dropped > 0 || len(s.rowOrder) > 0 || len(s.data) > 0
}

func (s *Stream) scheduleLocked() {
	if s.timer != nil || s.credit <= 0 {
		return
	}
	s.timer = time.AfterFunc(renderInterval, s.flush)
}

func (s *Stream) flush() {
	select {
	case <-s.h.ready:
	case <-s.h.done:
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.timer = nil
	if s.done {
		return
	}
	for s.pendingLocked() && s.credit > 0 {
		if !s.sendLocked(false) {
			break
		}
	}
	// What did not fit waits for the next credit.
}

// sendLocked sends one stream.data with as much as fits in the credit
// (all of it, in 256 KiB pieces, when force is set). It reports whether it
// sent anything.
func (s *Stream) sendLocked(force bool) bool {
	budget := int64(streamChunk)
	if !force && s.credit < budget {
		budget = s.credit
	}
	const overhead = 64
	size := int64(overhead + len(s.id))
	var payload map[string]any
	switch {
	case len(s.lines) > 0 || s.dropped > 0:
		var batch []json.RawMessage
		if s.dropped > 0 {
			marker, _ := json.Marshal(LogLine{Text: fmt.Sprintf("... %d lines dropped", s.dropped), Level: "warn"})
			batch = append(batch, marker)
			size += int64(len(marker) + 1)
		}
		n := 0
		for n < len(s.lines) {
			l := int64(len(s.lines[n]) + 1)
			if size+l > budget {
				break
			}
			size += l
			n++
		}
		if n == 0 && len(batch) == 0 {
			return false
		}
		batch = append(batch, s.lines[:n]...)
		s.lines = s.lines[n:]
		for _, l := range batch[len(batch)-n:] {
			s.lineBytes -= len(l) + 1
		}
		s.dropped = 0
		payload = map[string]any{"lines": batch}
	case len(s.rowOrder) > 0:
		var batch []json.RawMessage
		n := 0
		for n < len(s.rowOrder) {
			op := s.rows[s.rowOrder[n]]
			l := int64(len(op) + 1)
			if size+l > budget {
				break
			}
			size += l
			batch = append(batch, op)
			n++
		}
		if n == 0 {
			return false
		}
		for _, k := range s.rowOrder[:n] {
			delete(s.rows, k)
		}
		s.rowOrder = s.rowOrder[n:]
		payload = map[string]any{"ops": batch}
	case len(s.data) > 0:
		room := (budget - size) / 4 * 3
		if room <= 0 {
			return false
		}
		n := len(s.data)
		if int64(n) > room {
			n = int(room)
		}
		chunk := base64.StdEncoding.EncodeToString(s.data[:n])
		s.data = s.data[n:]
		size += int64(len(chunk))
		payload = map[string]any{"data": chunk}
	default:
		return false
	}
	s.seq++
	payload["stream"] = s.id
	payload["seq"] = s.seq
	s.credit -= size
	if err := s.h.sendEvent("stream.data", payload); err != nil {
		fmt.Fprintf(s.h.stderr, "socode: stream %s: %v\n", s.id, err)
		return false
	}
	return true
}
