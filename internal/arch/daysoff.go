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
	"math"
	"slices"
	"time"
)

// A forecast over time can take days off, such as Lebaran or Christmas,
// past and coming. Each step of the series then also reads how much of
// it is off, and how far the nearest day off is before and after it, so
// the trees learn what the days around a holiday do.

// DaysOffInputs is how many columns days off add to each step.
const DaysOffInputs = 3

// farOff stands for "no day off near", in days.
const farOff = 60

// floorDiv is a/b rounded down, for slots before 1970 too.
func floorDiv(a, b int) int {
	q := a / b
	if a%b != 0 && (a < 0) != (b < 0) {
		q--
	}
	return q
}

// civil returns the days from 1 January 1970 to t's calendar date.
func civil(t time.Time) int {
	y, m, d := t.Date()
	return int(time.Date(y, m, d, 0, 0, 0, 0, time.UTC).Unix() / 86400)
}

// offRange is a day off as calendar days, first to last.
type offRange struct{ first, last int }

// offRanges returns ds as calendar days, in order.
func offRanges(ds []DayOff) []offRange {
	out := make([]offRange, 0, len(ds))
	for _, d := range ds {
		f, l := civil(d.First), civil(d.Last)
		if l < f {
			l = f
		}
		out = append(out, offRange{f, l})
	}
	slices.SortFunc(out, func(a, b offRange) int { return a.first - b.first })
	return out
}

// offStep returns the days-off columns of a step covering n days from
// first: the share of them off, the days from the step's start to the
// next day off (0 when the step has one), and the days since the last
// one ended before it, both at most farOff.
func offStep(rs []offRange, first, n int) []float32 {
	off, to, since := 0, farOff, farOff
	last := first + n - 1
	for _, r := range rs {
		if r.first > first+farOff+n {
			break
		}
		lo, hi := max(r.first, first), min(r.last, last)
		if hi >= lo {
			off += hi - lo + 1
			to = 0
		}
		if r.first > last {
			to = min(to, r.first-first)
		}
		if r.last < first {
			since = min(since, first-r.last)
		}
	}
	return []float32{float32(off) / float32(n), float32(to), float32(since)}
}

// offInputs returns, for each series, the days-off columns of each of
// its steps and of the steps steps to come after the table's last: a
// series of length len(hist[k]) ends at slot last.
func offInputs(ds []DayOff, hist [][]float32, last, steps int, cad cadence) [][][]float32 {
	rs := offRanges(ds)
	out := make([][][]float32, len(hist))
	for k, h := range hist {
		first := last - len(h) + 1
		in := make([][]float32, 0, len(h)+steps)
		for s := first; s <= last+steps; s++ {
			d, n := cad.days(s)
			in = append(in, offStep(rs, d, n))
		}
		out[k] = in
	}
	return out
}

// lastSlot returns the latest slot of times, or MinInt when none is set.
func lastSlot(times []time.Time, cad cadence) int {
	last := math.MinInt
	for _, t := range times {
		if !t.IsZero() {
			last = max(last, cad.slot(t))
		}
	}
	return last
}
