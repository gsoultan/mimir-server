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

// Package leak tells when one number column alone gives a model's answer
// away: a column only known once the answer is, such as days until a
// ticket closed beside whether it closed, or the answer under another
// name. A model that learns from one scores well on its examples and
// poorly in use, where the column isn't there yet.
package leak

import (
	"math"
	"sort"
)

const (
	// MinCut is the fewest rows Cut judges: on fewer, one cut-off that
	// happens to sort the answers is too likely by chance.
	MinCut = 200
	// MinLine is the fewest rows Line judges.
	MinLine = 50
	// cutRight is the share of rows one cut-off must put right.
	cutRight = 0.995
	// common is the least share of rows each answer must have for Cut to
	// judge: a rare answer is sorted out by almost any cut-off.
	common = 0.05
	// lineR is how close to a straight line xs and ys must lie, as the
	// size of their correlation.
	lineR = 0.995
)

// Cut reports whether one cut-off of xs splits ys right almost every
// time: rows at or below it read one answer and rows above it the other,
// for 99.5% of the rows, while both answers are common. A NaN in xs
// reads as no number, and its row is left out.
func Cut(xs []float64, ys []bool) bool {
	idx := make([]int, 0, len(xs))
	yes := 0
	for i, x := range xs {
		if i >= len(ys) || math.IsNaN(x) {
			continue
		}
		idx = append(idx, i)
		if ys[i] {
			yes++
		}
	}
	n := len(idx)
	if n < MinCut || float64(yes) < common*float64(n) || float64(n-yes) < common*float64(n) {
		return false
	}
	sort.SliceStable(idx, func(a, b int) bool { return xs[idx[a]] < xs[idx[b]] })
	// Rows at or below a cut-off read "no", above it "yes"; or the other
	// way round. A cut-off falls only between two different numbers.
	best, belowYes := 0, 0
	for k := range n {
		if ys[idx[k]] {
			belowYes++
		}
		if k+1 < n && xs[idx[k+1]] == xs[idx[k]] {
			continue
		}
		below := k + 1
		right := (below - belowYes) + (yes - belowYes)
		best = max(best, right, n-right)
	}
	return float64(best) >= cutRight*float64(n)
}

// Line reports whether xs and ys lie almost on a straight line, rising
// or falling: a number column that is the answer under another name, or
// worked out from it. Rows where either is NaN are left out.
func Line(xs, ys []float64) bool {
	var n, sx, sy, sxx, syy, sxy float64
	for i, x := range xs {
		if i >= len(ys) || math.IsNaN(x) || math.IsNaN(ys[i]) {
			continue
		}
		y := ys[i]
		n++
		sx += x
		sy += y
		sxx += x * x
		syy += y * y
		sxy += x * y
	}
	if n < MinLine {
		return false
	}
	vx, vy := sxx-sx*sx/n, syy-sy*sy/n
	if vx <= 0 || vy <= 0 {
		return false
	}
	r := (sxy - sx*sy/n) / math.Sqrt(vx*vy)
	return math.Abs(r) >= lineR
}
