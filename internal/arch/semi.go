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
	"cmp"
	"context"
	"math/rand/v2"
	"slices"
	"strings"

	"github.com/gsoultan/mimir/tabular"
	"github.com/gsoultan/mimir/tree"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// ---- Learn from a few answers (semi-supervised) ----

const (
	// fewRounds is the most rounds of self-training.
	fewRounds = 5
	// fewSure is how sure the model must be of a row it labels itself.
	fewSure = 0.9
	// fewMinEach is the fewest answered rows each answer needs.
	fewMinEach = 5
)

// fewAnswers learns to pick a category from a table where only some rows
// have an answer, by self-training: boosted trees learn from the
// answered rows, label the unanswered rows they are surest of, and learn
// again with them, for a few rounds. Rows it kept aside, which always
// have a real answer, decide how many rounds help; when none do, it
// keeps what it learned from the answered rows alone.
var fewAnswers = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		ans := slices.Index(c.Header, c.Target)
		if ans < 0 {
			return Learned{}, cellsError("there is no column called %q", c.Target)
		}
		var answered, open []int
		count := map[string]int{}
		for i, r := range c.Rows {
			if v := strings.TrimSpace(r[ans]); v != "" {
				answered = append(answered, i)
				count[v]++
			} else {
				open = append(open, i)
			}
		}
		var labels []string
		for v, k := range count {
			if k >= fewMinEach {
				labels = append(labels, v)
			}
		}
		slices.Sort(labels)
		if len(labels) < 2 {
			return Learned{}, cellsError("the %q column needs at least 2 answers that each show up in %d rows or more; leave the cell empty in rows that have no answer yet", c.Target, fewMinEach)
		}
		if len(labels) > MaxActions {
			return Learned{}, cellsError("the %q column has %d different answers; at most %d can be learned", c.Target, len(labels), MaxActions)
		}
		id := map[string]int{}
		for k, l := range labels {
			id[l] = k
		}
		// Rows whose answer is too rare to learn are left out.
		answered = slices.DeleteFunc(answered, func(i int) bool {
			_, ok := id[strings.TrimSpace(c.Rows[i][ans])]
			return !ok
		})
		cols, x := c.encode(c.situation(ans))
		f := schema.Width(cols)
		if f == 0 {
			return Learned{}, cellsError("no column describes the rows; add some, like amount, category or a description")
		}
		k := len(labels)
		answer := func(i int) float32 { return float32(id[strings.TrimSpace(c.Rows[i][ans])]) }
		fit := func(rows []int, guessed map[int]int) (*tree.Model, error) {
			d := tabular.Data{Features: f, X: rowsOf(x, f, rows)}
			for _, i := range rows {
				if g, ok := guessed[i]; ok {
					d.Y = append(d.Y, float32(g))
				} else {
					d.Y = append(d.Y, answer(i))
				}
			}
			opts := []tree.Option{tree.Trees(300), tree.LearningRate(0.05), tree.MinLeaf(5), tree.Classes(k)}
			opts = append(opts, categoryOption(cols, d)...)
			return tree.GradientBoosting(ctx, d, tabular.Classification, opts...)
		}
		// label finds the open rows m is surest of, at most as many of
		// each answer as there are answered rows of it, so a common
		// answer doesn't crowd out the others.
		label := func(m *tree.Model, pool []int, each map[int]int) map[int]int {
			if len(pool) == 0 {
				return nil
			}
			p := m.Predict(rowsOf(x, f, pool))
			type sure struct {
				row, class int
				p          float32
			}
			var cand []sure
			for h, i := range pool {
				row := p[h*k : (h+1)*k]
				best := 0
				for j := range row {
					if row[j] > row[best] {
						best = j
					}
				}
				if row[best] >= fewSure {
					cand = append(cand, sure{i, best, row[best]})
				}
			}
			slices.SortFunc(cand, func(a, b sure) int { return cmp.Or(cmp.Compare(b.p, a.p), cmp.Compare(a.row, b.row)) })
			out := map[int]int{}
			taken := map[int]int{}
			for _, s := range cand {
				if taken[s.class] < max(each[s.class], 1) {
					out[s.row] = s.class
					taken[s.class]++
				}
			}
			return out
		}
		// selfTrain learns from rows and the open rows, round by round,
		// calling after with each round's model; it stops after rounds.
		selfTrain := func(rows []int, rounds int, after func(round int, m *tree.Model) bool) (*tree.Model, error) {
			each := map[int]int{}
			for _, i := range rows {
				each[int(answer(i))]++
			}
			guessed := map[int]int{}
			pool := slices.Clone(open)
			m, err := fit(rows, nil)
			if err != nil {
				return nil, err
			}
			if after != nil && !after(0, m) {
				return m, nil
			}
			for round := 1; round <= rounds && len(pool) > 0; round++ {
				more := label(m, pool, each)
				if len(more) == 0 {
					break
				}
				for i, g := range more {
					guessed[i] = g
				}
				pool = slices.DeleteFunc(pool, func(i int) bool { _, ok := more[i]; return ok })
				all := slices.Clone(rows)
				for i := range guessed {
					all = append(all, i)
				}
				slices.Sort(all)
				if m, err = fit(all, guessed); err != nil {
					return nil, err
				}
				if progress != nil {
					progress(round, rounds+1)
				}
				if after != nil && !after(round, m) {
					break
				}
			}
			return m, nil
		}
		// Score each round on answered rows kept aside.
		order := rand.New(rand.NewPCG(53, 59)).Perm(len(answered))
		cut := len(answered) / 5
		bestRounds, accuracy := 0, 0.0
		if cut >= 10 && len(open) > 0 {
			held, train := make([]int, cut), make([]int, 0, len(answered)-cut)
			for h, o := range order {
				if h < cut {
					held[h] = answered[o]
				} else {
					train = append(train, answered[o])
				}
			}
			best := -1.0
			_, err := selfTrain(train, fewRounds, func(round int, m *tree.Model) bool {
				right := 0
				for h, cl := range m.Class(m.Predict(rowsOf(x, f, held))) {
					if cl == int(answer(held[h])) {
						right++
					}
				}
				// A round must do better to count; a tie keeps fewer.
				if a := float64(right) / float64(len(held)); a > best {
					best, bestRounds, accuracy = a, round, a
				}
				return true
			})
			if err != nil {
				return Learned{}, err
			}
		} else if cut >= 10 {
			held, train := make([]int, cut), make([]int, 0, len(answered)-cut)
			for h, o := range order {
				if h < cut {
					held[h] = answered[o]
				} else {
					train = append(train, answered[o])
				}
			}
			m, err := fit(train, nil)
			if err != nil {
				return Learned{}, err
			}
			right := 0
			for h, cl := range m.Class(m.Predict(rowsOf(x, f, held))) {
				if cl == int(answer(held[h])) {
					right++
				}
			}
			accuracy = float64(right) / float64(len(held))
		}
		m, err := selfTrain(answered, bestRounds, nil)
		if err != nil {
			return Learned{}, err
		}
		if progress != nil {
			progress(1, 1)
		}
		s, err := shapeJSON(m.Shape())
		return Learned{Module: m.Module(), Shape: s, Columns: cols, Labels: labels, Accuracy: accuracy}, err
	},
	Build: buildTree,
}
