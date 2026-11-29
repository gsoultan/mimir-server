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
	"math"
	"math/rand/v2"
	"regexp"
	"slices"
	"strings"

	"github.com/gsoultan/mimir/tabular"
	"github.com/gsoultan/mimir/tree"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// ---- Put in order (learning to rank) ----

// listWords name the column that says which list a row was shown in: the
// search, the session, the shortlist.
var listWords = regexp.MustCompile(`query|search|session|request|list|keyword|race|round|batch|shortlist|basket|page_view|impression|opening|vacancy|job_id|tender|^q$|^qid$`)

// minLists is the fewest lists a model that puts things in order needs.
const minLists = 20

// orderTop is how far down a list the score looks: the first ten.
const orderTop = 10

// ListColumn returns the column of names, among those with name-like
// words, that says which list each row was in; "" when none does.
func ListColumn(names []string) string {
	for _, n := range names {
		if listWords.MatchString(strings.ToLower(n)) {
			return n
		}
	}
	return ""
}

// ndcg is how close the order of score puts the best rows first, as
// gain says, to the best order: 1 is the best order, over the first top.
func ndcg(score, gain []float64, top int) float64 {
	dcg := func(order []int) float64 {
		var s float64
		for k, i := range order[:min(top, len(order))] {
			s += gain[i] / math.Log2(float64(k)+2)
		}
		return s
	}
	idx := make([]int, len(score))
	for i := range idx {
		idx[i] = i
	}
	byScore := slices.Clone(idx)
	slices.SortStableFunc(byScore, func(a, b int) int { return cmp.Compare(score[b], score[a]) })
	best := slices.Clone(idx)
	slices.SortStableFunc(best, func(a, b int) int { return cmp.Compare(gain[b], gain[a]) })
	ideal := dcg(best)
	if ideal == 0 {
		return -1 // every row alike: nothing to order
	}
	return dcg(byScore) / ideal
}

// order learns to put the rows of a list in order, best first: search
// results, candidates for a job, products on a page. The answer column
// says how good each row turned out (a number, like clicks or a grade,
// or yes and no, like bought), and another column says which list it
// was in. Boosted trees learn each row's goodness against the others of
// its list, so a busy search doesn't count as better than a quiet one,
// and a new row gets a score: higher goes first.
var order = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		ans := slices.Index(c.Header, c.Target)
		if ans < 0 {
			return Learned{}, cellsError("there is no column called %q", c.Target)
		}
		cells := c.column(ans)
		chance := yesNo(cells)
		if !chance && !numbers(cells) {
			return Learned{}, cellsError("the %q column says how good each row turned out; it needs a number, like clicks or a grade, or yes and no, like bought", c.Target)
		}
		var others []string
		for j, h := range c.Header {
			if j != ans {
				others = append(others, h)
			}
		}
		list := slices.Index(c.Header, ListColumn(others))
		if list < 0 {
			return Learned{}, cellsError("no column says which list each row was in; add one named like search_id, session or shortlist, the same for every row shown together")
		}
		// Rows of each list, with how good each turned out.
		lists := map[string][]int{}
		var names []string
		var keep [][]string
		var ys []float64
		for _, r := range c.Rows {
			v, l := strings.TrimSpace(r[ans]), strings.TrimSpace(r[list])
			if v == "" || l == "" {
				continue
			}
			y := 0.0
			if chance {
				if isYes(v) {
					y = 1
				}
			} else {
				f, ok := schema.ParseNumber(v)
				if !ok {
					continue
				}
				y = f
			}
			if _, ok := lists[l]; !ok {
				names = append(names, l)
			}
			lists[l] = append(lists[l], len(keep))
			keep, ys = append(keep, r), append(ys, y)
		}
		// A list of one row, or of rows all alike, has nothing to order.
		var useful []string
		for _, l := range names {
			rows := lists[l]
			if len(rows) < 2 {
				continue
			}
			lo, hi := ys[rows[0]], ys[rows[0]]
			for _, i := range rows {
				lo, hi = math.Min(lo, ys[i]), math.Max(hi, ys[i])
			}
			if hi > lo {
				useful = append(useful, l)
			}
		}
		if len(useful) < minLists {
			return Learned{}, cellsError("%d lists in %q have rows that turned out differently; at least %d are needed to learn an order", len(useful), c.Header[list], minLists)
		}
		sub := Cells{Header: c.Header, Rows: keep, Kinds: c.Kinds}
		cols, x := sub.encode(sub.situation(ans, list))
		f := schema.Width(cols)
		if f == 0 {
			return Learned{}, cellsError("no column describes the rows; add some, like price, rating or distance")
		}
		// Each row learns how much better it is than its list's usual
		// row, on a scale where a list's spread counts the same.
		gain := make([]float64, len(keep))
		target := make([]float32, len(keep))
		for _, l := range useful {
			rows := lists[l]
			var sum float64
			lo := math.Inf(1)
			for _, i := range rows {
				sum += ys[i]
				lo = math.Min(lo, ys[i])
			}
			mean := sum / float64(len(rows))
			var sq float64
			for _, i := range rows {
				sq += (ys[i] - mean) * (ys[i] - mean)
			}
			sd := math.Max(math.Sqrt(sq/float64(len(rows))), 1e-9)
			for _, i := range rows {
				target[i] = float32((ys[i] - mean) / sd)
				gain[i] = ys[i] - lo
			}
		}
		fit := func(ls []string) (*tree.Model, error) {
			d := tabular.Data{Features: f}
			for _, l := range ls {
				for _, i := range lists[l] {
					d.X = append(d.X, x[i*f:(i+1)*f]...)
					d.Y = append(d.Y, target[i])
				}
			}
			return boostOn(ctx, d, tabular.Regression, boostTrees, nil, categoryOption(cols, d)...)
		}
		// Scored on whole lists kept aside: how close its order puts the
		// best rows first, over the first ten.
		var accuracy float64
		if len(useful) >= 50 {
			shuffled := slices.Clone(useful)
			rand.New(rand.NewPCG(89, 97)).Shuffle(len(shuffled), func(i, j int) { shuffled[i], shuffled[j] = shuffled[j], shuffled[i] })
			cut := len(shuffled) / 5
			m, err := fit(shuffled[cut:])
			if err != nil {
				return Learned{}, err
			}
			var sum float64
			n := 0
			for _, l := range shuffled[:cut] {
				rows := lists[l]
				p := m.Predict(rowsOf(x, f, rows))
				score, g := make([]float64, len(rows)), make([]float64, len(rows))
				for h, i := range rows {
					score[h], g[h] = float64(p[h]), gain[i]
				}
				if v := ndcg(score, g, orderTop); v >= 0 {
					sum += v
					n++
				}
			}
			if n > 0 {
				accuracy = sum / float64(n)
			}
		}
		if progress != nil {
			progress(1, 2)
		}
		m, err := fit(useful)
		if err != nil {
			return Learned{}, err
		}
		s, err := shapeJSON(m.Shape())
		return Learned{Module: m.Module(), Shape: s, Columns: cols, Labels: []string{"order score"}, Accuracy: accuracy}, err
	},
	Build: buildTree,
}
