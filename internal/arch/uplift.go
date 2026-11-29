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
	"encoding/json"
	"fmt"
	"math/rand/v2"
	"regexp"
	"slices"
	"strings"

	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/tabular"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/tree"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// ---- Who to target (uplift) ----

// treatWords name the column that says who got the action: the offer,
// the call, the coupon.
var treatWords = regexp.MustCompile(`treat|offer|coupon|voucher|promo|campaign|contacted|called|emailed|mailed|sent|received|exposed|targeted|variant|group|arm|discounted|got_|given`)

// controlWords name the value of a two-valued column that means no
// action: the control group.
var controlWords = regexp.MustCompile(`^(control|holdout|hold-out|hold out|none|no offer|no_offer|untreated|baseline|kontrol|tidak)$|control|holdout`)

// minUpliftRows is the fewest rows each group, with and without the
// action, needs.
const minUpliftRows = 30

// UpliftShape sizes an Uplift.
type UpliftShape struct {
	With     tree.Shape `json:"with"`
	Without  tree.Shape `json:"without"`
	Features int        `json:"features"`
	// Chance says the outcome is yes or no, so each model answers its
	// chance; otherwise they answer a number.
	Chance bool `json:"chance"`
}

// Uplift says how much an action changes the outcome for a row: Forward
// maps x, [batch, Features], to [batch, 3]: the difference the action
// makes, the outcome with it and the outcome without it.
type Uplift struct {
	With, Without *tree.Module
	shape         UpliftShape
}

func NewUplift(s UpliftShape) *Uplift {
	return &Uplift{With: tree.NewModule(s.With), Without: tree.NewModule(s.Without), shape: s}
}

func (m *Uplift) Forward(x *tensor.Tensor) *tensor.Tensor {
	if err := x.Err(); err != nil {
		return x
	}
	s := m.shape
	if x.Rank() != 2 || x.Shape()[1] != s.Features {
		return tensor.Failed(fmt.Errorf("uplift: input %v, want [batch, %d]: %w", x.Shape(), s.Features, tensor.ErrShape))
	}
	n := x.Shape()[0]
	with, without := m.With.Forward(x), m.Without.Forward(x)
	if s.Chance {
		with = with.Softmax(1).Shrink([][2]int{{0, n}, {1, 2}})
		without = without.Softmax(1).Shrink([][2]int{{0, n}, {1, 2}})
	}
	return tensor.Cat(1, with.Sub(without), with, without)
}

// treatment finds the column of who got the action among idx, and which
// of its values means they did.
func (c Cells) treatment(idx []int) (col int, got func(v string) (bool, bool), err error) {
	twoValued := func(j int) []string {
		vs := index(c.column(j))
		vs = slices.DeleteFunc(vs, func(v string) bool { return v == "" })
		if len(vs) != 2 {
			return nil
		}
		return vs
	}
	col = -1
	for _, j := range idx {
		if treatWords.MatchString(strings.ToLower(c.Header[j])) && twoValued(j) != nil {
			col = j
			break
		}
	}
	if col < 0 {
		return -1, nil, cellsError("no column says who got the action; add a yes or no column named like got_offer, contacted or treated, or a group column of test and control")
	}
	vs := twoValued(col)
	if yesNo(vs) {
		return col, func(v string) (bool, bool) {
			v = strings.TrimSpace(v)
			if v == "" {
				return false, false
			}
			return isYes(v), true
		}, nil
	}
	none := -1
	for k, v := range vs {
		if controlWords.MatchString(strings.ToLower(v)) {
			none = k
		}
	}
	if none < 0 {
		return -1, nil, cellsError("the %q column holds %s and %s; say which is no action by naming it control, or use yes and no", c.Header[col], vs[0], vs[1])
	}
	treated := vs[1-none]
	return col, func(v string) (bool, bool) {
		v = strings.TrimSpace(v)
		if v == "" {
			return false, false
		}
		return v == treated, true
	}, nil
}

// weightedAUC is the chance a random row with pos scores above a random
// one without, each row counting its weight.
func weightedAUC(score, weight []float64, pos []bool) float64 {
	idx := make([]int, len(score))
	for i := range idx {
		idx[i] = i
	}
	slices.SortFunc(idx, func(a, b int) int { return cmp.Compare(score[a], score[b]) })
	var below, wp, wn, sum float64 // below: negative weight seen so far
	for i := 0; i < len(idx); {
		j := i
		var tp, tn float64
		for j < len(idx) && score[idx[j]] == score[idx[i]] {
			if pos[idx[j]] {
				tp += weight[idx[j]]
			} else {
				tn += weight[idx[j]]
			}
			j++
		}
		sum += tp * (below + tn/2)
		below += tn
		wp, wn = wp+tp, wn+tn
		i = j
	}
	if wp == 0 || wn == 0 {
		return 0
	}
	return sum / (wp * wn)
}

// uplift learns, from rows of who got an action and how each turned
// out, how much the action changes the outcome for each row: who buys
// because of the coupon rather than anyway. One set of boosted trees
// learns the outcome with the action and another without (a T-learner),
// and the answer is their difference.
var uplift = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		out := slices.Index(c.Header, c.Target)
		if out < 0 {
			return Learned{}, cellsError("there is no column called %q", c.Target)
		}
		cells := c.column(out)
		chance := yesNo(cells)
		if !chance && !numbers(cells) {
			return Learned{}, cellsError("the %q column says how each row turned out; it needs yes and no, like bought, or a number, like spend", c.Target)
		}
		var others []int
		for j := range c.Header {
			if j != out {
				others = append(others, j)
			}
		}
		tcol, got, err := c.treatment(others)
		if err != nil {
			return Learned{}, err
		}
		var keep [][]string
		var treated []bool
		var ys []float32
		for _, r := range c.Rows {
			t, ok := got(r[tcol])
			v := strings.TrimSpace(r[out])
			if !ok || v == "" {
				continue
			}
			y := float32(0)
			if chance {
				if isYes(v) {
					y = 1
				}
			} else {
				f, ok := schema.ParseNumber(v)
				if !ok {
					continue
				}
				y = float32(f)
			}
			keep, treated, ys = append(keep, r), append(treated, t), append(ys, y)
		}
		nt := 0
		for _, t := range treated {
			if t {
				nt++
			}
		}
		if nt < minUpliftRows || len(keep)-nt < minUpliftRows {
			return Learned{}, cellsError("%d rows got the action and %d didn't; each group needs at least %d rows to compare", nt, len(keep)-nt, minUpliftRows)
		}
		sub := Cells{Header: c.Header, Rows: keep, Kinds: c.Kinds}
		cols, x := sub.encode(sub.situation(out, tcol))
		f := schema.Width(cols)
		if f == 0 {
			return Learned{}, cellsError("no column describes the rows; add some, like age, plan or past orders")
		}
		task := tabular.Regression
		if chance {
			task = tabular.Classification
		}
		fit := func(rows []int, want bool) (*tree.Model, error) {
			d := tabular.Data{Features: f}
			for _, i := range rows {
				if treated[i] == want {
					d.X = append(d.X, x[i*f:(i+1)*f]...)
					d.Y = append(d.Y, ys[i])
				}
			}
			if chance && !slices.Contains(d.Y, 1) || chance && !slices.Contains(d.Y, 0) {
				return nil, cellsError("every row %s the action turned out the same, so there is nothing to compare", map[bool]string{true: "with", false: "without"}[want])
			}
			return boostOn(ctx, d, task, 300, nil, categoryOption(cols, d)...)
		}
		// ask returns the difference the action makes for rows, by
		// models with and without it.
		ask := func(with, without *tree.Model, rows []int) []float64 {
			a, b := with.Predict(rowsOf(x, f, rows)), without.Predict(rowsOf(x, f, rows))
			d := make([]float64, len(rows))
			for h := range rows {
				if chance {
					d[h] = float64(a[2*h+1] - b[2*h+1])
				} else {
					d[h] = float64(a[h] - b[h])
				}
			}
			return d
		}
		n := len(keep)
		all := make([]int, n)
		for i := range all {
			all[i] = i
		}
		// Score it on rows kept aside: no row shows both outcomes, so it
		// is scored on the transformed outcome, a row that got the
		// action and turned out well or one that didn't and turned out
		// badly, weighted so both groups count alike.
		var accuracy float64
		if n >= 200 {
			order := rand.New(rand.NewPCG(61, 67)).Perm(n)
			held, train := order[:n*3/10], order[n*3/10:]
			with, err := fit(train, true)
			if err != nil {
				return Learned{}, err
			}
			without, err := fit(train, false)
			if err != nil {
				return Learned{}, err
			}
			score := ask(with, without, held)
			var good float32 = 0.5
			if !chance {
				vs := make([]float64, len(held))
				for h, i := range held {
					vs[h] = float64(ys[i])
				}
				slices.Sort(vs)
				good = float32(quantile(vs, 0.5))
			}
			p := float64(nt) / float64(n)
			weight, pos := make([]float64, len(held)), make([]bool, len(held))
			for h, i := range held {
				well := ys[i] > good
				if treated[i] {
					weight[h], pos[h] = 1/p, well
				} else {
					weight[h], pos[h] = 1/(1-p), !well
				}
			}
			accuracy = weightedAUC(score, weight, pos)
		}
		if progress != nil {
			progress(1, 2)
		}
		with, err := fit(all, true)
		if err != nil {
			return Learned{}, err
		}
		without, err := fit(all, false)
		if err != nil {
			return Learned{}, err
		}
		action := c.Header[tcol]
		labels := []string{"extra " + c.Target + " from " + action, c.Target + " with " + action, c.Target + " without " + action}
		if chance {
			labels = []string{"extra chance of " + c.Target + " from " + action, "chance of " + c.Target + " with " + action, "chance of " + c.Target + " without " + action}
		}
		shape := UpliftShape{With: with.Shape(), Without: without.Shape(), Features: f, Chance: chance}
		s, err := shapeJSON(shape)
		return Learned{Module: &Uplift{With: with.Module(), Without: without.Module(), shape: shape}, Shape: s, Columns: cols, Labels: labels, Accuracy: accuracy}, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s UpliftShape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("an uplift model's shape: %w", err)
		}
		return NewUplift(s), nil
	},
}
