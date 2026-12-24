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
	"cmp"
	"context"
	"math"
	"slices"
	"strconv"

	"github.com/gsoultan/mimir/linear"
	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/tabular"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/tree"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
)

// How much of a run the story keeps: the rows it follows, the rows it
// counts the drawn trees' nodes on, and how deep a drawn tree goes.
const (
	storyExamples = 6
	storyCount    = 2000
	storyPoints   = 150
	storyDepth    = 3
	storyWeights  = 8
	storyClues    = 4
)

// Story is what the training page draws of a table run, step by step,
// from the run's own rows and model: what it read, how it split them,
// and the pictures of how its kind of model learned. Nil when the run
// isn't a table model it can draw.
func Story(ctx context.Context, d tabular.Data, number bool, cols []schema.Column, labels []string, kept int, keptBy, name, shape string, mod nn.Module) *store.Story {
	if d.Rows() == 0 || schema.Width(cols) != d.Features || len(labels) == 0 {
		return nil
	}
	s := &store.Story{Rows: d.Rows(), Kept: kept, KeptBy: keptBy, Family: storyFamily(name, shape)}
	for _, c := range cols {
		s.Columns = append(s.Columns, store.StoryColumn{Name: c.Name, Kind: string(c.Kind)})
	}
	if number {
		s.Answer = labels[0]
		var sum float64
		for _, y := range d.Y {
			sum += float64(y)
		}
		s.Mean = sum / float64(d.Rows())
	} else {
		s.Labels = labels
		counts := make([]int, len(labels))
		for _, y := range d.Y {
			if i := int(y); i >= 0 && i < len(counts) {
				counts[i]++
			}
		}
		for _, c := range counts {
			s.Shares = append(s.Shares, float64(c)/float64(d.Rows()))
		}
		// The pictures follow the rarer answer of two, which is usually
		// the one people care about; of more, the first.
		if len(labels) == 2 && counts[0] < counts[1] {
			s.Focus = 0
		} else if len(labels) == 2 {
			s.Focus = 1
		}
	}
	// What the pictures count on: a spread sample of the learning rows.
	count := spread(d.Rows(), storyCount)
	value := func(i int) float64 { // a row's answer, as the pictures read it
		if number {
			return float64(d.Y[i])
		}
		return float64(b2f(int(d.Y[i]) == s.Focus))
	}
	examples := spread(d.Rows(), storyExamples)
	// The pictures follow the first example closely: make it one with the
	// focus answer when there is one, so they show the answer people care
	// about.
	if !number && len(examples) > 0 && int(d.Y[examples[0]]) != s.Focus {
		for _, i := range count {
			if int(d.Y[i]) == s.Focus && !slices.Contains(examples, i) {
				examples[0] = i
				break
			}
		}
	}
	for _, i := range examples {
		s.Examples = append(s.Examples, store.StoryRow{Cells: decodeRow(d.Row(i), cols), Answer: answerText(d.Y[i], labels, number)})
	}
	if guesses, err := guess(ctx, mod, d, examples, s.Focus, number); err == nil {
		for k := range s.Examples {
			s.Examples[k].Guess = guesses[k]
		}
	}
	switch m := mod.(type) {
	case *tree.Module:
		s.Trees = m.Shape().Trees
		draw, depth := 2, storyDepth
		if s.Family == "forest" {
			draw, depth = 5, 2
		}
		if trees, err := readTrees(ctx, m, cols, draw, depth); err == nil {
			for t := range trees {
				trees[t].count(d, count, value)
				for _, i := range examples {
					trees[t].Paths = append(trees[t].Paths, trees[t].leaf(d.Row(i)))
				}
			}
			for _, t := range trees {
				s.Drawn = append(s.Drawn, t.StoryTree)
			}
		}
	case *linear.Module:
		s.Weights = readWeights(ctx, m, d, cols, labels, s.Focus, number)
	}
	switch s.Family {
	case "knn", "svm":
		s.Map = storyMap(ctx, mod, d, cols, count, value, s.Focus, number)
	case "bayes":
		if len(examples) > 0 && !number {
			s.Clues = clues(d, cols, count, examples[0], s.Focus)
		}
	}
	return s
}

// storyFamily is the kind of table model architecture name kept, by its
// shape, by the name the web
// app knows; "" for others.
func storyFamily(name, shape string) string {
	if p, ok := arch.AutoPickOf(shape); ok {
		return p.Family
	}
	if a, ok := arch.Lookup(name); ok && a.Rival != nil {
		return "boost" // its trees; a network kept in their place has no story
	}
	return arch.FamilyOf(name)
}

// spread picks up to n row numbers of rows evenly, in order.
func spread(rows, n int) []int {
	n = min(n, rows)
	out := make([]int, n)
	for k := range n {
		out[k] = k * rows / n
	}
	return out
}

func b2f(b bool) float32 {
	if b {
		return 1
	}
	return 0
}

// decodeRow turns a row's numbers back into the cells people wrote, for
// each column; text reads as "…".
func decodeRow(x []float32, cols []schema.Column) []string {
	out := make([]string, 0, len(cols))
	at := 0
	for _, c := range cols {
		w := c.Width()
		if c.Blank && x[at+1] > 0.5 {
			out = append(out, "")
			at += w
			continue
		}
		switch c.Kind {
		case schema.Number:
			out = append(out, numberText(float64(x[at])))
		case schema.YesNo:
			out = append(out, map[bool]string{true: "yes", false: "no"}[x[at] > 0.5])
		case schema.Category:
			v := ""
			for j := range w {
				if x[at+j] > 0.5 {
					v = c.Values[j]
				}
			}
			out = append(out, v)
		case schema.Key:
			v := ""
			if k := int(x[at]); k >= 0 && k < len(c.Values) {
				v = c.Values[k]
			}
			out = append(out, v)
		default:
			out = append(out, "…")
		}
		at += w
	}
	return out
}

func numberText(v float64) string {
	if math.IsNaN(v) {
		return ""
	}
	return strconv.FormatFloat(v, 'g', 6, 64)
}

func answerText(y float32, labels []string, number bool) string {
	if number {
		return numberText(float64(y))
	}
	if i := int(y); i >= 0 && i < len(labels) {
		return labels[i]
	}
	return ""
}

// guess is the model's answer for rows: the chance of the focus answer,
// or the number.
func guess(ctx context.Context, mod nn.Module, d tabular.Data, rows []int, focus int, number bool) ([]float64, error) {
	if len(rows) == 0 {
		return nil, nil
	}
	x := make([]float32, 0, len(rows)*d.Features)
	for _, i := range rows {
		x = append(x, d.Row(i)...)
	}
	out, err := mod.Forward(tensor.FromSlice(x, len(rows), d.Features)).Reshape(-1).Data[float32](ctx)
	if err != nil {
		return nil, err
	}
	k := len(out) / len(rows)
	g := make([]float64, len(rows))
	for r := range rows {
		o := out[r*k : (r+1)*k]
		switch {
		case number:
			g[r] = float64(o[0])
		case k == 1: // the log-odds of answer 1
			p := 1 / (1 + math.Exp(-float64(o[0])))
			g[r] = map[bool]float64{true: p, false: 1 - p}[focus == 1]
		default:
			top, sum := slices.Max(o), 0.0
			for _, v := range o {
				sum += math.Exp(float64(v - top))
			}
			if focus < k {
				g[r] = math.Exp(float64(o[focus]-top)) / sum
			}
		}
	}
	return g, nil
}

// drawn is a tree read from a model, as the story keeps it, with what it
// needs to send rows down it.
type drawn struct {
	store.StoryTree
	feature []int32 // each node's feature, -1 for a leaf; past the features, a category code
	at      []float32
	set     [][]bool // a category node's codes sent left
	catCol  []int    // a category node's column
	missing []int32  // where a missing value goes
	cols    []schema.Column
}

// readTrees reads the first n trees of m, each to depth levels: a node
// deeper is drawn as a leaf.
func readTrees(ctx context.Context, m *tree.Module, cols []schema.Column, n, depth int) ([]drawn, error) {
	roots, err := m.Roots.Value().Data[int32](ctx)
	if err != nil {
		return nil, err
	}
	feature, err := m.Feature.Value().Data[int32](ctx)
	if err != nil {
		return nil, err
	}
	threshold, err := m.Threshold.Value().Data[float32](ctx)
	if err != nil {
		return nil, err
	}
	left, err := m.Left.Value().Data[int32](ctx)
	if err != nil {
		return nil, err
	}
	right, err := m.Right.Value().Data[int32](ctx)
	if err != nil {
		return nil, err
	}
	missing, err := m.Missing.Value().Data[int32](ctx)
	if err != nil {
		return nil, err
	}
	var catOff, catSize, catLeft []int32
	if m.Cat != nil {
		if catOff, err = m.Cat.Offset.Value().Data[int32](ctx); err != nil {
			return nil, err
		}
		if catSize, err = m.Cat.Size.Value().Data[int32](ctx); err != nil {
			return nil, err
		}
		if catLeft, err = m.Cat.Left.Value().Data[int32](ctx); err != nil {
			return nil, err
		}
	}
	shape := m.Shape()
	names := featureColumns(cols)
	var out []drawn
	for _, root := range roots[:min(n, len(roots))] {
		t := drawn{cols: cols}
		var walk func(node int32, level int) int
		walk = func(node int32, level int) int {
			k := len(t.Nodes)
			t.Nodes = append(t.Nodes, store.StoryNode{Left: -1, Right: -1})
			t.feature, t.at, t.set, t.missing, t.catCol = append(t.feature, -1), append(t.at, 0), append(t.set, nil), append(t.missing, -1), append(t.catCol, -1)
			if left[node] == node || level >= depth {
				return k
			}
			f := feature[node]
			n := &t.Nodes[k]
			switch {
			case catSize != nil && catSize[node] > 0:
				g := int(f) - shape.Features
				if g < 0 || g >= len(shape.Categories) {
					return k
				}
				c := names[shape.Categories[g].Feature]
				n.Column = cols[c].Name
				set := make([]bool, catSize[node])
				for code := range set {
					set[code] = catLeft[int(catOff[node])+code] == 1
					if set[code] && code < len(cols[c].Values) {
						n.In = append(n.In, cols[c].Values[code])
					}
				}
				t.set[k], t.catCol[k] = set, c
			case int(f) < len(names):
				c := cols[names[f]]
				n.Column = c.Name
				n.At = float64(threshold[node])
				if c.Blank && int(f) > firstFeature(cols, names[f]) {
					n.Is = "empty"
				}
				if c.Kind == schema.Category {
					// A one-hot split: at most 0.5 goes left, "not this value".
					n.Is = c.Values[int(f)-firstFeature(cols, names[f])]
				}
			default:
				return k
			}
			t.feature[k], t.at[k] = f, threshold[node]
			l := walk(left[node], level+1)
			r := walk(right[node], level+1)
			t.Nodes[k].Left, t.Nodes[k].Right = l, r
			if missing[node] == left[node] {
				t.missing[k] = int32(l)
			} else {
				t.missing[k] = int32(r)
			}
			return k
		}
		walk(root, 0)
		out = append(out, t)
	}
	return out, nil
}

// featureColumns maps each feature to the column it comes from.
func featureColumns(cols []schema.Column) []int {
	var out []int
	for c, col := range cols {
		for range col.Width() {
			out = append(out, c)
		}
	}
	return out
}

func firstFeature(cols []schema.Column, c int) int {
	at := 0
	for _, col := range cols[:c] {
		at += col.Width()
	}
	return at
}

// next is the child of node k that row x goes to.
func (t *drawn) next(k int, x []float32) int {
	n := t.Nodes[k]
	if t.set[k] != nil {
		code, start := -1, firstFeature(t.cols, t.catCol[k])
		for j := range t.cols[t.catCol[k]].Width() {
			if x[start+j] > 0.5 {
				code = j
			}
		}
		switch {
		case code < 0:
			return int(t.missing[k])
		case code < len(t.set[k]) && t.set[k][code]:
			return n.Left
		}
		return n.Right
	}
	v := x[t.feature[k]]
	switch {
	case math.IsNaN(float64(v)):
		return int(t.missing[k])
	case v <= t.at[k]:
		return n.Left
	}
	return n.Right
}

// leaf is the node a row ends at.
func (t *drawn) leaf(x []float32) int {
	k := 0
	for t.Nodes[k].Left >= 0 {
		k = t.next(k, x)
	}
	return k
}

// count sends rows down t and notes, at every node, how many reach it and
// their average answer as value reads it.
func (t *drawn) count(d tabular.Data, rows []int, value func(int) float64) {
	sums := make([]float64, len(t.Nodes))
	for _, i := range rows {
		x := d.Row(i)
		for k := 0; ; k = t.next(k, x) {
			t.Nodes[k].Rows++
			sums[k] += value(i)
			if t.Nodes[k].Left < 0 {
				break
			}
		}
	}
	for k := range t.Nodes {
		if t.Nodes[k].Rows > 0 {
			t.Nodes[k].Value = sums[k] / float64(t.Nodes[k].Rows)
		}
	}
}

// readWeights is each column's pull on the answer, the biggest first: its
// weight times how much it usually varies, so columns in different units
// compare; a category's values each get their own.
func readWeights(ctx context.Context, m *linear.Module, d tabular.Data, cols []schema.Column, labels []string, focus int, number bool) []store.StoryWeight {
	w, err := m.Weight.Value().Data[float32](ctx)
	if err != nil || len(w) < d.Features {
		return nil
	}
	out := len(w) / d.Features
	row := 0
	switch {
	case number || out == 1:
	case focus < out:
		row = focus
	}
	sign := 1.0
	if !number && out == 1 && focus == 0 {
		sign = -1 // the weights push towards answer 1
	}
	_, std := featureStats(d)
	names := featureColumns(cols)
	var ws []store.StoryWeight
	for f := range d.Features {
		c := cols[names[f]]
		v := sign * float64(w[row*d.Features+f])
		sw := store.StoryWeight{Column: c.Name, Weight: v}
		switch c.Kind {
		case schema.Number:
			if f > firstFeature(cols, names[f]) {
				continue // that the cell is empty
			}
			sw.Weight, sw.Per = v*std[f], numberText(std[f])
		case schema.Category:
			sw.Value = c.Values[f-firstFeature(cols, names[f])]
		case schema.YesNo:
			if f > firstFeature(cols, names[f]) {
				continue
			}
			sw.Value = "yes"
		case schema.Text:
			continue
		}
		if sw.Weight != 0 && !math.IsNaN(sw.Weight) {
			ws = append(ws, sw)
		}
	}
	slices.SortFunc(ws, func(a, b store.StoryWeight) int { return cmp.Compare(math.Abs(b.Weight), math.Abs(a.Weight)) })
	return ws[:min(len(ws), storyWeights)]
}

// featureStats are each feature's mean and spread over d, NaN left out.
func featureStats(d tabular.Data) (mean, std []float64) {
	mean, std = make([]float64, d.Features), make([]float64, d.Features)
	n := make([]float64, d.Features)
	for i := range d.Rows() {
		for f, v := range d.Row(i) {
			if !math.IsNaN(float64(v)) {
				mean[f] += float64(v)
				n[f]++
			}
		}
	}
	for f := range mean {
		mean[f] /= max(n[f], 1)
	}
	for i := range d.Rows() {
		for f, v := range d.Row(i) {
			if !math.IsNaN(float64(v)) {
				std[f] += (float64(v) - mean[f]) * (float64(v) - mean[f])
			}
		}
	}
	for f := range std {
		std[f] = math.Sqrt(std[f] / max(n[f], 1))
	}
	return mean, std
}

// storyMap places rows on the two number columns the model leans on
// most: those whose values, shuffled between rows, hurt its answers most.
func storyMap(ctx context.Context, mod nn.Module, d tabular.Data, cols []schema.Column, rows []int, value func(int) float64, focus int, number bool) *store.StoryMap {
	rows = rows[:min(len(rows), 500)]
	miss := func(x tabular.Data) float64 {
		g, err := guess(ctx, mod, x, spread(x.Rows(), x.Rows()), focus, number)
		if err != nil {
			return math.NaN()
		}
		var sum float64
		for k, i := range rows {
			e := g[k] - value(i)
			sum += e * e
		}
		return sum
	}
	sample := d.Take(rows)
	base := miss(sample)
	if math.IsNaN(base) {
		return nil
	}
	type pick struct {
		f    int
		hurt float64
	}
	var picks []pick
	names := featureColumns(cols)
	for f := range d.Features {
		if cols[names[f]].Kind != schema.Number || f > firstFeature(cols, names[f]) {
			continue
		}
		shuffled := tabular.Data{Features: sample.Features, X: slices.Clone(sample.X), Y: sample.Y}
		n := shuffled.Rows()
		for r := range n { // a fixed shuffle: each row takes the value of one far from it
			shuffled.X[r*d.Features+f] = sample.X[((r*7919)%n)*d.Features+f]
		}
		if h := miss(shuffled); !math.IsNaN(h) {
			picks = append(picks, pick{f, h - base})
		}
	}
	if len(picks) < 2 {
		return nil
	}
	slices.SortStableFunc(picks, func(a, b pick) int { return cmp.Compare(b.hurt, a.hurt) })
	fx, fy := picks[0].f, picks[1].f
	m := &store.StoryMap{X: cols[names[fx]].Name, Y: cols[names[fy]].Name}
	for _, i := range rows[:min(len(rows), storyPoints)] {
		x, y := d.Row(i)[fx], d.Row(i)[fy]
		if math.IsNaN(float64(x)) || math.IsNaN(float64(y)) {
			continue
		}
		m.Points = append(m.Points, store.StoryPoint{X: float64(x), Y: float64(y), A: value(i)})
	}
	return m
}

// clues are how much each of a row's values changes the chance of the
// focus answer in the learning rows: the share with the answer among rows
// like it, over the share in all; the strongest first.
func clues(d tabular.Data, cols []schema.Column, rows []int, row, focus int) []store.StoryClue {
	var base float64
	for _, i := range rows {
		base += float64(b2f(int(d.Y[i]) == focus))
	}
	base /= float64(max(len(rows), 1))
	if base == 0 {
		return nil
	}
	x := d.Row(row)
	mean, _ := featureStats(d)
	at := 0
	var out []store.StoryClue
	for _, c := range cols {
		w := c.Width()
		var like func(y []float32) bool
		cl := store.StoryClue{Column: c.Name}
		switch c.Kind {
		case schema.Number:
			if math.IsNaN(float64(x[at])) || c.Blank && x[at+1] > 0.5 {
				break
			}
			above := float64(x[at]) > mean[at]
			f := at
			like = func(y []float32) bool { return (float64(y[f]) > mean[f]) == above }
			cl.Value, cl.Above = numberText(float64(x[at])), above
			cl.Mean = numberText(mean[at])
		case schema.YesNo, schema.Category:
			v := decodeRow(x, cols)
			idx := slices.IndexFunc(cols, func(o schema.Column) bool { return o.Name == c.Name })
			want := v[idx]
			if want == "" {
				break
			}
			like = func(y []float32) bool { return decodeRow(y, cols)[idx] == want }
			cl.Value = want
		}
		if like != nil {
			var n, hit float64
			for _, i := range rows {
				if like(d.Row(i)) {
					n++
					hit += float64(b2f(int(d.Y[i]) == focus))
				}
			}
			if n >= 5 {
				cl.Times = (hit / n) / base
				out = append(out, cl)
			}
		}
		at += w
	}
	slices.SortFunc(out, func(a, b store.StoryClue) int {
		return cmp.Compare(math.Abs(math.Log(b.Times+1e-9)), math.Abs(math.Log(a.Times+1e-9)))
	})
	return out[:min(len(out), storyClues)]
}

// setRows counts the examples of s, or 0 when it can't tell.
func setRows(s Set) int {
	if e, ok := s.(*examples); ok {
		return len(e.rows)
	}
	return 0
}
