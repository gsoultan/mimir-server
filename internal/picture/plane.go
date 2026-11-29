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

// Package picture works out what the pictures of data and models need,
// apart from any one kind of model: the plane rows spread most on, and a
// grouping's summary.
package picture

import (
	"math"
	"math/rand/v2"
)

// Plane finds the two directions along which the rows of z (n rows of d
// numbers, each column centred on 0) spread the most, their principal
// components, and the share of all the spread they keep, 0 to 1. A row's
// place on the plane is Dot(row, v1), Dot(row, v2). kept is 0 when z
// doesn't spread at all.
func Plane(z []float64, n, d int, rng *rand.Rand) (v1, v2 []float64, kept float64) {
	total := 0.0
	for _, v := range z {
		total += v * v
	}
	v1, l1 := topDirection(z, n, d, nil, rng)
	v2, l2 := topDirection(z, n, d, v1, rng)
	if total > 0 {
		kept = min(max((l1+l2)/total, 0), 1)
	}
	return v1, v2, kept
}

// topDirection finds the direction along which the rows of z (n × d)
// spread the most, other than along not, by power iteration; it returns
// it with the spread along it (the sum of squares).
func topDirection(z []float64, n, d int, not []float64, rng *rand.Rand) ([]float64, float64) {
	v := make([]float64, d)
	for i := range v {
		v[i] = rng.Float64() - 0.5
	}
	u := make([]float64, n)
	l := 0.0
	for range 100 {
		if not != nil {
			axpy(-Dot(v, not), not, v)
		}
		if !normalize(v) {
			return v, 0
		}
		for i := range n {
			u[i] = Dot(z[i*d:(i+1)*d], v)
		}
		w := make([]float64, d)
		for i := range n {
			axpy(u[i], z[i*d:(i+1)*d], w)
		}
		next := math.Sqrt(Dot(w, w))
		v = w
		if math.Abs(next-l) <= 1e-9*max(next, 1) {
			l = next
			break
		}
		l = next
	}
	if not != nil {
		axpy(-Dot(v, not), not, v)
	}
	normalize(v)
	// Point it the same way every time: its largest part positive.
	big := 0
	for i := range v {
		if math.Abs(v[i]) > math.Abs(v[big]) {
			big = i
		}
	}
	if v[big] < 0 {
		for i := range v {
			v[i] = -v[i]
		}
	}
	return v, l
}

// Dot is the dot product of a and b.
func Dot(a, b []float64) float64 {
	s := 0.0
	for i := range a {
		s += a[i] * b[i]
	}
	return s
}

func axpy(a float64, x, y []float64) {
	for i := range x {
		y[i] += a * x[i]
	}
}

func normalize(v []float64) bool {
	n := math.Sqrt(Dot(v, v))
	if n == 0 || math.IsNaN(n) {
		return false
	}
	for i := range v {
		v[i] /= n
	}
	return true
}
