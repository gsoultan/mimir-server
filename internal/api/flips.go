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

package api

import (
	"cmp"
	"context"
	"maps"
	"math"
	"slices"
	"strconv"
	"strings"
	"sync"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/safe"
	"github.com/gsoultan/mimir-server/internal/schema"
)

// Finding what would flip an answer. Each column that a person can move
// (a number, a category or a yes/no) gets a few other values to try: a
// number across its range from the examples, a category each of its
// values, a yes/no the other one. Every single change is asked first, and
// the smallest that gives another answer win. When no single change
// does, the change that moves the answer most is kept and the search
// goes on from there, up to flipColumns columns together.

const (
	// flipSteps is how many values a number column is tried at.
	flipSteps = 10
	// flipValues bounds the values a category column is tried at: its
	// most common ones.
	flipValues = 20
	// flipColumns is the most columns a flip changes together.
	flipColumns = 3
	// flipsShown is the most flips answered.
	flipsShown = 3
	// flipWhole is what changing a category or a yes/no costs, against a
	// number moved across its whole range for 1.
	flipWhole = 0.5
)

// candidate is one cell to try in place of a row's.
type candidate struct {
	col  schema.Column
	to   string
	cost float64
}

// flipCandidates are the cells worth trying for each column of row.
func (e *explainer) flipCandidates(row map[string]string, done map[string]bool) []candidate {
	var out []candidate
	for _, c := range e.cols {
		if done[c.Name] {
			continue
		}
		cur := row[c.Name]
		switch c.Kind {
		case schema.Number:
			f, ok := schema.ParseNumber(c.Plain(cur))
			if !ok {
				f = c.Fill
			}
			lo, hi := numberRange(c, f)
			whole := wholeRange(lo, hi, f)
			seen := map[string]bool{}
			for i := range flipSteps + 1 {
				v := lo + (hi-lo)*float64(i)/flipSteps
				if whole {
					v = math.Round(v)
				}
				to := c.Write(strconv.FormatFloat(v, 'g', 4, 64))
				if g, _ := schema.ParseNumber(to); g == f || seen[to] {
					continue
				}
				seen[to] = true
				out = append(out, candidate{col: c, to: to, cost: math.Abs(v-f) / (hi - lo)})
			}
		case schema.Category:
			for _, v := range c.Values[:min(len(c.Values), flipValues)] {
				if v != cur {
					out = append(out, candidate{col: c, to: v, cost: flipWhole})
				}
			}
		case schema.YesNo:
			to := "yes"
			if yes, _ := schema.ParseYesNo(cur); yes {
				to = "no"
			}
			out = append(out, candidate{col: c, to: to, cost: flipWhole})
		}
	}
	return out
}

// numberRange is the range a number column's values are tried in: its
// smallest and largest numbers in the examples, or for a model taught
// before those were kept, a guess around its average. Either way it
// holds the row's own number f. The web app's whatif.ts guesses the same.
func numberRange(c schema.Column, f float64) (lo, hi float64) {
	lo, hi = c.Min, c.Max
	if hi <= lo {
		span := max(math.Abs(c.Fill), math.Abs(f), 1)
		if c.Fill >= 0 && f >= 0 {
			lo, hi = 0, max(2*c.Fill, 2*f, 1)
		} else {
			lo, hi = min(c.Fill, f)-span, max(c.Fill, f)+span
		}
	}
	return min(lo, f), max(hi, f)
}

// wholeRange says a number column counts in whole numbers: its range and
// the row's number are whole and it spans at least 5. The web app's
// sliderStep reads it the same.
func wholeRange(lo, hi, f float64) bool {
	return lo == math.Trunc(lo) && hi == math.Trunc(hi) && f == math.Trunc(f) && hi-lo >= 5
}

// top is the label the model gives for chances probs, as Predict gives it:
// the likeliest, or by a yes/no model's cut-off.
func (e *explainer) top(probs []float32) int {
	k := argmax(probs)
	if c := cutoffFor(e.m, e.a, e.spec.Labels); c.On() && len(probs) == 2 {
		k = slices.Index(e.spec.Labels, runtime.Result{Probability: probs}.TopWith(e.spec.Labels, 1, c)[0].Label)
	}
	return k
}

// emptyAs is what an empty cell of column c reads as, in words.
func emptyAs(c schema.Column) string {
	if c.Blank {
		return "empty"
	}
	switch c.Kind {
	case schema.Number:
		return strconv.FormatFloat(c.Fill, 'g', 4, 64)
	case schema.YesNo:
		return "no"
	}
	return "empty"
}

func (e *explainer) labelOf(k int) string {
	if k >= 0 && k < len(e.spec.Labels) {
		return e.spec.Labels[k]
	}
	return strconv.Itoa(k)
}

// chances asks the model about each row, explainAsk at a time.
func (e *explainer) chances(ctx context.Context, rows []map[string]string) ([][]float32, error) {
	out := make([][]float32, len(rows))
	var mu sync.Mutex
	var first error
	work := make(chan int)
	var wg sync.WaitGroup
	for range min(explainAsk, len(rows)) {
		wg.Go(func() {
			for i := range work {
				var p []float32
				var err error
				if r := safe.Run(nil, "explaining an answer", func() { _, p, err = e.value(ctx, rows[i], -1) }); r != nil {
					err = r
				}
				mu.Lock()
				if err != nil && first == nil {
					first = err
				}
				out[i] = p
				mu.Unlock()
			}
		})
	}
	for i := range rows {
		mu.Lock()
		failed := first != nil
		mu.Unlock()
		if failed || ctx.Err() != nil {
			break
		}
		work <- i
	}
	close(work)
	wg.Wait()
	if first == nil && ctx.Err() != nil {
		first = ctx.Err()
	}
	return out, first
}

// flip is a set of changes found to give another answer.
type flip struct {
	changes []candidate
	label   int
	chance  float64
	cost    float64
}

// findFlips looks for the smallest changes to row that change the label
// the model picks from k0.
func (e *explainer) findFlips(ctx context.Context, row map[string]string, k0 int) ([]flip, error) {
	var base []candidate
	for range flipColumns {
		done := map[string]bool{}
		var baseCost float64
		for _, c := range base {
			done[c.col.Name] = true
			baseCost += c.cost
		}
		cands := e.flipCandidates(row, done)
		if len(cands) == 0 {
			return nil, nil
		}
		rows := make([]map[string]string, len(cands))
		for i, c := range cands {
			rows[i] = maps.Clone(row)
			rows[i][c.col.Name] = c.to
		}
		probs, err := e.chances(ctx, rows)
		if err != nil {
			return nil, err
		}
		// The cheapest change of each column that flips the answer, and
		// the change that brings the answer nearest to flipping.
		best := map[string]flip{}
		nearest, nearestAt := -1, math.Inf(1)
		for i, c := range cands {
			p := probs[i]
			if k0 >= len(p) {
				continue
			}
			if k := e.top(p); k != k0 {
				f := flip{changes: append(slices.Clone(base), c), label: k, chance: float64(p[k]), cost: baseCost + c.cost}
				if b, ok := best[c.col.Name]; !ok || f.cost < b.cost {
					best[c.col.Name] = f
				}
			}
			if at := float64(p[k0]); at < nearestAt {
				nearest, nearestAt = i, at
			}
		}
		if len(best) > 0 {
			out := slices.Collect(maps.Values(best))
			slices.SortFunc(out, func(a, b flip) int {
				return cmp.Or(cmp.Compare(a.cost, b.cost), cmp.Compare(a.changes[len(a.changes)-1].col.Name, b.changes[len(b.changes)-1].col.Name))
			})
			return out[:min(len(out), flipsShown)], nil
		}
		if nearest < 0 {
			return nil, nil
		}
		c := cands[nearest]
		base = append(base, c)
		row = rows[nearest]
	}
	return nil, nil
}

func (s *Service) FindFlips(ctx context.Context, req *connect.Request[mimirv1.FindFlipsRequest]) (*connect.Response[mimirv1.FindFlipsResponse], error) {
	msg := req.Msg
	m, err := s.get(ctx, msg.GetModelId())
	if err != nil {
		return nil, err
	}
	e, err := s.newExplainer(m)
	if err != nil {
		return nil, err
	}
	if e.a.Answers() != arch.Class {
		return nil, invalid("%s answers with a number, so there is no answer to flip. Move the values to see how the number changes.", m.Name)
	}
	if p, ok := auth.From(ctx); ok {
		if err := s.admit(ctx, p); err != nil {
			return nil, err
		}
	}
	row := map[string]string{}
	for _, c := range e.cols {
		row[c.Name] = msg.GetFields()[c.Name]
	}
	_, probs, err := e.value(ctx, row, -1)
	if err != nil {
		return nil, s.explainError(ctx, err)
	}
	k0 := e.top(probs)
	flips, err := e.findFlips(ctx, row, k0)
	if err != nil {
		return nil, s.explainError(ctx, err)
	}
	res := &mimirv1.FindFlipsResponse{Label: e.labelOf(k0)}
	if k0 < len(probs) {
		res.Chance = float64(probs[k0])
	}
	for _, f := range flips {
		out := &mimirv1.Flip{Label: e.labelOf(f.label), Chance: f.chance}
		for _, c := range f.changes {
			from := row[c.col.Name]
			if strings.TrimSpace(from) == "" {
				from = emptyAs(c.col)
			}
			out.Changes = append(out.Changes, &mimirv1.CellChange{Column: c.col.Name, From: from, To: c.to})
		}
		res.Flips = append(res.Flips, out)
	}
	return connect.NewResponse(res), nil
}
