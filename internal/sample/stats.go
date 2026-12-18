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

package sample

import (
	"math"
	"slices"
	"strconv"
	"strings"
)

// maxValues is the most different values a column's shares are kept for.
const maxValues = 30

// Tolerances for the checks. A share may differ by half a point plus a
// twentieth of itself; an average by a twentieth of the spread of the
// values (a standardized difference of 0.05, well under what is called
// small).
const (
	shareSlack = 0.005
	shareShare = 0.05
	meanSpread = 0.05
	maxChecks  = 8
)

// stats sums up each column of some rows, for comparing two sets of rows.
type stats struct {
	rows int64
	cols []colStats
}

type colStats struct {
	filled, numbers int64
	sum, sumsq      float64
	counts          map[string]int64 // nil once there are too many values
}

func newStats(n int) *stats {
	st := &stats{cols: make([]colStats, n)}
	for i := range st.cols {
		st.cols[i].counts = map[string]int64{}
	}
	return st
}

func (st *stats) add(row []string)    { st.step(row, 1) }
func (st *stats) remove(row []string) { st.step(row, -1) }

func (st *stats) step(row []string, d int64) {
	st.rows += d
	for i := range st.cols {
		if i >= len(row) {
			break
		}
		c := &st.cols[i]
		v := strings.TrimSpace(row[i])
		if v == "" {
			continue
		}
		c.filled += d
		if x, err := strconv.ParseFloat(v, 64); err == nil && !math.IsInf(x, 0) && !math.IsNaN(x) {
			c.numbers += d
			c.sum += float64(d) * x
			c.sumsq += float64(d) * x * x
		}
		if c.counts != nil {
			c.counts[v] += d
			if len(c.counts) > maxValues {
				c.counts = nil
			}
		}
	}
}

func (c colStats) number() bool { return c.filled > 0 && float64(c.numbers) >= 0.95*float64(c.filled) }

func (c colStats) mean() float64 { return c.sum / float64(max(c.numbers, 1)) }

func (c colStats) spread() float64 {
	n := float64(max(c.numbers, 1))
	return math.Sqrt(max(c.sumsq/n-(c.sum/n)*(c.sum/n), 0))
}

// compare checks the rows kept against all of them: each share of the
// answer, then each number column's average and each other column's most
// common value. It returns the most telling checks, failed ones first,
// and whether every check passed.
func compare(cols []string, answer int, all, some *stats) ([]Check, bool) {
	var checks []Check
	share := func(i int, v string) Check {
		a := float64(all.cols[i].counts[v]) / float64(max(all.rows, 1))
		k := float64(some.cols[i].counts[v]) / float64(max(some.rows, 1))
		return Check{Column: cols[i], Value: v, All: a, Kept: k, OK: math.Abs(a-k) <= shareSlack+shareShare*a}
	}
	if answer >= 0 && all.cols[answer].counts != nil {
		for _, v := range common(all.cols[answer].counts, 3) {
			checks = append(checks, share(answer, v))
		}
	}
	for i, c := range all.cols {
		if i == answer || c.filled == 0 {
			continue
		}
		switch {
		case c.number():
			a, k := c.mean(), some.cols[i].mean()
			sd := c.spread()
			ok := sd == 0 && a == k || sd > 0 && math.Abs(a-k) <= meanSpread*sd
			checks = append(checks, Check{Column: cols[i], All: a, Kept: k, OK: ok})
		case c.counts != nil && len(c.counts) > 1:
			checks = append(checks, share(i, common(c.counts, 1)[0]))
		}
	}
	ok := true
	for _, c := range checks {
		ok = ok && c.OK
	}
	// The answer first, then what failed, then the rest in column order.
	slices.SortStableFunc(checks, func(a, b Check) int {
		ra, rb := rank(a, cols[max(answer, 0)], answer >= 0), rank(b, cols[max(answer, 0)], answer >= 0)
		return ra - rb
	})
	return checks[:min(len(checks), maxChecks)], ok
}

func rank(c Check, answer string, has bool) int {
	switch {
	case has && c.Column == answer:
		return 0
	case !c.OK:
		return 1
	}
	return 2
}

// common returns the n most common values, most first.
func common(counts map[string]int64, n int) []string {
	vals := make([]string, 0, len(counts))
	for v, k := range counts {
		if k > 0 {
			vals = append(vals, v)
		}
	}
	slices.SortFunc(vals, func(a, b string) int {
		if counts[a] != counts[b] {
			if counts[a] > counts[b] {
				return -1
			}
			return 1
		}
		return strings.Compare(a, b)
	})
	return vals[:min(n, len(vals))]
}
