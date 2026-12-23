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
	"time"

	"github.com/gsoultan/mimir/automl"
	"github.com/gsoultan/mimir/bayes"
	"github.com/gsoultan/mimir/linear"
	"github.com/gsoultan/mimir/neighbors"
	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/svm"
	"github.com/gsoultan/mimir/tabular"
	"github.com/gsoultan/mimir/tree"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// ShapeKey is the metadata key of a Mimir Model file that holds a learned
// model's shape, as JSON, so an empty module of that shape can take its
// weights.
const ShapeKey = "mimir.shape"

// A Learner fits a model to a whole table at once, as trees and linear
// models do, rather than training a network by gradient descent.
type Learner struct {
	// Fit learns from d a model answering task with classes classes (0
	// for a number). It returns the model as a module and its shape for
	// Build. progress, when not nil, is told how far it is.
	Fit func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, progress func(done, total int)) (nn.Module, string, error)
	// FitColumns, when set, is called in place of Fit with what is known
	// of the input columns the table's numbers come from, for a learner
	// that treats some of them specially, such as trees reading a
	// category column as categories rather than as separate yes-or-no
	// columns, or keeping a rule that the answer goes up as a column
	// rises.
	FitColumns func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, in Inputs, progress func(done, total int)) (nn.Module, string, error)
	// Cells, set in place of Fit, learns from a table's cells themselves,
	// for a model whose questions aren't the table's rows, or that has no
	// answer column: it says what its questions name and its answers are.
	Cells func(ctx context.Context, c Cells, progress func(done, total int)) (Learned, error)
	// Boxes, set in place of Fit, learns from photos and the boxes around
	// the things in them, in epochs passes.
	Boxes func(ctx context.Context, b Boxed, epochs int, progress func(done, total int)) (Learned, error)
	// Build returns an empty module of the shape Fit returned, for its
	// saved weights to load into.
	Build func(shape string) (nn.Module, error)
	// Merge, when set, makes one model of models Fit learned from
	// separate shares of the rows, as several workers learn them, each
	// weighed by weights (its rows): the trees of all of them, or the
	// mean of their weights. It returns the model and its shape, as Fit
	// does. A Learner with Merge can be split between workers.
	Merge func(mods []nn.Module, weights []float64) (nn.Module, string, error)
	// HoldsBack says Fit keeps back some of the rows it is given, to know
	// when to stop, as boosting does (see HeldBack).
	HoldsBack bool
	// SplitRows, when above 0, is the fewest rows a table needs before
	// Merge splits it between workers, in place of the usual.
	SplitRows int
	// Shares says FitColumns grows one model with the other workers of
	// Inputs.Group, as boosted trees do from the sums of every worker's
	// rows: each gets the whole model, so nothing is merged, and the
	// model is the one a single worker would learn from all the rows.
	Shares bool
}

// Task returns what a model of a answers, as package tabular names it.
func (a Architecture) Task() tabular.Task {
	if a.Answers() == Number {
		return tabular.Regression
	}
	return tabular.Classification
}

// holdBack is the share of a table boosting keeps aside to know when
// more trees stop helping.
const holdBack = 0.1

// boostTrees is the most trees boosting grows; it stops sooner once
// the rows held back stop improving.
const boostTrees = 1000

// boostAll is as many rows as each boosted tree learns from in full.
const boostAll = 200_000

// boostRows returns the options for boosting n rows: on a bigger table
// each tree learns from a random half of them, as LightGBM's bagging
// does, which halves the time and on so many rows costs no accuracy.
func boostRows(n int, in Inputs) []tree.Option {
	if in.Group != nil {
		n *= max(in.Parts, 1) // the rows of every worker of the group
	}
	if n <= boostAll {
		return nil
	}
	return []tree.Option{tree.Subsample(0.5)}
}

// HeldBack is about how many of rows rows Fit keeps back to know when to
// stop, and so doesn't learn from; 0 for a learner that learns from all.
func (l *Learner) HeldBack(rows int) int {
	if l == nil || !l.HoldsBack || rows < 50 {
		return 0
	}
	return min(max(int(math.Round(holdBack*float64(rows))), 1), rows-1)
}

// holdingBack marks l as one that keeps rows back (see HeldBack).
func holdingBack(l *Learner) *Learner {
	l.HoldsBack = true
	return l
}

// boostValidation holds back some of d's rows to stop boosting once more
// trees no longer help them, as early stopping does, on a table of 50
// rows or more. In a group each worker holds back some of its own, and
// the trees stop when they no longer help any's; Shared shares the rest.
func boostValidation(d tabular.Data, in Inputs) (train tabular.Data, opts []tree.Option) {
	train = d
	rows := d.Rows()
	if in.Group != nil {
		rows *= max(in.Parts, 1)
	}
	if rows >= 50 {
		var val tabular.Data
		train, val = d.Split(holdBack, 7)
		opts = append(opts, tree.Validation(val, 50))
	}
	if in.Group != nil {
		opts = append(opts, tree.Shared(in.Group))
	}
	return train, opts
}

// sharing makes l grow one model with the other workers of a group (see
// Learner.Shares).
func sharing(l *Learner) *Learner {
	l.Shares = true
	return l
}

func shapeJSON(v any) (string, error) {
	b, err := json.Marshal(v)
	return string(b), err
}

// withColumns returns a Learner that fits as fit does, with the columns
// when they are known and without when they are not.
func withColumns(fit func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, in Inputs, progress func(int, int)) (nn.Module, string, error), build func(string) (nn.Module, error)) *Learner {
	return &Learner{
		Fit: func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, progress func(int, int)) (nn.Module, string, error) {
			return fit(ctx, d, task, classes, Inputs{}, progress)
		},
		FitColumns: fit,
		Build:      build,
	}
}

// categories returns the category columns of cols as trees read them:
// each one's run of yes-or-no columns, one per value, split on as one
// column of categories.
func categories(cols []schema.Column) []tree.Category {
	var out []tree.Category
	at := 0
	for _, c := range cols {
		if w := c.Width(); c.Kind == schema.Category && w >= 2 && w <= tree.MaxCategories {
			out = append(out, tree.Category{Feature: at, Width: w})
		}
		at += c.Width()
	}
	return out
}

// categoryOption returns the tree option for cols' category columns, or
// nil when there are none or the columns don't match d.
func categoryOption(cols []schema.Column, d tabular.Data) []tree.Option {
	if cats := categories(cols); len(cats) > 0 && schema.Width(cols) == d.Features {
		return []tree.Option{tree.Categorical(cats...)}
	}
	return nil
}

// mergeTrees is Merge for tree models.
func mergeTrees(mods []nn.Module, weights []float64) (nn.Module, string, error) {
	ms := make([]*tree.Model, len(mods))
	for i, mod := range mods {
		tm, ok := mod.(*tree.Module)
		if !ok {
			return nil, "", fmt.Errorf("model %d of a merge is a %T, not trees", i, mod)
		}
		m, err := tm.Model()
		if err != nil {
			return nil, "", err
		}
		ms[i] = m
	}
	m, err := tree.Merge(ms, weights)
	if err != nil {
		return nil, "", err
	}
	s, err := shapeJSON(m.Shape())
	return m.Module(), s, err
}

// mergeLinear is Merge for straight-line models.
func mergeLinear(mods []nn.Module, weights []float64) (nn.Module, string, error) {
	ms := make([]*linear.Model, len(mods))
	for i, mod := range mods {
		lm, ok := mod.(*linear.Module)
		if !ok {
			return nil, "", fmt.Errorf("model %d of a merge is a %T, not a straight line", i, mod)
		}
		m, err := lm.Model()
		if err != nil {
			return nil, "", err
		}
		ms[i] = m
	}
	m, err := linear.Merge(ms, weights)
	if err != nil {
		return nil, "", err
	}
	s, err := shapeJSON(m.Shape())
	return m.Module(), s, err
}

// splitting returns l with SplitRows set to rows.
func splitting(rows int, l *Learner) *Learner {
	l.SplitRows = rows
	return l
}

// merging returns l with Merge set to merge.
func merging(l *Learner, merge func([]nn.Module, []float64) (nn.Module, string, error)) *Learner {
	l.Merge = merge
	return l
}

var boosting = holdingBack(sharing(merging(withColumns(
	func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, in Inputs, progress func(int, int)) (nn.Module, string, error) {
		opts := []tree.Option{tree.Trees(boostTrees), tree.LearningRate(0.05), tree.MinLeaf(5)}
		opts = append(opts, boostRows(d.Rows(), in)...)
		opts = append(opts, categoryOption(in.Columns, d)...)
		rules, err := monotone(in, d, classes)
		if err != nil {
			return nil, "", err
		}
		opts = append(opts, rules...)
		if classes > 0 {
			opts = append(opts, tree.Classes(classes))
		}
		if progress != nil {
			opts = append(opts, tree.Progress(progress))
		}
		train, more := boostValidation(d, in)
		opts = append(opts, more...)
		m, err := tree.GradientBoosting(ctx, train, task, opts...)
		if err != nil {
			return nil, "", err
		}
		s, err := shapeJSON(m.Shape())
		return m.Module(), s, err
	}, buildTree), mergeTrees)))

// xgboost learns boosted trees with XGBoost's own default settings, read
// as XGBoost parameters: a learning rate of 0.3, trees 6 deep, an L2
// penalty of 1 on leaf values and 255 bins a column. Early stopping on
// held-back rows picks the number of trees, as XGBoost's
// early_stopping_rounds does.
var xgboost = holdingBack(sharing(merging(withColumns(
	func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, in Inputs, progress func(int, int)) (nn.Module, string, error) {
		params := map[string]any{"objective": "reg:squarederror", "n_estimators": boostTrees}
		switch {
		case task == tabular.Classification && classes > 2:
			params["objective"], params["num_class"] = "multi:softprob", classes
		case task == tabular.Classification:
			params["objective"] = "binary:logistic"
		}
		opts := categoryOption(in.Columns, d)
		rules, err := monotone(in, d, classes)
		if err != nil {
			return nil, "", err
		}
		opts = append(opts, rules...)
		if progress != nil {
			opts = append(opts, tree.Progress(progress))
		}
		train, more := boostValidation(d, in)
		opts = append(opts, more...)
		m, err := tree.XGBoost(ctx, train, params, opts...)
		if err != nil {
			return nil, "", err
		}
		s, err := shapeJSON(m.Shape())
		return m.Module(), s, err
	}, buildTree), mergeTrees)))

// counts learns a number that is never below 0 and often 0, such as
// orders a week or a claim's cost, with boosted trees on its log: Poisson
// for whole numbers, Tweedie for amounts. A plain number model can
// answer below 0 for such numbers, and is pulled about by the few large
// ones.
var counts = holdingBack(sharing(merging(withColumns(
	func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, in Inputs, progress func(int, int)) (nn.Module, string, error) {
		whole, any := true, false
		for _, y := range d.Y {
			if y < 0 {
				return nil, "", fmt.Errorf("a count or amount can't be below 0, and one row has %v", y)
			}
			whole = whole && y == float32(math.Trunc(float64(y)))
			any = any || y > 0
		}
		if !any {
			return nil, "", fmt.Errorf("every row's answer is 0, so there is nothing to learn")
		}
		loss := tree.Tweedie(countPower)
		if whole {
			loss = tree.Poisson()
		}
		opts := []tree.Option{tree.Trees(boostTrees), tree.LearningRate(0.05), tree.MinLeaf(5), tree.Loss(loss)}
		opts = append(opts, boostRows(d.Rows(), in)...)
		opts = append(opts, categoryOption(in.Columns, d)...)
		rules, err := monotone(in, d, 0)
		if err != nil {
			return nil, "", err
		}
		opts = append(opts, rules...)
		if progress != nil {
			opts = append(opts, tree.Progress(progress))
		}
		train, more := boostValidation(d, in)
		opts = append(opts, more...)
		m, err := tree.GradientBoosting(ctx, train, tabular.Regression, opts...)
		if err != nil {
			return nil, "", err
		}
		s, err := shapeJSON(m.Shape())
		return m.Module(), s, err
	}, buildTree), mergeTrees)))

// countPower is the Tweedie power for amounts: midway between Poisson
// counts and amounts that are never 0, which suits most.
const countPower = 1.5

// forestSplitRows is the fewest rows a forest is split between workers
// for: on 300,000 sales rows a forest of four quarters answered 17% less
// accurately than one grown on all of them, on a million 30% more.
const forestSplitRows = 600_000

var forest = splitting(forestSplitRows, merging(withColumns(
	func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, in Inputs, progress func(int, int)) (nn.Module, string, error) {
		// A forest split between workers grows its share of the trees on
		// each, so together they grow as many as one would.
		opts := []tree.Option{tree.Trees((forestTrees + max(in.Parts, 1) - 1) / max(in.Parts, 1)), tree.MinLeaf(forestLeaf(d.Rows()))}
		opts = append(opts, categoryOption(in.Columns, d)...)
		if classes > 0 {
			opts = append(opts, tree.Classes(classes))
		}
		if progress != nil {
			opts = append(opts, tree.Progress(progress))
		}
		m, err := tree.RandomForest(ctx, d, task, opts...)
		if err != nil {
			return nil, "", err
		}
		s, err := shapeJSON(m.Shape())
		return m.Module(), s, err
	}, buildTree), mergeTrees))

// forestTrees is how many trees a forest grows.
const forestTrees = 200

// forestLeaves bounds the leaves of one tree of a forest, about.
const forestLeaves = 20_000

// forestLeaf is the fewest rows a leaf of a forest's tree may hold, for a
// table of n rows: 2, until there are so many rows that trees grown to
// leaves of 2 would take more memory than the table, and learn little
// more than trees whose leaves each hold a few dozen.
func forestLeaf(n int) int { return max(2, n/forestLeaves) }

func buildTree(shape string) (nn.Module, error) {
	var s tree.Shape
	if err := json.Unmarshal([]byte(shape), &s); err != nil {
		return nil, fmt.Errorf("a tree model's shape: %w", err)
	}
	return tree.NewModule(s), nil
}

var straight = &Learner{
	Fit: func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, progress func(int, int)) (nn.Module, string, error) {
		var m *linear.Model
		var err error
		if task == tabular.Regression {
			m, err = linear.Regression(ctx, d, linear.L2(1e-4))
		} else {
			m, err = linear.Logistic(ctx, d, linear.Classes(classes))
		}
		if err != nil {
			return nil, "", err
		}
		if progress != nil {
			progress(1, 1)
		}
		s, err := shapeJSON(m.Shape())
		return m.Module(), s, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s linear.Shape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("a linear model's shape: %w", err)
		}
		return linear.NewModule(s), nil
	},
	Merge: mergeLinear,
}

// svmRows is the most rows a support vector machine learns from: a
// larger table is sampled down to it, as a kernel machine's fit grows
// with the square of the rows.
const svmRows = 10_000

var kernelMachine = &Learner{
	Fit: func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, progress func(int, int)) (nn.Module, string, error) {
		if d.Rows() > svmRows {
			d, _ = d.Split(1-float64(svmRows)/float64(d.Rows()), 11)
		}
		opts := []svm.Option{svm.C(1)}
		if classes > 0 {
			opts = append(opts, svm.Classes(classes))
		}
		m, err := svm.Fit(ctx, d, task, opts...)
		if err != nil {
			return nil, "", err
		}
		if progress != nil {
			progress(1, 1)
		}
		s, err := shapeJSON(m.Shape())
		return m.Module(), s, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s svm.Shape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("a support vector machine's shape: %w", err)
		}
		return svm.NewModule(s), nil
	},
}

// neighborRows is the most rows nearest neighbours keep, sampled down
// from a larger table, since every answer compares a row with each.
const neighborRows = 100_000

var nearest = &Learner{
	Fit: func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, progress func(int, int)) (nn.Module, string, error) {
		if d.Rows() > neighborRows {
			d, _ = d.Split(1-float64(neighborRows)/float64(d.Rows()), 13)
		}
		opts := []neighbors.Option{neighbors.K(7), neighbors.ByDistance()}
		if classes > 0 {
			opts = append(opts, neighbors.Classes(classes))
		}
		m, err := neighbors.Fit(ctx, d, task, opts...)
		if err != nil {
			return nil, "", err
		}
		keepOneHot(m)
		if progress != nil {
			progress(1, 1)
		}
		s, err := shapeJSON(m.Shape())
		return m.Module(), s, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s neighbors.Shape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("a nearest neighbours model's shape: %w", err)
		}
		return neighbors.NewModule(s), nil
	},
}

// keepOneHot leaves a feature that holds only 0 and 1, such as one value
// of a category, unscaled, as scikit-learn's usual pipeline does:
// standardized, a rare category's 1 lies many deviations from its 0 and
// swamps every other column in the distance, so neighbours would be
// picked by rare values alone. Every other feature stays standardized.
func keepOneHot(m *neighbors.Model) {
	f, n := m.Features, len(m.Y)
	for j := range f {
		mean, std := float64(m.Mean[j]), float64(m.Std[j])
		binary := true
		for i := 0; i < n && binary; i++ {
			v := float64(m.X[i*f+j])*std + mean
			binary = math.Abs(v) < 1e-4 || math.Abs(v-1) < 1e-4
		}
		if !binary || std == 1 {
			continue
		}
		for i := range n {
			m.X[i*f+j] *= m.Std[j]
		}
		m.Std[j] = 1
	}
}

var naiveBayes = &Learner{
	Fit: func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, progress func(int, int)) (nn.Module, string, error) {
		if task != tabular.Classification {
			return nil, "", fmt.Errorf("naive Bayes picks a category, not a number")
		}
		m, err := bayes.Gaussian(ctx, d, bayes.Classes(classes))
		if err != nil {
			return nil, "", err
		}
		if progress != nil {
			progress(1, 1)
		}
		s, err := shapeJSON(m.Shape())
		return m.Module(), s, err
	},
	Build: buildBayes,
}

func buildBayes(shape string) (nn.Module, error) {
	var s bayes.Shape
	if err := json.Unmarshal([]byte(shape), &s); err != nil {
		return nil, fmt.Errorf("a naive Bayes model's shape: %w", err)
	}
	return bayes.NewModule(s), nil
}

// autoTrials and autoBudget bound the candidates auto scores.
const (
	autoTrials = 10
	autoBudget = 10 * time.Minute
)

// auto scores boosted trees, random forests, linear models, support
// vector machines, nearest neighbours and naive Bayes over a range of
// settings and keeps the best, refit to the whole table. Its shape names
// which kind won.
var auto = &Learner{
	Fit: func(ctx context.Context, d tabular.Data, task tabular.Task, classes int, progress func(int, int)) (nn.Module, string, error) {
		opts := []automl.Option{automl.Trials(autoTrials), automl.Budget(autoBudget), automl.Stack(autoStack)}
		if classes > 0 {
			opts = append(opts, automl.Classes(classes))
		}
		if progress != nil {
			opts = append(opts, automl.Progress(progress))
		}
		r, err := automl.Search(ctx, d, task, opts...)
		if err != nil {
			return nil, "", err
		}
		mod, shape, err := autoModule(r.Best, classes)
		if err != nil {
			return nil, "", err
		}
		noteSearch(&shape, r)
		s, err := shapeJSON(shape)
		return mod, s, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s autoShape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("an automatic model's shape: %w", err)
		}
		return buildAuto(s)
	},
}

// autoStack is how many of the best candidates a search may blend.
const autoStack = 3

// autoModule returns m, a model an automatic search kept, as a module and
// its shape.
func autoModule(best tabular.Model, classes int) (nn.Module, autoShape, error) {
	switch m := best.(type) {
	case *tree.Model:
		return m.Module(), autoShape{Kind: "tree", Tree: ptr(m.Shape())}, nil
	case *linear.Model:
		return m.Module(), autoShape{Kind: "linear", Linear: ptr(m.Shape())}, nil
	case *svm.Model:
		return m.Module(), autoShape{Kind: "svm", SVM: ptr(m.Shape())}, nil
	case *neighbors.Model:
		return m.Module(), autoShape{Kind: "knn", Neighbors: ptr(m.Shape())}, nil
	case *bayes.Model:
		return m.Module(), autoShape{Kind: "bayes", Bayes: ptr(m.Shape())}, nil
	case *automl.Blend:
		s := autoShape{Kind: "stack", Classes: classes}
		var parts []nn.Module
		for i, p := range m.Models {
			mod, ps, err := autoModule(p, classes)
			if err != nil {
				return nil, s, err
			}
			if i < len(m.Members) && i < len(m.Weights) {
				ps.Family, ps.Weight = m.Members[i].Family, m.Weights[i]
			}
			parts, s.Parts = append(parts, mod), append(s.Parts, ps)
		}
		mod, err := automl.StackOf(parts, m.Weights, classes)
		return mod, s, err
	}
	return nil, autoShape{}, fmt.Errorf("auto: a model of type %T", best)
}

// buildAuto returns an empty module of shape s, for saved weights to load
// into.
func buildAuto(s autoShape) (nn.Module, error) {
	switch {
	case s.Kind == "tree" && s.Tree != nil:
		return tree.NewModule(*s.Tree), nil
	case s.Kind == "linear" && s.Linear != nil:
		return linear.NewModule(*s.Linear), nil
	case s.Kind == "svm" && s.SVM != nil:
		return svm.NewModule(*s.SVM), nil
	case s.Kind == "knn" && s.Neighbors != nil:
		return neighbors.NewModule(*s.Neighbors), nil
	case s.Kind == "bayes" && s.Bayes != nil:
		return bayes.NewModule(*s.Bayes), nil
	case s.Kind == "stack" && len(s.Parts) > 0:
		parts := make([]nn.Module, len(s.Parts))
		for i, p := range s.Parts {
			if p.Kind == "stack" {
				return nil, fmt.Errorf("an automatic blend within a blend")
			}
			var err error
			if parts[i], err = buildAuto(p); err != nil {
				return nil, err
			}
		}
		return automl.NewStackModule(parts, s.Classes), nil
	}
	return nil, fmt.Errorf("an automatic model of kind %q", s.Kind)
}

type autoShape struct {
	Kind      string           `json:"kind"` // "tree", "linear", "svm", "knn", "bayes" or "stack"
	Tree      *tree.Shape      `json:"tree,omitempty"`
	Linear    *linear.Shape    `json:"linear,omitempty"`
	SVM       *svm.Shape       `json:"svm,omitempty"`
	Neighbors *neighbors.Shape `json:"knn,omitempty"`
	Bayes     *bayes.Shape     `json:"bayes,omitempty"`
	// Parts, for a blend of the best few, are each part's shape, and
	// Classes the categories it picks between, 0 for a number.
	Parts   []autoShape `json:"parts,omitempty"`
	Classes int         `json:"classes,omitempty"`

	// What the search found, for people to read; building the module
	// doesn't need it. Family is the search's name for the kind kept
	// ("boost", "forest", "linear", "svm", "knn", "bayes" or
	// "stack"), Weight a blended part's share, Tried every way it scored,
	// best first, and Metric what Score in Tried is.
	Family string      `json:"family,omitempty"`
	Weight float64     `json:"weight,omitempty"`
	Tried  []AutoTrial `json:"tried,omitempty"`
	Metric string      `json:"metric,omitempty"`
}

// AutoTrial is one way an automatic search tried and how it scored on
// rows it didn't learn from.
type AutoTrial struct {
	// Family is "boost", "forest", "linear", "svm", "knn" or
	// "bayes", and Settings its settings by option name.
	Family   string             `json:"family"`
	Settings map[string]float64 `json:"settings,omitempty"`
	// Score is log loss or RMSE, lower better; Plain the share right
	// (picking a label) or R² (a number), higher better.
	Score  float64 `json:"score"`
	Plain  float64 `json:"plain"`
	Millis int64   `json:"ms"`
	// Failed says it couldn't be fit, so it has no score.
	Failed bool `json:"failed,omitempty"`
}

// AutoPart is one kind an automatic search kept and its share of the
// answer.
type AutoPart struct {
	Family string
	Weight float64
	Trees  int
}

// AutoPick is what an automatic search kept and what it tried.
type AutoPick struct {
	// Family is the kind kept, "stack" for a blend of Parts.
	Family string
	Parts  []AutoPart
	// Trees is how many trees a tree model kept has.
	Trees  int
	Tried  []AutoTrial
	Metric string
}

// AutoPickOf reads what an automatic search kept from a model's shape;
// false when the shape isn't one, or is from before searches noted it.
func AutoPickOf(shape string) (AutoPick, bool) {
	var s autoShape
	if err := json.Unmarshal([]byte(shape), &s); err != nil || s.Family == "" {
		return AutoPick{}, false
	}
	p := AutoPick{Family: s.Family, Tried: s.Tried, Metric: s.Metric}
	if s.Tree != nil {
		p.Trees = s.Tree.Trees
	}
	for _, part := range s.Parts {
		ap := AutoPart{Family: part.Family, Weight: part.Weight}
		if part.Tree != nil {
			ap.Trees = part.Tree.Trees
		}
		p.Parts = append(p.Parts, ap)
	}
	return p, true
}

// noteSearch adds what search r found to its kept model's shape.
func noteSearch(s *autoShape, r *automl.Result) {
	s.Family, s.Metric = r.Winner.Family, r.Metric
	for _, t := range r.Trials {
		at := AutoTrial{Family: t.Family, Settings: t.Settings, Score: finite(t.Score), Plain: finite(t.Plain), Millis: t.Millis, Failed: t.Err != nil}
		s.Tried = append(s.Tried, at)
	}
}

// finite is v, or 0 when JSON can't hold it.
func finite(v float64) float64 {
	if math.IsNaN(v) || math.IsInf(v, 0) {
		return 0
	}
	return v
}

func ptr[T any](v T) *T { return &v }

// learned are the architectures of Learners, for tables: each answers a
// category or a number.
var learned = []Architecture{
	{
		Name:        "table-auto",
		Title:       "Best of several (automatic)",
		Description: "Tries boosted trees, random forests, logistic regression, a support vector machine, nearest neighbours and naive Bayes with a range of settings, scores each on rows it didn't learn from, and keeps the best, or a mix of the best three when the mix does better. Takes longer than one of them alone.",
		Input:       Table, AnyText: true, Learner: auto,
	},
	{
		Name:        "number-auto",
		Title:       "Best of several for a number (automatic)",
		Description: "Tries boosted trees, random forests, linear regression, a support vector machine and nearest neighbours with a range of settings, scores each on rows it didn't learn from, and keeps the best, or a mix of the best three when the mix does better. Takes longer than one of them alone.",
		Input:       Table, AnyText: true, Output: Number, Learner: auto,
	},
	{
		Name:        "table-either",
		Title:       "Boosted trees or a network",
		Description: "Teaches boosted trees and a neural network on the same rows and keeps the one that does better on the rows kept aside. A network often wins when the answer follows amounts closely, trees when it depends on limits and categories.",
		Input:       Table, AnyText: true, Learner: boosting, Rules: true,
		Rival: &Architecture{Name: "table-either", Input: Table, Designable: true, New: func(s Spec) nn.Module {
			return nn.NewSequential(tableNet(s, len(s.Labels))...)
		}},
	},
	{
		Name:        "number-either",
		Title:       "Boosted trees or a network for an amount",
		Description: "Teaches boosted trees and a neural network on the same rows and keeps the one that does better on the rows kept aside. For a number that is never below 0, like sales next month or orders a week.",
		Input:       Table, AnyText: true, Output: Number, Learner: counts, Rules: true,
		Rival: &Architecture{Name: "number-either", Input: Table, Output: Number, Designable: true, New: func(s Spec) nn.Module {
			return nn.NewSequential(append(tableNet(s, 1), NewUnscale(s.TargetMean, s.TargetStd), NewFloor())...)
		}},
	},
	{
		Name:        "number-counts",
		Title:       "Counts and amounts with many zeros",
		Description: "Boosted trees for a number that is never below 0 and is often exactly 0, like orders a week, visits a month or the cost of a claim. It never answers below 0, and a few very large values don't pull the other answers about.",
		Input:       Table, AnyText: true, Output: Number, Learner: counts, Rules: true,
	},
	{
		Name:        "table-boost",
		Title:       "Boosted trees",
		Description: "Hundreds of small decision trees, each fixing the mistakes of the ones before, pick a category. Usually the most accurate choice for a table, and quick to teach.",
		Input:       Table, AnyText: true, Learner: boosting, Rules: true,
	},
	{
		Name:        "number-boost",
		Title:       "Boosted trees for a number",
		Description: "Hundreds of small decision trees, each fixing the mistakes of the ones before, answer with a number. Usually the most accurate choice for a table.",
		Input:       Table, AnyText: true, Output: Number, Learner: boosting, Rules: true,
	},
	{
		Name:        "table-xgboost",
		Title:       "XGBoost",
		Description: "Boosted trees with XGBoost's own default settings: bigger steps, trees six levels deep and a penalty that keeps each tree's say small. Pick it to compare with XGBoost, or when you already know its settings work for your data.",
		Input:       Table, AnyText: true, Learner: xgboost, Rules: true,
	},
	{
		Name:        "number-xgboost",
		Title:       "XGBoost for a number",
		Description: "Boosted trees with XGBoost's own default settings answer with a number: bigger steps, trees six levels deep and a penalty that keeps each tree's say small. Pick it to compare with XGBoost, or when you already know its settings work for your data.",
		Input:       Table, AnyText: true, Output: Number, Learner: xgboost, Rules: true,
	},
	{
		Name:        "table-forest",
		Title:       "Random forest",
		Description: "Many decision trees, each taught from a random part of the table, vote on a category. Hard to get wrong, even on small or messy tables.",
		Input:       Table, AnyText: true, Learner: forest,
	},
	{
		Name:        "number-forest",
		Title:       "Random forest for a number",
		Description: "Many decision trees, each taught from a random part of the table, average their answers into a number. Hard to get wrong, even on small or messy tables.",
		Input:       Table, AnyText: true, Output: Number, Learner: forest,
	},
	{
		Name:        "table-linear",
		Title:       "Logistic regression",
		Description: "Weighs each column up or down and adds them up to pick a category. The simplest model, taught in a moment, and each column's weight says how much it matters.",
		Input:       Table, AnyText: true, Learner: straight,
	},
	{
		Name:        "number-linear",
		Title:       "Linear regression",
		Description: "Weighs each column up or down and adds them up into a number. The simplest model, taught in a moment, and each column's weight says how much it matters.",
		Input:       Table, AnyText: true, Output: Number, Learner: straight,
	},
	{
		Name:        "table-svm",
		Title:       "Support vector machine",
		Description: "Draws the widest possible border between the categories, bending around them where it must. Strong on small and medium tables with numbers in many columns; it learns from up to 10,000 rows.",
		Input:       Table, AnyText: true, Learner: kernelMachine,
	},
	{
		Name:        "number-svm",
		Title:       "Support vector machine for a number",
		Description: "Fits a smooth curve through the rows that ignores small errors, answering with a number. Strong on small and medium tables; it learns from up to 10,000 rows.",
		Input:       Table, AnyText: true, Output: Number, Learner: kernelMachine,
	},
	{
		Name:        "table-knn",
		Title:       "Nearest neighbours",
		Description: "Answers like the 7 rows most similar to the question, the nearer ones counting more. Nothing to teach, so it is ready at once, and you can see why it answered as it did.",
		Input:       Table, AnyText: true, Learner: nearest,
	},
	{
		Name:        "number-knn",
		Title:       "Nearest neighbours for a number",
		Description: "Answers with the average of the 7 rows most similar to the question, the nearer ones counting more. Nothing to teach, so it is ready at once.",
		Input:       Table, AnyText: true, Output: Number, Learner: nearest,
	},
	{
		Name:        "table-bayes",
		Title:       "Naive Bayes",
		Description: "Learns how each column is spread within each category and combines them, as if the columns were independent. Taught in one pass and good with very few rows, though rarely the most accurate.",
		Input:       Table, AnyText: true, Learner: naiveBayes,
	},
	{
		Name:        "few-answers",
		Title:       "Learn from a few answers",
		Description: "For a table where only some rows have an answer yet, like 300 tickets sorted out of 20,000. Boosted trees learn from the rows with answers, then answer the rows without one they are surest of and learn from those too, a few rounds over. Rows it kept aside, which always have a real answer, decide how many rounds help, so it never does worse than learning from the answered rows alone. Leave the answer cell empty in rows that have none.",
		Input:       Table, AnyText: true, Unanswered: true, Learner: fewAnswers,
	},
	{
		Name:        "rating-scale",
		Title:       "Ratings on a scale",
		Description: "For answers that come in an order, like 1 to 5 stars, low, medium and high, or small to extra large. Boosted trees learn where on the scale each row falls, so a 4 for a 5 counts as nearly right and a 1 as far off, and every step gets a chance, the near ones likelier than the far. It is scored by the share of rows it didn't learn from that it put on the right step, and by how many steps it is off on average.",
		Input:       Table, AnyText: true, Scale: true, Learner: rating,
	},
	{
		Name:        "find-groups",
		Title:       "Find groups",
		Description: "Sorts the rows into a few groups of similar ones, like kinds of customers, with no answers to learn from. It picks how many groups fit best, from 2 to 8, and names each after what sets it apart.",
		Input:       Table, AnyText: true, Target: NoTarget, Learner: groups, Groups: true,
	},
	{
		Name:        "odd-one",
		Title:       "Spot the odd one",
		Description: "Learns what usual rows look like, with no answers to learn from, then scores how unusual a new one is from 0 to 1: about 0.5 or less is usual, and near 1 is unlike anything it has seen.",
		Input:       Table, AnyText: true, Output: Number, Target: NoTarget, Learner: oddOne,
	},
	{
		Name:        "odd-one-local",
		Title:       "Spot the odd one by its neighbors",
		Description: "Like Spot the odd one, but compares each row with the 20 most similar ones: a row just outside a tight group scores high even when another group is loosely spread. Good when your data has kinds of rows that vary by different amounts, like small shops and big distributors. It scores from 0 to 1, about 0.5 or less is usual, and keeps up to 5,000 rows to compare with.",
		Input:       Table, AnyText: true, Output: Number, Target: NoTarget, Learner: oddLocal,
	},
	{
		Name:        "recommend",
		Title:       "Recommend",
		Description: "Learns from who picked which item, such as purchases, clicks or ratings, and lists the items each person is likeliest to want. Someone it hasn't seen gets the items most people like.",
		Input:       Table, AnyText: true, Output: Ranked, Items: recommendTop, Target: ItemTarget, Learner: recommender,
	},
	{
		Name:        "goes-together",
		Title:       "What goes together",
		Description: "Learns from which items were in the same orders, and lists for any item the ones bought with it far more often than chance, best first: what to offer next to a basket, or place side by side. An item it hasn't seen gets the items most orders hold.",
		Input:       Table, AnyText: true, Output: Ranked, Items: recommendTop, Target: ItemTarget, Learner: together,
	},
	{
		Name:        "recommend-nearby",
		Title:       "Recommend from nearby customers",
		Description: "Learns which products customers buy, where they are and what kind of business they are, and lists what customers of the same kind within a distance buy that this one doesn't yet. Ask with a customer, or a place and a category for a lead, and how many kilometres to look.",
		Input:       Table, AnyText: true, Output: Ranked, Items: recommendTop, Target: ItemTarget, Learner: nearbyRecommender,
	},
	{
		Name:        "best-action",
		Title:       "Pick the best action",
		Description: "Learns from a log of what was done in each situation and how it turned out, such as which offer each customer saw and whether they bought, and says which action should turn out best in a new situation, with the result each would likely bring.",
		Input:       Table, AnyText: true, Output: Ranked, Items: decideTop, Target: ActionTarget, Learner: decider,
	},
	{
		Name:        "who-to-target",
		Title:       "Who to target",
		Description: "Learns from a past campaign who changes their mind because of an action, like a coupon, a call or an email, and who would have bought anyway or won't either way. Pick the column of how each one turned out, like bought or spend; another column, like got_coupon, says who got the action. For anyone it says how much the action changes their chance or amount, so you can send it only to those it moves. Works best when who got it was picked at random, as in a test with a control group. It is scored by how well it ranks those the action helps above the rest: 0.5 is guessing and 1 is always right.",
		Input:       Table, AnyText: true, Output: Several, Outcome: true, Learner: uplift,
	},
	{
		Name:        "plan-ahead",
		Title:       "Best next step",
		Description: "Learns from a history of journeys, such as each customer's offers, calls and reminders in turn and what each brought, which step to take next to bring the most in total over the steps that follow, not just at once: a discount that sells today but costs a customer next month loses to a call that keeps them. It says the best step for a situation, with what each would likely bring from here on, and never favors a step that was seldom tried in situations like it. It is scored by what following it would likely have brought on journeys it didn't learn from, against what was done.",
		Input:       Table, AnyText: true, Output: Ranked, Items: decideTop, Target: ActionTarget, Learner: planner,
	},
	{
		Name:        "time-to-event",
		Title:       "Time until it happens",
		Description: "Learns how soon something happens, such as a customer's next order or its leaving, from a yes or no answer and a column of how many days each row was watched, counting the rows where it hasn't happened yet. Says how likely it is within any number of days you ask. It is scored by how often it puts which of two rows happens first in the right order: 0.5 is guessing and 1 is always right.",
		Input:       Table, AnyText: true, Learner: survival,
	},
	{
		Name:        "look-alike",
		Title:       "Look-alike leads",
		Description: "Learns what sets your best customers apart, from a yes or no column that marks them, and scores any customer or lead from 0 to 100 by how alike it is: 50 is as alike as a typical best customer, 100 as alike as the closest. Score a list of leads to visit the most alike first. It is scored by how often a best customer it didn't learn from scores above another: 0.5 is guessing and 1 is always right.",
		Input:       Table, AnyText: true, Output: Several, Learner: lookAlike,
	},
	{
		Name:        "multi-label",
		Title:       "Several answers at once",
		Description: "Learns from a column that lists each row's answers, like snacks; drinks; dairy, the chance of each one apart from the others: every product line a customer will likely buy this quarter, say. It is scored by how well it ranks the rows that have each answer above those that don't: 0.5 is guessing and 1 is always right.",
		Input:       Table, AnyText: true, Output: Several, Learner: multiLabel,
	},
	{
		Name:        "discount-response",
		Title:       "Chance of closing at each discount",
		Description: "Learns from past deals, their discount and whether each closed, how the chance of closing moves with the discount, and gives it for every discount level, with the discount that keeps the most revenue. It learns from discounts given in the past, so it shows how deals like this went, not a controlled test. It is scored by how well it ranks deals that closed above those that didn't: 0.5 is guessing and 1 is always right.",
		Input:       Table, AnyText: true, Output: Several, Learner: discountResponse,
	},
	{
		Name:        "number-range",
		Title:       "A range for a number",
		Description: "Answers a number with a range it likely falls in, like 40 to 70 units, most likely 55, and the range is wider where the data is less sure. It aims for 8 in 10 real values inside the range, and is scored by the share of rows it didn't learn from that were.",
		Input:       Table, AnyText: true, Output: Several, NumberTarget: true, Learner: numberRange,
	},
	{
		Name:        "pull-details",
		Title:       "Pull details out of text",
		Description: "Pulls details out of a column of text, like the order number, email address and amount in a customer's message. Pick a column that holds each detail as the text writes it, copied from it, and empty when the text doesn't say; pick more details beside it. It learns how each detail is written, like INV-20391, and the words around it, like Order # or Total:, and says when a text doesn't hold it. It is scored by the share of details it got exactly right, or rightly found missing, on texts it didn't learn from.",
		Input:       Table, AnyText: true, Output: Details, Also: true, Learner: details,
	},
	{
		Name:        "text-topics",
		Title:       "What the text is about",
		Description: "Finds the few topics a column of text, like messages, reviews or notes, keeps coming back to, with no answers to learn from, and names each by its commonest words. It tries 2 to 10 topics and keeps the most that each cover enough texts and share few words. For a new text it says how much it is about each topic. It is scored by how often, on texts it didn't learn from, its quick answer picks the same main topic the texts were found to be about.",
		Input:       Table, Text: true, Target: NoTarget, Learner: topics,
	},
	{
		Name:        "map-rows",
		Title:       "Draw your rows on a map",
		Description: "Draws every row as a dot on a flat map, so rows that are alike fall near each other and odd ones stand apart, with no answers to learn from. It reads every column, finds the two directions the rows differ in most, and names each side by the columns that move a row that way. A new row gets its place on the same map. It says how much of the ways the rows differ the map shows: 100 would be all of it.",
		Input:       Table, AnyText: true, Target: NoTarget, Output: Several, Learner: mapRows,
	},
	{
		Name:        "put-in-order",
		Title:       "Put in order",
		Description: "Learns to put the rows of a list in order, best first, like search results, candidates for a job or products on a page. Pick the column of how good each row turned out, like clicks, a grade or bought; another column, like search_id or session, says which list it was in. Each row is judged against the others in its list, and a new row gets a score: higher goes first. It is scored on whole lists it didn't learn from, by how close its order comes to the best one over the first ten: 100 is the best order.",
		Input:       Table, AnyText: true, Output: Several, Order: true, Learner: order,
	},
	{
		Name:        "several-numbers",
		Title:       "Several numbers at once",
		Description: "Answers more than one number about each row at once, like a parcel's cost, weight and days on the road, or a flat's price and rent. Pick the first number as the answer and the others beside it; each gets boosted trees of its own, and a question names none of them. It is scored by the share of answers it got close, within a tenth, on rows it didn't learn from, and by how far the first one is off on average.",
		Input:       Table, AnyText: true, Output: Several, Also: true, Learner: several,
	},
	{
		Name:        "find-duplicates",
		Title:       "Find duplicate accounts",
		Description: "Reads a table of accounts, each with an id and a name, and finds for any account or new lead the ones that are likely the same business written another way, like PT Maju Jaya and Maju Jaya, PT. It ignores case, word order, punctuation and legal forms, counts rare words more than common ones, and compares addresses, phones and emails too when there are columns for them.",
		Input:       Table, AnyText: true, Output: Ranked, Items: recommendTop, Target: NoTarget, Learner: duplicates,
	},
	{
		Name:        "unusual-days",
		Title:       "Spot unusual days",
		Description: "Learns how a value measured over time usually goes, like sign-ups a day or kWh an hour, with its weekly or yearly ups and downs, and says how unusual a value is on a day, from 0 to 1: about 0.6 or more is unusual, like a sudden drop or spike. It also gives the usual value for that day and the range it usually stays in. With a column like store, it learns each one apart. Score your whole table to see every unusual day in it, or ask about a new day as it comes.",
		Input:       Table, AnyText: true, Output: Several, Target: ValueTarget, Learner: unusualDays,
	},
	{
		Name:        "forecast",
		Title:       "Forecast over time",
		Description: "Learns from a value's history, one row per day, hour, week or month, and says what comes next, up to a month of days ahead. With a column like store, it forecasts each one, and their total. Something that sells only now and then, like a spare part, gets a steady amount per day to plan stock for.",
		Input:       Table, AnyText: true, Output: Number, Target: ValueTarget, Learner: forecaster, DaysOff: true,
	},
}
