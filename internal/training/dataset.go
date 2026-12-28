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

// Package training teaches models from datasets, one job at a time.
package training

import (
	"bytes"
	"cmp"
	"context"
	"encoding/binary"
	"encoding/csv"
	"errors"
	"fmt"
	"hash/fnv"
	"io"
	"iter"
	"maps"
	"math"
	"math/rand/v2"
	"path/filepath"
	"regexp"
	"slices"
	"strings"
	"sync/atomic"

	"github.com/gsoultan/mimir/data"
	"github.com/gsoultan/mimir/data/datasets"
	"github.com/gsoultan/mimir/tensor"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/leak"
	"github.com/gsoultan/mimir-server/internal/plain"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/synth"
)

// ErrBadTable reports examples the server can't learn from.
var ErrBadTable = errors.New("training: bad table")

// Limits on uploaded tables.
const (
	MaxRows     = 1_000_000
	MaxFeatures = 1000
	MaxClasses  = 1000
	MinRows     = 10
	// MaxTableBytes bounds one table's CSV.
	MaxTableBytes = 64 << 20
)

// Table is a parsed CSV: input columns of any kind, and one answer column.
type Table struct {
	Header   []string        // every column, as written
	Target   string          // the answer column
	Columns  []schema.Column // the input columns, in order
	Features []string        // names each number a row becomes
	// Classes are the answer's values in order, or nil when there are
	// more than MaxClasses of them.
	Classes []string
	// Numeric says every answer is a number, so a number model can learn
	// it.
	Numeric bool
	X       []float32 // rows × len(Features)
	Y       []int32   // class index per row, when Classes is set
	V       []float32 // the answer as a number, when Numeric
	Photos  []string  // the photo column's cell per row, if it has one
	Rows    int
	// Profile says how full and readable each input column is.
	Profile []Profile
	// Answers counts each answer value, up to MaxClasses of them.
	Answers map[string]int
	// Skipped counts rows left out because their answer was empty.
	Skipped int
	// DateColumn names the input column that says when each row
	// happened, when there is one; When is that time per row, in Unix
	// seconds, and 0 where a cell holds no date. A model is then scored
	// on the latest rows, as it will be used: learning from the past to
	// answer the future.
	DateColumn string
	When       []int64
	// DateColumns are the columns that may say when each row happened, for
	// a person to pick from; DatePicked is the one a person picked, kept as
	// schema.Column.When, or "" to let the table pick.
	DateColumns []string
	DatePicked  string
}

// timeWords name a column that may say when a row happened.
var timeWords = regexp.MustCompile(`date|time|^day$|^week$|^month$|period|created|closed|ordered|_at$|tanggal|tgl`)

// Profile describes one input column's cells.
type Profile struct {
	Empty      int     // cells with nothing in them
	Unreadable int     // cells of a number column that aren't numbers
	Words      float64 // words per cell, for a text column
	// Distinct is how many different values the filled cells hold, up to
	// MaxDistinct; more reads as MaxDistinct.
	Distinct int
	// TellsAnswer is set on a category or yes-or-no column each of whose
	// values goes with exactly one answer, or a number column that alone
	// gives the answer almost every time (see package leak): it gives the
	// answer away, so it is either the answer under another name or only
	// known once the answer is.
	TellsAnswer bool
}

// minBlank is the fewest empty cells, and one in a hundred, that make it
// worth telling a model which cells of a column are empty.
const minBlank = 5

// MaxDistinct is as far as a column's different values are counted.
const MaxDistinct = 1001

// ParseTable reads a CSV with a header row. target names the answer
// column; empty means the last column. hints, when set, give a column's
// kind instead of guessing it from its cells. known are the table's
// columns as package tidy or an earlier read found them: when they say how
// their cells are written, the table is in plain form, and a column that
// often has empty cells gets a number for that (schema.Column.Blank).
//
// It reads the CSV twice, once to find the columns and once to turn the
// rows into numbers, so a table's cells are never all in memory at once:
// r is read whole first unless it can seek.
func ParseTable(r io.Reader, target string, hints map[string]schema.Kind, known ...schema.Column) (*Table, error) {
	rs, ok := r.(io.ReadSeeker)
	if !ok {
		b, err := io.ReadAll(r)
		if err != nil {
			return nil, err
		}
		rs = bytes.NewReader(b)
	}
	start, err := rs.Seek(0, io.SeekCurrent)
	if err != nil {
		return nil, err
	}
	cr := csv.NewReader(rs)
	cr.TrimLeadingSpace = true
	header, err := cr.Read()
	if err != nil {
		return nil, fmt.Errorf("%w: the first row must name the columns", ErrBadTable)
	}
	header = slices.Clone(header)
	for i := range header {
		header[i] = strings.TrimSpace(strings.TrimPrefix(header[i], "\ufeff"))
	}
	if len(header) < 2 {
		return nil, fmt.Errorf("%w: a table needs at least one column to read and one answer column", ErrBadTable)
	}
	if len(header) > MaxFeatures+1 {
		return nil, fmt.Errorf("%w: at most %d columns", ErrBadTable, MaxFeatures+1)
	}
	seen := map[string]bool{}
	for _, h := range header {
		if h == "" {
			return nil, fmt.Errorf("%w: every column needs a name in the first row", ErrBadTable)
		}
		if seen[h] {
			return nil, fmt.Errorf("%w: two columns are called %q", ErrBadTable, h)
		}
		seen[h] = true
	}
	ti := len(header) - 1
	if target != "" {
		ti = slices.Index(header, target)
		if ti < 0 {
			return nil, fmt.Errorf("%w: there is no column called %q", ErrBadTable, target)
		}
	}
	t := &Table{Header: header, Target: header[ti]}
	inputs := slices.Delete(slices.Clone(header), ti, ti+1)
	// rows calls fn with the input cells and the answer of every row that
	// has an answer, reading the CSV from just after its header.
	rows := func(fn func(cells []string, answer string) error) error {
		if _, err := rs.Seek(start, io.SeekStart); err != nil {
			return err
		}
		cr := csv.NewReader(rs)
		cr.TrimLeadingSpace = true
		cr.ReuseRecord = true
		if _, err := cr.Read(); err != nil {
			return err
		}
		cells := make([]string, len(inputs))
		for line := 2; ; line++ {
			rec, err := cr.Read()
			if errors.Is(err, io.EOF) {
				return nil
			}
			if err != nil {
				return fmt.Errorf("%w: line %d: %v", ErrBadTable, line, err)
			}
			answer := strings.TrimSpace(rec[ti])
			if answer == "" {
				t.Skipped++
				continue
			}
			j := 0
			for i, field := range rec {
				if i != ti {
					cells[j] = strings.TrimSpace(field)
					j++
				}
			}
			if err := fn(cells, answer); err != nil {
				return err
			}
		}
	}

	// First pass: the columns, and the answers.
	detect := schema.NewDetector(inputs, hints)
	reads := map[string]schema.Column{} // how each column is written
	for _, c := range known {
		if c.Reads != "" {
			reads[c.Name] = c
		}
	}
	empty := make([]int, len(inputs))
	t.Answers = map[string]int{}
	t.Numeric = true
	var (
		classOf = map[string]int32{} // each answer's index in first, while there are few
		first   []string
		ids     []int32 // each row's answer, as an index into first
	)
	err = rows(func(cells []string, answer string) error {
		if t.Rows >= MaxRows {
			return fmt.Errorf("%w: at most %d rows", ErrBadTable, MaxRows)
		}
		t.Rows++
		for j, v := range cells {
			detect.Add(j, v)
			if v == "" {
				empty[j]++
			}
		}
		if t.Numeric {
			if f, ok := schema.ParseNumber(answer); ok {
				t.V = append(t.V, float32(f))
			} else {
				t.Numeric, t.V = false, nil
			}
		}
		if n, ok := t.Answers[answer]; ok {
			t.Answers[answer] = n + 1
		} else if len(t.Answers) <= MaxClasses {
			t.Answers[strings.Clone(answer)] = 1
		}
		if classOf != nil {
			c, ok := classOf[answer]
			if !ok && len(classOf) == MaxClasses {
				classOf, first, ids = nil, nil, nil
				return nil
			}
			if !ok {
				c = int32(len(first))
				first = append(first, strings.Clone(answer))
				classOf[first[c]] = c
			}
			ids = append(ids, c)
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	if t.Rows < MinRows {
		return nil, fmt.Errorf("%w: at least %d rows with an answer are needed to learn anything", ErrBadTable, MinRows)
	}
	t.Columns = detect.Columns(func(add func(j int, v string)) {
		t.Skipped = 0
		rows(func(cells []string, _ string) error {
			for j, v := range cells {
				add(j, v)
			}
			return nil
		})
	})
	if len(reads) > 0 {
		for j := range t.Columns {
			c := &t.Columns[j]
			c.Reads = cmp.Or(reads[c.Name].Reads, plain.Usual)
			c.Blank = (c.Kind == schema.Number || c.Kind == schema.YesNo) && empty[j] < t.Rows &&
				(reads[c.Name].Blank || empty[j] >= minBlank && empty[j]*100 >= t.Rows)
		}
	}
	photos := slices.IndexFunc(t.Columns, func(c schema.Column) bool { return c.Kind == schema.Photo })
	if photos >= 0 && slices.ContainsFunc(t.Columns[photos+1:], func(c schema.Column) bool { return c.Kind == schema.Photo }) {
		return nil, fmt.Errorf("%w: only one photo column per row works here", ErrBadTable)
	}
	t.Features = schema.Features(t.Columns)
	if len(t.Features) > schema.MaxWidth {
		return nil, fmt.Errorf("%w: the columns make %d numbers per row; at most %d. Leave out some text or category columns", ErrBadTable, len(t.Features), schema.MaxWidth)
	}

	// The answer: a class, a number, or both.
	if len(t.Answers) < 2 {
		return nil, fmt.Errorf("%w: the %q column has only one value, so there is nothing to tell apart", ErrBadTable, t.Target)
	}
	if len(t.Answers) <= MaxClasses {
		t.Classes = slices.Sorted(maps.Keys(t.Answers))
		rank := make([]int32, len(first))
		for c, a := range first {
			i, _ := slices.BinarySearch(t.Classes, a)
			rank[c] = int32(i)
		}
		t.Y = make([]int32, t.Rows)
		for i, c := range ids {
			t.Y[i] = rank[c]
		}
	}
	// More than MaxClasses answers that aren't all numbers can't be
	// picked from, but can still be recommended: Architectures offers
	// only the models that fit.

	// Second pass: the numbers of every row, and how full each column is.
	t.Profile = make([]Profile, len(t.Columns))
	words := make([]int, len(t.Columns))
	t.X = make([]float32, 0, t.Rows*len(t.Features))
	if photos >= 0 {
		t.Photos = make([]string, 0, t.Rows)
	}
	t.Skipped = 0
	// Each column's different values, up to MaxDistinct, and for a column
	// of a few values which answer each one goes with: -1 once a value
	// has gone with two.
	distinct := make([]map[string]int32, len(t.Columns))
	for j, c := range t.Columns {
		distinct[j] = map[string]int32{}
		if t.Y != nil && (c.Kind == schema.Category || c.Kind == schema.YesNo) {
			t.Profile[j].TellsAnswer = true
		}
	}
	row := 0
	date := t.pickDate(known)
	// A number column alone may give the answer away too (see package
	// leak): its numbers, NaN where a cell holds none, are kept for up to
	// leakRows rows spread over the table, with each row's answer.
	stride := max(1, (t.Rows+leakRows-1)/leakRows)
	nums := make([][]float64, len(t.Columns))
	offset := make([]int, len(t.Columns))
	for j, c := range t.Columns {
		if j > 0 {
			offset[j] = offset[j-1] + len(t.Columns[j-1].Features())
		}
		if c.Kind == schema.Number && (t.Y != nil || t.Numeric) {
			nums[j] = make([]float64, 0, min(t.Rows, leakRows))
		}
	}
	var leakRowsKept []int
	unread := make([]bool, len(t.Columns))
	dated, filled := 0, 0
	err = rows(func(cells []string, _ string) error {
		if date >= 0 {
			var at int64
			if v := strings.TrimSpace(cells[date]); v != "" {
				filled++
				if d, ok := arch.ParseDate(v); ok {
					at, dated = d.Unix(), dated+1
				}
			}
			t.When = append(t.When, at)
		}
		for j, v := range cells {
			switch {
			case v == "":
				t.Profile[j].Empty++
			case t.Columns[j].Kind == schema.Text:
				words[j] += schema.CountWords(v)
			}
			if v == "" {
				continue
			}
			seen := distinct[j]
			if seen == nil {
				continue
			}
			class, ok := seen[v]
			switch {
			case !ok && len(seen) >= MaxDistinct:
				distinct[j], t.Profile[j].TellsAnswer = nil, false
				continue
			case !ok:
				class = -1
				if t.Profile[j].TellsAnswer {
					class = t.Y[row]
				}
				seen[strings.Clone(v)] = class
			case t.Profile[j].TellsAnswer && class != t.Y[row]:
				seen[v] = -1
				t.Profile[j].TellsAnswer = false
			}
		}
		row++
		if photos >= 0 {
			t.Photos = append(t.Photos, strings.Clone(cells[photos]))
		}
		at := len(t.X)
		clear(unread)
		t.X = schema.EncodeRow(t.X, t.Columns, cells, func(j int) { t.Profile[j].Unreadable++; unread[j] = true })
		if (row-1)%stride == 0 {
			leakRowsKept = append(leakRowsKept, row-1)
			for j, kept := range nums {
				if kept == nil {
					continue
				}
				f := float64(t.X[at+offset[j]])
				if cells[j] == "" || unread[j] {
					f = math.NaN()
				}
				nums[j] = append(kept, f)
			}
		}
		return nil
	})
	if err != nil {
		return nil, err
	}
	for j, c := range t.Columns {
		n := t.Rows - t.Profile[j].Empty
		if c.Kind == schema.Text && n > 0 {
			t.Profile[j].Words = float64(words[j]) / float64(n)
		}
		if distinct[j] == nil {
			t.Profile[j].Distinct = MaxDistinct
		} else {
			t.Profile[j].Distinct = len(distinct[j])
		}
		// A value that is its own answer every time tells nothing: only a
		// column whose values come up again and again gives the answer
		// away.
		if t.Profile[j].TellsAnswer && (t.Profile[j].Distinct < 2 || t.Profile[j].Distinct*2 > n || n < 20) {
			t.Profile[j].TellsAnswer = false
		}
	}
	// After the rule above, which is for columns of a few values: a
	// number column may give the answer away with any number of them.
	t.numberLeaks(nums, leakRowsKept)
	if date >= 0 && filled > 0 && dated*10 >= filled*9 && dated*2 >= t.Rows {
		t.DateColumn = t.Columns[date].Name
	} else {
		t.When = nil
	}
	return t, nil
}

// leakRows is how many rows, spread over a table, are looked at to find
// a number column that gives the answer away.
const leakRows = 50_000

// pickDate finds the input column that says when each row happened, or
// -1: the one a person picked (schema.Column.When, in known), else a date
// column named like a time, else any column named like one, else the
// table's only date column. It also lists DateColumns, the ones a person
// may pick from, and keeps the pick on t.Columns, so it stays with the
// dataset. Whether the column holds dates is only known once its cells
// are read.
func (t *Table) pickDate(known []schema.Column) int {
	named := func(c schema.Column) bool { return timeWords.MatchString(strings.ToLower(c.Name)) }
	dates := 0
	for _, c := range t.Columns {
		if c.Kind == schema.Date || c.Kind != schema.Number && named(c) {
			t.DateColumns = append(t.DateColumns, c.Name)
		}
		if c.Kind == schema.Date {
			dates++
		}
	}
	for _, c := range known {
		if !c.When {
			continue
		}
		t.DatePicked = c.Name
		if j := slices.IndexFunc(t.Columns, func(x schema.Column) bool { return x.Name == c.Name }); j >= 0 {
			t.Columns[j].When = true
			if !slices.Contains(t.DateColumns, c.Name) {
				t.DateColumns = append(t.DateColumns, c.Name)
			}
			return j
		}
		break
	}
	date := slices.IndexFunc(t.Columns, func(c schema.Column) bool { return c.Kind == schema.Date && named(c) })
	if date < 0 {
		date = slices.IndexFunc(t.Columns, func(c schema.Column) bool { return c.Kind != schema.Number && named(c) })
	}
	if date < 0 && dates == 1 {
		date = slices.IndexFunc(t.Columns, func(c schema.Column) bool { return c.Kind == schema.Date })
	}
	return date
}

// numberLeaks marks the number columns that alone give the answer away
// (Profile.TellsAnswer): one cut-off of the column sorts a yes-or-no
// answer almost every time, or, for a number answer, the column moves
// with it almost on a straight line. nums are each number column's
// numbers in the rows kept, nil for other columns.
func (t *Table) numberLeaks(nums [][]float64, rows []int) {
	var ys []float64
	// Only a yes-or-no answer is judged by a cut-off: of several answers,
	// one is often told apart by a single number for real, as the
	// shortest petals tell one kind of iris.
	twoAnswers := t.Y != nil && len(t.Classes) == 2
	if t.Numeric && t.V != nil {
		ys = make([]float64, len(rows))
		for k, i := range rows {
			ys[k] = float64(t.V[i])
		}
	}
	is := make([]bool, len(rows))
	for j, xs := range nums {
		if xs == nil || t.Profile[j].TellsAnswer {
			continue
		}
		if twoAnswers {
			for k, i := range rows {
				is[k] = t.Y[i] == 1
			}
			t.Profile[j].TellsAnswer = leak.Cut(xs, is)
		}
		if !t.Profile[j].TellsAnswer && ys != nil && leak.Line(xs, ys) {
			t.Profile[j].TellsAnswer = true
		}
	}
}

// keep narrows the table to the given rows, in order.
func (t *Table) keep(rows []int) {
	f := len(t.Features)
	x := make([]float32, 0, len(rows)*f)
	var y []int32
	var v []float32
	var photos []string
	var when []int64
	for _, i := range rows {
		if t.When != nil {
			when = append(when, t.When[i])
		}
		x = append(x, t.X[i*f:(i+1)*f]...)
		if t.Y != nil {
			y = append(y, t.Y[i])
		}
		if t.V != nil {
			v = append(v, t.V[i])
		}
		if t.Photos != nil {
			photos = append(photos, t.Photos[i])
		}
	}
	t.X, t.Y, t.V, t.Photos, t.When, t.Rows = x, y, v, photos, when, len(rows)
}

// Sample returns the header and the first n rows of a CSV, as text.
func Sample(b []byte, n int) [][]string {
	cr := csv.NewReader(bytes.NewReader(b))
	cr.TrimLeadingSpace = true
	cr.FieldsPerRecord = -1
	var out [][]string
	for len(out) < n+1 {
		rec, err := cr.Read()
		if err != nil {
			break
		}
		for i := range rec {
			rec[i] = strings.TrimSpace(rec[i])
		}
		out = append(out, rec)
	}
	return out
}

// Page returns a CSV table's header, up to limit of its rows from offset
// (counted from 0, after the header) and how many rows it has in all.
func Page(b []byte, offset, limit int) (header []string, rows [][]string, total int) {
	cr := csv.NewReader(bytes.NewReader(b))
	cr.TrimLeadingSpace = true
	cr.FieldsPerRecord = -1
	cr.ReuseRecord = true
	for {
		rec, err := cr.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			continue // a broken line is skipped, as reading the table does
		}
		if header == nil {
			header = trimmed(rec)
			continue
		}
		if total >= offset && len(rows) < limit {
			rows = append(rows, trimmed(rec))
		}
		total++
	}
	return header, rows, total
}

func trimmed(rec []string) []string {
	out := make([]string, len(rec))
	for i, v := range rec {
		out[i] = strings.TrimSpace(v)
	}
	return out
}

// Stats returns the mean and standard deviation of each feature over the
// whole table. A constant column gets a deviation of 1 so it divides safely.
func (t *Table) Stats() (mean, std []float32) {
	return stats(t.X, len(t.Features), t.Rows)
}

func stats(x []float32, f, rows int) (mean, std []float32) {
	mean, std = make([]float32, f), make([]float32, f)
	if rows == 0 {
		for i := range std {
			std[i] = 1
		}
		return mean, std
	}
	sum := make([]float64, f)
	for i := range rows {
		for j := range f {
			sum[j] += float64(x[i*f+j])
		}
	}
	for j := range f {
		mean[j] = float32(sum[j] / float64(rows))
	}
	sq := make([]float64, f)
	for i := range rows {
		for j := range f {
			d := float64(x[i*f+j]) - float64(mean[j])
			sq[j] += d * d
		}
	}
	for j := range f {
		s := math.Sqrt(sq[j] / float64(rows))
		if s < 1e-6 {
			s = 1
		}
		std[j] = float32(s)
	}
	return mean, std
}

// Describe fills in what a dataset row says about a parsed table.
func (t *Table) Describe(d *store.Dataset) {
	d.Rows, d.Features, d.Labels, d.Target = int64(t.Rows), t.Features, t.Classes, t.Target
	d.InputShape = []int{len(t.Features)}
	if schema.PhotoColumn(t.Columns) >= 0 {
		d.InputShape = []int{schema.PhotoPixels + len(t.Features)}
	}
	d.Columns, d.NumberTarget, d.Skipped = t.Columns, t.Numeric, int64(t.Skipped)
}

// Set is a dataset a model learns from or is scored on.
type Set interface {
	data.Dataset
	Batches() int
}

// examples is a Set that builds each batch when it is needed, so photos
// stay as bytes until a batch of them is read.
type examples struct {
	rows  []int // which examples, by index into the source
	shape []int // one example's input shape
	input func(dst []float32, i int) []float32
	cls   []int32   // the class of each source example, or
	num   []float32 // its answer as a number
	batch int
	seed  uint64
	epoch atomic.Int64
	// made counts the made-up examples at the end of rows (see balance).
	made int
	// copies counts the examples picked for scoring that were copies of
	// ones learned from, so aren't scored (see splitBy).
	copies int
}

// Len returns the number of examples.
func (e *examples) Len() int { return len(e.rows) }

// Batches returns the number of batches in an epoch.
func (e *examples) Batches() int { return (len(e.rows) + e.batch - 1) / e.batch }

// SetEpoch sets the epoch the next call to All visits, which decides its
// order, so a resumed run sees the same order an unbroken one would.
func (e *examples) SetEpoch(epoch int) { e.epoch.Store(int64(epoch)) }

// All yields the batches of the next epoch, in a new shuffled order.
func (e *examples) All(ctx context.Context) iter.Seq2[data.Batch, error] {
	return e.only(ctx, nil)
}

// only is All for the batches keep keeps, by their place in the epoch;
// nil keeps every one. The others are never built.
func (e *examples) only(ctx context.Context, keep func(b int) bool) iter.Seq2[data.Batch, error] {
	epoch := e.epoch.Add(1) - 1
	return func(yield func(data.Batch, error) bool) {
		order := rand.New(rand.NewPCG(e.seed, uint64(epoch))).Perm(len(e.rows))
		width := 1
		for _, d := range e.shape {
			width *= d
		}
		for b := range e.Batches() {
			if err := ctx.Err(); err != nil {
				yield(data.Batch{}, err)
				return
			}
			if keep != nil && !keep(b) {
				continue
			}
			idx := order[b*e.batch : min((b+1)*e.batch, len(order))]
			x := make([]float32, 0, len(idx)*width)
			for _, k := range idx {
				x = e.input(x, e.rows[k])
			}
			batch := data.Batch{X: tensor.FromSlice(x, append([]int{len(idx)}, e.shape...)...)}
			if e.cls != nil {
				y := make([]int32, len(idx))
				for i, k := range idx {
					y[i] = e.cls[e.rows[k]]
				}
				batch.Y = tensor.FromSlice(y)
			} else {
				y := make([]float32, len(idx))
				for i, k := range idx {
					y[i] = e.num[e.rows[k]]
				}
				batch.Y = tensor.FromSlice(y, len(idx), 1)
			}
			if !yield(batch, nil) {
				return
			}
		}
	}
}

// split shuffles n examples and keeps holdOut of them aside for scoring.
// test is nil when nothing is held out.
func split(n int, holdOut float64, seed uint64, batch int, proto *examples) (train, test Set, err error) {
	return splitBy(nil, n, holdOut, seed, batch, proto)
}

// splitBy is split, but when when is set it keeps the latest examples
// aside, not random ones, so a model is scored on what came after all it
// learned from; an example with no time counts as the earliest.
func splitBy(when []int64, n int, holdOut float64, seed uint64, batch int, proto *examples) (train, test Set, err error) {
	perm := rand.New(rand.NewPCG(seed, seed)).Perm(n)
	if len(when) == n {
		slices.SortStableFunc(perm, func(a, b int) int { return cmp.Compare(when[a], when[b]) })
		nTrain := n - int(float64(n)*holdOut)
		// The rows learned from are still taught in a shuffled order.
		rand.New(rand.NewPCG(seed, seed+1)).Shuffle(max(nTrain, 0), func(i, j int) { perm[i], perm[j] = perm[j], perm[i] })
	}
	nTest := int(float64(n) * holdOut)
	nTrain := n - nTest
	if nTrain < 1 {
		return nil, nil, fmt.Errorf("%w: nothing left to learn from", ErrBadTable)
	}
	copies := 0
	if len(when) != n && nTest > 0 && proto.input != nil {
		// Rows picked at random: an exact copy of a row it learns from
		// would only test its memory, so it isn't scored. What it learns
		// from stays the same. Rows held out by date are what came later,
		// copies or not.
		copies = keepCopiesTogether(perm, nTrain, proto)
		nTest -= copies
	}
	build := func(rows []int) *examples {
		e := &examples{rows: rows, shape: proto.shape, input: proto.input, cls: proto.cls, num: proto.num, batch: max(1, min(batch, len(rows))), seed: seed}
		return e
	}
	tr := build(perm[:nTrain])
	tr.copies = copies
	train = tr
	if nTest > 0 {
		test = build(perm[nTrain+copies:])
	}
	return train, test, nil
}

// maxCopyShare is, in tenths, the most of the rows picked for scoring that
// can be copies of rows learned from for them to be left out of scoring.
const maxCopyShare = 3

// keepCopiesTogether moves the examples after perm[:nTrain] that are exact
// copies of one before it, the same input and answer, to just after it,
// keeping the order of the rest, and returns how many it moved; splitBy
// then scores on the rest only. It moves
// none when more than maxCopyShare tenths of them are copies.
func keepCopiesTogether(perm []int, nTrain int, e *examples) int {
	var buf []float32
	key := func(i int) uint64 {
		h := fnv.New64a()
		var b [4]byte
		buf = e.input(buf[:0], i)
		for _, v := range buf {
			binary.LittleEndian.PutUint32(b[:], math.Float32bits(v))
			h.Write(b[:])
		}
		switch {
		case e.cls != nil:
			binary.LittleEndian.PutUint32(b[:], uint32(e.cls[i]))
		case e.num != nil:
			binary.LittleEndian.PutUint32(b[:], math.Float32bits(e.num[i]))
		}
		h.Write(b[:])
		return h.Sum64()
	}
	learned := make(map[uint64]bool, nTrain)
	for _, i := range perm[:nTrain] {
		learned[key(i)] = true
	}
	var copies, rest []int
	for _, i := range perm[nTrain:] {
		if learned[key(i)] {
			copies = append(copies, i)
		} else {
			rest = append(rest, i)
		}
	}
	// Many copies means the data simply repeats, as a few small columns
	// do: the same rows will come up in use, so a random pick already
	// scores it as it will be used, and moving them all would leave only
	// the unusual rows to score on.
	if len(copies)*10 > (len(perm)-nTrain)*maxCopyShare {
		return 0
	}
	copy(perm[nTrain:], copies)
	copy(perm[nTrain+len(copies):], rest)
	return len(copies)
}

// Copies returns how many examples picked for scoring were exact copies
// of ones learned from, and so weren't scored.
func Copies(train Set) int {
	if e, ok := train.(*examples); ok {
		return e.copies
	}
	return 0
}

// Split shuffles a table and keeps holdOut of it aside for scoring, with
// class answers.
func (t *Table) Split(holdOut float64, seed uint64, batch int) (train, test Set, err error) {
	f := len(t.Features)
	return split(t.Rows, holdOut, seed, batch, &examples{
		shape: []int{f},
		input: func(dst []float32, i int) []float32 { return append(dst, t.X[i*f:(i+1)*f]...) },
		cls:   t.Y,
	})
}

// Source is where a job's examples come from: a CSV table or a ZIP of
// photos held in memory, or the built-in handwritten digits in a folder.
type Source struct {
	Kind store.DatasetKind
	// CSV is the table for DatasetTable, the ZIP for the photo kinds, or
	// the writing for DatasetText (see ParseText).
	CSV    []byte
	Target string // the answer column, or "" for the last
	// Columns are the dataset's columns as first found; their kinds are
	// kept, so a column read as text stays text.
	Columns  []schema.Column
	MNISTDir string // where the digits are (or get downloaded), for DatasetMNIST
}

// Hints returns the column kinds a source was first read with.
func (s Source) Hints() map[string]schema.Kind {
	if len(s.Columns) == 0 {
		return nil
	}
	out := map[string]schema.Kind{}
	for _, c := range s.Columns {
		out[c.Name] = c.Kind
	}
	return out
}

// SourceOf returns the Source for a stored dataset.
func SourceOf(st *store.Store, d store.Dataset) (Source, error) {
	switch d.Kind {
	case store.DatasetTable, store.DatasetPhotos, store.DatasetPhotoTable, store.DatasetSounds, store.DatasetBoxes:
		b, err := st.ReadDataset(d.ID)
		if err != nil {
			return Source{}, err
		}
		return Source{Kind: d.Kind, CSV: b, Target: d.Target, Columns: d.Columns}, nil
	case store.DatasetText:
		b, err := st.ReadDataset(d.ID)
		if err != nil {
			return Source{}, err
		}
		return Source{Kind: d.Kind, CSV: b}, nil
	case store.DatasetMNIST:
		return Source{Kind: d.Kind, MNISTDir: filepath.Join(st.DatasetDir(), "mnist")}, nil
	}
	return Source{}, fmt.Errorf("training: unknown dataset kind %d", d.Kind)
}

// Loaded is a source made ready for one architecture.
type Loaded struct {
	Train, Test Set // Test is nil when nothing is held out
	Spec        arch.Spec
	Features    []string        // the numbers of a table row
	Columns     []schema.Column // the input columns
	// Skipped counts examples left out: an empty answer, or a photo
	// missing or unreadable.
	Skipped int
	// HeldOutBy names the date column whose latest rows were held out
	// for scoring; empty when they were picked at random.
	HeldOutBy string
	// Made counts the made-up rows of rare answers added to Train (see
	// store.Settings.Balance).
	Made int
	// Copies counts examples picked for scoring that were exact copies of
	// ones in Train, so were left out of Test.
	Copies int
	// Left counts rows left out so the run fits the memory it may use
	// (see store.Settings.Budget).
	Left int
}

// Load returns a source's training and scoring batches for architecture
// a and the spec a model learns for it: shape, answers, and for tables
// the columns and their statistics.
func Load(ctx context.Context, src Source, a arch.Architecture, s store.Settings, seed uint64) (Loaded, error) {
	switch src.Kind {
	case store.DatasetTable:
		t, err := ParseTable(bytes.NewReader(src.CSV), src.Target, src.Hints(), src.Columns...)
		if err != nil {
			return Loaded{}, err
		}
		if schema.PhotoColumn(t.Columns) >= 0 {
			return Loaded{}, fmt.Errorf("%w: a table with a photo column needs its photos; upload a ZIP with the table and the photos", ErrBadTable)
		}
		left := t.fitMemory(a, s.Budget)
		f := len(t.Features)
		l, err := fromTable(t, a, s, seed, []int{f}, func(dst []float32, i int) []float32 { return append(dst, t.X[i*f:(i+1)*f]...) })
		l.Left = left
		if err == nil && s.Balance && t.Classes != nil && a.Answers() != arch.Number {
			l.Train, l.Made = t.balance(l.Train, l.Spec.Std, seed)
		}
		return l, err
	case store.DatasetPhotos:
		return loadPhotos(ctx, src, a, s, seed)
	case store.DatasetSounds:
		return loadSounds(ctx, src, s, seed)
	case store.DatasetPhotoTable:
		arc, err := OpenArchive(src.CSV)
		if err != nil {
			return Loaded{}, err
		}
		name, b, err := arc.Table()
		if err != nil {
			return Loaded{}, err
		}
		t, err := ParseTable(bytes.NewReader(b), src.Target, src.Hints(), src.Columns...)
		if err != nil {
			return Loaded{}, err
		}
		if schema.PhotoColumn(t.Columns) < 0 {
			return Loaded{}, fmt.Errorf("%w: no column of data.csv names the photos", ErrBadTable)
		}
		var keep []int
		var pixels []uint8
		for i, cell := range t.Photos {
			if err := ctx.Err(); err != nil {
				return Loaded{}, err
			}
			p := arc.Find(name, cell)
			if p == "" {
				continue
			}
			px, err := arc.Photo(p)
			if err != nil {
				continue
			}
			keep = append(keep, i)
			pixels = append(pixels, px...)
			if len(keep) > MaxPhotos {
				return Loaded{}, fmt.Errorf("%w: at most %d photos", ErrBadTable, MaxPhotos)
			}
		}
		skipped := t.Rows - len(keep)
		t.keep(keep)
		t.Skipped += skipped
		if t.Rows < MinRows {
			return Loaded{}, fmt.Errorf("%w: only %d rows have a photo the server can read; at least %d are needed", ErrBadTable, t.Rows, MinRows)
		}
		f := len(t.Features)
		return fromTable(t, a, s, seed, []int{schema.PhotoPixels + f}, func(dst []float32, i int) []float32 {
			dst = schema.Floats(dst, pixels[i*schema.PhotoPixels:(i+1)*schema.PhotoPixels])
			return append(dst, t.X[i*f:(i+1)*f]...)
		})
	case store.DatasetMNIST:
		if err := datasets.DownloadMNIST(ctx, src.MNISTDir); err != nil {
			return Loaded{}, fmt.Errorf("couldn't download the handwritten digits: %w", err)
		}
		tr, te, err := datasets.MNIST(src.MNISTDir, data.BatchSize(s.BatchSize), data.Shuffle(seed))
		if err != nil {
			return Loaded{}, err
		}
		return Loaded{Train: tr, Test: te, Spec: arch.Spec{InputShape: []int{1, 28, 28}, Labels: []string{"0", "1", "2", "3", "4", "5", "6", "7", "8", "9"}}}, nil
	}
	return Loaded{}, fmt.Errorf("training: unknown dataset kind %d", src.Kind)
}

// fromTable splits a parsed table for architecture a; input writes one
// example of the given shape.
func fromTable(t *Table, a arch.Architecture, s store.Settings, seed uint64, shape []int, input func([]float32, int) []float32) (Loaded, error) {
	mean, std := t.Stats()
	l := Loaded{Features: t.Features, Columns: t.Columns, Skipped: t.Skipped,
		Spec: arch.Spec{InputShape: shape, Mean: mean, Std: std}}
	proto := &examples{shape: shape, input: input}
	switch a.Answers() {
	case arch.Number:
		if !t.Numeric {
			return Loaded{}, fmt.Errorf("%w: a number model needs a number in every row of %q", ErrBadTable, t.Target)
		}
		m, sd := stats(t.V, 1, t.Rows)
		l.Spec.Labels, l.Spec.TargetMean, l.Spec.TargetStd = []string{t.Target}, m[0], sd[0]
		proto.num = t.V
	default:
		if t.Classes == nil {
			return Loaded{}, fmt.Errorf("%w: the %q column has too many different values to pick from; try a number model", ErrBadTable, t.Target)
		}
		l.Spec.Labels = t.Classes
		proto.cls = t.Y
	}
	var err error
	l.Train, l.Test, err = splitBy(t.When, t.Rows, s.HoldOut, seed, s.BatchSize, proto)
	l.Copies = Copies(l.Train)
	if l.Test != nil && t.DateColumn != "" {
		l.HeldOutBy = t.DateColumn
	}
	return l, err
}

// loadPhotos reads a ZIP of photos sorted into one folder per answer.
func loadPhotos(ctx context.Context, src Source, a arch.Architecture, s store.Settings, seed uint64) (Loaded, error) {
	arc, err := OpenArchive(src.CSV)
	if err != nil {
		return Loaded{}, err
	}
	folders, _ := arc.Folders()
	labels, err := PhotoLabels(folders)
	if err != nil {
		return Loaded{}, err
	}
	var pixels []uint8
	var cls []int32
	skipped := 0
	for c, label := range labels {
		for _, name := range folders[label] {
			if err := ctx.Err(); err != nil {
				return Loaded{}, err
			}
			px, err := arc.Photo(name)
			if err != nil {
				skipped++
				continue
			}
			pixels = append(pixels, px...)
			cls = append(cls, int32(c))
		}
	}
	if len(cls) < MinRows {
		return Loaded{}, fmt.Errorf("%w: only %d photos could be read; at least %d are needed", ErrBadTable, len(cls), MinRows)
	}
	shape := []int{3, schema.PhotoSize, schema.PhotoSize}
	l := Loaded{Spec: arch.Spec{InputShape: shape, Labels: labels}, Skipped: skipped}
	l.Train, l.Test, err = split(len(cls), s.HoldOut, seed, s.BatchSize, &examples{
		shape: shape,
		input: func(dst []float32, i int) []float32 {
			return schema.Floats(dst, pixels[i*schema.PhotoPixels:(i+1)*schema.PhotoPixels])
		},
		cls: cls,
	})
	l.Copies = Copies(l.Train)
	return l, err
}

// loadSounds reads a ZIP of sounds sorted into one folder per answer.
func loadSounds(ctx context.Context, src Source, s store.Settings, seed uint64) (Loaded, error) {
	arc, err := OpenArchive(src.CSV)
	if err != nil {
		return Loaded{}, err
	}
	folders, _ := arc.FoldersOf(schema.IsSoundName)
	labels, err := SoundLabels(folders)
	if err != nil {
		return Loaded{}, err
	}
	var samples []int16
	var cls []int32
	skipped := 0
	for c, label := range labels {
		for _, name := range folders[label] {
			if err := ctx.Err(); err != nil {
				return Loaded{}, err
			}
			one, err := arc.Sound(name)
			if err != nil {
				skipped++
				continue
			}
			samples = append(samples, one...)
			cls = append(cls, int32(c))
		}
	}
	if len(cls) < MinRows {
		return Loaded{}, fmt.Errorf("%w: only %d sounds could be read; at least %d are needed. Sounds must be WAV files", ErrBadTable, len(cls), MinRows)
	}
	shape := []int{schema.SoundSamples}
	l := Loaded{Spec: arch.Spec{InputShape: shape, Labels: labels}, Skipped: skipped}
	l.Train, l.Test, err = split(len(cls), s.HoldOut, seed, s.BatchSize, &examples{
		shape: shape,
		input: func(dst []float32, i int) []float32 {
			return schema.SoundFloats(dst, samples[i*schema.SoundSamples:(i+1)*schema.SoundSamples])
		},
		cls: cls,
	})
	l.Copies = Copies(l.Train)
	return l, err
}

// MaxSounds bounds the sounds of one dataset.
const MaxSounds = 20_000

// SoundLabels returns the answers a ZIP of sound folders teaches: every
// folder with a sound in it, sorted.
func SoundLabels(folders map[string][]string) ([]string, error) {
	return folderLabels(folders, "sounds", MaxSounds)
}

// PhotoLabels returns the answers a ZIP of photo folders teaches: every
// folder with a photo in it, sorted.
func PhotoLabels(folders map[string][]string) ([]string, error) {
	return folderLabels(folders, "photos", MaxPhotos)
}

// folderLabels returns the folders holding any of what, sorted.
func folderLabels(folders map[string][]string, what string, most int) ([]string, error) {
	var labels []string
	total := 0
	for name, files := range folders {
		if len(files) > 0 {
			labels = append(labels, name)
			total += len(files)
		}
	}
	slices.Sort(labels)
	switch {
	case len(labels) == 0:
		return nil, fmt.Errorf("%w: the ZIP has no %s in folders. Put the %s of each answer in a folder named after it", ErrBadTable, what, what)
	case len(labels) == 1:
		return nil, fmt.Errorf("%w: all %s are in one folder, %q, so there is nothing to tell apart. Add a folder for each other answer", ErrBadTable, what, labels[0])
	case len(labels) > MaxClasses:
		return nil, fmt.Errorf("%w: at most %d folders", ErrBadTable, MaxClasses)
	case total > most:
		return nil, fmt.Errorf("%w: at most %d %s", ErrBadTable, most, what)
	}
	return labels, nil
}

// Architectures lists the model types that can learn from a dataset.
func Architectures(d store.Dataset) []string {
	var out []string
	for _, a := range arch.Every() {
		switch d.Kind {
		case store.DatasetTable:
			if a.Teach != nil {
				// A search model learns from text: passages in the answer
				// column, with the questions they answer beside them or
				// alone.
				if !d.NumberTarget && (schema.HasText(d.Columns) || len(d.Labels) > 50) {
					out = append(out, a.Name)
				}
				continue
			}
			if a.Input != arch.Table {
				continue
			}
			switch {
			case a.Unanswered && d.Skipped == 0:
			case a.Scale:
				if arch.Ordered(d.Labels) != nil {
					out = append(out, a.Name)
				}
			case a.Order:
				names := make([]string, len(d.Columns))
				for i, c := range d.Columns {
					names[i] = c.Name
				}
				if (d.NumberTarget || len(d.Labels) == 2) && arch.ListColumn(names) != "" {
					out = append(out, a.Name)
				}
			case a.Answers() == arch.Details:
				// Free text, and a column beside it to pull out of it.
				if schema.HasText(d.Columns) && len(d.Columns) >= 2 {
					out = append(out, a.Name)
				}
			case a.Also:
				if d.NumberTarget && slices.ContainsFunc(d.Columns, func(c schema.Column) bool { return c.Kind == schema.Number }) {
					out = append(out, a.Name)
				}
			case a.Outcome:
				if d.NumberTarget || len(d.Labels) == 2 {
					out = append(out, a.Name)
				}
			case a.Target == arch.NoTarget && a.Text:
				// Free text beside the answer, or as many answers as
				// there are rows, as a column of messages has.
				if schema.HasText(d.Columns) || !d.NumberTarget && len(d.Labels) > 50 {
					out = append(out, a.Name)
				}
			case a.Target == arch.NoTarget || a.Target == arch.ItemTarget || a.Target == arch.ActionTarget:
				out = append(out, a.Name)
			case a.Target == arch.ValueTarget:
				if d.NumberTarget {
					out = append(out, a.Name)
				}
			case a.Answers() == arch.Number || a.NumberTarget:
				if d.NumberTarget {
					out = append(out, a.Name)
				}
			case len(d.Labels) >= 2 && (a.Custom || a.AnyText || a.Text == schema.HasText(d.Columns)):
				out = append(out, a.Name)
			}
		case store.DatasetPhotos:
			if a.Input == arch.Image && !a.Fixed() || a.FromFolders && a.Input == arch.PhotosAndWords {
				out = append(out, a.Name)
			}
		case store.DatasetSounds:
			if a.Input == arch.Sound || a.FromFolders && a.Input == arch.Recording {
				out = append(out, a.Name)
			}
		case store.DatasetBoxes:
			// Photos with masks are outlined; photos with boxes, found.
			if a.Input == arch.Scene && (a.Answers() == arch.Outline) == (d.Target == OutlineTarget) {
				out = append(out, a.Name)
			}
		case store.DatasetPhotoTable:
			if a.Input == arch.PhotoTable {
				out = append(out, a.Name)
			}
		case store.DatasetMNIST:
			if a.Input == arch.Image && slices.Equal(a.Spec.InputShape, d.InputShape) {
				out = append(out, a.Name)
			}
		case store.DatasetText:
			if a.Answers() == arch.Written && !a.Custom {
				out = append(out, a.Name)
			}
		}
	}
	return out
}

// balance adds made-up rows of each rare answer to train, a table's
// examples, between real rows with that answer, until each answer has as
// many as the most common one: SMOTE. A number blends between the two
// rows; a category, yes-or-no or text, and a number that may be empty, is
// copied whole from one of them.
// Rows kept aside for scoring are never used or added to. std is each
// number's spread, so near is judged fairly across columns. It returns
// the examples and how many were made.
func (t *Table) balance(train Set, std []float32, seed uint64) (Set, int) {
	e, ok := train.(*examples)
	if !ok || e.cls == nil {
		return train, 0
	}
	f := len(t.Features)
	groups := make([]synth.Group, 0, len(t.Columns))
	for _, c := range t.Columns {
		groups = append(groups, synth.Group{Width: c.Width(), Blend: c.Kind == schema.Number && !c.Blank})
	}
	scale := make([]float32, len(std))
	for i, s := range std {
		if s > 0 {
			scale[i] = 1 / s
		}
	}
	mx, my := synth.Balance(t.X, f, e.cls, e.rows, groups, scale, MaxRows-len(e.rows), seed)
	if len(my) == 0 {
		return train, 0
	}
	n := len(e.cls)
	real := e.input
	b := &examples{shape: e.shape, batch: e.batch, seed: e.seed, cls: append(slices.Clone(e.cls), my...)}
	b.input = func(dst []float32, i int) []float32 {
		if i < n {
			return real(dst, i)
		}
		return append(dst, mx[(i-n)*f:(i-n+1)*f]...)
	}
	b.rows = slices.Clone(e.rows)
	for k := range my {
		b.rows = append(b.rows, n+k)
	}
	b.epoch.Store(e.epoch.Load())
	b.made = len(my)
	return b, len(my)
}

// realOnly is set without the made-up rows balance added, for scoring a
// model on the rows it learned from when none were kept aside.
// labelCounts counts the real examples of set with each of n labels; nil
// when set doesn't hold labels.
func labelCounts(set Set, n int) []int64 {
	e, ok := set.(*examples)
	if !ok || e.cls == nil || n == 0 {
		return nil
	}
	out := make([]int64, n)
	for _, i := range e.rows[:len(e.rows)-e.made] {
		if c := e.cls[i]; c >= 0 && int(c) < n {
			out[c]++
		}
	}
	return out
}

func realOnly(set Set) Set {
	e, ok := set.(*examples)
	if !ok || e.made == 0 {
		return set
	}
	r := &examples{rows: e.rows[:len(e.rows)-e.made], shape: e.shape, input: e.input, cls: e.cls, num: e.num, batch: e.batch, seed: e.seed}
	r.epoch.Store(e.epoch.Load())
	return r
}
