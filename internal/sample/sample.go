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

// Package sample picks the rows a model learns from when a query gives
// more than it can learn from at once. It reads the rows once, as they
// come, and holds no more than it keeps:
//
//   - a table with an answer keeps a random share of each answer
//     (stratified), so every answer keeps its share and rare ones aren't
//     lost; without an answer, or with a number for one, plain random;
//   - a history of many customers or machines keeps the whole history of
//     some of them, picked at random, so no history has holes in it;
//   - a history of only a few keeps all of them and their most recent
//     rows, since leaving one out would lose too much.
//
// How many rows it keeps depends on the memory the server has for
// training and on how wide the rows are, up to what training takes.
// Exact copies of a row are dropped when the table has an id column, as a
// repeated id means the row was loaded twice. The rows kept are then
// checked against all of them.
//
// The picking is random but repeatable: the same rows, in the same order,
// give the same sample every time.
package sample

import (
	"container/heap"
	"hash/maphash"
	"math"
	"math/rand/v2"
	"slices"
	"strings"
	"time"

	"github.com/gsoultan/mimir-server/internal/forecast"
)

// The ways rows are picked.
const (
	All        = "all"        // every row: there were few enough
	Random     = "random"     // at random
	Stratified = "stratified" // at random within each answer
	Whole      = "whole"      // every row of ids picked at random
	Recent     = "recent"     // every id, its most recent rows
)

// What decides how many rows are kept.
const (
	ByTraining = "training" // training's own limit on rows
	ByMemory   = "memory"   // the memory the server has for training
)

const (
	// MinGroups is how many different ids a history needs in its first
	// rows to be sampled by whole ids rather than by time.
	MinGroups = 200
	// maxClasses is the most answer values sampled one by one; more is
	// sampled at random.
	maxClasses = 100
	// floor is how many rows of each answer are kept aside, so a rare one
	// keeps its exact share.
	floor = 1000
	// maxCopies bounds the rows looked at for exact copies.
	maxCopies = 8_000_000
	// minKeep is the fewest rows a memory limit leaves.
	minKeep = 10_000
	// widthRows is how many rows are read before the width is measured.
	widthRows = 1000
	// memoryShare is the share of the training memory one table may use.
	memoryShare = 0.25
)

// Plan says what is being sampled.
type Plan struct {
	// Max is the most rows training takes.
	Max int
	// Memory is the memory the server has for training, in bytes; 0
	// leaves the limit to Max.
	Memory int64
	// Answer names the answer column of a table; Who and When the id and
	// date columns of a history. Any may be "".
	Answer, Who, When string
	// Decide, when set, is asked once the rows pass the limit, with the
	// rows read so far, for the columns a plan left empty.
	Decide func(columns []string, rows [][]string) (answer, who, when string)
	// Seed makes the picking repeatable; the same seed picks the same rows.
	Seed uint64
	// Newest keeps the newest rows by When, of every id, however many ids
	// there are: for rows that are all needed up to now, such as a
	// forecast's orders, where leaving a customer out would leave them
	// out of every plan.
	Newest bool
}

// Report says what was kept and why.
type Report struct {
	Method string
	// Seen counts the rows read, after copies; Kept the rows kept.
	Seen, Kept int64
	// Limit is how many rows could be kept, LimitBy what set it.
	Limit   int64
	LimitBy string
	// Memory is the memory for training, RowBytes what one row takes
	// while a model learns, Fits how many rows fit in the share one table
	// may use, and Max training's own limit.
	Memory, RowBytes, Fits, Max int64
	// Groups estimates the different ids in a history, GroupsKept those
	// whose rows were kept.
	Groups, GroupsKept int64
	// From is the earliest day kept by Recent, as 2006-01-02.
	From string
	// Copies counts exact copies left out, of the id column IDColumn.
	Copies   int64
	IDColumn string
	// Capped says the query had more rows than are read.
	Capped bool
	// Threshold is the key under which Whole kept an id (see GroupKey);
	// 2 when every id was kept.
	Threshold float64
	// Answer, Who and When are the columns the picking went by.
	Answer, Who, When string
	// Checks compare the rows kept with all of them; Matches says every
	// check passed. Empty when every row was kept or the newest were.
	Checks  []Check
	Matches bool
}

// Check compares one column's share of a value, or its average, between
// all rows and the rows kept.
type Check struct {
	Column string
	// Value is the value whose share is compared; "" for the average.
	Value     string
	All, Kept float64
	OK        bool
}

// MaxScan bounds the rows a sample reads.
const MaxScan = 50_000_000

type item struct {
	key  float64
	id   int64
	row  []string
	cls  int
	day  int
	when bool
}

// Sampler takes a query's rows one at a time.
type Sampler struct {
	plan                Plan
	cols                []string
	ai, wi, ti          int
	limit               int
	limitBy             string
	rowBytes, fits      int64
	widthSum            int64
	mode                string
	seen, next, copies  int64
	capped              bool
	buf                 []*item
	rng                 *rand.Rand
	idCol               int
	copySet             map[uint64]struct{}
	copyOn, copyDecided bool
	// Random and Stratified.
	top      maxHeap
	capacity int
	classes  map[string]int
	names    []string
	counts   []int64
	floors   []maxHeap
	stratify bool
	// Whole.
	groups map[string]*group
	gheap  groupHeap
	gtotal int
	thresh float64
	// Recent.
	newest dayHeap
	// The checks, over every row.
	all *stats
}

// New starts a sample of rows with these columns.
func New(columns []string, p Plan) *Sampler {
	if p.Max <= 0 {
		p.Max = 1_000_000
	}
	s := &Sampler{plan: p, cols: columns, limit: p.Max, limitBy: ByTraining, idCol: -1, thresh: 2,
		rng: rand.New(rand.NewPCG(p.Seed, p.Seed^0x9e3779b97f4a7c15)), copySet: map[uint64]struct{}{}}
	s.setColumns(p.Answer, p.Who, p.When)
	s.all = newStats(len(columns))
	return s
}

func (s *Sampler) setColumns(answer, who, when string) {
	s.ai, s.wi, s.ti = index(s.cols, answer), index(s.cols, who), index(s.cols, when)
}

func index(cols []string, name string) int {
	if name == "" {
		return -1
	}
	for i, c := range cols {
		if strings.EqualFold(strings.TrimSpace(c), strings.TrimSpace(name)) {
			return i
		}
	}
	return -1
}

// Full says no more rows are wanted: MaxScan were read.
func (s *Sampler) Full() bool { return s.capped }

// Add takes the next row. The sampler keeps the slice.
func (s *Sampler) Add(row []string) {
	if s.capped {
		return
	}
	if s.seen+s.copies >= MaxScan {
		s.capped = true
		return
	}
	if s.copy(row) {
		return
	}
	s.seen++
	s.all.add(row)
	it := &item{id: s.next, row: row}
	s.next++
	if s.mode == "" {
		if s.seen <= widthRows {
			for _, c := range row {
				s.widthSum += int64(len(c)) + 1
			}
			if s.seen == widthRows {
				s.setLimit()
			}
		}
		s.buf = append(s.buf, it)
		if len(s.buf) > s.limit && s.limitSet() {
			s.choose()
		}
		return
	}
	s.add(it)
}

func (s *Sampler) limitSet() bool { return s.seen >= widthRows }

// setLimit works out how many rows fit, from the rows read so far.
func (s *Sampler) setLimit() {
	n := max(s.seen, 1)
	raw := s.widthSum / n
	// A row is held as text, then as CSV, then as numbers in the tensors
	// a model learns from, with the copies training makes along the way.
	s.rowBytes = 3*raw + int64(len(s.cols))*4*6 + 160
	s.limit, s.limitBy = s.plan.Max, ByTraining
	if s.plan.Memory > 0 {
		s.fits = int64(float64(s.plan.Memory)*memoryShare) / s.rowBytes
		if s.fits < int64(s.limit) {
			s.limit, s.limitBy = int(max(s.fits, minKeep)), ByMemory
		}
	}
}

// copy reports whether row repeats an earlier row exactly, in a table
// with an id column; until that's known it only remembers the row.
func (s *Sampler) copy(row []string) bool {
	if s.copyDecided && !s.copyOn {
		return false
	}
	if len(s.copySet) >= maxCopies {
		return false
	}
	h := hashRow(row)
	if _, ok := s.copySet[h]; ok {
		if s.copyDecided {
			s.copies++
			return true
		}
		// Undecided: kept for now, and taken out if there is an id column.
		s.copySet[h] = struct{}{}
		return false
	}
	s.copySet[h] = struct{}{}
	return false
}

func hashRow(row []string) uint64 {
	var h maphash.Hash
	h.SetSeed(fixedSeed)
	for _, c := range row {
		h.WriteString(c)
		h.WriteByte(0)
	}
	return h.Sum64()
}

// fixedSeed hashes rows for finding copies, which only compares rows of
// one read with each other.
var fixedSeed = maphash.MakeSeed()

// decideCopies looks for an id column in the rows read so far, and when
// there is one takes the copies out of them.
func (s *Sampler) decideCopies() {
	if s.copyDecided {
		return
	}
	s.copyDecided = true
	s.idCol = s.findID()
	if s.idCol < 0 {
		s.copySet = nil
		return
	}
	s.copyOn = true
	seen := make(map[uint64]struct{}, len(s.buf))
	kept := s.buf[:0]
	for _, it := range s.buf {
		h := hashRow(it.row)
		if _, ok := seen[h]; ok {
			s.copies++
			s.seen--
			s.all.remove(it.row)
			continue
		}
		seen[h] = struct{}{}
		kept = append(kept, it)
	}
	clear(s.buf[len(kept):])
	s.buf = kept
}

// findID finds a column named like an id whose values are nearly all
// different in the rows read so far.
func (s *Sampler) findID() int {
	if len(s.buf) < 20 {
		return -1
	}
	for i, c := range s.cols {
		n := strings.ToLower(strings.TrimSpace(c))
		if i == s.wi || !(n == "id" || strings.HasSuffix(n, "_id") || strings.HasSuffix(n, "id") || n == "uuid" || strings.HasSuffix(n, "_uuid")) {
			continue
		}
		vals := make(map[string]struct{}, len(s.buf))
		blank := false
		for _, it := range s.buf {
			v := it.row[i]
			if v == "" {
				blank = true
				break
			}
			vals[v] = struct{}{}
		}
		if !blank && float64(len(vals)) >= 0.98*float64(len(s.buf)) {
			return i
		}
	}
	return -1
}

// choose picks the way to sample once the rows pass the limit, and moves
// the rows read so far into it.
func (s *Sampler) choose() {
	s.decideCopies()
	if len(s.buf) <= s.limit {
		return // the copies brought it back under
	}
	if s.plan.Decide != nil {
		a, w, t := s.plan.Decide(s.cols, rowsOf(s.buf))
		s.setColumns(cmpOr(s.plan.Answer, a), cmpOr(s.plan.Who, w), cmpOr(s.plan.When, t))
	}
	switch {
	case s.plan.Newest && s.ti >= 0:
		s.mode = Recent
	case s.wi >= 0 && s.ti >= 0 && s.distinct(s.wi, MinGroups) < MinGroups:
		s.mode = Recent
	case s.wi >= 0:
		s.mode = Whole
	case s.ai >= 0 && s.distinct(s.ai, maxClasses+1) <= maxClasses:
		s.mode, s.stratify = Stratified, true
	default:
		s.mode = Random
	}
	s.capacity = s.limit
	if s.stratify {
		s.capacity += max(s.limit/50, floor)
		s.classes = map[string]int{}
	}
	buf := s.buf
	s.buf = nil
	for _, it := range buf {
		s.add(it)
	}
}

func cmpOr(a, b string) string {
	if a != "" {
		return a
	}
	return b
}

func rowsOf(items []*item) [][]string {
	rows := make([][]string, len(items))
	for i, it := range items {
		rows[i] = it.row
	}
	return rows
}

// distinct counts the different values of column c, stopping at most.
func (s *Sampler) distinct(c, most int) int {
	vals := map[string]struct{}{}
	for _, it := range s.buf {
		vals[it.row[c]] = struct{}{}
		if len(vals) >= most {
			break
		}
	}
	return len(vals)
}

func (s *Sampler) add(it *item) {
	switch s.mode {
	case Random, Stratified:
		it.key = s.rng.Float64()
		if s.stratify {
			v := it.row[s.ai]
			c, ok := s.classes[v]
			if !ok {
				c = len(s.names)
				s.classes[v] = c
				s.names = append(s.names, v)
				s.counts = append(s.counts, 0)
				s.floors = append(s.floors, nil)
			}
			it.cls = c
			s.counts[c]++
			s.floors[c].keep(it, floor)
		}
		s.top.keep(it, s.capacity)
	case Whole:
		s.addWhole(it)
	case Recent:
		it.day, it.when = forecast.ParseDay(it.row[s.ti])
		s.newest.keep(it, s.limit)
	}
}

// GroupKey places an id at random in [0, 1), the same for the same seed.
// Ids under a threshold are kept, so tables sampled with the same seed
// keep the same ids.
func GroupKey(seed uint64, id string) float64 {
	// FNV-1a, then splitmix64: no seed state, so it is the same in every
	// process.
	h := uint64(14695981039346656037) ^ seed
	for i := 0; i < len(id); i++ {
		h ^= uint64(id[i])
		h *= 1099511628211
	}
	h += 0x9e3779b97f4a7c15
	h = (h ^ (h >> 30)) * 0xbf58476d1ce4e5b9
	h = (h ^ (h >> 27)) * 0x94d049bb133111eb
	h ^= h >> 31
	return float64(h>>11) / (1 << 53)
}

type group struct {
	who   string
	key   float64
	rows  []*item
	index int
}

func (s *Sampler) addWhole(it *item) {
	who := it.row[s.wi]
	k := GroupKey(s.plan.Seed, who)
	if k >= s.thresh {
		return
	}
	if s.groups == nil {
		s.groups = map[string]*group{}
	}
	g := s.groups[who]
	if g == nil {
		g = &group{who: who, key: k}
		s.groups[who] = g
		heap.Push(&s.gheap, g)
	}
	g.rows = append(g.rows, it)
	s.gtotal++
	for s.gtotal > s.limit {
		out := heap.Pop(&s.gheap).(*group)
		s.thresh = out.key
		s.gtotal -= len(out.rows)
		delete(s.groups, out.who)
	}
}

// Threshold is the key under which Whole keeps an id; 2 keeps every id.
func (s *Sampler) Threshold() float64 {
	if s.mode != Whole {
		return 2
	}
	return s.thresh
}

// Mode is the way the rows are being picked: "" while every row is kept.
func (s *Sampler) Mode() string { return s.mode }

// Done returns the rows kept, in the order they came, and what happened.
func (s *Sampler) Done() ([][]string, Report) {
	if !s.limitSet() {
		s.setLimit()
	}
	s.decideCopies()
	if s.mode == "" && len(s.buf) > s.limit {
		s.choose()
	}
	var kept []*item
	switch s.mode {
	case "":
		kept = s.buf
	case Random:
		kept = s.top
	case Stratified:
		kept = s.stratified()
	case Whole:
		for _, g := range s.groups {
			kept = append(kept, g.rows...)
		}
	case Recent:
		kept = s.newest
	}
	slices.SortFunc(kept, func(a, b *item) int { return int(a.id - b.id) })
	rows := rowsOf(kept)
	r := Report{Method: cmpOr(s.mode, All), Seen: s.seen, Kept: int64(len(rows)), Limit: int64(s.limit), LimitBy: s.limitBy,
		Memory: s.plan.Memory, RowBytes: s.rowBytes, Fits: s.fits, Max: int64(s.plan.Max), Copies: s.copies, Capped: s.capped, Threshold: s.Threshold()}
	if s.idCol >= 0 {
		r.IDColumn = s.cols[s.idCol]
	}
	if s.ai >= 0 {
		r.Answer = s.cols[s.ai]
	}
	if s.wi >= 0 {
		r.Who = s.cols[s.wi]
	}
	if s.ti >= 0 {
		r.When = s.cols[s.ti]
	}
	switch s.mode {
	case Whole:
		r.GroupsKept = int64(len(s.groups))
		// The ids kept are those under the threshold, a share of all of
		// them as large as the threshold.
		if s.thresh > 0 && s.thresh < 2 {
			r.Groups = int64(math.Round(float64(r.GroupsKept) / s.thresh))
		}
	case Recent:
		first := math.MaxInt
		for _, it := range kept {
			if it.when && it.day < first {
				first = it.day
			}
		}
		if first != math.MaxInt {
			r.From = time.Unix(int64(first)*86400, 0).UTC().Format(time.DateOnly)
		}
	}
	if s.mode != "" && s.mode != Recent {
		some := newStats(len(s.cols))
		for _, row := range rows {
			some.add(row)
		}
		r.Checks, r.Matches = compare(s.cols, s.ai, s.all, some)
	}
	return rows, r
}

// stratified takes from each answer its share of the rows kept.
func (s *Sampler) stratified() []*item {
	n := len(s.counts)
	var total int64
	for _, c := range s.counts {
		total += c
	}
	want := make([]int, n)
	type rem struct {
		c int
		r float64
	}
	var rems []rem
	left := s.limit
	for c, k := range s.counts {
		exact := float64(s.limit) * float64(k) / float64(total)
		want[c] = min(int(exact), int(k))
		left -= want[c]
		rems = append(rems, rem{c, exact - math.Floor(exact)})
	}
	slices.SortFunc(rems, func(a, b rem) int {
		if a.r != b.r {
			if a.r > b.r {
				return -1
			}
			return 1
		}
		return a.c - b.c
	})
	for i := 0; left > 0 && i < len(rems); i++ {
		if c := rems[i].c; int64(want[c]) < s.counts[c] {
			want[c]++
			left--
		}
	}
	// Each answer's rows with the smallest keys: those in the main heap
	// and those kept aside.
	pool := make([][]*item, n)
	seen := map[int64]bool{}
	for _, it := range s.top {
		pool[it.cls] = append(pool[it.cls], it)
		seen[it.id] = true
	}
	for c, f := range s.floors {
		for _, it := range f {
			if !seen[it.id] {
				pool[c] = append(pool[c], it)
			}
		}
	}
	var out []*item
	short := 0
	for c := range pool {
		slices.SortFunc(pool[c], func(a, b *item) int { return cmpKey(a.key, b.key) })
		k := min(want[c], len(pool[c]))
		short += want[c] - k
		out = append(out, pool[c][:k]...)
		pool[c] = pool[c][k:]
	}
	// Rarely an answer has fewer than its share at hand; the others make
	// up the difference, smallest keys first.
	if short > 0 {
		var rest []*item
		for _, p := range pool {
			rest = append(rest, p...)
		}
		slices.SortFunc(rest, func(a, b *item) int { return cmpKey(a.key, b.key) })
		out = append(out, rest[:min(short, len(rest))]...)
	}
	return out
}

func cmpKey(a, b float64) int {
	switch {
	case a < b:
		return -1
	case a > b:
		return 1
	}
	return 0
}

// maxHeap keeps the items with the smallest keys, the largest on top.
type maxHeap []*item

func (h maxHeap) Len() int           { return len(h) }
func (h maxHeap) Less(i, j int) bool { return h[i].key > h[j].key }
func (h maxHeap) Swap(i, j int)      { h[i], h[j] = h[j], h[i] }
func (h *maxHeap) Push(x any)        { *h = append(*h, x.(*item)) }
func (h *maxHeap) Pop() any {
	old := *h
	it := old[len(old)-1]
	old[len(old)-1] = nil
	*h = old[:len(old)-1]
	return it
}

func (h *maxHeap) keep(it *item, n int) {
	if len(*h) < n {
		heap.Push(h, it)
		return
	}
	if n > 0 && it.key < (*h)[0].key {
		(*h)[0] = it
		heap.Fix(h, 0)
	}
}

// dayHeap keeps the newest items, the oldest on top; of one day the
// later rows count as newer.
type dayHeap []*item

func older(a, b *item) bool {
	if a.when != b.when {
		return !a.when
	}
	if a.day != b.day {
		return a.day < b.day
	}
	return a.id < b.id
}

func (h dayHeap) Len() int           { return len(h) }
func (h dayHeap) Less(i, j int) bool { return older(h[i], h[j]) }
func (h dayHeap) Swap(i, j int)      { h[i], h[j] = h[j], h[i] }
func (h *dayHeap) Push(x any)        { *h = append(*h, x.(*item)) }
func (h *dayHeap) Pop() any {
	old := *h
	it := old[len(old)-1]
	old[len(old)-1] = nil
	*h = old[:len(old)-1]
	return it
}

func (h *dayHeap) keep(it *item, n int) {
	if len(*h) < n {
		heap.Push(h, it)
		return
	}
	if older((*h)[0], it) {
		(*h)[0] = it
		heap.Fix(h, 0)
	}
}

// groupHeap holds ids by key, the largest on top.
type groupHeap []*group

func (h groupHeap) Len() int           { return len(h) }
func (h groupHeap) Less(i, j int) bool { return h[i].key > h[j].key }
func (h groupHeap) Swap(i, j int) {
	h[i], h[j] = h[j], h[i]
	h[i].index, h[j].index = i, j
}
func (h *groupHeap) Push(x any) {
	g := x.(*group)
	g.index = len(*h)
	*h = append(*h, g)
}
func (h *groupHeap) Pop() any {
	old := *h
	g := old[len(old)-1]
	old[len(old)-1] = nil
	*h = old[:len(old)-1]
	return g
}
