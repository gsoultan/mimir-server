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
	"math"
	"math/rand/v2"
	"testing"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// rows makes n rows of a number and a two-value category, standardized
// as a grouping would: group a sits around centers[a].
func rows(n int, centers []float64, sizes []int) (x, z []float32, labels []int, cols []schema.Column) {
	r := rand.New(rand.NewPCG(9, 9))
	cols = []schema.Column{{Name: "spend", Kind: schema.Number}, {Name: "plan", Kind: schema.Category, Values: []string{"basic", "pro"}}}
	for a, size := range sizes {
		for range size {
			pro := float32(0)
			if a == 1 {
				pro = 1
			}
			x = append(x, float32(centers[a]+r.NormFloat64()), 1-pro, pro)
			labels = append(labels, a)
		}
	}
	n = len(labels)
	z = make([]float32, len(x))
	for j := range 3 {
		mean, sq := 0.0, 0.0
		for i := range n {
			mean += float64(x[i*3+j])
		}
		mean /= float64(n)
		for i := range n {
			d := float64(x[i*3+j]) - mean
			sq += d * d
		}
		sd := math.Sqrt(sq / float64(n))
		for i := range n {
			z[i*3+j] = float32((float64(x[i*3+j]) - mean) / sd)
		}
	}
	return x, z, labels, cols
}

func TestDescribe(t *testing.T) {
	x, z, labels, cols := rows(0, []float64{0, 20, 40}, []int{500, 300, 8})
	g := Describe(x, z, 3, labels, 3, cols, []string{"Group 1: low spend", "Group 2: plan pro", "Group 3: high spend"})
	if g.Rows != 808 || len(g.Groups) != 3 || g.Kept < 0.9 {
		t.Fatalf("rows %d, groups %d, kept %.2f", g.Rows, len(g.Groups), g.Kept)
	}
	shown := make([]int, 3)
	for _, p := range g.Points {
		shown[p.Group]++
		if p.Fit < -1 || p.Fit > 1 || math.IsNaN(float64(p.X)) {
			t.Fatalf("point %+v", p)
		}
	}
	// The small group of 8 still shows on the map, all of it.
	if len(g.Points) != mapPoints || shown[2] != 8 {
		t.Errorf("%d points, by group %v", len(g.Points), shown)
	}
	for a, gr := range g.Groups {
		bins := int64(0)
		for _, b := range gr.FitBins {
			bins += b
		}
		if gr.Fit < 0.6 || bins == 0 || len(gr.FitBins) != FitSteps {
			t.Errorf("group %d fit %.2f bins %v", a, gr.Fit, gr.FitBins)
		}
	}
	// What sets each apart: low spend, then pro, then high spend.
	first := func(a int) Trait {
		if len(g.Groups[a].Traits) == 0 {
			t.Fatalf("group %d has no traits", a)
		}
		return g.Groups[a].Traits[0]
	}
	if tr := first(0); tr.Column != "spend" && tr.Column != "plan" || tr.Z >= 0 && tr.Column == "spend" {
		t.Errorf("group 1 trait %+v", tr)
	}
	if tr := first(2); tr.Column != "spend" || tr.Z <= 0 || math.Abs(tr.Group-40) > 1 || tr.All > 15 {
		t.Errorf("group 3 trait %+v", tr)
	}
	pro := false
	for _, tr := range g.Groups[1].Traits {
		if tr.Column == "plan" && tr.Value == "pro" && tr.Group == 1 && tr.Z > 0 {
			pro = true
		}
	}
	if !pro {
		t.Errorf("group 2 traits %+v", g.Groups[1].Traits)
	}
}

func TestDescribeEdges(t *testing.T) {
	if g := Describe(nil, nil, 0, nil, 0, nil, nil); g.Rows != 0 || len(g.Points) != 0 {
		t.Errorf("nothing: %+v", g)
	}
	// One group: no other to compare with, so every fit is 0.
	x, z, labels, cols := rows(0, []float64{0}, []int{50})
	g := Describe(x, z, 3, labels, 1, cols, nil)
	if g.Groups[0].Fit != 0 || g.Groups[0].Name != "" || len(g.Points) != 50 {
		t.Errorf("one group: %+v", g.Groups[0])
	}
	// A group of one row fits 0, as the usual silhouette has it.
	x, z, labels, cols = rows(0, []float64{0, 30}, []int{40, 1})
	g = Describe(x, z, 3, labels, 2, cols, []string{"a", "b"})
	if g.Groups[1].Rows != 1 || g.Groups[1].Fit != 0 || g.Groups[0].Fit < 0.5 {
		t.Errorf("a group of one: %+v", g.Groups)
	}
	// Every row the same: nothing spreads, nothing stands out.
	same := make([]float32, 30)
	g = Describe(same, same, 1, make([]int, 30), 1, []schema.Column{{Name: "a", Kind: schema.Number}}, nil)
	if g.Kept != 0 || len(g.Groups[0].Traits) != 0 {
		t.Errorf("flat: kept %v, traits %v", g.Kept, g.Groups[0].Traits)
	}
	for _, p := range g.Points {
		if math.IsNaN(float64(p.X)) || math.IsNaN(float64(p.Y)) {
			t.Fatal("a flat table puts rows at NaN")
		}
	}
}

func TestPlane(t *testing.T) {
	// Rows along a line in 3 numbers: the first side keeps all of it.
	z := []float64{}
	for i := range 50 {
		v := float64(i) - 24.5
		z = append(z, v, 2*v, -v)
	}
	v1, _, kept := Plane(z, 50, 3, rand.New(rand.NewPCG(1, 1)))
	if math.Abs(kept-1) > 1e-6 {
		t.Errorf("kept %v", kept)
	}
	want := []float64{1 / math.Sqrt(6), 2 / math.Sqrt(6), -1 / math.Sqrt(6)}
	for i := range want {
		if math.Abs(v1[i]-want[i]) > 1e-6 {
			t.Errorf("direction %v, want %v", v1, want)
		}
	}
}
