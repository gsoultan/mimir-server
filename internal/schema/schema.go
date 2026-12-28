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

// Package schema turns the columns of a table, and photos, into the
// numbers a model reads.
//
// A table's columns are found once, from the examples a model learns
// from: which hold numbers, which pick from a few values, which hold free
// text. The resulting []Column is saved with the model, so a question
// asked later is turned into numbers exactly the same way.
package schema

import (
	"cmp"
	"fmt"
	"math"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"unicode"
	"unicode/utf8"

	"github.com/gsoultan/mimir-server/internal/plain"
)

// Kind is what a column holds.
type Kind string

const (
	Number   Kind = "number"   // a measurement or count
	Category Kind = "category" // one of a few values, like a colour
	YesNo    Kind = "yesno"    // yes or no
	Text     Kind = "text"     // free text, like a message
	Photo    Kind = "photo"    // the file name of a photo
	Date     Kind = "date"     // a day or a time, like when an order was made
	// ID tells one row apart from the others, like an order number or a
	// UUID: a different value on nearly every row. It says nothing a
	// model can carry over to a new row, so it becomes no numbers.
	ID Kind = "id"
	// Key names one of many things, like a customer or a shop: it reads
	// as its place in Values, or len(Values) for one not among them.
	// Only a model that learns from the cells themselves makes one; a
	// column is never found to be a key.
	Key Kind = "key"
)

// Valid reports whether k is a kind a column can be read as.
func (k Kind) Valid() bool {
	switch k {
	case Number, Category, YesNo, Text, Photo, Date, ID:
		return true
	}
	return false
}

const (
	// MaxValues is how many values of a category column are kept, most
	// common first. Rarer values all read as "something else".
	MaxValues = 50
	// TextDims is how many numbers a text column read before Column.Dims
	// was kept becomes, and the fewest a text column becomes.
	TextDims = 128
	// WideText is how many numbers a text column found now becomes: its
	// words are hashed into that many counts, and with 128 a table of a
	// few thousand different words put a dozen in each, so spam and
	// ordinary messages shared most of their numbers (SMS spam: 94.4%
	// right with 128, 97.3% with 1024). Several text columns share
	// textBudget between them.
	WideText   = 1024
	textBudget = 2048
	// MaxWidth bounds how many numbers one row becomes.
	MaxWidth = 4096
	// MaxWords is how much of a long text is read.
	MaxWords = 500
)

// Column is one input column and how it becomes numbers.
type Column struct {
	Name string `json:"name"`
	Kind Kind   `json:"kind"`
	// Values are a category column's values, in the order they are
	// encoded.
	Values []string `json:"values,omitempty"`
	// Fill is the number an empty cell of a number column reads as: the
	// column's average.
	Fill float64 `json:"fill,omitempty"`
	// Min and Max are the smallest and largest numbers a number column
	// held when it was read, so a person can be offered its range. Both
	// are 0 for columns read before they were kept.
	Min float64 `json:"min,omitempty"`
	Max float64 `json:"max,omitempty"`
	// Reads is how people write the column's cells, so 1.250 in a
	// question is read as it was in the examples. "" is a column read
	// before this was kept: its cells are read as they were then.
	Reads plain.Style `json:"reads,omitempty"`
	// Blank is set on a number or yes-or-no column that often has empty
	// cells: it becomes one more number, 1 when the cell is empty, so a
	// model can learn from what is missing.
	Blank bool `json:"blank,omitempty"`
	// Dims is how many numbers a text column becomes; 0, for a column
	// read before it was kept, is TextDims.
	Dims int `json:"dims,omitempty"`
	// When is set on the column a person picked as saying when each row
	// happened: a model is scored on the latest rows by it. Unset, a
	// column named like a time is used, when there is one.
	When bool `json:"when,omitempty"`
}

// Sized returns cols with the width of a text column that lost it worked
// out from features, the names of the numbers the model reads. Workers
// used to send columns back without it, so a model taught on one was
// asked with too few numbers. cols itself is left alone.
func Sized(cols []Column, features []string) []Column {
	out := cols
	for i, c := range cols {
		if c.Kind != Text || c.Dims > 0 {
			continue
		}
		n := 0
		for _, f := range features {
			if rest, ok := strings.CutPrefix(f, c.Name+"#"); ok && rest == strconv.Itoa(n) {
				n++
			}
		}
		if n > TextDims {
			if &out[0] == &cols[0] {
				out = slices.Clone(cols)
			}
			out[i].Dims = n
		}
	}
	return out
}

// textDims is how many numbers text column c becomes.
func (c Column) textDims() int {
	if c.Dims > 0 {
		return c.Dims
	}
	return TextDims
}

// textDimsFor is how many numbers each of n text columns becomes: WideText
// for one or two, fewer for more, so they fit MaxWidth beside the rest.
func textDimsFor(n int) int {
	d := WideText
	for n > 0 && d > TextDims && d*n > textBudget {
		d /= 2
	}
	return d
}

// IsEmpty ends the name of the number that says a cell is empty.
const IsEmpty = " is empty"

// Plain is cell v of the column as the examples hold it: 1250 for 1.250
// in a column written with dots between thousands, 2026-12-31 for
// 31/12/2026 and nothing for N/A. A column without Reads leaves v as it
// is.
func (c Column) Plain(v string) string {
	if c.Reads == "" {
		return v
	}
	if plain.Empty(v) {
		return ""
	}
	switch c.Kind {
	case Number:
		if plain.EmptyWord(v) {
			return ""
		}
		if out, _, ok := plain.Number(v, c.Reads); ok {
			return out
		}
	case Date:
		if IsPlainDate(v) {
			return v
		}
		if out, _, ok := plain.Date(v, c.Reads); ok {
			return out
		}
	case YesNo:
		if plain.EmptyWord(v) {
			return ""
		}
	}
	return v
}

// Write is number v, as a program writes it, for a cell of the column:
// 1.125 where that would be read as 1125 becomes 1.1250.
func (c Column) Write(v string) string {
	if c.Reads != plain.Comma {
		return v
	}
	if _, mark, ok := plain.Number(v, plain.Usual); ok && mark == plain.EitherDot {
		return v + "0"
	}
	return v
}

// Width is how many numbers the column becomes. A photo is read
// separately, so it adds none to the table part.
func (c Column) Width() int {
	switch c.Kind {
	case Category:
		return len(c.Values)
	case Text:
		return c.textDims()
	case Date:
		return DateWidth
	case Photo, ID:
		return 0
	}
	if c.Blank {
		return 2
	}
	return 1
}

// Features names each number a column becomes.
func (c Column) Features() []string {
	switch c.Kind {
	case Category:
		out := make([]string, len(c.Values))
		for i, v := range c.Values {
			out[i] = c.Name + "=" + v
		}
		return out
	case Text:
		out := make([]string, c.textDims())
		for i := range out {
			out[i] = fmt.Sprintf("%s#%d", c.Name, i)
		}
		return out
	case Date:
		return []string{c.Name + " year", c.Name + " month", c.Name + " weekday", c.Name + " day"}
	case Photo, ID:
		return nil
	}
	if c.Blank {
		return []string{c.Name, c.Name + IsEmpty}
	}
	return []string{c.Name}
}

// Width is how many numbers a row of cols becomes.
func Width(cols []Column) int {
	w := 0
	for _, c := range cols {
		w += c.Width()
	}
	return w
}

// Features names every number a row of cols becomes, in order.
func Features(cols []Column) []string {
	var out []string
	for _, c := range cols {
		out = append(out, c.Features()...)
	}
	return out
}

// PhotoColumn returns the index of the photo column, or -1.
func PhotoColumn(cols []Column) int {
	return slices.IndexFunc(cols, func(c Column) bool { return c.Kind == Photo })
}

// Plain reports whether every column is a number, as in tables taught
// before columns had kinds.
func Plain(cols []Column) bool {
	return !slices.ContainsFunc(cols, func(c Column) bool { return c.Kind != Number })
}

// HasText reports whether any column is free text.
func HasText(cols []Column) bool {
	return slices.ContainsFunc(cols, func(c Column) bool { return c.Kind == Text })
}

// Detect works out each column's kind from its values: values[j] holds
// every cell of column j. A hint, when given for a column, wins.
func Detect(names []string, values [][]string, hints map[string]Kind) []Column {
	d := NewDetector(names, hints)
	for j, cells := range values {
		for _, v := range cells {
			d.Add(j, v)
		}
	}
	return d.Columns(func(add func(j int, v string)) {
		for j, cells := range values {
			for _, v := range cells {
				add(j, v)
			}
		}
	})
}

// countCap bounds how many distinct values a Detector counts per column
// while it reads. A category column with more is counted again, on its
// own, once its kind is known.
const countCap = 1024

// Detector finds a table's columns from its cells, read one at a time, so
// a large table never needs all of its cells in memory at once. It reads
// the same as Detect.
type Detector struct {
	names []string
	hints map[string]Kind
	cols  []detected
}

// detected is what a Detector knows about one column so far.
type detected struct {
	kind                    Kind // from a hint, or "" to guess
	filled, length          int
	numbers, yesno, photos  bool
	seen                    map[string]bool
	sentences, sentenceLong int     // cells looked at for wordy, and long ones
	looked, dates           int     // cells looked at for dates, and dates
	years                   float64 // the dates' sum, as years
	sum, min, max           float64
	nums                    int
	count                   map[string]int
	overflow                bool // count stopped at countCap
	// The first idLook filled cells, to tell an id: how many differ, how
	// many look like a UUID, and how many are one word with a digit.
	idName                bool
	firsts                map[string]struct{}
	idCells, uuids, codes int
}

// idLook is how many filled cells of a column are looked at to tell
// whether it is an id.
const idLook = 2000

// NewDetector returns a Detector for the columns names. hints, when set,
// give a column's kind instead of guessing it from its cells.
func NewDetector(names []string, hints map[string]Kind) *Detector {
	d := &Detector{names: names, hints: hints, cols: make([]detected, len(names))}
	for j, name := range names {
		c := &d.cols[j]
		if k, ok := hints[name]; ok && k.Valid() {
			c.kind = k
		}
		c.numbers, c.yesno, c.photos = true, true, true
		c.seen, c.count = map[string]bool{}, map[string]int{}
		c.idName, c.firsts = IDName(name), map[string]struct{}{}
	}
	return d
}

// Add reads cell v of column j.
func (d *Detector) Add(j int, v string) {
	c := &d.cols[j]
	v = strings.TrimSpace(v)
	if c.kind == Number {
		if f, ok := parseNumber(v); ok {
			c.number(f)
		}
	}
	if v == "" {
		return
	}
	if (c.kind == "" || c.kind == Category) && !c.overflow {
		if _, ok := c.count[v]; ok {
			c.count[v]++
		} else if len(c.count) < countCap {
			c.count[strings.Clone(v)] = 1
		} else {
			c.overflow, c.count = true, nil
		}
	}
	// Dates are looked for in the first cells only: enough to tell, and
	// to find the column's middle.
	if (c.kind == Date || c.kind == "" && !c.numbers) && c.looked < 1000 {
		c.looked++
		if t, ok := ParseDate(v); ok {
			c.dates++
			c.years += yearOf(t)
		}
	}
	if c.kind != "" {
		return
	}
	c.filled++
	c.length += len(v)
	if c.idCells < idLook {
		c.idCells++
		if _, ok := c.firsts[v]; !ok {
			c.firsts[strings.Clone(v)] = struct{}{}
		}
		if IsUUID(v) {
			c.uuids++
		}
		if isCode(v) {
			c.codes++
		}
		if c.idCells == idLook && !c.likelyID() {
			c.firsts = nil // settled: not an id
		}
	}
	if c.numbers {
		// A column guessed to hold numbers has only cells ParseFloat reads,
		// so its average needs nothing parseNumber reads besides.
		f, err := strconv.ParseFloat(v, 64)
		switch {
		case err != nil:
			c.numbers = false
		case !math.IsNaN(f) && !math.IsInf(f, 0):
			c.number(f)
		}
	}
	if c.yesno {
		if _, ok := parseYesNo(v); !ok {
			c.yesno = false
		}
	}
	c.photos = c.photos && IsPhotoName(v)
	if len(c.seen) <= MaxValues*4 {
		if k := strings.ToLower(v); !c.seen[k] {
			c.seen[strings.Clone(k)] = true
		}
	}
	if c.sentences < 1000 {
		c.sentences++
		if len(strings.Fields(v)) >= 3 {
			c.sentenceLong++
		}
	}
}

// number counts number f toward the column's average and range.
func (c *detected) number(f float64) {
	if c.nums == 0 || f < c.min {
		c.min = f
	}
	if c.nums == 0 || f > c.max {
		c.max = f
	}
	c.sum += f
	c.nums++
}

// Columns returns the columns of every cell added. replay adds the cells
// again, in any order, to count the values of a category column with too
// many to count the first time; it is not called otherwise.
func (d *Detector) Columns(replay func(add func(j int, v string))) []Column {
	cols := make([]Column, len(d.names))
	var recount []int
	for j, name := range d.names {
		c := &d.cols[j]
		k := c.kind
		if k == "" {
			k = c.guess()
		}
		cols[j] = Column{Name: name, Kind: k}
		switch {
		case k == Number && c.nums > 0:
			cols[j].Fill = c.sum / float64(c.nums)
			cols[j].Min, cols[j].Max = c.min, c.max
		case k == Date && c.dates > 0:
			cols[j].Fill = c.years / float64(c.dates)
		case k == Category && c.overflow:
			recount = append(recount, j)
		case k == Category:
			cols[j].Values = topValues(c.count)
		}
	}
	texts := 0
	for _, c := range cols {
		if c.Kind == Text {
			texts++
		}
	}
	for j := range cols {
		if cols[j].Kind == Text {
			cols[j].Dims = textDimsFor(texts)
		}
	}
	if len(recount) > 0 {
		counts := map[int]map[string]int{}
		for _, j := range recount {
			counts[j] = map[string]int{}
		}
		replay(func(j int, v string) {
			if count, ok := counts[j]; ok {
				if v = strings.TrimSpace(v); v != "" {
					if _, ok := count[v]; ok {
						count[v]++
					} else {
						count[strings.Clone(v)] = 1
					}
				}
			}
		})
		for _, j := range recount {
			cols[j].Values = topValues(counts[j])
		}
	}
	return cols
}

// guess picks a column's kind from what Add saw of its cells.
func (c *detected) guess() Kind {
	switch {
	case c.likelyID():
		return ID
	case c.filled == 0 || c.numbers:
		return Number
	case c.yesno:
		return YesNo
	case c.photos:
		return Photo
	case c.looked > 0 && c.dates*10 >= c.looked*9:
		return Date
	case len(c.seen) <= MaxValues*4 && c.length/c.filled <= 30 && !(c.sentences > 0 && c.sentenceLong*2 > c.sentences):
		return Category
	}
	return Text
}

// topValues returns the MaxValues most common values, most common first.
func topValues(count map[string]int) []string {
	vals := make([]string, 0, len(count))
	for v := range count {
		vals = append(vals, v)
	}
	slices.SortFunc(vals, func(a, b string) int {
		return cmp.Or(cmp.Compare(count[b], count[a]), cmp.Compare(a, b))
	})
	return vals[:min(len(vals), MaxValues)]
}

// Encode appends the numbers for one row to dst. cell returns the row's
// value for column i.
func Encode(dst []float32, cols []Column, cell func(i int) string) []float32 {
	return encode(dst, cols, cell, nil)
}

// EncodeRow appends the numbers for one row to dst: cells holds the row's
// value for each column. miss, when set, is called with the column of
// every filled cell of a number column that holds no number and so reads
// as the column's Fill.
func EncodeRow(dst []float32, cols []Column, cells []string, miss func(j int)) []float32 {
	return encode(dst, cols, func(i int) string { return cells[i] }, miss)
}

func encode(dst []float32, cols []Column, cell func(i int) string, miss func(j int)) []float32 {
	for i, c := range cols {
		v := strings.TrimSpace(cell(i))
		if c.Reads != "" {
			v = c.Plain(v)
		}
		switch c.Kind {
		case Number:
			f, ok := parseNumber(v)
			if !ok {
				f = c.Fill
				if miss != nil && v != "" {
					miss(i)
				}
			}
			dst = append(dst, float32(f))
			if c.Blank {
				dst = append(dst, float32(b2i(!ok)))
			}
		case YesNo:
			b, ok := parseYesNo(v)
			dst = append(dst, b)
			if c.Blank {
				dst = append(dst, float32(b2i(!ok)))
			}
		case Category:
			at := slices.Index(c.Values, v)
			for j := range c.Values {
				dst = append(dst, float32(b2i(j == at)))
			}
		case Text:
			dst = encodeText(dst, v, c.textDims())
		case Date:
			dst = encodeDate(dst, c, v)
		case Key:
			at := slices.Index(c.Values, v)
			if at < 0 {
				at = len(c.Values)
			}
			dst = append(dst, float32(at))
		}
	}
	return dst
}

// ParseNumber reads a number cell. Thousands separators and spaces are
// allowed; empty or unreadable cells are not ok.
func ParseNumber(v string) (float64, bool) { return parseNumber(v) }

// separators are what a number cell may hold between its digits.
var separators = strings.NewReplacer(",", "", " ", "", "_", "")

func parseNumber(v string) (float64, bool) {
	v = strings.TrimSpace(v)
	if v == "" {
		return 0, false
	}
	f, err := strconv.ParseFloat(v, 64)
	if err != nil {
		f, err = strconv.ParseFloat(separators.Replace(v), 64)
	}
	if err != nil {
		// Rp 1.250.000, (500) and 12% are numbers too.
		out, _, ok := plain.Number(v, plain.Usual)
		if !ok {
			return 0, false
		}
		f, err = strconv.ParseFloat(out, 64)
	}
	if err != nil || math.IsNaN(f) || math.IsInf(f, 0) {
		return 0, false
	}
	return f, true
}

// ParseYesNo reads a yes-or-no cell; empty or other cells are not ok.
func ParseYesNo(v string) (yes, ok bool) {
	f, ok := parseYesNo(v)
	return f == 1, ok
}

// parseYesNo reads yes/no words as 1 or 0.
func parseYesNo(v string) (float32, bool) {
	yes, ok := plain.YesNo(v)
	return float32(b2i(yes)), ok
}

// Words splits text into lowercase words: runs of letters and digits.
func Words(s string) []string {
	return strings.FieldsFunc(strings.ToLower(s), func(r rune) bool {
		return !unicode.IsLetter(r) && !unicode.IsDigit(r)
	})
}

// CountWords returns len(Words(s)) without building the words.
func CountWords(s string) int {
	n, in := 0, false
	for _, r := range s {
		if unicode.IsLetter(r) || unicode.IsDigit(r) {
			if !in {
				n++
			}
			in = true
		} else {
			in = false
		}
	}
	return n
}

// encodeText appends dims numbers for the text s to dst: each word
// lands in a slot chosen by its hash, so no vocabulary needs keeping, and
// the counts are scaled to length 1 so long and short messages compare.
// Only the first MaxWords words count.
//
// The words are those of Words, and the hash is 32-bit FNV-1a of each
// word's bytes, computed as the text is read so that a large table's text
// cells are encoded without copying any of them.
func encodeText(dst []float32, s string, dims int) []float32 {
	const offset32, prime32 = 2166136261, 16777619
	at := len(dst)
	dst = append(dst, make([]float32, dims)...)
	out := dst[at:]
	words := 0
	h, in := uint32(offset32), false
	for _, r := range s {
		if unicode.IsLetter(r) || unicode.IsDigit(r) {
			if r = unicode.ToLower(r); r < utf8.RuneSelf {
				h = (h ^ uint32(r)) * prime32
			} else {
				var buf [utf8.UTFMax]byte
				for _, b := range buf[:utf8.EncodeRune(buf[:], r)] {
					h = (h ^ uint32(b)) * prime32
				}
			}
			in = true
			continue
		}
		if in {
			out[h%uint32(dims)]++
			h, in = offset32, false
			if words++; words == MaxWords {
				break
			}
		}
	}
	if in && words < MaxWords {
		out[h%uint32(dims)]++
	}
	var norm float64
	for i, n := range out {
		if n > 0 {
			out[i] = float32(math.Log1p(float64(n)))
			norm += float64(out[i] * out[i])
		}
	}
	if norm > 0 {
		scale := float32(1 / math.Sqrt(norm))
		for i := range out {
			out[i] *= scale
		}
	}
	return dst
}

func b2i(b bool) int {
	if b {
		return 1
	}
	return 0
}

// likelyID reports whether the cells looked at tell rows apart, as an id
// does: nearly all different, and either UUIDs, one-word codes with a
// digit, like INV-000123, or any values in a column named like an id.
// Numbers need the name: amounts and prices can all differ too.
func (c *detected) likelyID() bool {
	if c.firsts == nil || c.idCells < minIDCells || c.filled < minIDCells {
		return false
	}
	distinct := 0.98
	if c.uuids*10 >= c.idCells*9 {
		distinct = 0.5 // an order's id repeats on each of its lines, and is no more to read for it
	}
	if float64(len(c.firsts)) < distinct*float64(c.idCells) || c.looked > 0 && c.dates*10 >= c.looked*9 {
		return false // repeats, or times: every row's own moment, still worth learning from
	}
	most := 0.9 * float64(c.idCells)
	switch {
	case c.idName:
		return true
	case c.numbers || c.yesno || c.photos:
		return false
	}
	return float64(c.uuids) >= most || float64(c.codes) >= most
}

// minIDCells is the fewest filled cells that can tell an id: in a short
// table any column may differ on every row.
const minIDCells = 20

// IDName reports whether a column's name reads like an id, as the web
// app reads one: id, uuid or guid; one that starts id_ or ends _id, _no,
// _nr, _num, _number, _code or _key; or a camel-case one such as
// customerId.
func IDName(name string) bool {
	n := strings.TrimSpace(name)
	return idName.MatchString(n) || len(n) > 2 && (strings.HasSuffix(n, "Id") || strings.HasSuffix(n, "ID")) && n[len(n)-3] >= 'a' && n[len(n)-3] <= 'z'
}

var idName = regexp.MustCompile(`(?i)(^|[_\s-])(id|no|nr|num|number|code|key|uuid|guid)$|^id[_\s-]|^(id|uuid|guid)$`)

// IsUUID reports whether v is a UUID: 32 hex digits, with or without the
// four dashes, and optionally in braces.
func IsUUID(v string) bool {
	v = strings.TrimSuffix(strings.TrimPrefix(v, "{"), "}")
	switch len(v) {
	case 36:
		for i := 0; i < len(v); i++ {
			if i == 8 || i == 13 || i == 18 || i == 23 {
				if v[i] != '-' {
					return false
				}
			} else if !isHex(v[i]) {
				return false
			}
		}
		return true
	case 32:
		for i := 0; i < len(v); i++ {
			if !isHex(v[i]) {
				return false
			}
		}
		return true
	}
	return false
}

func isHex(b byte) bool {
	return b >= '0' && b <= '9' || b >= 'a' && b <= 'f' || b >= 'A' && b <= 'F'
}

// isCode reports whether v is one word, at most 64 bytes, with a digit and
// a letter, like INV-000123 or A7X2: how codes look, not words or
// numbers.
func isCode(v string) bool {
	if len(v) > 64 {
		return false
	}
	digit, letter := false, false
	for i := 0; i < len(v); i++ {
		b := v[i]
		switch {
		case b == ' ' || b == '\t':
			return false
		case b >= '0' && b <= '9':
			digit = true
		case b >= 'a' && b <= 'z' || b >= 'A' && b <= 'Z':
			letter = true
		}
	}
	return digit && letter
}
