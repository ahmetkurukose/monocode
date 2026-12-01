package socode

import (
	"bytes"
	"encoding/json"
	"fmt"
	"hash/fnv"
	"reflect"
	"sort"
	"strconv"
)

// Limits the host enforces on trees (ui.md section 11), checked here first
// so a plugin gets a clear ui.error instead of a refused revision.
const (
	maxTreeNodes = 5000
	maxTreeDepth = 64
	maxTreeBytes = 512 << 10
)

// wireNode is a node as sent: props already encoded (callbacks as
// {"$cb": id}, $edit stamps added), so two trees compare by bytes.
type wireNode struct {
	typ      string
	key      string // the effective key: the author's, or "#<index>"
	explicit bool   // key was given by the author (or is the root's)
	props    map[string]json.RawMessage
	children []wireChild
}

type wireChild struct {
	node *wireNode
	text string
}

func (n *wireNode) MarshalJSON() ([]byte, error) {
	var b bytes.Buffer
	b.WriteString(`{"type":`)
	t, _ := json.Marshal(n.typ)
	b.Write(t)
	if n.explicit {
		b.WriteString(`,"key":`)
		k, _ := json.Marshal(n.key)
		b.Write(k)
	}
	if len(n.props) > 0 {
		b.WriteString(`,"props":`)
		p, err := json.Marshal(n.props) // map keys are sorted
		if err != nil {
			return nil, err
		}
		b.Write(p)
	}
	if len(n.children) > 0 {
		b.WriteString(`,"children":[`)
		for i, c := range n.children {
			if i > 0 {
				b.WriteByte(',')
			}
			var raw []byte
			var err error
			if c.node != nil {
				raw, err = c.node.MarshalJSON()
			} else {
				raw, err = json.Marshal(c.text)
			}
			if err != nil {
				return nil, err
			}
			b.Write(raw)
		}
		b.WriteByte(']')
	}
	b.WriteByte('}')
	return b.Bytes(), nil
}

func (n *wireNode) hasText() bool {
	for _, c := range n.children {
		if c.node == nil {
			return true
		}
	}
	return false
}

// callback is one function found in a tree.
type callback struct {
	fn   any
	path string
	prop string
}

// encoder turns a *Node tree into wire nodes and collects its callbacks.
type encoder struct {
	cbs   map[string]*callback
	edits map[string]int64 // control path -> last edit processed
	seen  map[string]bool  // paths of stamped controls present in the tree
	nodes int
}

func newEncoder(edits map[string]int64) *encoder {
	return &encoder{cbs: map[string]*callback{}, edits: edits, seen: map[string]bool{}}
}

func (e *encoder) root(n *Node) (*wireNode, error) {
	if n == nil {
		return nil, fmt.Errorf("the render returned no tree")
	}
	key := n.Key
	if key == "" {
		key = "root"
	}
	return e.node(n, key, key, true, 1)
}

func (e *encoder) node(n *Node, key, path string, explicit bool, depth int) (*wireNode, error) {
	e.nodes++
	if e.nodes > maxTreeNodes {
		return nil, fmt.Errorf("the tree has more than %d nodes", maxTreeNodes)
	}
	if depth > maxTreeDepth {
		return nil, fmt.Errorf("the tree is deeper than %d levels (at %s)", maxTreeDepth, path)
	}
	if n.Type == "" {
		return nil, fmt.Errorf("a node without a type at %s", path)
	}
	w := &wireNode{typ: n.Type, key: key, explicit: explicit}
	if len(n.Props) > 0 {
		w.props = make(map[string]json.RawMessage, len(n.Props))
		for name, value := range n.Props {
			if value == nil {
				continue
			}
			if isFunc(value) {
				if reflect.ValueOf(value).IsNil() {
					continue
				}
				if !isCallback(value) {
					return nil, fmt.Errorf("prop %s at %s is a %T; callbacks are func(), func(string), func(bool), func(float64), func(json.RawMessage), func(Event) or func(Event) error", name, path, value)
				}
				id := e.addCallback(path, name, value)
				w.props[name] = json.RawMessage(`{"$cb":` + strconv.Quote(id) + `}`)
				continue
			}
			raw, err := json.Marshal(value)
			if err != nil {
				return nil, fmt.Errorf("prop %s at %s: %v", name, path, err)
			}
			w.props[name] = raw
		}
	}
	if edit, ok := e.edits[path]; ok {
		if w.props == nil {
			w.props = map[string]json.RawMessage{}
		}
		w.props["$edit"] = json.RawMessage(strconv.FormatInt(edit, 10))
		e.seen[path] = true
	}
	if len(n.Children) > 0 {
		w.children = make([]wireChild, 0, len(n.Children))
		keys := map[string]bool{}
		for i, c := range n.Children {
			switch c := c.(type) {
			case string:
				w.children = append(w.children, wireChild{text: c})
			case *Node:
				if c == nil {
					continue
				}
				ck, cexplicit := c.Key, true
				if ck == "" {
					ck, cexplicit = "#"+strconv.Itoa(i), false
				}
				if keys[ck] {
					return nil, fmt.Errorf("two children of %s have the key %q", path, ck)
				}
				keys[ck] = true
				child, err := e.node(c, ck, path+"/"+ck, cexplicit, depth+1)
				if err != nil {
					return nil, err
				}
				w.children = append(w.children, wireChild{node: child})
			default:
				return nil, fmt.Errorf("a child of %s is a %T", path, c)
			}
		}
	}
	return w, nil
}

// addCallback gives fn the id of path|prop: the same across renders while
// the node keeps its path.
func (e *encoder) addCallback(path, prop string, fn any) string {
	h := fnv.New64a()
	h.Write([]byte(path + "|" + prop))
	base := "c" + strconv.FormatUint(h.Sum64(), 36)
	id := base
	for n := 1; ; n++ {
		existing, taken := e.cbs[id]
		if !taken || (existing.path == path && existing.prop == prop) {
			break
		}
		id = base + "-" + strconv.Itoa(n)
	}
	e.cbs[id] = &callback{fn: fn, path: path, prop: prop}
	return id
}

func isFunc(v any) bool {
	return reflect.TypeOf(v).Kind() == reflect.Func
}

func isCallback(v any) bool {
	switch v.(type) {
	case func(), func(string), func(bool), func(float64), func(json.RawMessage), func(Event), func(Event) error:
		return true
	}
	return false
}

// --- diff ---

// patchOp is one ui.patch operation (ui.md section 5).
type patchOp map[string]any

// diffTrees returns the operations that turn old into new. ok is false
// when only a full render can do it (the root changed key).
func diffTrees(old, new *wireNode) (ops []patchOp, ok bool) {
	if old.key != new.key {
		return nil, false
	}
	diffNode(old, new, old.key, &ops)
	return ops, true
}

func diffNode(old, new *wireNode, path string, ops *[]patchOp) {
	if old.typ != new.typ || !childrenPatchable(old, new) {
		*ops = append(*ops, patchOp{"op": "replace", "path": path, "node": new})
		return
	}
	set := map[string]json.RawMessage{}
	var unset []string
	for name, v := range new.props {
		if ov, ok := old.props[name]; !ok || !bytes.Equal(ov, v) {
			set[name] = v
		}
	}
	for name := range old.props {
		if _, ok := new.props[name]; !ok {
			unset = append(unset, name)
		}
	}
	if len(set) > 0 || len(unset) > 0 {
		op := patchOp{"op": "props", "path": path}
		if len(set) > 0 {
			op["set"] = set
		}
		if len(unset) > 0 {
			sort.Strings(unset)
			op["unset"] = unset
		}
		*ops = append(*ops, op)
	}
	if hasSameKeys(old, new) {
		for i, c := range new.children {
			if c.node != nil {
				diffNode(old.children[i].node, c.node, path+"/"+c.node.key, ops)
			}
		}
		return
	}

	// Every child is keyed by its author: remove, insert and move.
	newKeys := make(map[string]*wireNode, len(new.children))
	for _, c := range new.children {
		newKeys[c.node.key] = c.node
	}
	oldKeys := make(map[string]*wireNode, len(old.children))
	cur := make([]string, 0, len(old.children))
	for _, c := range old.children {
		oldKeys[c.node.key] = c.node
		if newKeys[c.node.key] == nil {
			*ops = append(*ops, patchOp{"op": "remove", "path": path + "/" + c.node.key})
		} else {
			cur = append(cur, c.node.key)
		}
	}
	for i, c := range new.children {
		k := c.node.key
		if oldKeys[k] == nil {
			*ops = append(*ops, patchOp{"op": "insert", "parent": path, "index": i, "node": c.node})
			cur = insertAt(cur, i, k)
			continue
		}
		if cur[i] != k {
			*ops = append(*ops, patchOp{"op": "move", "path": path + "/" + k, "parent": path, "index": i})
			cur = insertAt(removeKey(cur, k), i, k)
		}
	}
	for _, c := range new.children {
		if o := oldKeys[c.node.key]; o != nil {
			diffNode(o, c.node, path+"/"+c.node.key, ops)
		}
	}
}

// childrenPatchable reports whether old's children can be patched into
// new's: text children only by replacing the parent, and children keyed by
// their index only when the key lists match.
func childrenPatchable(old, new *wireNode) bool {
	if old.hasText() || new.hasText() {
		return textChildrenEqual(old, new)
	}
	if hasSameKeys(old, new) {
		return true
	}
	for _, c := range old.children {
		if !c.node.explicit {
			return false
		}
	}
	for _, c := range new.children {
		if !c.node.explicit {
			return false
		}
	}
	return true
}

func textChildrenEqual(old, new *wireNode) bool {
	if len(old.children) != len(new.children) {
		return false
	}
	for i := range old.children {
		a, b := old.children[i], new.children[i]
		if (a.node == nil) != (b.node == nil) {
			return false
		}
		if a.node == nil {
			if a.text != b.text {
				return false
			}
		} else if a.node.key != b.node.key {
			return false
		}
	}
	return true
}

func hasSameKeys(old, new *wireNode) bool {
	if len(old.children) != len(new.children) {
		return false
	}
	for i := range old.children {
		a, b := old.children[i].node, new.children[i].node
		if (a == nil) != (b == nil) {
			return false
		}
		if a != nil && a.key != b.key {
			return false
		}
	}
	return true
}

func insertAt(list []string, i int, k string) []string {
	list = append(list, "")
	copy(list[i+1:], list[i:])
	list[i] = k
	return list
}

func removeKey(list []string, k string) []string {
	for i, x := range list {
		if x == k {
			return append(list[:i], list[i+1:]...)
		}
	}
	return list
}
