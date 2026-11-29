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
	"context"
	"errors"
	"fmt"
	"math/rand/v2"
	"slices"

	"github.com/gsoultan/mimir/metrics"
	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/nn/loss"
	"github.com/gsoultan/mimir/train"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
)

// A study teaches a run's model again on parts of its examples, to show
// whether more examples would help, how steady its score is, and, for a
// network, how many passes over the examples do best. The run's own model
// is left alone.
const (
	// StudyFolds is how many parts the examples are split into to see
	// how steady the score is: each part is kept aside once.
	StudyFolds = 5
	// StudyMinRows is the fewest examples a study works with: a few for
	// every part kept aside.
	StudyMinRows = 25
	// studySample bounds the examples a model is scored on to say how it
	// does on what it learned from.
	studySample = 2000
	// studyMostPasses bounds the passes the passes study makes.
	studyMostPasses = 200
)

// studyShares are the shares of a run's examples the learning curve
// learns from.
var studyShares = []float64{0.1, 0.25, 0.5, 0.75, 1}

// ErrNoStudy is why a study can't be made for a kind of model.
var ErrNoStudy = errors.New("training: this kind of model can't be studied")

// Studyable reports whether a study can be made of a run of architecture a
// on a dataset of kind k: models that learn from a table, photos or
// sounds, a share at a time.
func Studyable(a arch.Architecture, k store.DatasetKind) bool {
	if a.Answers() == arch.Written || a.Custom {
		return false
	}
	if a.Learner != nil && (a.Learner.Cells != nil || a.Learner.Boxes != nil) {
		return false
	}
	switch k {
	case store.DatasetTable, store.DatasetPhotos, store.DatasetSounds, store.DatasetPhotoTable:
		return true
	}
	return false
}

// StudyFits is how many times a study of a run of architecture a teaches
// it.
func StudyFits(a arch.Architecture) int {
	n := len(studyShares) + StudyFolds
	if a.Learner == nil {
		n++
	}
	return n
}

// study teaches t's model again on parts of its examples; the Result has
// no model, only a Report of kind "study".
func study(ctx context.Context, t Task, progress Progress) (Result, error) {
	if t.Source.Kind == store.DatasetMNIST || (t.Arch.Learner != nil && (t.Arch.Learner.Cells != nil || t.Arch.Learner.Boxes != nil)) || t.Arch.Answers() == arch.Written {
		return Result{}, fmt.Errorf("%w: %s", ErrNoStudy, t.Arch.Title)
	}
	s := t.Settings
	balanced := s.Balance
	s.Balance = false // made-up rows come from every real one; a part must learn from its own
	l, err := Load(ctx, t.Source, t.Arch, s, 42)
	if err != nil {
		return Result{}, err
	}
	all, ok := l.Train.(*examples)
	if !ok {
		return Result{}, fmt.Errorf("%w: %s", ErrNoStudy, t.Arch.Title)
	}
	test, _ := l.Test.(*examples)
	rows := len(all.rows)
	if test != nil {
		rows += len(test.rows)
	}
	if rows < StudyMinRows {
		return Result{}, fmt.Errorf("%w: finding out needs at least %d examples, and there are %d", ErrBadTable, StudyMinRows, rows)
	}
	learn := all
	if test == nil {
		// Nothing was kept aside: keep a fifth aside here, so the curve
		// is scored on examples it never saw.
		cut := len(all.rows) - len(all.rows)/StudyFolds
		learn, test = subset(all, all.rows[:cut]), subset(all, all.rows[cut:])
	}

	t.Settings, t.CheckpointDir, t.History, t.Group = s, "", nil, nil
	t.BaseWeights, t.BaseLabels, t.BaseFeatures = nil, nil, nil
	out := store.Study{Unbalanced: balanced && all.cls != nil, ByDate: l.HeldOutBy}
	total := StudyFits(t.Arch)
	whole := func(done, epochs int) Progress {
		return func(epoch, step, steps int, _ []store.Epoch) {
			part := 0.0
			if steps > 0 {
				part = (float64(epoch) + float64(step)/float64(steps)) / float64(max(epochs, epoch, 1))
			}
			progress(0, int(1000*(float64(done)+min(part, 1))/float64(total)), 1000, nil)
		}
	}
	scores := []func() metrics.Metric{metrics.Accuracy}
	var lossFn loss.Func = loss.CrossEntropy
	if t.Arch.Answers() == arch.Number {
		lossFn, scores = numberLoss(l.Spec.TargetStd), numberScores(l.Spec.TargetStd)
	}
	scoreOn := func(m nn.Module, set *examples) (float64, error) {
		got, err := train.Evaluate(ctx, m, set, lossFn, scores...)
		return got["accuracy"], err
	}
	// fit teaches one part and returns its score on the examples kept
	// aside and, after the last pass, on those it learned from.
	fit := func(done int, tr, te *examples, task Task, each func(m nn.Module, epoch int, learned float64) error) (float64, float64, error) {
		last := 1
		if task.Arch.Learner == nil {
			last = task.Settings.Epochs
		}
		var learned float64
		res, err := fitLoaded(ctx, task, Loaded{Train: tr, Test: te, Spec: l.Spec, Features: l.Features, Columns: l.Columns}, whole(done, last), func(m nn.Module, epoch int) error {
			if each == nil && epoch != last {
				return nil
			}
			v, err := scoreOn(m, sample(tr, studySample))
			if err != nil {
				return err
			}
			learned = v
			if each != nil {
				return each(m, epoch, v)
			}
			return nil
		})
		if err != nil {
			return 0, 0, err
		}
		if len(res.History) == 0 {
			return 0, 0, errors.New("training: a part learned nothing")
		}
		return res.History[len(res.History)-1].Accuracy, learned, nil
	}
	done := 0
	failed := func(err error) error {
		// A part too small to learn from is left off the picture; the
		// study stops only for the whole run's reasons.
		if ctx.Err() != nil {
			return context.Cause(ctx)
		}
		return nil
	}

	for _, share := range studyShares {
		n := int(float64(len(learn.rows)) * share)
		if share < 1 && (n < MinRows || (len(out.Curve) > 0 && n <= out.Curve[len(out.Curve)-1].Rows)) {
			done++
			continue
		}
		te, le, err := fit(done, subset(learn, learn.rows[:n]), test, t, nil)
		done++
		if err != nil {
			if e := failed(err); e != nil {
				return Result{}, e
			}
			continue
		}
		out.Curve = append(out.Curve, store.StudyPoint{Rows: n, Test: te, Learned: le})
	}

	// Every example, in a fixed shuffled order, split into five parts.
	every := slices.Clone(all.rows)
	if kept, ok := l.Test.(*examples); ok {
		every = append(every, kept.rows...)
	}
	rand.New(rand.NewPCG(7, 7)).Shuffle(len(every), func(i, j int) { every[i], every[j] = every[j], every[i] })
	for k := range StudyFolds {
		lo, hi := k*len(every)/StudyFolds, (k+1)*len(every)/StudyFolds
		rest := append(slices.Clone(every[:lo]), every[hi:]...)
		te, _, err := fit(done, subset(all, rest), subset(all, every[lo:hi]), t, nil)
		done++
		if err != nil {
			if e := failed(err); e != nil {
				return Result{}, e
			}
			continue
		}
		out.Splits = append(out.Splits, te)
	}

	if t.Arch.Learner == nil {
		// A network: teach it for twice the passes and score it after each.
		ran := max(t.Settings.Epochs, 1)
		more := t
		more.Settings.Epochs = min(max(2*ran, ran+2), max(studyMostPasses, ran))
		var passes []store.StudyPass
		_, _, err := fit(done, learn, test, more, func(m nn.Module, epoch int, learned float64) error {
			v, err := scoreOn(m, test)
			if err != nil {
				return err
			}
			passes = append(passes, store.StudyPass{Pass: epoch, Test: v, Learned: learned})
			return nil
		})
		done++
		if err != nil {
			if e := failed(err); e != nil {
				return Result{}, e
			}
		} else {
			out.Passes, out.Ran = passes, ran
		}
	}
	out.Fits = done
	progress(0, 1000, 1000, nil)
	if len(out.Curve) == 0 && len(out.Splits) == 0 {
		return Result{}, fmt.Errorf("%w: none of the parts could be learned from; the examples may be too few or too alike", ErrBadTable)
	}
	return Result{Spec: arch.Resolve(t.Arch, l.Spec), Features: l.Features, Columns: l.Columns,
		Report: &store.Report{Kind: "study", Examples: len(test.rows), Study: &out}}, nil
}

// subset is e with only rows, taught in batches of the same size.
func subset(e *examples, rows []int) *examples {
	return &examples{rows: rows, shape: e.shape, input: e.input, cls: e.cls, num: e.num, batch: max(1, min(e.batch, len(rows))), seed: e.seed}
}

// sample is e, or at most n of its rows picked evenly, for scoring.
func sample(e *examples, n int) *examples {
	if len(e.rows) <= n {
		return subset(e, e.rows)
	}
	rows := make([]int, n)
	for i := range rows {
		rows[i] = e.rows[i*len(e.rows)/n]
	}
	return subset(e, rows)
}
