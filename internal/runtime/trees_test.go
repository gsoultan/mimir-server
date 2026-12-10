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

package runtime

import (
	"context"
	"math"
	"math/rand/v2"
	"testing"

	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/tabular"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/tree"
)

// TestTreeRunnerAnswersAsForward checks that a tree model answers on the
// CPU what its Module's Forward does, for every link, with missing values
// and categories.
func TestTreeRunnerAnswersAsForward(t *testing.T) {
	ctx := context.Background()
	const n, f = 400, 4
	r := rand.New(rand.NewPCG(3, 1))
	x := make([]float32, n*f)
	for i := range x {
		x[i] = 2*r.Float32() - 1
		if i%f == 3 {
			x[i] = float32(r.IntN(4)) // a category code
		}
		if i%11 == 0 {
			x[i] = float32(math.NaN())
		}
	}
	y := func(fn func(row []float32) float32) tabular.Data {
		d := tabular.Data{X: x, Features: f, Y: make([]float32, n)}
		row := make([]float32, f)
		for i := range n {
			for j, v := range x[i*f : (i+1)*f] {
				row[j] = v
				if v != v {
					row[j] = 0 // a missing value answers as 0 would
				}
			}
			d.Y[i] = fn(row)
		}
		return d
	}
	two := y(func(row []float32) float32 {
		if row[0]*row[1] > 0 || row[3] == 2 {
			return 1
		}
		return 0
	})
	three := y(func(row []float32) float32 {
		switch {
		case row[0] > 0.3:
			return 2
		case row[1] > 0:
			return 1
		}
		return 0
	})
	wave := y(func(row []float32) float32 { return float32(math.Sin(3*float64(row[0]))) + row[1] })
	count := y(func(row []float32) float32 { return float32(math.Floor(2 + 2*float64(row[0]))) })
	cats := tree.Categorical(tree.Category{Feature: 3})
	for _, tc := range []struct {
		name string
		fit  func() (*tree.Model, error)
	}{
		{"boosted two classes", func() (*tree.Model, error) {
			return tree.GradientBoosting(ctx, two, tabular.Classification, tree.Trees(20), cats)
		}},
		{"boosted three classes", func() (*tree.Model, error) {
			return tree.GradientBoosting(ctx, three, tabular.Classification, tree.Trees(20), tree.Classes(3))
		}},
		{"boosted regression", func() (*tree.Model, error) {
			return tree.GradientBoosting(ctx, wave, tabular.Regression, tree.Trees(20), cats)
		}},
		{"poisson", func() (*tree.Model, error) {
			return tree.GradientBoosting(ctx, count, tabular.Regression, tree.Trees(20), tree.Loss(tree.Poisson()))
		}},
		{"forest classes", func() (*tree.Model, error) {
			return tree.RandomForest(ctx, three, tabular.Classification, tree.Trees(15), tree.Classes(3))
		}},
		{"forest regression", func() (*tree.Model, error) {
			return tree.RandomForest(ctx, wave, tabular.Regression, tree.Trees(15))
		}},
		{"isolation", func() (*tree.Model, error) {
			return tree.IsolationForest(ctx, x, f, tree.Trees(20))
		}},
	} {
		t.Run(tc.name, func(t *testing.T) {
			m, err := tc.fit()
			if err != nil {
				t.Fatal(err)
			}
			mod := m.Module()
			nn.Eval(mod)
			run := newTreeRunner(mod)
			if run == nil {
				t.Fatal("no tree runner for a tree.Module")
			}
			for _, rows := range []int{1, 7, n} {
				got, err := run.run(ctx, x[:rows*f], rows)
				if err != nil {
					t.Fatal(err)
				}
				want, err := mod.Forward(tensor.FromSlice(x[:rows*f], rows, f)).Reshape(-1).Data[float32](ctx)
				if err != nil {
					t.Fatal(err)
				}
				w := len(want) / rows
				if len(got) != rows || len(got[0]) != w {
					t.Fatalf("%d rows: got %d rows of %d, want %d of %d", rows, len(got), len(got[0]), rows, w)
				}
				for i, row := range got {
					for j, v := range row {
						if d := math.Abs(float64(v - want[i*w+j])); d > 1e-4*max(1, math.Abs(float64(want[i*w+j]))) {
							t.Fatalf("%d rows: row %d output %d is %v, Forward says %v", rows, i, j, v, want[i*w+j])
						}
					}
				}
			}
		})
	}
	if newTreeRunner(nn.NewLinear(2, 1)) != nil {
		t.Error("a tree runner for a module without trees")
	}
}
