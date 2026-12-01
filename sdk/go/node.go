package socode

import (
	"fmt"
	"maps"
)

// P is a node's props: plain JSON values, plus functions, which become
// callbacks (see View). The prop "key" sets the node's key.
type P map[string]any

// Node is one element of a view's tree (ui.md section 3): a component of
// the catalog, its props and its children (nodes, or strings for text
// components). Build nodes with N or the helpers (Stack, Text, Button, ...);
// a Renderer returns the root.
type Node struct {
	Type     string
	Key      string
	Props    P
	Children []any // *Node or string
}

// N builds a node of any catalog component. children may be *Node, string,
// []*Node, []string or []any; nil entries are skipped, other values become
// text with fmt.Sprint. A "key" prop is taken as the node's key.
//
//	socode.N("Button", socode.P{"key": "merge", "label": "Merge", "onPress": merge})
func N(typ string, props P, children ...any) *Node {
	n := &Node{Type: typ}
	if len(props) > 0 {
		n.Props = make(P, len(props))
		for k, v := range props {
			if k == "key" {
				if s, ok := v.(string); ok {
					n.Key = s
					continue
				}
			}
			n.Props[k] = v
		}
	}
	n.Children = flattenChildren(nil, children)
	return n
}

func flattenChildren(out []any, children []any) []any {
	for _, c := range children {
		switch c := c.(type) {
		case nil:
		case *Node:
			if c != nil {
				out = append(out, c)
			}
		case string:
			out = append(out, c)
		case []*Node:
			for _, n := range c {
				if n != nil {
					out = append(out, n)
				}
			}
		case []string:
			for _, s := range c {
				out = append(out, s)
			}
		case []any:
			out = flattenChildren(out, c)
		default:
			out = append(out, fmt.Sprint(c))
		}
	}
	return out
}

// WithKey sets the node's key and returns the node. Keys make patches
// small and keep callbacks, focus and scroll with a node when its siblings
// change; sibling keys must be unique.
func (n *Node) WithKey(key string) *Node {
	n.Key = key
	return n
}

// With merges props into the node's props and returns the node.
func (n *Node) With(props P) *Node {
	for k, v := range props {
		if k == "key" {
			if s, ok := v.(string); ok {
				n.Key = s
				continue
			}
		}
		if n.Props == nil {
			n.Props = P{}
		}
		n.Props[k] = v
	}
	return n
}

// Add appends children and returns the node.
func (n *Node) Add(children ...any) *Node {
	n.Children = flattenChildren(n.Children, children)
	return n
}

// If returns n when cond holds and nil otherwise; nil children are skipped.
func If(cond bool, n *Node) *Node {
	if cond {
		return n
	}
	return nil
}

func merged(base P, extra []P) P {
	out := make(P, len(base))
	for _, p := range extra {
		maps.Copy(out, p)
	}
	// base wins over extra only where extra did not set a value.
	for k, v := range base {
		if _, set := out[k]; !set {
			out[k] = v
		}
	}
	return out
}

func setCallback(p P, name string, fn any) {
	if fn != nil {
		p[name] = fn
	}
}

// --- typed helpers for common components (ui.md section 7) ---

// Column is a Table column.
type Column struct {
	ID       string `json:"id"`
	Title    string `json:"title,omitempty"`
	Width    any    `json:"width,omitempty"` // pixels, "40%", "fill" or "auto"
	Kind     string `json:"kind,omitempty"`  // "badge", "relativeTime", ...
	Align    string `json:"align,omitempty"`
	Sortable bool   `json:"sortable,omitempty"`
}

// Option is one choice of a Select or Radio.
type Option struct {
	Value string `json:"value"`
	Label string `json:"label"`
	Icon  string `json:"icon,omitempty"`
}

// KV is one row of a KeyValue.
type KV struct {
	Key   string `json:"key"`
	Value string `json:"value"`
	Tone  string `json:"tone,omitempty"`
	Mono  bool   `json:"mono,omitempty"`
}

// Stack lays children out vertically.
func Stack(props P, children ...any) *Node { return N("Stack", props, children...) }

// Row lays children out horizontally.
func Row(props P, children ...any) *Node { return N("Row", props, children...) }

// Text is a run of text.
func Text(text string, props ...P) *Node { return N("Text", merged(nil, props), text) }

// Heading is a title of level 1 to 3.
func Heading(level int, text string) *Node { return N("Heading", P{"level": level}, text) }

// Badge is a small tinted label; tone may be "".
func Badge(text, tone string) *Node {
	p := P{}
	if tone != "" {
		p["tone"] = tone
	}
	return N("Badge", p, text)
}

// Button is a push button; onPress is a callback (func(), func(Event), ...)
// or nil.
func Button(label string, onPress any, props ...P) *Node {
	p := merged(P{"label": label}, props)
	setCallback(p, "onPress", onPress)
	return N("Button", p)
}

// Input is a one-line text field. The host owns its value while the user
// types (ui.md section 6); onChange (func(string), ...) hears each change.
func Input(value string, onChange any, props ...P) *Node {
	p := merged(P{"value": value}, props)
	setCallback(p, "onChange", onChange)
	return N("Input", p)
}

// Switch is an on/off toggle; onChange is typically func(bool).
func Switch(label string, checked bool, onChange any, props ...P) *Node {
	p := merged(P{"label": label, "checked": checked}, props)
	setCallback(p, "onChange", onChange)
	return N("Switch", p)
}

// Select is a drop-down; onChange is typically func(string).
func Select(value string, options []Option, onChange any, props ...P) *Node {
	if options == nil {
		options = []Option{}
	}
	p := merged(P{"value": value, "options": options}, props)
	setCallback(p, "onChange", onChange)
	return N("Select", p)
}

// Tabs holds Tab children; value is the selected tab's id and onChange
// (func(string)) hears the user's choice.
func Tabs(value string, onChange any, tabs ...*Node) *Node {
	p := P{"value": value}
	setCallback(p, "onChange", onChange)
	n := N("Tabs", p)
	for _, t := range tabs {
		if t != nil {
			n.Children = append(n.Children, t)
		}
	}
	return n
}

// Tab is one page of Tabs, keyed by its id.
func Tab(id, title string, children ...any) *Node {
	return N("Tab", P{"key": id, "id": id, "title": title}, children...)
}

// KeyValue is a list of labelled values.
func KeyValue(items ...KV) *Node {
	if items == nil {
		items = []KV{}
	}
	return N("KeyValue", P{"items": items})
}

// Callout is a tinted box with a title and inline content.
func Callout(tone, title string, children ...any) *Node {
	p := P{}
	if tone != "" {
		p["tone"] = tone
	}
	if title != "" {
		p["title"] = title
	}
	return N("Callout", p, children...)
}

// EmptyState fills a view that has nothing to show; actions are inline
// controls (buttons).
func EmptyState(icon, title, description string, actions ...any) *Node {
	p := P{"title": title}
	if icon != "" {
		p["icon"] = icon
	}
	if description != "" {
		p["description"] = description
	}
	return N("EmptyState", p, actions...)
}

// List holds ListItem children.
func List(props P, items ...*Node) *Node {
	n := N("List", props)
	for _, it := range items {
		if it != nil {
			n.Children = append(n.Children, it)
		}
	}
	return n
}

// ListItem is one row of a List, with its key.
func ListItem(key, title string, props ...P) *Node {
	p := merged(P{"title": title}, props)
	n := N("ListItem", p)
	n.Key = key
	return n
}

// Table shows the rows of a table source (Host.Table) with the columns.
func Table(source string, columns []Column, props ...P) *Node {
	if columns == nil {
		columns = []Column{}
	}
	return N("Table", merged(P{"source": source, "columns": columns}, props))
}

// LogView shows the lines of a log stream (Host.OpenStream).
func LogView(stream string, props ...P) *Node {
	return N("LogView", merged(P{"stream": stream}, props))
}
