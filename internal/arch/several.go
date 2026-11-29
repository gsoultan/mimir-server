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
	"math/rand/v2"
	"slices"
	"strings"

	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/tabular"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/tree"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// ---- Several numbers at once (multi-output regression) ----

// MaxAlso is the most columns a model answers beside its answer column.
const MaxAlso = 8

// minEachAnswer is the fewest rows with a value each answered column
// needs.
const minEachAnswer = 20

// FormatAlso writes the more columns a run answers, one per line, as a
// run keeps them.
func FormatAlso(also []string) string { return strings.Join(also, "\n") }

// ParseAlso reads what FormatAlso writes; nil for none.
func ParseAlso(s string) []string {
	if strings.TrimSpace(s) == "" {
		return nil
	}
	var out []string
	for _, v := range strings.Split(s, "\n") {
		if v = strings.TrimSpace(v); v != "" {
			out = append(out, v)
		}
	}
	return out
}

// NumbersShape sizes a Numbers.
type NumbersShape struct {
	Trees []tree.Shape `json:"trees"`
}

// Numbers answers several numbers about a row at once: Forward maps x to
// [batch, len(Trees)], one number per answered column, in order.
type Numbers struct {
	Trees []*tree.Module
}

func NewNumbers(s NumbersShape) *Numbers {
	m := &Numbers{Trees: make([]*tree.Module, len(s.Trees))}
	for i, t := range s.Trees {
		m.Trees[i] = tree.NewModule(t)
	}
	return m
}

func (m *Numbers) Forward(x *tensor.Tensor) *tensor.Tensor {
	if err := x.Err(); err != nil {
		return x
	}
	outs := make([]*tensor.Tensor, len(m.Trees))
	for i, t := range m.Trees {
		outs[i] = t.Forward(x)
	}
	return tensor.Cat(1, outs...)
}

// several learns several numbers about each row at once, like a parcel's
// cost, weight and days on the road, or a house's price and rent. Each
// column gets boosted trees of its own, all reading the same columns,
// and none reads another answer, so a question needs none of them.
var several = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		names := append([]string{c.Target}, c.Also...)
		if len(c.Also) == 0 {
			return Learned{}, cellsError("pick at least one more number column to answer beside %q; for one number, pick A number", c.Target)
		}
		if len(c.Also) > MaxAlso {
			return Learned{}, cellsError("at most %d columns can be answered beside %q", MaxAlso, c.Target)
		}
		idx := make([]int, len(names))
		for k, name := range names {
			j := slices.Index(c.Header, name)
			switch {
			case j < 0:
				return Learned{}, cellsError("there is no column called %q", name)
			case slices.Contains(idx[:k], j):
				return Learned{}, cellsError("%q is picked twice", name)
			case !numbers(c.column(j)):
				return Learned{}, cellsError("the %q column needs numbers, like 12 or 3.5, to be answered", name)
			}
			idx[k] = j
		}
		// A row with a value in some answered columns teaches those.
		var keep [][]string
		for _, r := range c.Rows {
			for _, j := range idx {
				if strings.TrimSpace(r[j]) != "" {
					keep = append(keep, r)
					break
				}
			}
		}
		sub := Cells{Header: c.Header, Rows: keep, Kinds: c.Kinds}
		cols, x := sub.encode(sub.situation(idx...))
		f := schema.Width(cols)
		if f == 0 {
			return Learned{}, cellsError("no column is left to read once the answers are taken out; add some, like size, distance or category")
		}
		n := len(keep)
		// has[k] are the rows with a value in answer k, ys[k] its values.
		has := make([][]int, len(names))
		ys := make([][]float32, len(names))
		for k, j := range idx {
			ys[k] = make([]float32, n)
			for i, r := range keep {
				if v, ok := schema.ParseNumber(strings.TrimSpace(r[j])); ok {
					has[k] = append(has[k], i)
					ys[k][i] = float32(v)
				}
			}
			if len(has[k]) < minEachAnswer {
				return Learned{}, cellsError("only %d rows have a value in %q; each answered column needs at least %d", len(has[k]), names[k], minEachAnswer)
			}
		}
		fit := func(k int, rows []int) (*tree.Model, error) {
			d := tabular.Data{Features: f, X: rowsOf(x, f, rows)}
			for _, i := range rows {
				d.Y = append(d.Y, ys[k][i])
			}
			return boostOn(ctx, d, tabular.Regression, boostTrees, nil, categoryOption(cols, d)...)
		}
		steps := 2 * len(names)
		// Scored on rows kept aside: a number is close when it is within
		// a tenth of the true one or a tenth of the column's spread, as a
		// number model is scored, and MAE is how far the first is off.
		var accuracy, mae float64
		if n >= 50 {
			held := map[int]bool{}
			for _, i := range rand.New(rand.NewPCG(79, 83)).Perm(n)[:n/5] {
				held[i] = true
			}
			var hits, count float64
			for k := range names {
				var train, test []int
				for _, i := range has[k] {
					if held[i] {
						test = append(test, i)
					} else {
						train = append(train, i)
					}
				}
				if len(test) == 0 || len(train) < minEachAnswer {
					continue
				}
				m, err := fit(k, train)
				if err != nil {
					return Learned{}, err
				}
				std := spread(ys[k], has[k])
				var off float64
				for h, p := range m.Predict(rowsOf(x, f, test)) {
					want := float64(ys[k][test[h]])
					d := math.Abs(float64(p) - want)
					if d <= max(0.1*math.Abs(want), 0.1*std) {
						hits++
					}
					count++
					off += d
				}
				if k == 0 {
					mae = off / float64(len(test))
				}
				if progress != nil {
					progress(k+1, steps)
				}
			}
			if count > 0 {
				accuracy = hits / count
			}
		}
		shape := NumbersShape{}
		mod := &Numbers{}
		for k := range names {
			m, err := fit(k, has[k])
			if err != nil {
				return Learned{}, err
			}
			shape.Trees = append(shape.Trees, m.Shape())
			mod.Trees = append(mod.Trees, m.Module())
			if progress != nil {
				progress(len(names)+k+1, steps)
			}
		}
		s, err := shapeJSON(shape)
		return Learned{Module: mod, Shape: s, Columns: cols, Labels: names, Accuracy: accuracy, MAE: mae}, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s NumbersShape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("a several-numbers model's shape: %w", err)
		}
		if len(s.Trees) == 0 {
			return nil, fmt.Errorf("a several-numbers model answers no column")
		}
		return NewNumbers(s), nil
	},
}

// spread is the standard deviation of ys at rows.
func spread(ys []float32, rows []int) float64 {
	var sum, sq float64
	for _, i := range rows {
		sum += float64(ys[i])
	}
	mean := sum / float64(len(rows))
	for _, i := range rows {
		d := float64(ys[i]) - mean
		sq += d * d
	}
	return math.Sqrt(sq / float64(len(rows)))
}
