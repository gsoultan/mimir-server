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

// ---- Ratings on a scale (ordinal regression) ----

// scales are answers that come in an order, lowest first, in English and
// Indonesian. A column's answers must all be on one of them.
var scales = [][]string{
	{"very low", "low", "medium", "high", "very high"},
	{"very low", "low", "moderate", "high", "very high"},
	{"none", "low", "medium", "high", "critical"},
	{"very poor", "poor", "fair", "good", "very good", "excellent"},
	{"terrible", "bad", "ok", "good", "great"},
	{"very bad", "bad", "neutral", "good", "very good"},
	{"very dissatisfied", "dissatisfied", "neutral", "satisfied", "very satisfied"},
	{"strongly disagree", "disagree", "neutral", "agree", "strongly agree"},
	{"never", "rarely", "sometimes", "often", "always"},
	{"xxs", "xs", "s", "m", "l", "xl", "xxl", "xxxl"},
	{"extra small", "small", "medium", "large", "extra large"},
	{"cold", "cool", "warm", "hot"},
	{"bronze", "silver", "gold", "platinum"},
	{"sangat rendah", "rendah", "sedang", "tinggi", "sangat tinggi"},
	{"sangat buruk", "buruk", "cukup", "baik", "sangat baik"},
	{"sangat tidak puas", "tidak puas", "netral", "puas", "sangat puas"},
	{"sangat tidak setuju", "tidak setuju", "netral", "setuju", "sangat setuju"},
	{"kecil", "sedang", "besar"},
}

// Ordered returns answers in their order, lowest first, or nil when
// they are not a scale a rating model can learn.
func Ordered(answers []string) []string {
	if len(answers) < 3 || len(answers) > maxSteps {
		return nil
	}
	return ordered(answers)
}

// maxSteps is the most steps a scale can have.
const maxSteps = 20

// ordered returns answers in their order, lowest first, or nil when they
// have none it knows: numbers, or words on one of scales.
func ordered(answers []string) []string {
	if numbers(answers) {
		out := slices.Clone(answers)
		slices.SortFunc(out, func(a, b string) int {
			x, _ := schema.ParseNumber(a)
			y, _ := schema.ParseNumber(b)
			return cmp.Compare(x, y)
		})
		return out
	}
	for _, s := range scales {
		rank := func(v string) int {
			return slices.Index(s, strings.ToLower(strings.Join(strings.Fields(strings.ReplaceAll(v, "_", " ")), " ")))
		}
		ok := true
		for _, v := range answers {
			if rank(v) < 0 {
				ok = false
				break
			}
		}
		if ok {
			out := slices.Clone(answers)
			slices.SortFunc(out, func(a, b string) int { return cmp.Compare(rank(a), rank(b)) })
			return out
		}
	}
	return nil
}

// RatingShape sizes a Rating.
type RatingShape struct {
	Tree  tree.Shape `json:"tree"`
	Steps int        `json:"steps"`
	// Spread is how far, in steps, the answers usually fall from the
	// trees' number, as a logistic's scale.
	Spread float64 `json:"spread"`
}

// Rating picks a step of a scale: Forward maps x to [batch, Steps], the
// log of each step's chance. The trees answer a number on the scale, and
// the chance of each step is how much of a logistic curve around it
// falls between the step's halfway marks, so near steps are likelier
// than far ones.
type Rating struct {
	Tree  *tree.Module
	shape RatingShape
}

func NewRating(s RatingShape) *Rating { return &Rating{Tree: tree.NewModule(s.Tree), shape: s} }

func (m *Rating) Forward(x *tensor.Tensor) *tensor.Tensor {
	if err := x.Err(); err != nil {
		return x
	}
	s := m.shape
	n := x.Shape()[0]
	p := m.Tree.Forward(x) // [n, 1]
	if err := p.Err(); err != nil {
		return p
	}
	marks := make([]float32, s.Steps-1)
	for k := range marks {
		marks[k] = float32(k) + 0.5
	}
	cdf := tensor.FromSlice(marks, 1, s.Steps-1).Expand(n, s.Steps-1).Sub(p.Expand(n, s.Steps-1)).Div(scalar(s.Spread)).Sigmoid()
	hi := tensor.Cat(1, cdf, tensor.Ones(tensor.Float32, n, 1))
	lo := tensor.Cat(1, tensor.Zeros(tensor.Float32, n, 1), cdf)
	return hi.Sub(lo).Maximum(scalar(1e-6)).Log()
}

// rating learns to pick a step of a scale, like 1 to 5 stars or low,
// medium and high, by boosted trees on the step's place in the scale, so
// that answering 4 for a 5 counts as nearly right and 1 as far off.
var rating = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		ans := slices.Index(c.Header, c.Target)
		if ans < 0 {
			return Learned{}, cellsError("there is no column called %q", c.Target)
		}
		var keep [][]string
		for _, r := range c.Rows {
			if strings.TrimSpace(r[ans]) != "" {
				keep = append(keep, r)
			}
		}
		sub := Cells{Header: c.Header, Rows: keep, Kinds: c.Kinds}
		steps := ordered(index(sub.column(ans)))
		switch {
		case steps == nil:
			return Learned{}, cellsError("the answers of %q don't come in an order it knows; use numbers, like 1 to 5, or words like low, medium and high", c.Target)
		case len(steps) < 3:
			return Learned{}, cellsError("the %q column has %d answers; a scale needs at least 3, and for 2 pick Yes or no", c.Target, len(steps))
		case len(steps) > maxSteps:
			return Learned{}, cellsError("the %q column has %d different answers; a scale has at most %d steps, so pick A number instead", c.Target, len(steps), maxSteps)
		}
		place := map[string]float32{}
		for k, v := range steps {
			place[v] = float32(k)
		}
		cols, x := sub.encode(sub.situation(ans))
		f := schema.Width(cols)
		if f == 0 {
			return Learned{}, cellsError("no column describes the rows; add some, like price, delivery days or category")
		}
		n := len(keep)
		y := make([]float32, n)
		for i, r := range keep {
			y[i] = place[strings.TrimSpace(r[ans])]
		}
		fit := func(rows []int) (*tree.Model, error) {
			d := tabular.Data{Features: f, X: rowsOf(x, f, rows)}
			for _, i := range rows {
				d.Y = append(d.Y, y[i])
			}
			return boostOn(ctx, d, tabular.Regression, boostTrees, nil, categoryOption(cols, d)...)
		}
		all := make([]int, n)
		for i := range all {
			all[i] = i
		}
		// The spread and the score come from rows kept aside.
		spread, accuracy, mae := 0.5, 0.0, 0.0
		if n >= 50 {
			order := rand.New(rand.NewPCG(71, 73)).Perm(n)
			held, train := order[:n/5], order[n/5:]
			m, err := fit(train)
			if err != nil {
				return Learned{}, err
			}
			var sq float64
			right := 0
			for h, p := range m.Predict(rowsOf(x, f, held)) {
				want := float64(y[held[h]])
				sq += (float64(p) - want) * (float64(p) - want)
				step := math.Round(math.Max(0, math.Min(float64(len(steps)-1), float64(p))))
				if step == want {
					right++
				}
				mae += math.Abs(step - want)
			}
			k := float64(len(held))
			spread = math.Max(0.15, math.Sqrt(sq/k)*math.Sqrt(3)/math.Pi)
			accuracy, mae = float64(right)/k, mae/k
		}
		if progress != nil {
			progress(1, 2)
		}
		m, err := fit(all)
		if err != nil {
			return Learned{}, err
		}
		shape := RatingShape{Tree: m.Shape(), Steps: len(steps), Spread: spread}
		s, err := shapeJSON(shape)
		return Learned{Module: &Rating{Tree: m.Module(), shape: shape}, Shape: s, Columns: cols, Labels: steps, Accuracy: accuracy, MAE: mae}, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s RatingShape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("a rating model's shape: %w", err)
		}
		return NewRating(s), nil
	},
}
