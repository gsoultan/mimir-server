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

package leak

import (
	"math"
	"math/rand/v2"
	"testing"
)

func TestCut(t *testing.T) {
	rng := rand.New(rand.NewPCG(1, 2))
	n := 1000
	days, noise := make([]float64, n), make([]float64, n)
	closed := make([]bool, n)
	for i := range n {
		closed[i] = i%3 == 0
		noise[i] = rng.Float64()
		// Days until it closed: only known once it has, so -1 when open.
		days[i] = -1
		if closed[i] {
			days[i] = 1 + rng.Float64()*30
		}
	}
	if !Cut(days, closed) {
		t.Error("a column only filled in once the answer is known doesn't give it away")
	}
	if Cut(noise, closed) {
		t.Error("a column of noise gives the answer away")
	}
	// A few rows the other way round still give it away; many don't.
	for i := range 3 {
		days[i*3] = -1
	}
	if !Cut(days, closed) {
		t.Error("three odd rows in a thousand hide a column that gives the answer away")
	}
	for i := range 60 {
		days[i*3] = -1
	}
	if Cut(days, closed) {
		t.Error("a column wrong for 6% of rows gives the answer away")
	}
}

func TestCutNeedsCommonAnswersAndRows(t *testing.T) {
	n := 1000
	xs, rare := make([]float64, n), make([]bool, n)
	for i := range n {
		xs[i] = float64(i)
		rare[i] = i >= n-10 // 1% yes: almost any cut-off sorts them
	}
	if Cut(xs, rare) {
		t.Error("a rare answer is said to be given away")
	}
	few, fy := xs[:100], make([]bool, 100)
	for i := range fy {
		fy[i] = i >= 50
	}
	if Cut(few, fy) {
		t.Errorf("judged on %d rows, fewer than %d", len(few), MinCut)
	}
}

func TestCutLeavesOutNaN(t *testing.T) {
	n := 400
	xs, ys := make([]float64, n), make([]bool, n)
	for i := range n {
		ys[i] = i%2 == 0
		xs[i] = 0
		if ys[i] {
			xs[i] = 1
		}
	}
	xs[0], xs[1] = math.NaN(), math.NaN()
	if !Cut(xs, ys) {
		t.Error("empty cells hide a column that gives the answer away")
	}
}

func TestLine(t *testing.T) {
	rng := rand.New(rand.NewPCG(3, 4))
	n := 500
	price, subtotal, other := make([]float64, n), make([]float64, n), make([]float64, n)
	for i := range n {
		price[i] = 10 + rng.Float64()*90
		subtotal[i] = price[i]/1.1 + rng.Float64()*0.01
		other[i] = price[i] + rng.Float64()*60
	}
	if !Line(subtotal, price) {
		t.Error("the answer under another name doesn't give it away")
	}
	neg := make([]float64, n)
	for i := range n {
		neg[i] = -subtotal[i]
	}
	if !Line(neg, price) {
		t.Error("a column falling as the answer rises doesn't give it away")
	}
	if Line(other, price) {
		t.Error("a column that only goes with the answer gives it away")
	}
	if Line(subtotal[:20], price[:20]) {
		t.Errorf("judged on 20 rows, fewer than %d", MinLine)
	}
	flat := make([]float64, n)
	if Line(flat, price) {
		t.Error("a column that never changes gives the answer away")
	}
}
