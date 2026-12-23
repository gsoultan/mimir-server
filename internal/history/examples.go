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
	"bytes"
	"encoding/csv"
	"fmt"
	"math"
	"slices"
	"sort"

	"github.com/gsoultan/mimir-server/internal/forecast"
)

// Learning needs.
const (
	// LearnDays is how many days of dates teaching needs past the look
	// back and the question: two weeks, two dates at the least.
	LearnDays = 14
	// MinEntities is the fewest ids teaching learns from.
	MinEntities = 10
	// MinExamples is the fewest examples, and MinHappened the fewest
	// where something happened, for a number or a count.
	MinExamples = 200
	MinHappened = 50
	// MaxExamples bounds the examples; past it the dates are spaced
	// further apart.
	MaxExamples = 400_000
)

// Fix is a change that makes a short history enough: Kind "longer"
// looks back Days days instead, "ahead" answers for the next Days days;
// Dates is how many past dates it gives.
type Fix struct {
	Kind  string `json:"kind"`
	Days  int    `json:"days"`
	Dates int    `json:"dates"`
}

// Findings are what the history shows, before anything is taught.
type Findings struct {
	From, To string
	Days     int
	Entities int
	// Rows and Skipped count each log's rows read and left out.
	Rows, Skipped []int
	DetailRows    int `json:",omitempty"`
	// NeedDays is how many days teaching needs; ReadyOn the day the
	// history will be long enough if rows keep coming, when it isn't.
	NeedDays int
	ReadyOn  string `json:",omitempty"`
	// Fixes are ways to make do with a short history.
	Fixes []Fix `json:",omitempty"`
	// Problem says why teaching can't start, for people; "" when it can.
	Problem string
}

// need is how many days of history teaching needs.
func (s Spec) need() int { return s.Look.Longer + s.Question.Ahead + LearnDays }

// dates is how many weekly dates a history of days days gives, looking
// back longer and ahead ahead.
func dates(days, longer, ahead int) int {
	span := days - longer - ahead
	if span <= 0 {
		return 0
	}
	return (span-1)/7 + 1
}

// Find looks over h as of day today.
func (h *History) Find(today int) Findings {
	s := h.Spec
	end := min(h.QLast+1, today+1)
	f := Findings{From: forecast.Date(h.First), To: forecast.Date(h.Last), Days: end - h.First, Entities: len(h.ids),
		Rows: h.Rows, Skipped: h.Skipped, DetailRows: h.DetailRows, NeedDays: s.need()}
	switch {
	case f.Days < f.NeedDays:
		f.Problem = fmt.Sprintf("The history covers %d days, from %s to %s. Looking back %d days and then %d days ahead needs %d days, and two more weeks of dates to learn from: %d days in all.",
			f.Days, f.From, f.To, s.Look.Longer, s.Question.Ahead, s.Look.Longer+s.Question.Ahead, f.NeedDays)
		f.ReadyOn = forecast.Date(h.First + f.NeedDays)
		if l := f.Days - s.Question.Ahead - LearnDays; l > s.Look.Recent && l >= 14 {
			l = l / 7 * 7
			if l > s.Look.Recent {
				f.Fixes = append(f.Fixes, Fix{Kind: "longer", Days: l, Dates: dates(f.Days, l, s.Question.Ahead)})
			}
		}
		if a := f.Days - s.Look.Longer - LearnDays; a >= 1 {
			f.Fixes = append(f.Fixes, Fix{Kind: "ahead", Days: a, Dates: dates(f.Days, s.Look.Longer, a)})
		}
	case len(h.ids) < MinEntities:
		f.Problem = fmt.Sprintf("The history names %d different ids; teaching needs at least %d to learn from.", len(h.ids), MinEntities)
	}
	return f
}

// Examples are the table a model learns from.
type Examples struct {
	Table []byte
	Rows  int
	// Dates is how many past dates were used, Step days apart.
	Dates, Step int
	// Happened is the share of rows where something happened: a yes,
	// or a count or total above 0.
	Happened float64
	// Sample is a few rows to show people, with the header first.
	Sample [][]string
	// Leaks are columns that alone tell the answer almost every time,
	// which usually means they were written after it.
	Leaks []string
}

// Examples makes the teaching table: every Step days (a week, or more
// for large histories) from when the longer window fits, each id seen by
// then is described as on that day, from its rows before it, and given
// what happened in the Ahead days from it. Dates whose answer would
// reach past the last row of the question's history, or past today, are
// left out: what happens then isn't known yet.
func (h *History) Examples(today int) (Examples, error) {
	s := h.Spec
	end := min(h.QLast+1, today+1) - s.Question.Ahead // the last date + 1 whose answer is whole
	start := h.First + s.Look.Longer
	if end-start < 1 {
		return Examples{}, bad("too little history to learn from: it needs %d days", s.need())
	}
	step := 7
	for (end-start+step-1)/step*len(h.ids) > MaxExamples && step < 91 {
		step += 7
	}
	est := (end - start + step - 1) / step * len(h.ids)
	stride := max(1, est/50_000) // rows kept to look for leaks

	cols := s.Columns()
	header := append(append(append(s.Who(), AsOf), cols...), s.AnswerColumn())
	var buf bytes.Buffer
	w := csv.NewWriter(&buf)
	w.Write(header)

	// A few ids to show: spread over the list.
	show := map[string][][]string{}
	for k := range 4 {
		show[h.ids[k*len(h.ids)/4]] = nil
	}
	ex := Examples{Step: step}
	happened := 0
	var leakX [][]float64
	var leakY []bool
	nNums := 0
	row := make([]string, 0, len(header))
	for day := start; day < end; day += step {
		ex.Dates++
		for _, id := range h.ids {
			e := h.ents[id]
			if e.first >= day {
				continue
			}
			nums, texts := h.describe(e, day)
			nNums = len(nums)
			a := h.answer(e, day)
			row = row[:0]
			row = append(append(row, e.who...), forecast.Date(day))
			for _, v := range nums {
				row = append(row, num(v))
			}
			row = append(row, texts...)
			if s.Question.Kind == YesNo {
				row = append(row, map[bool]string{true: "yes", false: "no"}[a > 0])
			} else {
				row = append(row, num(a))
			}
			w.Write(row)
			if a > 0 {
				happened++
			}
			if rs, ok := show[id]; ok {
				show[id] = append(rs, slices.Clone(row))
			}
			if s.Question.Kind == YesNo && ex.Rows%stride == 0 {
				for j, v := range nums {
					if math.IsNaN(v) {
						nums[j] = math.Inf(-1) // unknown, apart from every number
					}
				}
				leakX = append(leakX, nums)
				leakY = append(leakY, a > 0)
			}
			ex.Rows++
		}
	}
	w.Flush()
	if err := w.Error(); err != nil {
		return Examples{}, err
	}
	switch {
	case ex.Rows < MinExamples:
		return Examples{}, bad("only %d examples could be made; teaching needs at least %d: more ids or a longer history", ex.Rows, MinExamples)
	case s.Question.Kind == YesNo && happened == 0:
		return Examples{}, bad("the answer is no for every example, so there is nothing to tell apart; check the question and the dates")
	case s.Question.Kind == YesNo && happened == ex.Rows:
		return Examples{}, bad("the answer is yes for every example, so there is nothing to tell apart; try a shorter time ahead or a narrower question")
	case s.Question.Kind != YesNo && happened < MinHappened:
		return Examples{}, bad("something happened in only %d examples; teaching needs at least %d", happened, MinHappened)
	}
	ex.Table = buf.Bytes()
	ex.Happened = float64(happened) / float64(ex.Rows)
	ex.Sample = [][]string{header}
	ids := make([]string, 0, len(show))
	for id := range show {
		ids = append(ids, id)
	}
	slices.Sort(ids)
	for _, id := range ids {
		rs := show[id]
		if len(rs) == 0 {
			continue
		}
		ex.Sample = append(ex.Sample, rs[len(rs)-1])
		if len(rs) > 8 {
			ex.Sample = append(ex.Sample, rs[len(rs)-9]) // about two months before
		}
	}
	for j := range nNums {
		if leaks(leakX, leakY, j) {
			ex.Leaks = append(ex.Leaks, cols[j])
		}
	}
	return ex, nil
}

// leaks reports whether column j of xs alone gives the answer ys almost
// every time: one cut-off splits them 99.5% right, while both answers
// are common.
func leaks(xs [][]float64, ys []bool, j int) bool {
	n := len(ys)
	if n < 200 {
		return false
	}
	yes := 0
	for _, y := range ys {
		if y {
			yes++
		}
	}
	if yes < n/20 || yes > n-n/20 {
		return false
	}
	idx := make([]int, n)
	for i := range idx {
		idx[i] = i
	}
	sort.SliceStable(idx, func(a, b int) bool { return xs[idx[a]][j] < xs[idx[b]][j] })
	// Rows at or below a cut-off read "no", above it "yes"; or the other
	// way round.
	best, belowYes := 0, 0
	for k := 0; k < n; k++ {
		if ys[idx[k]] {
			belowYes++
		}
		if k+1 < n && xs[idx[k+1]][j] == xs[idx[k]][j] {
			continue
		}
		below := k + 1
		right := (below - belowYes) + (yes - belowYes) // no below, yes above
		best = max(best, right, n-right)
	}
	return float64(best) >= 0.995*float64(n) && !math.IsNaN(xs[0][j])
}
