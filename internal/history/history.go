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

package history

import (
	"cmp"
	"fmt"
	"math"
	"slices"
	"strconv"
	"strings"

	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/plain"
	"github.com/gsoultan/mimir-server/internal/tidy"
)

// event is one row of a log: its day, the numbers the spec reads from
// it (NaN when a cell isn't one), whether it passes each condition, and
// the kept details it carries.
type event struct {
	day  int
	nums []float64
	// known is, for a log with days between two dates, the later day each
	// number needs, so none is used before both have come.
	known []int
	ok    []bool
	keep  []string
}

// entity is one id's rows, per log, oldest first. Rows of a log that
// names only some of the id's columns are shared by every id they fit.
type entity struct {
	who     []string
	logs    [][]event
	first   int
	details []string
}

// logSlots are where a log's measures and question read: the header
// index of each number column, and each condition.
type logSlots struct {
	nums  []numAt
	conds []resolved
	keeps []int // header index of each Keep of this log
}

// numAt is where a number is read: the header index of its column, and
// of the date it counts days from, -1 for a plain number.
type numAt struct{ col, from int }

// table is how a log's or the details table's rows name what they are
// about: the header index of each of Spec.Who, -1 for one it lacks.
type table struct {
	at   []int
	full bool // it has them all
}

// tableOf finds the columns of Who in log i's header (-1 the details).
func (s Spec) tableOf(i int, header []string, what string) (table, error) {
	t := table{at: make([]int, len(s.Who())), full: true}
	for k := range t.at {
		c := s.WhoAt(i, k)
		if c == "" {
			t.at[k], t.full = -1, false
			continue
		}
		if t.at[k] = columnAt(header, c); t.at[k] < 0 {
			return t, bad("the %s have no column %s", what, c)
		}
	}
	return t, nil
}

// key is the id a row names, by the columns the table has; "" when one
// of them is empty.
func (t table) key(row []string) string {
	return keyOf(t.at, func(k int) string { return cell(row, t.at[k]) })
}

// of is the key of the table's rows about an id.
func (t table) of(who []string) string {
	return keyOf(t.at, func(k int) string { return who[k] })
}

// who are the values of a row's id.
func (t table) who(row []string) []string {
	vals := make([]string, len(t.at))
	for k, at := range t.at {
		vals[k] = cell(row, at)
	}
	return vals
}

// keySep sits between the values of an id of several columns; no table
// has it in a cell.
const keySep = "\x1f"

// keyOf joins the values of the columns that are there; "" when one is
// empty.
func keyOf(at []int, value func(k int) string) string {
	key, first := "", true
	for k, a := range at {
		if a < 0 {
			continue
		}
		v := value(k)
		if v == "" {
			return ""
		}
		if !first {
			key += keySep
		}
		key, first = key+v, false
	}
	return key
}

type resolved struct {
	col int
	val string
	not bool
}

// measureAt is where a measure reads in its log's slots: the number and
// the condition, -1 for none.
type measureAt struct{ num, cond int }

// History is every id's rows, read as a spec says.
type History struct {
	Spec Spec
	ids  []string
	ents map[string]*entity
	// First and Last are the first and last days of any row; QLast the
	// last day of the question's log.
	First, Last, QLast int
	// Rows and Skipped count each log's rows read and left out (no id
	// or no date).
	Rows, Skipped []int
	// DetailRows counts the details table's rows.
	DetailRows int

	slots    []logSlots
	measures []measureAt
	question measureAt
	keepAt   [][2]int // per Keep: log, slot

	// tables are how each log names its ids. shared are the rows of the
	// logs that name only some of the id's columns, by those; an id seen
	// there alone, such as a known customer with a new product, is still
	// described by them.
	tables []table
	shared []map[string][]event
	// detailsBy are the same for a details table that names only some of
	// the columns, read as detailsTable says.
	detailsTable table
	detailsBy    map[string][]string
}

// Read reads the logs (CSV with a header row, in the order of s.Logs)
// and the details table, when s has one, as of day today.
func Read(s Spec, logs [][]byte, details []byte, today int) (*History, error) {
	s = s.Normal()
	if err := s.Check(); err != nil {
		return nil, err
	}
	if len(logs) != len(s.Logs) {
		return nil, bad("bring every history: %d of %d came", len(logs), len(s.Logs))
	}
	h := &History{Spec: s, ents: map[string]*entity{}, First: math.MaxInt, Last: math.MinInt, QLast: math.MinInt,
		Rows: make([]int, len(s.Logs)), Skipped: make([]int, len(s.Logs)), slots: make([]logSlots, len(s.Logs)),
		tables: make([]table, len(s.Logs)), shared: make([]map[string][]event, len(s.Logs))}
	headers := make([][]string, len(s.Logs))
	tables := make([][][]string, len(s.Logs))
	for i, b := range logs {
		if s.Reads >= Plainly {
			b = tidy.Read(b, tidy.Options{Query: s.Logs[i].Query != ""}).CSV
		}
		header, rows, err := forecast.ReadCSV(b)
		if err != nil {
			return nil, bad("the %s: %v", s.logName(i), err)
		}
		headers[i], tables[i] = header, rows
	}
	col := func(i int, name string) (int, error) {
		at := columnAt(headers[i], name)
		if at < 0 {
			return -1, bad("the %s have no column %s", s.logName(i), strings.TrimSpace(name))
		}
		return at, nil
	}
	// Where each measure and the question read.
	num := func(i int, name, from string) (int, error) {
		at := numAt{from: -1}
		var err error
		if at.col, err = col(i, name); err != nil {
			return -1, err
		}
		if from != "" {
			if at.from, err = col(i, from); err != nil {
				return -1, err
			}
		}
		if j := slices.Index(h.slots[i].nums, at); j >= 0 {
			return j, nil
		}
		h.slots[i].nums = append(h.slots[i].nums, at)
		return len(h.slots[i].nums) - 1, nil
	}
	cond := func(i int, c *Cond) (int, error) {
		if c == nil {
			return -1, nil
		}
		at, err := col(i, c.Column)
		if err != nil {
			return -1, err
		}
		h.slots[i].conds = append(h.slots[i].conds, resolved{at, s.norm(c.Value), c.Not})
		return len(h.slots[i].conds) - 1, nil
	}
	for _, m := range s.Measures {
		at := measureAt{num: -1}
		var err error
		if m.Agg != Count {
			if at.num, err = num(m.Log, m.Column, m.From); err != nil {
				return nil, err
			}
		}
		if at.cond, err = cond(m.Log, m.Where); err != nil {
			return nil, err
		}
		h.measures = append(h.measures, at)
	}
	q := s.Question
	h.question = measureAt{num: -1}
	var err error
	if q.Kind == Number {
		if h.question.num, err = num(q.Log, q.Column, ""); err != nil {
			return nil, err
		}
	}
	if h.question.cond, err = cond(q.Log, q.Where); err != nil {
		return nil, err
	}
	for _, k := range s.Keep {
		at, err := col(k.Log, k.Column)
		if err != nil {
			return nil, err
		}
		h.slots[k.Log].keeps = append(h.slots[k.Log].keeps, at)
		h.keepAt = append(h.keepAt, [2]int{k.Log, len(h.slots[k.Log].keeps) - 1})
	}

	for i, l := range s.Logs {
		tb, err := s.tableOf(i, headers[i], s.logName(i))
		if err != nil {
			return nil, err
		}
		h.tables[i] = tb
		if !tb.full {
			h.shared[i] = map[string][]event{}
		}
		when, err := col(i, l.When)
		if err != nil {
			return nil, err
		}
		sl := h.slots[i]
		for _, row := range tables[i] {
			id := tb.key(row)
			d, ok := forecast.ParseDay(cell(row, when))
			if id == "" || !ok || d > today {
				h.Skipped[i]++
				continue
			}
			ev := event{day: d}
			if len(sl.nums) > 0 {
				ev.nums = make([]float64, len(sl.nums))
				for j, c := range sl.nums {
					if c.from < 0 {
						ev.nums[j] = s.number(cell(row, c.col))
						continue
					}
					if ev.known == nil {
						ev.known = make([]int, len(sl.nums))
					}
					ev.nums[j], ev.known[j] = daysBetween(cell(row, c.from), cell(row, c.col))
				}
			}
			if len(sl.conds) > 0 {
				ev.ok = make([]bool, len(sl.conds))
				for j, c := range sl.conds {
					ev.ok[j] = (s.norm(cell(row, c.col)) == c.val) != c.not
				}
			}
			if len(sl.keeps) > 0 {
				ev.keep = make([]string, len(sl.keeps))
				for j, c := range sl.keeps {
					ev.keep[j] = cell(row, c)
				}
			}
			h.Rows[i]++
			if !tb.full {
				h.shared[i][id] = append(h.shared[i][id], ev)
				continue
			}
			e := h.ents[id]
			if e == nil {
				e = &entity{who: tb.who(row), logs: make([][]event, len(s.Logs)), first: math.MaxInt}
				h.ents[id] = e
			}
			e.logs[i] = append(e.logs[i], ev)
		}
	}
	if h.Rows[0] == 0 {
		return nil, bad("no row of the %s could be read: each needs a %s and a date in %s", s.logName(0), s.WhoWords(), s.Logs[0].When)
	}
	// Only the last months, when asked.
	from := math.MinInt
	if s.Months > 0 {
		last := math.MinInt
		latest := func(evs []event) {
			for _, ev := range evs {
				last = max(last, ev.day)
			}
		}
		for _, e := range h.ents {
			for _, evs := range e.logs {
				latest(evs)
			}
		}
		for _, by := range h.shared {
			for _, evs := range by {
				latest(evs)
			}
		}
		from = last - int(float64(s.Months)*forecast.MonthDays)
	}
	// inOrder puts rows of log i in order, without those too old.
	inOrder := func(i int, evs []event) []event {
		if from > math.MinInt {
			evs = slices.DeleteFunc(evs, func(ev event) bool { return ev.day < from })
		}
		slices.SortStableFunc(evs, func(a, b event) int { return cmp.Compare(a.day, b.day) })
		if len(evs) > 0 {
			h.Last = max(h.Last, evs[len(evs)-1].day)
			if i == q.Log {
				h.QLast = max(h.QLast, evs[len(evs)-1].day)
			}
		}
		return evs
	}
	for i, by := range h.shared {
		for k, evs := range by {
			by[k] = inOrder(i, evs)
		}
	}
	for id, e := range h.ents {
		any := false
		for i := range e.logs {
			if !h.tables[i].full {
				// These rows are about more than this id, so they don't
				// say since when it is known.
				e.logs[i] = h.shared[i][h.tables[i].of(e.who)]
				continue
			}
			evs := inOrder(i, e.logs[i])
			e.logs[i] = evs
			if len(evs) == 0 {
				continue
			}
			any = true
			e.first = min(e.first, evs[0].day)
			h.First = min(h.First, evs[0].day)
		}
		if !any {
			delete(h.ents, id)
			continue
		}
		h.ids = append(h.ids, id)
	}
	if len(h.ids) == 0 {
		return nil, bad("no row is left in the last %d months", s.Months)
	}
	if h.QLast == math.MinInt {
		h.QLast = h.Last
	}
	slices.Sort(h.ids)
	if d := s.Details; d != nil && len(details) > 0 {
		if s.Reads >= Plainly {
			details = tidy.Read(details, tidy.Options{Query: d.Query != ""}).CSV
		}
		header, rows, err := forecast.ReadCSV(details)
		if err != nil {
			return nil, bad("the details: %v", err)
		}
		tb, err := s.tableOf(-1, header, "details")
		if err != nil {
			return nil, err
		}
		h.detailsTable = tb
		known := map[string]bool{}
		if !tb.full {
			h.detailsBy = map[string][]string{}
			for _, e := range h.ents {
				known[tb.of(e.who)] = true
			}
		}
		at := make([]int, len(d.Columns))
		for j, c := range d.Columns {
			if at[j] = columnAt(header, c); at[j] < 0 {
				return nil, bad("the details have no column %s", c)
			}
		}
		for _, row := range rows {
			id := tb.key(row)
			e := h.ents[id]
			if id == "" || (tb.full && e == nil) {
				continue
			}
			vals := make([]string, len(at))
			for j, c := range at {
				vals[j] = cell(row, c)
			}
			if tb.full {
				e.details = vals
				h.DetailRows++
				continue
			}
			h.detailsBy[id] = vals
			if known[id] {
				h.DetailRows++
			}
		}
		for _, e := range h.ents {
			if !tb.full {
				e.details = h.detailsBy[tb.of(e.who)]
			}
		}
	}
	return h, nil
}

// Entities is how many ids the history names.
func (h *History) Entities() int { return len(h.ids) }

// find is the entity of the id with the values who, in the order of
// Spec.Who. One with no rows of its own still has the rows and details
// of the tables that name only some of its columns.
func (h *History) find(who []string, day int) *entity {
	vals := make([]string, len(h.Spec.Who()))
	for k := range vals {
		if k < len(who) {
			vals[k] = strings.TrimSpace(who[k])
		}
	}
	if e := h.ents[keyOf(make([]int, len(vals)), func(k int) string { return vals[k] })]; e != nil {
		return e
	}
	e := &entity{who: vals, logs: make([][]event, len(h.Spec.Logs)), first: day}
	for i, by := range h.shared {
		if by != nil {
			e.logs[i] = by[h.tables[i].of(vals)]
		}
	}
	if h.detailsBy != nil {
		e.details = h.detailsBy[h.detailsTable.of(vals)]
	}
	return e
}

func columnAt(header []string, name string) int {
	name = strings.TrimSpace(name)
	for i, c := range header {
		if strings.EqualFold(strings.TrimSpace(c), name) {
			return i
		}
	}
	return -1
}

func cell(row []string, i int) string {
	if i < 0 || i >= len(row) {
		return ""
	}
	return strings.TrimSpace(row[i])
}

func norm(s string) string { return strings.ToLower(strings.TrimSpace(s)) }

// norm is a cell as a condition compares it: capitals and spaces aside
// and, in plain form, with yes, ya, true and 1 the same.
func (s Spec) norm(v string) string {
	v = norm(v)
	if s.Reads < Plainly {
		return v
	}
	// A letter alone may stand for something else, such as N for north.
	if yes, ok := plain.YesNo(v); ok && (len(v) > 1 || v == "1" || v == "0") {
		return map[bool]string{true: "1", false: "0"}[yes]
	}
	return v
}

// number is a cell as a number; in plain form, yes is 1 and no is 0, so
// their average is the share of yes.
func (s Spec) number(v string) float64 {
	f := number(v)
	if s.Reads >= Plainly && math.IsNaN(f) {
		if yes, ok := plain.YesNo(v); ok {
			return map[bool]float64{true: 1, false: 0}[yes]
		}
	}
	return f
}

// number reads a number as tables write them, 1,250.5 too; NaN when the
// cell isn't one.
func number(s string) float64 {
	s = strings.ReplaceAll(strings.TrimSpace(s), ",", "")
	if s == "" {
		return math.NaN()
	}
	v, err := strconv.ParseFloat(s, 64)
	if err != nil || math.IsInf(v, 0) {
		return math.NaN()
	}
	return v
}

// daysBetween is the days from one date cell to another and the later of
// the two, NaN when either isn't a date.
func daysBetween(from, to string) (days float64, known int) {
	a, ok := forecast.ParseDay(from)
	b, ok2 := forecast.ParseDay(to)
	if !ok || !ok2 {
		return math.NaN(), math.MinInt
	}
	return float64(b - a), max(a, b)
}

// never is how many days "no row yet" counts as.
func (h *History) never() float64 { return float64(max(365, h.Spec.Look.Usual)) }

// describe is an id's numbers on day, from its rows before it, in the
// order of Spec.Columns: numbers, then the kept details and the details
// table's values as text.
func (h *History) describe(e *entity, day int) (nums []float64, texts []string) {
	s := h.Spec
	l := s.Look
	nums = make([]float64, 0, 2*len(s.Measures)+3*len(s.Logs)+1)
	for k, m := range s.Measures {
		at := h.measures[k]
		evs := before(e.logs[m.Log], day)
		for _, n := range [...]int{l.Recent, l.Longer} {
			v, any := aggregate(evs, day, n, m.Agg, at)
			if !any && s.Reads >= Plainly && m.Agg != Count && m.Agg != Sum {
				v = math.NaN() // no row to average: unknown, not 0
			}
			nums = append(nums, v)
		}
	}
	for i := range s.Logs {
		m, ok := s.trended(i)
		if !ok {
			continue
		}
		at := h.measures[slices.IndexFunc(s.Measures, func(x Measure) bool { return x == m })]
		evs := before(e.logs[i], day)
		now, _ := aggregate(evs, day, l.Longer, m.Agg, at)
		both, _ := aggregate(evs, day, 2*l.Longer, m.Agg, at)
		then := both - now
		trend := 0.0
		switch {
		case then > 0:
			trend = math.Max(-100, math.Min(300, (now-then)/then*100))
		case now > 0 && len(evs) > 0 && evs[0].day < day-l.Longer:
			trend = 100
		}
		nums = append(nums, trend)
	}
	never := h.never()
	for i := range s.Logs {
		evs := before(e.logs[i], day)
		since, gap := never, never
		if n := len(evs); n > 0 {
			since = math.Min(float64(day-evs[n-1].day), never)
			j, _ := slices.BinarySearchFunc(evs, day-l.Usual, func(ev event, d int) int { return cmp.Compare(ev.day, d) })
			if c := n - j; c >= 2 && evs[n-1].day > evs[j].day {
				gap = float64(evs[n-1].day-evs[j].day) / float64(c-1)
			}
		}
		nums = append(nums, since, gap)
	}
	nums = append(nums, math.Min(float64(day-e.first), never))
	nums = append(nums, s.Question.periodClues(day)...)
	for _, ka := range h.keepAt {
		v := ""
		evs := before(e.logs[ka[0]], day)
		for j := len(evs) - 1; j >= 0; j-- {
			if evs[j].keep[ka[1]] != "" {
				v = evs[j].keep[ka[1]]
				break
			}
		}
		texts = append(texts, v)
	}
	if d := s.Details; d != nil {
		for j := range d.Columns {
			v := ""
			if j < len(e.details) {
				v = e.details[j]
			}
			texts = append(texts, v)
		}
	}
	return nums, texts
}

// before is the rows of evs before day.
func before(evs []event, day int) []event {
	i, _ := slices.BinarySearchFunc(evs, day, func(ev event, d int) int { return cmp.Compare(ev.day, d) })
	return evs[:i]
}

// aggregate adds up the rows of evs (all before day) in the last n days
// as agg says. With no row, it is 0 and not any.
func aggregate(evs []event, day, n int, agg string, at measureAt) (v float64, any bool) {
	count, sum := 0, 0.0
	hi, lo := math.Inf(-1), math.Inf(1)
	for j := len(evs) - 1; j >= 0 && day-evs[j].day <= n; j-- {
		ev := evs[j]
		if at.cond >= 0 && !ev.ok[at.cond] {
			continue
		}
		if agg == Count {
			count++
			continue
		}
		if ev.known != nil && ev.known[at.num] >= day {
			continue // one of its dates hadn't come yet
		}
		v := ev.nums[at.num]
		if math.IsNaN(v) {
			continue
		}
		count++
		sum += v
		hi, lo = math.Max(hi, v), math.Min(lo, v)
	}
	switch {
	case agg == Count:
		return float64(count), count > 0
	case count == 0:
		return 0, false
	case agg == Sum:
		return sum, true
	case agg == Avg:
		return sum / float64(count), true
	case agg == Max:
		return hi, true
	}
	return lo, true
}

// answer is what happened to e in the question's window as of day (see
// Question.Window): 1 or 0 for yes or no, else the count or total.
func (h *History) answer(e *entity, day int) float64 {
	q := h.Spec.Question
	from, to := q.Window(day)
	evs := e.logs[q.Log]
	i, _ := slices.BinarySearchFunc(evs, from, func(ev event, d int) int { return cmp.Compare(ev.day, d) })
	count, sum := 0, 0.0
	for ; i < len(evs) && evs[i].day < to; i++ {
		ev := evs[i]
		if h.question.cond >= 0 && !ev.ok[h.question.cond] {
			continue
		}
		count++
		if h.question.num >= 0 {
			if v := ev.nums[h.question.num]; !math.IsNaN(v) {
				sum += v
			}
		}
	}
	switch q.Kind {
	case Number:
		return sum
	case Many:
		return float64(count)
	}
	if (count > 0) != q.None {
		return 1
	}
	return 0
}

// At describes an id as of day, for asking a model: each column of
// Spec.Columns by name, as text, and why, in a few words for people. who
// are the id's values, one for each of Spec.Who. An id with no rows is
// described as one never seen.
func (h *History) At(day int, who ...string) (fields map[string]string, why string) {
	e := h.find(who, day)
	nums, texts := h.describe(e, day)
	cols := h.Spec.Columns()
	fields = make(map[string]string, len(cols)+len(e.who)+1)
	for i, v := range nums {
		fields[cols[i]] = num(v)
	}
	for i, v := range texts {
		fields[cols[len(nums)+i]] = v
	}
	for k, c := range h.Spec.Who() {
		fields[c] = e.who[k]
	}
	fields[AsOf] = forecast.Date(day)
	return fields, h.why(e, day)
}

// why says in a few words what an id's recent past shows: the rows the
// question is about (only those it counts, when it has a condition),
// then each other log, with the rows its counted measures keep.
func (h *History) why(e *entity, day int) string {
	s := h.Spec
	q := s.Question
	main := q.Log
	if main < 0 || main >= len(s.Logs) {
		main = 0
	}
	l := s.Look
	words, where := strings.ReplaceAll(s.logName(main), "_", " "), ""
	if q.Where != nil && main == q.Log {
		where = " " + condWords(*q.Where)
	}
	evs := before(e.logs[main], day)
	at := measureAt{num: -1, cond: -1}
	if main == q.Log {
		at.cond = h.question.cond
	}
	var out string
	if last := lastOf(evs, at); len(evs) == 0 {
		out = fmt.Sprintf("No %s yet.", words)
	} else if last < 0 {
		out = fmt.Sprintf("No %s%s yet.", words, where)
	} else {
		recent, _ := aggregate(evs, day, l.Recent, Count, at)
		longer, _ := aggregate(evs, day, l.Longer, Count, at)
		out = fmt.Sprintf("%s in the last %d days and %s in the last %d; the last one %s.",
			counted(recent, words)+where, l.Recent, num(longer), l.Longer, ago(day-evs[last].day))
	}
	for i := range s.Logs {
		if i == main {
			continue
		}
		out += " " + h.logWhy(e, day, i)
	}
	return out
}

// logWhy says what log i shows of an id: how many rows lately, how many
// of them each counted measure with a condition keeps, and the last one.
func (h *History) logWhy(e *entity, day, i int) string {
	s := h.Spec
	l := s.Look
	words := strings.ReplaceAll(s.logName(i), "_", " ")
	evs := before(e.logs[i], day)
	if len(evs) == 0 {
		return fmt.Sprintf("No %s yet.", words)
	}
	all := measureAt{num: -1, cond: -1}
	recent, _ := aggregate(evs, day, l.Recent, Count, all)
	out := fmt.Sprintf("%s in the last %d days", counted(recent, words), l.Recent)
	if recent > 0 {
		var kept []string
		for k, m := range s.Measures {
			if m.Log != i || m.Agg != Count || m.Where == nil {
				continue
			}
			n, _ := aggregate(evs, day, l.Recent, Count, h.measures[k])
			kept = append(kept, fmt.Sprintf("%s %s", num(n), condWords(*m.Where)))
		}
		if len(kept) > 0 {
			out += " (" + strings.Join(kept, ", ") + ")"
		}
	}
	return out + fmt.Sprintf(", the last one %s.", ago(day-evs[len(evs)-1].day))
}

// counted says n rows of words: "1 visit", "3 visits".
func counted(n float64, words string) string {
	if n == 1 {
		return "1 " + one(words)
	}
	return num(n) + " " + words
}

// condWords says a condition in a few words: "where outcome is no order".
func condWords(c Cond) string {
	if c.Not {
		return fmt.Sprintf("where %s is not %s", c.Column, c.Value)
	}
	return fmt.Sprintf("where %s is %s", c.Column, c.Value)
}

// lastOf is the index of the last row of evs that at's condition keeps,
// -1 for none.
func lastOf(evs []event, at measureAt) int {
	for j := len(evs) - 1; j >= 0; j-- {
		if at.cond < 0 || evs[j].ok[at.cond] {
			return j
		}
	}
	return -1
}

// ago says how long ago something was, in days.
func ago(days int) string {
	switch days {
	case 0:
		return "today"
	case 1:
		return "1 day ago"
	}
	return fmt.Sprintf("%d days ago", days)
}

// num writes a number for a cell; one that isn't known is empty.
func num(v float64) string {
	if math.IsNaN(v) {
		return ""
	}
	return strconv.FormatFloat(math.Round(v*100)/100, 'f', -1, 64)
}
