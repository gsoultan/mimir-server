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

package training

import (
	"bytes"
	"context"
	"fmt"
	"math"
	"math/rand/v2"
	"slices"
	"time"

	"github.com/gsoultan/mimir/automl"
	"github.com/gsoultan/mimir/tabular"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
)

// ProfileOf reads what the recommendation needs from a table: its size,
// its kinds of column, how empty it is and how even its answers are.
// number says the model will answer a number.
func ProfileOf(src Source, number bool) (arch.TableProfile, error) {
	if src.Kind != store.DatasetTable {
		return arch.TableProfile{}, fmt.Errorf("%w: only tables get a recommendation", ErrBadTable)
	}
	t, err := ParseTable(bytes.NewReader(src.CSV), src.Target, src.Hints(), src.Columns...)
	if err != nil {
		return arch.TableProfile{}, err
	}
	p := arch.TableProfile{Rows: t.Rows, Inputs: len(t.Columns), Number: number, Dated: t.DateColumn}
	var empty int
	for i, c := range t.Columns {
		switch c.Kind {
		case schema.Number:
			p.Numbers++
		case schema.Text:
			p.Texts++
		case schema.Category, schema.YesNo, schema.Key:
			p.Categories++
		}
		if i < len(t.Profile) {
			empty += t.Profile[i].Empty
			if t.Profile[i].TellsAnswer {
				p.GivesAway = append(p.GivesAway, c.Name)
			}
		}
	}
	if cells := t.Rows * len(t.Columns); cells > 0 {
		p.Empty = float64(empty) / float64(cells)
	}
	if !number && len(t.Answers) > 0 {
		p.Labels = len(t.Answers)
		var total int
		for _, n := range t.Answers {
			total += n
		}
		p.Rare = 2
		for _, label := range slices.Sorted(func(yield func(string) bool) {
			for k := range t.Answers {
				if !yield(k) {
					return
				}
			}
		}) {
			if s := float64(t.Answers[label]) / float64(max(total, 1)); s < p.Rare {
				p.Rare, p.RareLabel = s, label
			}
		}
	}
	return p, nil
}

// QuickTry is how one kind of model did in a quick test.
type QuickTry struct {
	// Family is "boost", "forest", "linear", "svm", "knn" or "bayes", and
	// Arch its architecture.
	Family, Arch string
	// Plain is the share right, or R² for a number, on rows it didn't
	// learn from; Low and High the range it likely falls in on new rows,
	// 95% of the time (shares only).
	Plain, Low, High float64
	Millis           int64
	Failed           bool
}

// QuickResult is what a quick test found.
type QuickResult struct {
	// Rows is how many of the table's Of rows it was taught on.
	Rows, Of int
	// Number says scores are R²; else Baseline is the share always
	// giving BaselineLabel gets right.
	Number        bool
	Baseline      float64
	BaselineLabel string
	// Tries are each kind, best first.
	Tries []QuickTry
	// Close says the best two are too close to call: their ranges
	// overlap, or for a number their R² is within 0.02.
	Close bool
}

// Quick test bounds: the rows it samples, the least of each answer it
// keeps when the table has them, and how long it may take.
const (
	quickRows     = 2000
	quickEach     = 200
	quickBudget   = 90 * time.Second
	quickNumberR2 = 0.02
)

// QuickTest teaches each kind of table model, with its usual settings, on
// a sample of the table, scores each by cross-validation, and ranks them.
func QuickTest(ctx context.Context, src Source, number bool) (*QuickResult, error) {
	name := "table-auto"
	if number {
		name = "number-auto"
	}
	a, ok := arch.Lookup(name)
	if !ok {
		return nil, fmt.Errorf("training: no %s architecture", name)
	}
	l, err := Load(ctx, src, a, store.Settings{HoldOut: 0, Epochs: 1}, 1)
	if err != nil {
		return nil, err
	}
	d, err := collect(ctx, l.Train)
	if err != nil {
		return nil, err
	}
	all := d.Rows()
	d = quickSample(d, number, len(l.Spec.Labels))
	task := tabular.Regression
	opts := []automl.Option{automl.Budget(quickBudget), automl.Folds(5), automl.Seed(1)}
	if !number {
		task = tabular.Classification
		opts = append(opts, automl.Classes(max(len(l.Spec.Labels), 2)))
	}
	// One try per kind, each with its usual settings: Search scores the
	// defaults of each kind first.
	families := []string{automl.Boost, automl.Forest, automl.Linear, automl.SVM, automl.Neighbors}
	if !number {
		families = append(families, automl.Bayes)
	}
	opts = append(opts, automl.Families(families...), automl.Trials(len(families)))
	r, err := automl.Search(ctx, d, task, opts...)
	if err != nil {
		return nil, fmt.Errorf("%w: %v", ErrBadTable, err)
	}
	out := &QuickResult{Rows: d.Rows(), Of: all, Number: number}
	if !number {
		counts := make([]int, max(len(l.Spec.Labels), 2))
		for _, y := range d.Y {
			if i := int(y); i >= 0 && i < len(counts) {
				counts[i]++
			}
		}
		top := 0
		for i, c := range counts {
			if c > counts[top] {
				top = i
			}
		}
		out.Baseline = float64(counts[top]) / float64(max(d.Rows(), 1))
		if top < len(l.Spec.Labels) {
			out.BaselineLabel = l.Spec.Labels[top]
		}
	}
	seen := map[string]bool{}
	for _, t := range r.Trials {
		if seen[t.Family] {
			continue
		}
		seen[t.Family] = true
		q := QuickTry{Family: t.Family, Arch: arch.FamilyArch(t.Family, number), Plain: finiteOr0(t.Plain), Millis: t.Millis, Failed: t.Err != nil}
		if !number && !q.Failed {
			q.Low, q.High = wilson(q.Plain*float64(out.Rows), float64(out.Rows))
		}
		out.Tries = append(out.Tries, q)
	}
	slices.SortStableFunc(out.Tries, func(a, b QuickTry) int {
		switch {
		case a.Failed != b.Failed:
			if a.Failed {
				return 1
			}
			return -1
		case a.Plain > b.Plain:
			return -1
		case a.Plain < b.Plain:
			return 1
		}
		return 0
	})
	if len(out.Tries) > 1 && !out.Tries[1].Failed {
		b, n := out.Tries[0], out.Tries[1]
		if number {
			out.Close = b.Plain-n.Plain < quickNumberR2
		} else {
			out.Close = n.High >= b.Low
		}
	}
	return out, nil
}

// quickSample keeps at most quickRows rows of d, at random, keeping at least
// quickEach of each answer that has them, so a rare answer isn't lost.
func quickSample(d tabular.Data, number bool, labels int) tabular.Data {
	n := d.Rows()
	if n <= quickRows {
		return d
	}
	rng := rand.New(rand.NewPCG(1, 2))
	order := rng.Perm(n)
	var keep []int
	if number || labels < 2 {
		keep = order[:quickRows]
	} else {
		byLabel := make([][]int, labels)
		for _, i := range order {
			if y := int(d.Y[i]); y >= 0 && y < labels {
				byLabel[y] = append(byLabel[y], i)
			}
		}
		for _, rows := range byLabel {
			share := int(math.Round(float64(len(rows)) / float64(n) * quickRows))
			keep = append(keep, rows[:min(len(rows), max(share, quickEach))]...)
		}
	}
	slices.Sort(keep)
	out := tabular.Data{Features: d.Features}
	for _, i := range keep {
		out.X = append(out.X, d.Row(i)...)
		out.Y = append(out.Y, d.Y[i])
	}
	return out
}

func finiteOr0(v float64) float64 {
	if math.IsNaN(v) || math.IsInf(v, 0) {
		return 0
	}
	return v
}
