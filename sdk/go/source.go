package socode

import (
	"encoding/json"
	"fmt"
	"sync"
	"time"
)

// sourceChunk is the most one table.patch or tree.patch carries.
const sourceChunk = 256 << 10

// Cell is a table cell with a tone, icon or monospace text; a plain cell is
// a string or a number.
type Cell struct {
	Text string `json:"text"`
	Tone string `json:"tone,omitempty"`
	Icon string `json:"icon,omitempty"`
	Mono bool   `json:"mono,omitempty"`
}

// TableRow is one row of a table source: cells by column id (string,
// number or Cell).
type TableRow struct {
	Key   string         `json:"key"`
	Cells map[string]any `json:"cells"`
}

// TreeItem is one item of a tree source. Parent "" is a root item.
type TreeItem struct {
	Key         string
	Parent      string
	Label       string
	Icon        string
	Tone        string
	Badge       *Cell
	Trailing    string
	HasChildren bool
	Expanded    bool
}

// MarshalJSON writes the item as tree.patch expects it (a root's parent is
// null).
func (t TreeItem) MarshalJSON() ([]byte, error) {
	var parent *string
	if t.Parent != "" {
		parent = &t.Parent
	}
	return json.Marshal(struct {
		Key         string  `json:"key"`
		Parent      *string `json:"parent"`
		Label       string  `json:"label"`
		Icon        string  `json:"icon,omitempty"`
		Tone        string  `json:"tone,omitempty"`
		Badge       *Cell   `json:"badge,omitempty"`
		Trailing    string  `json:"trailing,omitempty"`
		HasChildren bool    `json:"hasChildren,omitempty"`
		Expanded    bool    `json:"expanded,omitempty"`
	}{t.Key, parent, t.Label, t.Icon, t.Tone, t.Badge, t.Trailing, t.HasChildren, t.Expanded})
}

// source batches the operations of a table or tree source for 16 ms and
// sends them as one table.patch or tree.patch (ui.md section 8).
type source struct {
	h     *Host
	name  string
	event string // "table.patch" or "tree.patch"
	field string // "rows" or "items"

	mu    sync.Mutex
	ops   []sourceOp
	timer *time.Timer
}

type sourceOp struct {
	op    string // "upsert", "remove", "clear"
	items []json.RawMessage
	keys  []string
}

func (s *source) upsert(items []json.RawMessage) {
	if len(items) == 0 {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if n := len(s.ops); n > 0 && s.ops[n-1].op == "upsert" {
		s.ops[n-1].items = append(s.ops[n-1].items, items...)
	} else {
		s.ops = append(s.ops, sourceOp{op: "upsert", items: items})
	}
	s.scheduleLocked()
}

func (s *source) remove(keys []string) {
	if len(keys) == 0 {
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if n := len(s.ops); n > 0 && s.ops[n-1].op == "remove" {
		s.ops[n-1].keys = append(s.ops[n-1].keys, keys...)
	} else {
		s.ops = append(s.ops, sourceOp{op: "remove", keys: append([]string(nil), keys...)})
	}
	s.scheduleLocked()
}

func (s *source) clear() {
	s.mu.Lock()
	defer s.mu.Unlock()
	// Whatever was pending is cleared anyway.
	s.ops = []sourceOp{{op: "clear"}}
	s.scheduleLocked()
}

func (s *source) scheduleLocked() {
	if s.timer == nil {
		s.timer = time.AfterFunc(renderInterval, s.flush)
	}
}

func (s *source) flush() {
	select {
	case <-s.h.ready:
	case <-s.h.done:
		return
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	s.timer = nil
	ops := s.ops
	s.ops = nil

	var batch []map[string]any
	size := 0
	send := func() {
		if len(batch) == 0 {
			return
		}
		if err := s.h.sendEvent(s.event, map[string]any{"source": s.name, "ops": batch}); err != nil {
			fmt.Fprintf(s.h.stderr, "socode: %s %s: %v\n", s.event, s.name, err)
		}
		batch, size = nil, 0
	}
	for _, op := range ops {
		switch op.op {
		case "clear":
			batch = append(batch, map[string]any{"op": "clear"})
			size += 16
		case "remove":
			batch = append(batch, map[string]any{"op": "remove", "keys": op.keys})
			for _, k := range op.keys {
				size += len(k) + 3
			}
		case "upsert":
			var chunk []json.RawMessage
			for _, it := range op.items {
				if size+len(it) > sourceChunk && (len(chunk) > 0 || len(batch) > 0) {
					if len(chunk) > 0 {
						batch = append(batch, map[string]any{"op": "upsert", s.field: chunk})
					}
					send()
					chunk = nil
				}
				chunk = append(chunk, it)
				size += len(it) + 1
			}
			if len(chunk) > 0 {
				batch = append(batch, map[string]any{"op": "upsert", s.field: chunk})
			}
		}
		if size > sourceChunk {
			send()
		}
	}
	send()
}

// TableSource holds the rows of a Table component's source; rows travel
// apart from the tree in table.patch, batched for 16 ms. Get one with
// Host.Table; it may be filled before any view shows it, even from setup
// (sending starts once init is answered).
type TableSource struct{ s *source }

// Table returns the table source called name (the "source" prop of a
// Table). Calls with the same name return the same source.
func (h *Host) Table(name string) *TableSource {
	h.ui.mu.Lock()
	defer h.ui.mu.Unlock()
	if t := h.ui.tables[name]; t != nil {
		return t
	}
	t := &TableSource{s: &source{h: h, name: name, event: "table.patch", field: "rows"}}
	h.ui.tables[name] = t
	return t
}

// Name is the source's name.
func (t *TableSource) Name() string { return t.s.name }

// Upsert adds rows or replaces them by key.
func (t *TableSource) Upsert(rows ...TableRow) {
	items := make([]json.RawMessage, 0, len(rows))
	for _, r := range rows {
		if r.Cells == nil {
			r.Cells = map[string]any{}
		}
		raw, err := json.Marshal(r)
		if err != nil {
			fmt.Fprintf(t.s.h.stderr, "socode: table %s row %q: %v\n", t.s.name, r.Key, err)
			continue
		}
		items = append(items, raw)
	}
	t.s.upsert(items)
}

// Remove removes rows by key.
func (t *TableSource) Remove(keys ...string) { t.s.remove(keys) }

// Clear removes every row.
func (t *TableSource) Clear() { t.s.clear() }

// TreeSource holds the items of a Tree component's source, sent with
// tree.patch like TableSource's rows.
type TreeSource struct{ s *source }

// Tree returns the tree source called name.
func (h *Host) Tree(name string) *TreeSource {
	h.ui.mu.Lock()
	defer h.ui.mu.Unlock()
	if t := h.ui.trees[name]; t != nil {
		return t
	}
	t := &TreeSource{s: &source{h: h, name: name, event: "tree.patch", field: "items"}}
	h.ui.trees[name] = t
	return t
}

// Name is the source's name.
func (t *TreeSource) Name() string { return t.s.name }

// Upsert adds items or replaces them by key (also to answer onExpand with
// a parent's children).
func (t *TreeSource) Upsert(items ...TreeItem) {
	raws := make([]json.RawMessage, 0, len(items))
	for _, it := range items {
		raw, err := json.Marshal(it)
		if err != nil {
			continue
		}
		raws = append(raws, raw)
	}
	t.s.upsert(raws)
}

// Remove removes items by key.
func (t *TreeSource) Remove(keys ...string) { t.s.remove(keys) }

// Clear removes every item.
func (t *TreeSource) Clear() { t.s.clear() }
