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

package picture

import (
	"cmp"
	"math"
	"math/rand/v2"
	"slices"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// Grouping is what a grouping model's pictures show: how well each
// number of groups fit, where its rows sit, how well each row fits its
// group, and what sets each group apart. It is kept with the run's
// report.
type Grouping struct {
	// Rows is how many rows were grouped.
	Rows int `json:"rows"`
	// Fits score each number of groups tried, 2 to 8, by the mean
	// silhouette of its best grouping: how much nearer each row is to its
	// own group than to the next nearest, from -1 to 1.
	Fits []Fit `json:"fits"`
	// Chosen is how many groups the model sorts rows into. Forced says it
	// was set when teaching, rather than picked as the best fit.
	Chosen int  `json:"chosen"`
	Forced bool `json:"forced,omitempty"`
	// Groups describe each group, in the model's order.
	Groups []Group `json:"groups"`
	// Points place a sample of rows on the two sides they spread most on
	// (principal components); Kept is the share of the spread those keep.
	Points []Point `json:"points"`
	Kept   float64 `json:"kept"`
}

// Fit is how well the best grouping into K groups fit, and how it was
// found: "k-means" or "ward" (Ward's hierarchy).
type Fit struct {
	K      int     `json:"k"`
	Score  float64 `json:"score"`
	Method string  `json:"method"`
}

// Group is one group of a grouping.
type Group struct {
	Name string `json:"name"`
	Rows int    `json:"rows"`
	// Fit is its rows' mean silhouette, and FitBins count its sampled rows
	// by their silhouette in FitSteps even steps from -1 to 1.
	Fit     float64 `json:"fit"`
	FitBins []int64 `json:"fit_bins"`
	// Traits are what sets it apart most, most first: at most 4.
	Traits []Trait `json:"traits,omitempty"`
}

// FitSteps is how many steps a group's silhouettes are counted in.
const FitSteps = 20

// Trait is a column whose values differ in a group from all the rows: a
// number column's average there and everywhere (Group, All), or the share
// of a yes-or-no column's rows that say yes, or of a category column's
// rows that hold Value. Z is how far the group's average lies from all
// the rows' in standard deviations, so traits of any kind compare.
type Trait struct {
	Column string  `json:"column"`
	Kind   string  `json:"kind"`
	Value  string  `json:"value,omitempty"`
	Group  float64 `json:"group"`
	All    float64 `json:"all"`
	Z      float64 `json:"z"`
}

// Point is one row on the map: its group and how well it fits it.
type Point struct {
	X     float32 `json:"x"`
	Y     float32 `json:"y"`
	Group int     `json:"group"`
	Fit   float32 `json:"fit"`
}

const (
	// mapPoints is how many rows the map draws at most.
	mapPoints = 400
	// minTrait is how far, in standard deviations, a group's average must
	// lie from everyone's for the column to count as setting it apart.
	minTrait = 0.25
	// traits is how many traits a group lists at most.
	traits = 4
)

// Describe sums up a grouping of n rows of f numbers: x as the columns
// encode them, z the same standardized, labels each row's group of k,
// names each group's name. The silhouettes and the map come from a
// sample small enough to compare every pair of its rows quickly; the
// rows, averages and traits from every row. Fits, Chosen and Forced are
// left for the caller.
func Describe(x, z []float32, f int, labels []int, k int, cols []schema.Column, names []string) Grouping {
	n := len(labels)
	g := Grouping{Rows: n, Groups: make([]Group, k)}
	if n == 0 || f == 0 || k == 0 {
		return g
	}
	for a := range g.Groups {
		g.Groups[a] = Group{Name: name(names, a), FitBins: make([]int64, FitSteps)}
	}
	// Averages per group, as encoded and standardized, and everywhere.
	raw, std := make([]float64, k*f), make([]float64, k*f)
	all := make([]float64, f)
	for i, a := range labels {
		g.Groups[a].Rows++
		for j := range f {
			raw[a*f+j] += float64(x[i*f+j])
			std[a*f+j] += float64(z[i*f+j])
			all[j] += float64(x[i*f+j])
		}
	}
	for j := range all {
		all[j] /= float64(n)
	}
	for a, gr := range g.Groups {
		for j := range f {
			if gr.Rows > 0 {
				raw[a*f+j] /= float64(gr.Rows)
				std[a*f+j] /= float64(gr.Rows)
			}
		}
	}
	for a := range g.Groups {
		g.Groups[a].Traits = traitsOf(raw[a*f:(a+1)*f], std[a*f:(a+1)*f], all, cols)
	}

	// The sample: fewer rows the more numbers each holds, so comparing
	// every pair stays at about 300 million steps.
	rng := rand.New(rand.NewPCG(3, 5))
	s := min(n, max(200, min(1500, int(math.Sqrt(3e8/float64(f))))))
	order := rng.Perm(n)
	// A few of every group first, so a small group still shows.
	var sample []int
	taken := make([]int, k)
	picked := make([]bool, n)
	for _, i := range order {
		if a := labels[i]; taken[a] < s/(2*k) {
			taken[a]++
			picked[i] = true
			sample = append(sample, i)
		}
	}
	for _, i := range order {
		if len(sample) >= s {
			break
		}
		if !picked[i] {
			sample = append(sample, i)
		}
	}
	slices.Sort(sample)
	zs := make([]float64, len(sample)*f)
	for r, i := range sample {
		for j := range f {
			zs[r*f+j] = float64(z[i*f+j])
		}
	}
	fits := silhouettes(zs, f, sample, labels, k)
	sum, count := make([]float64, k), make([]int, k)
	for r, i := range sample {
		a := labels[i]
		sum[a] += fits[r]
		count[a]++
		g.Groups[a].FitBins[min(int((fits[r]+1)/2*FitSteps), FitSteps-1)]++
	}
	for a := range g.Groups {
		if count[a] > 0 {
			g.Groups[a].Fit = sum[a] / float64(count[a])
		}
	}

	// The map: the sample's plane, drawing a few of every group first.
	v1, v2, kept := Plane(zs, len(sample), f, rng)
	g.Kept = kept
	each := make([]int, k)
	var drawn []int
	perm := rng.Perm(len(sample))
	used := make([]bool, len(sample))
	for _, r := range perm {
		if a := labels[sample[r]]; each[a] < mapPoints/(2*k) {
			each[a]++
			used[r] = true
			drawn = append(drawn, r)
		}
	}
	for _, r := range perm {
		if len(drawn) >= mapPoints {
			break
		}
		if !used[r] {
			drawn = append(drawn, r)
		}
	}
	slices.Sort(drawn)
	for _, r := range drawn {
		row := zs[r*f : (r+1)*f]
		g.Points = append(g.Points, Point{X: float32(Dot(row, v1)), Y: float32(Dot(row, v2)), Group: labels[sample[r]], Fit: float32(fits[r])})
	}
	return g
}

func name(names []string, a int) string {
	if a < len(names) {
		return names[a]
	}
	return ""
}

// silhouettes is each sampled row's silhouette among the sample: how much
// nearer it is to the rest of its own group than to the nearest other
// group, from -1 to 1; 0 for a row alone in its group.
func silhouettes(zs []float64, f int, sample, labels []int, k int) []float64 {
	m := len(sample)
	out := make([]float64, m)
	sum := make([]float64, k)
	count := make([]int, k)
	for _, i := range sample {
		count[labels[i]]++
	}
	for r, i := range sample {
		clear(sum)
		a := zs[r*f : (r+1)*f]
		for q := range m {
			if q == r {
				continue
			}
			b := zs[q*f : (q+1)*f]
			d := 0.0
			for j := range a {
				v := a[j] - b[j]
				d += v * v
			}
			sum[labels[sample[q]]] += math.Sqrt(d)
		}
		own := labels[i]
		if count[own] <= 1 {
			continue
		}
		in := sum[own] / float64(count[own]-1)
		near := math.Inf(1)
		for c := range k {
			if c != own && count[c] > 0 {
				near = math.Min(near, sum[c]/float64(count[c]))
			}
		}
		if math.IsInf(near, 1) || max(in, near) == 0 {
			continue
		}
		out[r] = (near - in) / max(in, near)
	}
	return out
}

// traitsOf finds the columns that set a group apart, from its averages
// as encoded (raw) and standardized (std) and everyone's (all).
func traitsOf(raw, std, all []float64, cols []schema.Column) []Trait {
	var out []Trait
	at := 0
	for _, c := range cols {
		w := c.Width()
		switch c.Kind {
		case schema.Number, schema.YesNo:
			out = append(out, Trait{Column: c.Name, Kind: string(c.Kind), Group: raw[at], All: all[at], Z: std[at]})
		case schema.Category:
			// The value the group holds most more often than everyone,
			// or, when none stands out that way, the one it holds least.
			best := -1
			for v := range w {
				if best < 0 || std[at+v] > std[at+best] {
					best = v
				}
			}
			if best >= 0 && std[at+best] < minTrait {
				for v := range w {
					if std[at+v] < std[at+best] {
						best = v
					}
				}
			}
			if best >= 0 {
				out = append(out, Trait{Column: c.Name, Kind: string(c.Kind), Value: c.Values[best], Group: raw[at+best], All: all[at+best], Z: std[at+best]})
			}
		}
		at += w
	}
	out = slices.DeleteFunc(out, func(t Trait) bool { return math.Abs(t.Z) < minTrait || math.IsNaN(t.Z) })
	slices.SortStableFunc(out, func(a, b Trait) int { return cmp.Compare(math.Abs(b.Z), math.Abs(a.Z)) })
	return out[:min(len(out), traits)]
}
