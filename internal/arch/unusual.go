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

package arch

import (
	"context"
	"encoding/json"
	"fmt"
	"math"
	"slices"
	"strings"
	"time"

	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/tensor"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// ---- Spot unusual days (time series anomaly detection) ----

const (
	// unusualSteps is the most steps a model keeps, the latest ones;
	// an older day reads as unknown.
	unusualSteps = 3000
	// unusualAt is how many spreads from the usual value a step is
	// before it counts as unusual: its score is then about 0.6.
	unusualAt = 2.9
)

// slotTime is the start of a cadence's slot, the inverse of its slot.
func slotTime(cad cadence, slot int) time.Time {
	switch cad.name {
	case "hours":
		return time.Unix(int64(slot)*3600, 0).UTC()
	case "weeks":
		return time.Unix((int64(slot)*7-3)*86400, 0).UTC()
	case "months":
		return monthlyStart(1, slot)
	case "quarters":
		return monthlyStart(3, slot)
	case "half years":
		return monthlyStart(6, slot)
	case "years":
		return monthlyStart(12, slot)
	}
	return time.Unix(int64(slot)*86400, 0).UTC()
}

// layoutOf returns the layout v is written in, or "".
func layoutOf(v string) string {
	for _, l := range dateLayouts {
		if _, err := time.Parse(l, v); err == nil {
			return l
		}
	}
	return ""
}

// median returns the median of the numbers of vs that aren't NaN, and
// whether there were any. It reorders vs.
func median(vs []float64) (float64, bool) {
	vs = slices.DeleteFunc(vs, math.IsNaN)
	if len(vs) == 0 {
		return 0, false
	}
	slices.Sort(vs)
	n := len(vs)
	if n%2 == 1 {
		return vs[n/2], true
	}
	return (vs[n/2-1] + vs[n/2]) / 2, true
}

// usual works out, for each step of a series, the value usual there: the
// median of the steps around it, leaving it out, plus how its place in
// the season usually sits above or below that. It returns the usual
// values, the series' spread about them, its level at the end and its
// season's offsets.
func usual(s []float32, season int) (expected []float64, spread, level float64, offsets []float64) {
	n := len(s)
	w := max(3, season)
	local := func(t int, ahead bool) float64 {
		var vs []float64
		for k := t - w; k <= t+w; k++ {
			if k >= 0 && k < n && k != t && (ahead || k < t) {
				vs = append(vs, float64(s[k]))
			}
		}
		m, ok := median(vs)
		if !ok {
			return math.NaN()
		}
		return m
	}
	levels := make([]float64, n)
	for t := range n {
		levels[t] = local(t, true)
	}
	offsets = make([]float64, max(season, 1))
	if season >= 2 && n >= 2*season {
		for p := range season {
			var vs []float64
			for t := p; t < n; t += season {
				vs = append(vs, float64(s[t])-levels[t])
			}
			offsets[p], _ = median(vs)
			if math.IsNaN(offsets[p]) {
				offsets[p] = 0
			}
		}
	}
	expected = make([]float64, n)
	var res []float64
	for t := range n {
		expected[t] = levels[t] + offsets[t%len(offsets)]
		if v := float64(s[t]); !math.IsNaN(v) && !math.IsNaN(expected[t]) {
			res = append(res, math.Abs(v-expected[t]))
		}
	}
	mad, _ := median(res)
	var all []float64
	for _, v := range s {
		all = append(all, math.Abs(float64(v)))
	}
	typical, _ := median(all)
	// A flat series has no spread; any change from it is unusual, but
	// not infinitely so.
	spread = math.Max(1.4826*mad, math.Max(0.02*typical, 1e-6))
	level = local(n, false)
	return expected, spread, level, offsets
}

// unusualDays learns how a value measured over time usually goes, by
// series, and says how unusual a value is on a day: its distance from
// the usual value there, in the series' usual spread. A score of about
// 0.6 or more is unusual. The day is one the table holds, or one of the
// steps after it.
var unusualDays = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		value := slices.Index(c.Header, c.Target)
		if value < 0 {
			return Learned{}, cellsError("there is no column called %q", c.Target)
		}
		if !numbers(c.column(value)) {
			return Learned{}, cellsError("the %q column needs a number in every row, like sign-ups or kWh", c.Target)
		}
		var others []int
		for j := range c.Header {
			if j != value {
				others = append(others, j)
			}
		}
		when := -1
		for _, j := range others {
			if dates(c.column(j)) {
				when = j
				break
			}
		}
		if when < 0 {
			return Learned{}, cellsError("no column holds dates; add one that says when each value was measured, like 2026-03-01")
		}
		series := -1
		if distinct(c.column(when)) < len(c.Rows)*95/100 {
			var cands []int
			for _, j := range others {
				if cells := c.column(j); j != when && !numbers(cells) && !yesNo(cells) {
					cands = append(cands, j)
				}
			}
			series = pick(c.Header, cands, seriesWords)
			if series < 0 && len(cands) > 0 {
				series = cands[0]
			}
		}
		times := make([]time.Time, len(c.Rows))
		layout := ""
		raw := map[int]string{} // each slot as the table first writes it
		for i, r := range c.Rows {
			v := strings.TrimSpace(r[when])
			times[i], _ = parseDate(v)
			if layout == "" && !times[i].IsZero() {
				layout = layoutOf(v)
			}
		}
		cad := cadenceOf(times)
		for i, r := range c.Rows {
			if !times[i].IsZero() {
				if s := cad.slot(times[i]); raw[s] == "" {
					raw[s] = strings.TrimSpace(r[when])
				}
			}
		}
		var names []string
		if series >= 0 {
			names = index(c.column(series))
			slices.Sort(names)
		}
		hist := histories(c, value, when, series, names, times, cad)
		// Each series runs to the table's last step; the first is the
		// one its history starts from.
		last := math.MinInt
		for _, t := range times {
			if !t.IsZero() {
				last = max(last, cad.slot(t))
			}
		}
		longest := 0
		for _, h := range hist {
			longest = max(longest, len(h))
		}
		if longest < 14 {
			return Learned{}, cellsError("at least 14 steps of history are needed to know what is usual; the longest series has %d", longest)
		}
		season := cad.season
		if longest < 2*season {
			season = 0
		}
		// The days a question can name: the latest steps of the table
		// and the steps after it.
		first := last - min(longest, unusualSteps) + 1
		var days []string
		for s := first; s <= last+cad.horizon; s++ {
			v := raw[s]
			if v == "" {
				v = slotTime(cad, s).Format(cmpOr(layout, "2006-01-02"))
			}
			days = append(days, v)
		}
		cols := len(days) + 1 // and one for a day it doesn't know
		k := len(hist)
		rows := k
		if series >= 0 {
			rows++ // a series it doesn't know
		}
		table := make([]float32, 0, rows*cols)
		spreads := make([]float32, 0, rows)
		var mae float64
		scored := 0
		var spreadAll []float64
		total := make([]float64, cols)
		for i, h := range hist {
			exp := make([]float64, cols)
			if len(h) == 0 {
				for j := range exp {
					exp[j] = math.NaN()
				}
				table, spreads = appendRow(table, exp), append(spreads, 1)
				continue
			}
			e, spread, level, offs := usual(h, season)
			start := last - len(h) + 1 // the slot of h[0]
			var vals []float64
			for t, v := range h {
				vals = append(vals, float64(v))
				if !math.IsNaN(float64(v)) && !math.IsNaN(e[t]) {
					mae += math.Abs(float64(v) - e[t])
					scored++
				}
			}
			typical, _ := median(vals)
			for j := range days {
				slot := first + j
				switch at := slot - start; {
				case at < 0:
					exp[j] = typical
				case at < len(h):
					exp[j] = e[at]
					if math.IsNaN(exp[j]) {
						exp[j] = typical
					}
				default:
					exp[j] = level + offs[at%len(offs)]
					if math.IsNaN(exp[j]) {
						exp[j] = typical
					}
				}
			}
			exp[cols-1] = typical
			for j, v := range exp {
				total[j] += v
			}
			table, spreads = appendRow(table, exp), append(spreads, float32(spread))
			spreadAll = append(spreadAll, spread)
			if progress != nil {
				progress(i+1, k)
			}
		}
		if series >= 0 {
			for j := range total {
				total[j] /= float64(k)
			}
			m, _ := median(spreadAll)
			table, spreads = appendRow(table, total), append(spreads, float32(m))
		}
		if scored > 0 {
			mae /= float64(scored)
		}
		var qs []schema.Column
		if series >= 0 {
			qs = append(qs, schema.Column{Name: c.Header[series], Kind: schema.Key, Values: names})
		}
		qs = append(qs, schema.Column{Name: c.Header[when], Kind: schema.Key, Values: days})
		qs = append(qs, schema.Column{Name: c.Target, Kind: schema.Number})
		shape := UnusualShape{Rows: rows, Days: cols, Keyed: series >= 0}
		mod := NewUnusual(shape)
		mod.Expected = tensor.NewBuffer(tensor.FromSlice(table, rows*cols, 1))
		mod.Spread = tensor.NewBuffer(tensor.FromSlice(spreads, rows, 1))
		s, err := shapeJSON(shape)
		labels := []string{"how unusual", "usual " + c.Target, "usual low", "usual high"}
		return Learned{Module: mod, Shape: s, Columns: qs, Labels: labels, MAE: mae}, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s UnusualShape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("an unusual-days model's shape: %w", err)
		}
		return NewUnusual(s), nil
	},
}

func cmpOr(a, b string) string {
	if a != "" {
		return a
	}
	return b
}

func appendRow(table []float32, row []float64) []float32 {
	for _, v := range row {
		table = append(table, float32(v))
	}
	return table
}

// UnusualShape sizes an Unusual.
type UnusualShape struct {
	Rows, Days int
	// Keyed says the input leads with the series' index.
	Keyed bool
}

// Unusual scores how unusual a value is on a day: Forward maps x,
// [batch, 3] (series, day, value) or [batch, 2] (day, value), to [batch,
// 4]: the score from 0 to 1, the usual value, and the low and high ends
// of the usual range.
type Unusual struct {
	Expected *tensor.Param // [Rows*Days, 1]
	Spread   *tensor.Param // [Rows, 1]
	shape    UnusualShape
}

func NewUnusual(s UnusualShape) *Unusual {
	return &Unusual{
		Expected: tensor.NewBuffer(tensor.Zeros(tensor.Float32, max(s.Rows*s.Days, 1), 1)),
		Spread:   tensor.NewBuffer(tensor.Ones(tensor.Float32, max(s.Rows, 1), 1)),
		shape:    s,
	}
}

func (m *Unusual) Forward(x *tensor.Tensor) *tensor.Tensor {
	if err := x.Err(); err != nil {
		return x
	}
	s := m.shape
	in := 2
	if s.Keyed {
		in = 3
	}
	if x.Rank() != 2 || x.Shape()[1] != in {
		return tensor.Failed(fmt.Errorf("unusual: input %v, want [batch, %d]: %w", x.Shape(), in, tensor.ErrShape))
	}
	n := x.Shape()[0]
	col := func(j int) *tensor.Tensor { return x.Shrink([][2]int{{0, n}, {j, j + 1}}) }
	row := tensor.Zeros(tensor.Float32, n, 1)
	if s.Keyed {
		row = col(0).Maximum(scalar(0)).Minimum(scalar(float64(s.Rows - 1)))
	}
	day := col(in - 2).Maximum(scalar(0)).Minimum(scalar(float64(s.Days - 1)))
	v := col(in - 1)
	at := row.Mul(scalar(float64(s.Days))).Add(day)
	e := m.Expected.Value().Gather(0, at.Cast(tensor.Int32))
	sp := m.Spread.Value().Gather(0, row.Cast(tensor.Int32))
	z := v.Sub(e).Div(sp).Div(scalar(3))
	score := scalar(1).Sub(z.Mul(z).Neg().Exp())
	band := sp.Mul(scalar(unusualAt))
	return tensor.Cat(1, score, e, e.Sub(band), e.Add(band))
}
