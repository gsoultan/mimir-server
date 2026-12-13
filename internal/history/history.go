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
)

// event is one row of a log: its day, the numbers the spec reads from
// it (NaN when a cell isn't one), whether it passes each condition, and
// the kept details it carries.
type event struct {
	day  int
	nums []float64
	ok   []bool
	keep []string
}

// entity is one id's rows, per log, oldest first.
type entity struct {
	logs    [][]event
	first   int
	details []string
}

// logSlots are where a log's measures and question read: the header
// index of each number column, and each condition.
type logSlots struct {
	nums  []int
	conds []resolved
	keeps []int // header index of each Keep of this log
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
		Rows: make([]int, len(s.Logs)), Skipped: make([]int, len(s.Logs)), slots: make([]logSlots, len(s.Logs))}
	headers := make([][]string, len(s.Logs))
	tables := make([][][]string, len(s.Logs))
	for i, b := range logs {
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
	num := func(i int, name string) (int, error) {
		at, err := col(i, name)
		if err != nil {
			return -1, err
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
		h.slots[i].conds = append(h.slots[i].conds, resolved{at, norm(c.Value), c.Not})
		return len(h.slots[i].conds) - 1, nil
	}
	for _, m := range s.Measures {
		at := measureAt{num: -1}
		var err error
		if m.Agg != Count {
			if at.num, err = num(m.Log, m.Column); err != nil {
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
		if h.question.num, err = num(q.Log, q.Column); err != nil {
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
		who, err := col(i, l.Who)
		if err != nil {
			return nil, err
		}
		when, err := col(i, l.When)
		if err != nil {
			return nil, err
		}
		sl := h.slots[i]
		for _, row := range tables[i] {
			id := cell(row, who)
			d, ok := forecast.ParseDay(cell(row, when))
			if id == "" || !ok || d > today {
				h.Skipped[i]++
				continue
			}
			e := h.ents[id]
			if e == nil {
				e = &entity{logs: make([][]event, len(s.Logs)), first: math.MaxInt}
				h.ents[id] = e
			}
			ev := event{day: d}
			if len(sl.nums) > 0 {
				ev.nums = make([]float64, len(sl.nums))
				for j, c := range sl.nums {
					ev.nums[j] = number(cell(row, c))
				}
			}
			if len(sl.conds) > 0 {
				ev.ok = make([]bool, len(sl.conds))
				for j, c := range sl.conds {
					ev.ok[j] = (norm(cell(row, c.col)) == c.val) != c.not
				}
			}
			if len(sl.keeps) > 0 {
				ev.keep = make([]string, len(sl.keeps))
				for j, c := range sl.keeps {
					ev.keep[j] = cell(row, c)
				}
			}
			e.logs[i] = append(e.logs[i], ev)
			h.Rows[i]++
		}
	}
	if h.Rows[0] == 0 {
		return nil, bad("no row of the %s could be read: each needs a %s and a date in %s", s.logName(0), s.Logs[0].Who, s.Logs[0].When)
	}
	// Only the last months, when asked.
	from := math.MinInt
	if s.Months > 0 {
		last := math.MinInt
		for _, e := range h.ents {
			for _, evs := range e.logs {
				for _, ev := range evs {
					last = max(last, ev.day)
				}
			}
		}
		from = last - int(float64(s.Months)*forecast.MonthDays)
	}
	for id, e := range h.ents {
		any := false
		for i := range e.logs {
			evs := e.logs[i]
			if from > math.MinInt {
				evs = slices.DeleteFunc(evs, func(ev event) bool { return ev.day < from })
			}
			slices.SortStableFunc(evs, func(a, b event) int { return cmp.Compare(a.day, b.day) })
			e.logs[i] = evs
			if len(evs) == 0 {
				continue
			}
			any = true
			e.first = min(e.first, evs[0].day)
			h.First, h.Last = min(h.First, evs[0].day), max(h.Last, evs[len(evs)-1].day)
			if i == q.Log {
				h.QLast = max(h.QLast, evs[len(evs)-1].day)
			}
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
		header, rows, err := forecast.ReadCSV(details)
		if err != nil {
			return nil, bad("the details: %v", err)
		}
		who := columnAt(header, d.Who)
		if who < 0 {
			return nil, bad("the details have no column %s", d.Who)
		}
		at := make([]int, len(d.Columns))
		for j, c := range d.Columns {
			if at[j] = columnAt(header, c); at[j] < 0 {
				return nil, bad("the details have no column %s", c)
			}
		}
		for _, row := range rows {
			e := h.ents[cell(row, who)]
			if e == nil {
				continue
			}
			e.details = make([]string, len(at))
			for j, c := range at {
				e.details[j] = cell(row, c)
			}
			h.DetailRows++
		}
	}
	return h, nil
}

// Entities is how many ids the history names.
func (h *History) Entities() int { return len(h.ids) }

// Known reports whether the history has rows about id.
func (h *History) Known(id string) bool { return h.ents[strings.TrimSpace(id)] != nil }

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
		nums = append(nums, aggregate(evs, day, l.Recent, m.Agg, at), aggregate(evs, day, l.Longer, m.Agg, at))
	}
	for i := range s.Logs {
		m, ok := s.trended(i)
		if !ok {
			continue
		}
		at := h.measures[slices.IndexFunc(s.Measures, func(x Measure) bool { return x == m })]
		evs := before(e.logs[i], day)
		now := aggregate(evs, day, l.Longer, m.Agg, at)
		then := aggregate(evs, day, 2*l.Longer, m.Agg, at) - now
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
// as agg says. With no row, it is 0.
func aggregate(evs []event, day, n int, agg string, at measureAt) float64 {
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
		return float64(count)
	case count == 0:
		return 0
	case agg == Sum:
		return sum
	case agg == Avg:
		return sum / float64(count)
	case agg == Max:
		return hi
	}
	return lo
}

// answer is what happened to e in the n days from day, as the question
// asks: 1 or 0 for yes or no, else the count or total.
func (h *History) answer(e *entity, day int) float64 {
	q := h.Spec.Question
	evs := e.logs[q.Log]
	i, _ := slices.BinarySearchFunc(evs, day, func(ev event, d int) int { return cmp.Compare(ev.day, d) })
	count, sum := 0, 0.0
	for ; i < len(evs) && evs[i].day < day+q.Ahead; i++ {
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

// At describes id as of day, for asking a model: each column of
// Spec.Columns by name, as text, and why, in a few words for people.
// An id with no rows is described as one never seen.
func (h *History) At(id string, day int) (fields map[string]string, why string) {
	id = strings.TrimSpace(id)
	e := h.ents[id]
	if e == nil {
		e = &entity{logs: make([][]event, len(h.Spec.Logs)), first: day}
	}
	nums, texts := h.describe(e, day)
	cols := h.Spec.Columns()
	fields = make(map[string]string, len(cols)+2)
	for i, v := range nums {
		fields[cols[i]] = num(v)
	}
	for i, v := range texts {
		fields[cols[len(nums)+i]] = v
	}
	fields[h.Spec.Who()] = id
	fields[AsOf] = forecast.Date(day)
	return fields, h.why(e, day)
}

// why says in a few words what an id's recent past shows.
func (h *History) why(e *entity, day int) string {
	s := h.Spec
	rows := s.logName(0)
	evs := before(e.logs[0], day)
	if len(evs) == 0 {
		return fmt.Sprintf("No %s yet.", strings.ReplaceAll(rows, "_", " "))
	}
	l := s.Look
	recent := aggregate(evs, day, l.Recent, Count, measureAt{num: -1, cond: -1})
	longer := aggregate(evs, day, l.Longer, Count, measureAt{num: -1, cond: -1})
	last := day - evs[len(evs)-1].day
	words := strings.ReplaceAll(rows, "_", " ")
	counted := num(recent) + " " + words
	if recent == 1 {
		counted = "1 " + one(words)
	}
	return fmt.Sprintf("%s in the last %d days and %s in the last %d; the last one %s.",
		counted, l.Recent, num(longer), l.Longer, ago(last))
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

func num(v float64) string { return strconv.FormatFloat(math.Round(v*100)/100, 'f', -1, 64) }
