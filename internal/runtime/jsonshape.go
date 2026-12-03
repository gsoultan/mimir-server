// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server, a server that trains, serves and manages mimir models,
// created and owned by Gembit Soultan Shirazi.
// It is free to use for personal and other noncommercial purposes, for
// nonprofits, and for companies with fewer than 100 people and under
// 1,000,000 USD in yearly revenue, under the PolyForm Noncommercial and
// PolyForm Small Business licenses. Any other use needs a commercial
// license from Gembit Soultan Shirazi. See the LICENSE and LICENSING.md files
// at the root of this repository.

package runtime

import (
	"bytes"
	"encoding/json"
	"fmt"
	"math"
	"math/rand/v2"
	"slices"
	"sort"
	"strings"
)

// A JSONShape is the shape a language model's answer must take: a JSON
// object, and optionally one that a JSON Schema describes. While the
// model writes, each token it may pick next is checked against the shape
// and those that would break it are left out, so the answer is always
// valid JSON of that shape, which an app can read without hoping.
//
// It covers the schemas apps send for structured answers, as OpenAI's
// structured outputs do: type (one or a list), properties, required,
// additionalProperties, items, minItems and maxItems, enum and const,
// anyOf whose choices start differently (an object or a string, say), and
// $ref to $defs or definitions. Formats, patterns, lengths and ranges
// aren't checked while writing.
type JSONShape struct {
	root *shape
}

// Types of JSON value, as bits of shape.types.
const (
	tObject = 1 << iota
	tArray
	tString
	tNumber
	tInteger
	tBoolean
	tNull
	tAny = tObject | tArray | tString | tNumber | tInteger | tBoolean | tNull
)

// maxChoices bounds the properties of an object and the values of an
// enum, which a state tracks as bits of a word.
const maxChoices = 64

// shape is a compiled schema.
type shape struct {
	types    int
	props    []prop
	required uint64
	extra    *shape // the shape of properties not listed; nil allows none
	items    *shape
	minItems int
	maxItems int      // -1 for no limit
	maxLen   int      // a string's most characters; -1 for no limit
	enum     []string // the allowed values, written as compact JSON
	anyOf    []*shape
}

// prop is a listed property of an object: its name as written between
// the quotes of a JSON key.
type prop struct {
	name  string
	shape *shape
}

// anyShape is any JSON value: an object of any properties, a list of any
// values, and so on.
var anyShape = &shape{types: tAny, maxItems: -1, maxLen: -1}

func init() { anyShape.extra, anyShape.items = anyShape, anyShape }

// AnyJSONObject is the shape of any JSON object, as OpenAI's json_object
// response format asks for.
var AnyJSONObject = &JSONShape{root: &shape{types: tObject, extra: anyShape, maxItems: -1, maxLen: -1}}

// NewJSONShape compiles a JSON Schema whose top is an object. It fails
// with ErrBadInput, saying why, for a schema it can't hold an answer to.
func NewJSONShape(schema []byte) (*JSONShape, error) {
	var doc map[string]any
	d := json.NewDecoder(bytes.NewReader(schema))
	d.UseNumber()
	if err := d.Decode(&doc); err != nil {
		return nil, fmt.Errorf("%w: the schema isn't a JSON object: %v", ErrBadInput, err)
	}
	c := &compiler{doc: doc, refs: map[string]*shape{}}
	root, err := c.compile(doc, 0)
	if err != nil {
		return nil, fmt.Errorf("%w: the schema: %v", ErrBadInput, err)
	}
	if root.types != tObject || root.anyOf != nil || root.enum != nil {
		return nil, fmt.Errorf("%w: the schema must describe a JSON object, with type object", ErrBadInput)
	}
	return &JSONShape{root: root}, nil
}

type compiler struct {
	doc  map[string]any
	refs map[string]*shape
}

const maxSchemaDepth = 32

func (c *compiler) compile(v any, depth int) (*shape, error) {
	if depth > maxSchemaDepth {
		return nil, fmt.Errorf("it nests more than %d deep", maxSchemaDepth)
	}
	switch v := v.(type) {
	case bool:
		if v {
			return anyShape, nil
		}
		return nil, fmt.Errorf("a false schema allows nothing")
	case map[string]any:
		return c.object(v, depth)
	}
	return nil, fmt.Errorf("a schema is an object, not %T", v)
}

func (c *compiler) object(m map[string]any, depth int) (*shape, error) {
	if ref, ok := m["$ref"].(string); ok {
		return c.ref(ref, depth)
	}
	s := &shape{types: tAny, maxItems: -1, maxLen: -1}
	if t, ok := m["type"]; ok {
		s.types = 0
		names := []any{t}
		if list, ok := t.([]any); ok {
			names = list
		}
		for _, n := range names {
			bit, ok := map[any]int{"object": tObject, "array": tArray, "string": tString, "number": tNumber | tInteger, "integer": tInteger, "boolean": tBoolean, "null": tNull}[n]
			if !ok {
				return nil, fmt.Errorf("unknown type %v", n)
			}
			s.types |= bit
		}
	}
	if v, ok := m["const"]; ok {
		m = mapWith(m, "enum", []any{v})
	}
	if list, ok := m["enum"].([]any); ok {
		if len(list) == 0 || len(list) > maxChoices {
			return nil, fmt.Errorf("an enum lists 1 to %d values, not %d", maxChoices, len(list))
		}
		for _, v := range list {
			b, err := json.Marshal(v)
			if err != nil {
				return nil, err
			}
			s.enum = append(s.enum, string(b))
		}
		return s, nil
	}
	if list, ok := m["anyOf"].([]any); ok {
		seen := 0
		for _, v := range list {
			a, err := c.compile(v, depth+1)
			if err != nil {
				return nil, err
			}
			starts := startsOf(a)
			if starts&seen != 0 {
				return nil, fmt.Errorf("the choices of an anyOf must start differently, as an object, a list, a string, a number, true or false, or null")
			}
			seen |= starts
			s.anyOf = append(s.anyOf, a)
		}
		if len(s.anyOf) == 0 {
			return nil, fmt.Errorf("an anyOf lists no choices")
		}
		return s, nil
	}
	if s.types&tObject != 0 {
		names := make([]string, 0)
		props, _ := m["properties"].(map[string]any)
		for name := range props {
			names = append(names, name)
		}
		sort.Strings(names)
		if len(names) > maxChoices {
			return nil, fmt.Errorf("an object lists at most %d properties, not %d", maxChoices, len(names))
		}
		for _, name := range names {
			ps, err := c.compile(props[name], depth+1)
			if err != nil {
				return nil, fmt.Errorf("property %q: %v", name, err)
			}
			raw, _ := json.Marshal(name)
			s.props = append(s.props, prop{name: string(raw[1 : len(raw)-1]), shape: ps})
		}
		if req, ok := m["required"].([]any); ok {
			for _, r := range req {
				i := slices.IndexFunc(names, func(n string) bool { return n == r })
				if i < 0 {
					return nil, fmt.Errorf("required property %v isn't listed in properties", r)
				}
				s.required |= 1 << i
			}
		}
		switch a := m["additionalProperties"].(type) {
		case nil:
			if _, ok := m["additionalProperties"]; !ok && len(names) == 0 {
				s.extra = anyShape
			}
		case bool:
			if a {
				s.extra = anyShape
			}
		default:
			e, err := c.compile(a, depth+1)
			if err != nil {
				return nil, fmt.Errorf("additionalProperties: %v", err)
			}
			s.extra = e
		}
	}
	if n, ok := m["maxLength"].(json.Number); ok && s.types&tString != 0 {
		v, _ := n.Int64()
		s.maxLen = int(max(v, 0))
	}
	if s.types&tArray != 0 {
		s.items = anyShape
		if it, ok := m["items"]; ok {
			var err error
			if s.items, err = c.compile(it, depth+1); err != nil {
				return nil, fmt.Errorf("items: %v", err)
			}
		}
		if n, ok := m["minItems"].(json.Number); ok {
			v, _ := n.Int64()
			s.minItems = int(max(v, 0))
		}
		if n, ok := m["maxItems"].(json.Number); ok {
			v, _ := n.Int64()
			s.maxItems = int(max(v, 0))
		}
		if s.maxItems >= 0 && s.maxItems < s.minItems {
			return nil, fmt.Errorf("maxItems is under minItems")
		}
	}
	return s, nil
}

// ref compiles a reference to a schema of $defs or definitions; one
// that refers back to itself, as a tree's does, shares the shape.
func (c *compiler) ref(ref string, depth int) (*shape, error) {
	if s, ok := c.refs[ref]; ok {
		return s, nil
	}
	var defs map[string]any
	var name string
	switch {
	case strings.HasPrefix(ref, "#/$defs/"):
		defs, _ = c.doc["$defs"].(map[string]any)
		name = strings.TrimPrefix(ref, "#/$defs/")
	case strings.HasPrefix(ref, "#/definitions/"):
		defs, _ = c.doc["definitions"].(map[string]any)
		name = strings.TrimPrefix(ref, "#/definitions/")
	case ref == "#":
		s := &shape{maxItems: -1, maxLen: -1}
		c.refs[ref] = s
		r, err := c.object(c.doc, depth+1)
		if err != nil {
			return nil, err
		}
		*s = *r
		return s, nil
	default:
		return nil, fmt.Errorf("$ref %q: only #, #/$defs/... and #/definitions/... are followed", ref)
	}
	def, ok := defs[name]
	if !ok {
		return nil, fmt.Errorf("$ref %q isn't defined", ref)
	}
	s := &shape{maxItems: -1, maxLen: -1}
	c.refs[ref] = s
	r, err := c.compile(def, depth+1)
	if err != nil {
		return nil, fmt.Errorf("$ref %q: %v", ref, err)
	}
	*s = *r
	return s, nil
}

func mapWith(m map[string]any, k string, v any) map[string]any {
	out := make(map[string]any, len(m)+1)
	for a, b := range m {
		out[a] = b
	}
	out[k] = v
	return out
}

// startsOf says which first characters a value of s can have, as type
// bits: an integer and a number both start with a digit.
func startsOf(s *shape) int {
	if s.enum != nil {
		out := 0
		for _, e := range s.enum {
			out |= startOf(e[0])
		}
		return out
	}
	if s.anyOf != nil {
		out := 0
		for _, a := range s.anyOf {
			out |= startsOf(a)
		}
		return out
	}
	t := s.types
	if t&(tNumber|tInteger) != 0 {
		t |= tNumber | tInteger
	}
	return t
}

// startOf says which type a value starting with b is.
func startOf(b byte) int {
	switch {
	case b == '{':
		return tObject
	case b == '[':
		return tArray
	case b == '"':
		return tString
	case b == '-' || (b >= '0' && b <= '9'):
		return tNumber | tInteger
	case b == 't' || b == 'f':
		return tBoolean
	case b == 'n':
		return tNull
	}
	return 0
}

// The kinds of frame on a jsonState's stack.
const (
	fValue  = iota // before a value, perhaps after white space
	fObject        // in an object
	fArray         // in a list
	fString        // in a string, a key or a value
	fNumber        // in a number
	fChoice        // in one of the values of an enum, or true, false or null
)

// Steps of an object frame.
const (
	oKey   = iota // after { or a comma: a key, or } right after {
	oColon        // after a key
	oValue        // after a value: a comma or }
)

// frame is one level of a value being written. It holds no slices, so a
// copy of the stack is a copy of the state.
type frame struct {
	kind  int
	shape *shape

	// fObject: its step, the listed properties written, and which shape
	// the value of the last key takes.
	step    int
	seen    uint64
	nextVal *shape
	first   bool // fObject, fArray: nothing written inside yet

	// fArray: values written.
	count int

	// fString: whether it is a key, the listed names (or enum values) it
	// can still be, how many bytes of it are written, whether one that
	// is none of those is allowed, and an escape being written (1 after
	// a backslash, 2 to 5 in a \u escape).
	key    bool
	cands  uint64
	n      int
	chars  int // characters written, each escape counting as one
	free   bool
	escape int

	// fNumber: where in a number it is, and its length.
	num int

	// fChoice: the values it can still be (bits of opts) and how many
	// bytes of it are written.
	opts []string
}

// Steps of a number.
const (
	nStart    = iota // nothing yet
	nMinus           // after -
	nZero            // after a leading 0
	nInt             // in the digits before a point
	nPoint           // after the point
	nFrac            // in the digits after the point
	nExp             // after e or E
	nExpSign         // after its sign
	nExpDigit        // in its digits
)

// maxWhite and maxNumber bound the white space between two tokens of
// JSON and the length of a number, so a model can't write either forever.
const (
	maxWhite  = 16
	maxNumber = 32
	// maxKey is the most characters of a key.
	maxKey = 256
)

// jsonState is how far an answer is into its shape.
type jsonState struct {
	stack []frame
	white int  // white space written in a row
	done  bool // the top value is complete
}

func (j *JSONShape) start() *jsonState {
	return &jsonState{stack: []frame{{kind: fValue, shape: j.root}}}
}

// clone copies the state, sharing nothing it writes.
func (st *jsonState) clone() *jsonState {
	return &jsonState{stack: slices.Clone(st.stack), white: st.white, done: st.done}
}

// feed writes p, reporting whether the shape allows it. A state p isn't
// allowed in is left broken; feed a clone to try.
func (st *jsonState) feed(p []byte) bool {
	for _, b := range p {
		if !st.byte(b) {
			return false
		}
	}
	return true
}

func isWhite(b byte) bool { return b == ' ' || b == '\n' || b == '\t' || b == '\r' }

// byte writes one byte.
func (st *jsonState) byte(b byte) bool {
	if st.done {
		return false
	}
	for {
		top := &st.stack[len(st.stack)-1]
		ok, consumed := st.step(top, b)
		if !ok {
			return false
		}
		if consumed {
			return true
		}
		// The top frame ended before b: b goes to the frame below.
	}
}

// pop ends the top frame, a complete value, and tells the frame below.
func (st *jsonState) pop() {
	f := st.stack[len(st.stack)-1]
	st.stack = st.stack[:len(st.stack)-1]
	if len(st.stack) == 0 {
		st.done = true
		return
	}
	parent := &st.stack[len(st.stack)-1]
	switch parent.kind {
	case fObject:
		if f.kind == fString && f.key {
			parent.step = oColon
			parent.nextVal = parent.shape.extra
			for i, p := range parent.shape.props {
				if f.cands&(1<<i) != 0 && len(p.name) == f.n {
					parent.nextVal = p.shape
					parent.seen |= 1 << i
				}
			}
		} else {
			parent.step = oValue
		}
	case fArray:
		parent.count++
	}
}

// white counts a byte of white space between tokens.
func (st *jsonState) whiteSpace() bool {
	st.white++
	return st.white <= maxWhite
}

// step writes b to frame f: ok reports whether it may go there, and
// consumed is false when f ended before b, which then goes to the frame
// below.
func (st *jsonState) step(f *frame, b byte) (ok, consumed bool) {
	switch f.kind {
	case fValue:
		if isWhite(b) {
			// Not before the answer: it starts with its value.
			return len(st.stack) > 1 && st.whiteSpace(), true
		}
		st.white = 0
		return st.begin(f, b), true
	case fObject:
		if isWhite(b) {
			return st.whiteSpace(), true
		}
		st.white = 0
		s := f.shape
		switch f.step {
		case oKey:
			if b == '}' && f.first {
				if f.seen&s.required != s.required {
					return false, true
				}
				st.pop()
				return true, true
			}
			if b != '"' || !st.moreKeys(f) {
				return false, true
			}
			f.first = false
			cands := uint64(0)
			for i := range s.props {
				if f.seen&(1<<i) == 0 {
					cands |= 1 << i
				}
			}
			// A key frame keeps its object's shape, whose names it matches.
			st.stack = append(st.stack, frame{kind: fString, shape: s, key: true, cands: cands, free: s.extra != nil})
			return true, true
		case oColon:
			if b != ':' {
				return false, true
			}
			f.step = oValue
			st.stack = append(st.stack, frame{kind: fValue, shape: f.nextVal})
			return true, true
		case oValue:
			switch b {
			case ',':
				if !st.moreKeys(f) {
					return false, true
				}
				f.step = oKey
				return true, true
			case '}':
				if f.seen&s.required != s.required {
					return false, true
				}
				st.pop()
				return true, true
			}
			return false, true
		}
	case fArray:
		if isWhite(b) {
			return st.whiteSpace(), true
		}
		st.white = 0
		s := f.shape
		if b == ']' && (f.first || f.count > 0) && f.count >= s.minItems {
			st.pop()
			return true, true
		}
		if f.first {
			if s.maxItems == 0 {
				return false, true
			}
			f.first = false
			st.stack = append(st.stack, frame{kind: fValue, shape: s.items})
			return st.step(&st.stack[len(st.stack)-1], b)
		}
		if b == ',' && (s.maxItems < 0 || f.count < s.maxItems) {
			st.stack = append(st.stack, frame{kind: fValue, shape: s.items})
			return true, true
		}
		return false, true
	case fString:
		return st.str(f, b), true
	case fNumber:
		return st.number(f, b)
	case fChoice:
		return st.choice(f, b)
	}
	return false, true
}

// moreKeys reports whether an object of f's shape can take another key.
func (st *jsonState) moreKeys(f *frame) bool {
	s := f.shape
	all := uint64(1)<<len(s.props) - 1
	if len(s.props) == maxChoices {
		all = ^uint64(0)
	}
	return s.extra != nil || f.seen&all != all
}

// begin starts a value of f's shape with b, replacing f with the frame
// of that value.
func (st *jsonState) begin(f *frame, b byte) bool {
	s := f.shape
	for s.anyOf != nil {
		i := slices.IndexFunc(s.anyOf, func(a *shape) bool { return startsOf(a)&startOf(b) != 0 })
		if i < 0 {
			return false
		}
		s = s.anyOf[i]
	}
	if s.enum != nil {
		*f = frame{kind: fChoice, shape: s, opts: s.enum, cands: uint64(1)<<len(s.enum) - 1}
		if len(s.enum) == maxChoices {
			f.cands = ^uint64(0)
		}
		return st.choiceByte(f, b)
	}
	t := startOf(b) & s.types
	switch {
	case t&tObject != 0:
		*f = frame{kind: fObject, shape: s, first: true}
	case t&tArray != 0:
		*f = frame{kind: fArray, shape: s, first: true}
	case t&tString != 0:
		*f = frame{kind: fString, shape: s, free: true}
	case t&(tNumber|tInteger) != 0:
		*f = frame{kind: fNumber, shape: s}
		ok, _ := st.number(f, b)
		return ok
	case t&tBoolean != 0:
		*f = frame{kind: fChoice, shape: s, opts: boolChoices, cands: 3}
		return st.choiceByte(f, b)
	case t&tNull != 0:
		*f = frame{kind: fChoice, shape: s, opts: nullChoice, cands: 1}
		return st.choiceByte(f, b)
	default:
		return false
	}
	return true
}

var (
	boolChoices = []string{"true", "false"}
	nullChoice  = []string{"null"}
)

// str writes b inside a string.
func (st *jsonState) str(f *frame, b byte) bool {
	// A byte that starts a character, counted against the most a value
	// may hold, or a key's longest name.
	if f.escape == 0 && b != '"' && b&0xC0 != 0x80 {
		if f.key && f.chars >= maxKey || !f.key && f.shape.maxLen >= 0 && f.chars >= f.shape.maxLen {
			return false
		}
		f.chars++
	}
	switch {
	case f.escape == 1:
		if !strings.ContainsRune(`"\/bfnrtu`, rune(b)) {
			return false
		}
		if b == 'u' {
			f.escape = 2
		} else {
			f.escape = 0
		}
	case f.escape >= 2:
		if !isHex(b) {
			return false
		}
		if f.escape++; f.escape == 6 {
			f.escape = 0
		}
	case b == '"':
		if f.key && !f.free {
			// The key must be one of the names it can still be.
			if !st.matches(f) {
				return false
			}
		}
		st.pop()
		return true
	case b < 0x20:
		return false
	case b == '\\':
		f.escape = 1
	}
	if f.key {
		// Narrow the names the key can still be.
		for i, p := range f.shape.props {
			if f.cands&(1<<i) != 0 && (f.n >= len(p.name) || p.name[f.n] != b) {
				f.cands &^= 1 << i
			}
		}
		if f.cands == 0 && !f.free {
			return false
		}
	}
	f.n++
	return true
}

// matches reports whether a key written so far is a whole listed name.
func (st *jsonState) matches(f *frame) bool {
	for i, p := range f.shape.props {
		if f.cands&(1<<i) != 0 && len(p.name) == f.n {
			return true
		}
	}
	return false
}

func isHex(b byte) bool {
	return (b >= '0' && b <= '9') || (b >= 'a' && b <= 'f') || (b >= 'A' && b <= 'F')
}

// number writes b in a number, or ends it before b.
func (st *jsonState) number(f *frame, b byte) (ok, consumed bool) {
	integer := f.shape.types&tNumber == 0
	digit := b >= '0' && b <= '9'
	next := -1
	switch f.num {
	case nStart:
		switch {
		case b == '-':
			next = nMinus
		case b == '0':
			next = nZero
		case digit:
			next = nInt
		}
	case nMinus:
		switch {
		case b == '0':
			next = nZero
		case digit:
			next = nInt
		}
	case nZero, nInt:
		switch {
		case digit && f.num == nInt:
			next = nInt
		case b == '.' && !integer:
			next = nPoint
		case (b == 'e' || b == 'E') && !integer:
			next = nExp
		}
	case nPoint, nFrac:
		switch {
		case digit:
			next = nFrac
		case (b == 'e' || b == 'E') && f.num == nFrac:
			next = nExp
		}
	case nExp:
		switch {
		case b == '+' || b == '-':
			next = nExpSign
		case digit:
			next = nExpDigit
		}
	case nExpSign, nExpDigit:
		if digit {
			next = nExpDigit
		}
	}
	if next >= 0 {
		if f.n++; f.n > maxNumber {
			return false, true
		}
		f.num = next
		return true, true
	}
	// b isn't part of the number: it ends here, if it can.
	if f.num == nZero || f.num == nInt || f.num == nFrac || f.num == nExpDigit {
		st.pop()
		return true, false
	}
	return false, true
}

// choiceByte writes b in one of a frame's values.
func (st *jsonState) choiceByte(f *frame, b byte) bool {
	for i, o := range f.opts {
		if f.cands&(1<<i) != 0 && (f.n >= len(o) || o[f.n] != b) {
			f.cands &^= 1 << i
		}
	}
	f.n++
	return f.cands != 0
}

// choice writes b in one of a frame's values, or ends it before b once a
// value is whole.
func (st *jsonState) choice(f *frame, b byte) (ok, consumed bool) {
	whole := false
	longer := false
	for i, o := range f.opts {
		if f.cands&(1<<i) == 0 {
			continue
		}
		if len(o) == f.n {
			whole = true
		} else if o[f.n] == b {
			longer = true
		}
	}
	if longer {
		return st.choiceByte(f, b), true
	}
	if whole {
		st.pop()
		return true, false
	}
	return false, true
}

// complete reports whether the answer is a whole value of its shape.
func (st *jsonState) complete() bool { return st.done }

// pieceTable returns the bytes each token writes, nil for one an answer
// in a shape never picks: control and user-defined tokens, and tokens
// that write nothing.
func (lm *LanguageModel) pieceTable() [][]byte {
	lm.piecesOnce.Do(func() {
		special := map[int32]bool{lm.tok.EOS(): true, lm.tok.BOS(): true}
		for _, id := range lm.special {
			special[id] = true
		}
		lm.pieces = make([][]byte, lm.tok.VocabSize())
		for i := range lm.pieces {
			if p := lm.tok.Piece(int32(i)); len(p) > 0 && !special[int32(i)] {
				lm.pieces[i] = p
			}
		}
	})
	return lm.pieces
}

// pickJSON chooses the next token from logits among those that keep the
// answer in its shape: the likeliest, or for a temperature above 0 one of
// the TopK likeliest, sampled as pick does. It reports false if no token
// does.
func (lm *LanguageModel) pickJSON(logits []float32, s Sampling, rng *rand.Rand, st *jsonState) (int32, bool) {
	pieces := lm.pieceTable()
	want := 1
	if s.Temperature > 0 {
		want = s.TopK
	}
	fits := func(id int) bool {
		if id >= len(pieces) || pieces[id] == nil {
			return false
		}
		return st.clone().feed(pieces[id])
	}
	// Most of the time the likeliest few tokens include ones that fit;
	// only when they don't are all of them sorted.
	var ok []int
	for _, n := range []int{64, len(logits)} {
		ok = ok[:0]
		for _, id := range likeliest(logits, n) {
			if fits(id) {
				if ok = append(ok, id); len(ok) == want {
					break
				}
			}
		}
		if len(ok) == want || n == len(logits) {
			break
		}
	}
	if len(ok) == 0 {
		return 0, false
	}
	if s.Temperature <= 0 || len(ok) == 1 {
		return int32(ok[0]), true
	}
	w := make([]float64, len(ok))
	var sum float64
	for i, j := range ok {
		w[i] = math.Exp((float64(logits[j]) - float64(logits[ok[0]])) / s.Temperature)
		sum += w[i]
	}
	r := rng.Float64() * sum
	for i, x := range w {
		if r -= x; r <= 0 {
			return int32(ok[i]), true
		}
	}
	return int32(ok[len(ok)-1]), true
}

// likeliest returns the ids of the n likeliest tokens, likeliest first,
// ties by id.
func likeliest(logits []float32, n int) []int {
	n = min(n, len(logits))
	less := func(a, b int) bool { // a ranks after b
		return logits[a] < logits[b] || (logits[a] == logits[b] && a > b)
	}
	if n < len(logits) {
		// A min-heap of the n best seen.
		h := make([]int, 0, n)
		down := func(i int) {
			for {
				c := 2*i + 1
				if c >= len(h) {
					return
				}
				if c+1 < len(h) && less(h[c+1], h[c]) {
					c++
				}
				if !less(h[c], h[i]) {
					return
				}
				h[i], h[c] = h[c], h[i]
				i = c
			}
		}
		for id := range logits {
			switch {
			case len(h) < n:
				h = append(h, id)
				for i := len(h) - 1; i > 0; {
					p := (i - 1) / 2
					if !less(h[i], h[p]) {
						break
					}
					h[i], h[p] = h[p], h[i]
					i = p
				}
			case less(h[0], id):
				h[0] = id
				down(0)
			}
		}
		slices.SortFunc(h, func(a, b int) int {
			if less(a, b) {
				return 1
			}
			return -1
		})
		return h
	}
	idx := make([]int, len(logits))
	for i := range idx {
		idx[i] = i
	}
	slices.SortFunc(idx, func(a, b int) int {
		if less(a, b) {
			return 1
		}
		if a == b {
			return 0
		}
		return -1
	})
	return idx
}
