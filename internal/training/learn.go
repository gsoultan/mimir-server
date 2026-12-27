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
	"encoding/csv"
	"errors"
	"fmt"
	"io"
	"strings"
	"time"

	"github.com/gsoultan/mimir/io/mim"
	"github.com/gsoultan/mimir/metrics"
	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/nn/loss"
	"github.com/gsoultan/mimir/tabular"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/train"
	"github.com/gsoultan/mimir/tree"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
)

// learn fits a Learner architecture's model to the whole training table at
// once, then scores it as Fit scores a network, as one epoch.
// passed, when set, is told the model once it has learned, as Fit tells
// it after each pass.
func learn(ctx context.Context, t Task, l Loaded, spec arch.Spec, progress Progress, passed func(model nn.Module, epoch int) error) (Result, error) {
	// A member of a group learns from its share of the rows; the models
	// of all the shares then become one. Member 0 also scores what was
	// learned on its share, a random one, rather than on every row.
	rows, in := l.Train, arch.Inputs{Columns: l.Columns}
	if t.learnsInParts() {
		rows, in.Parts = partOf(l.Train, t.Group.Rank(), t.Group.Size()), t.Group.Size()
		if t.learnsShared() {
			in.Group = &treeGroup{g: t.Group}
		}
	}
	d, err := collect(ctx, rows)
	if err != nil {
		return Result{}, err
	}
	classes := 0
	if t.Arch.Task() == tabular.Classification {
		classes = max(len(spec.Labels), 2)
	}
	start, last := time.Now(), time.Time{}
	progress(0, 0, 1, nil)
	tick := func(done, total int) {
		if time.Since(last) > time.Second {
			last = time.Now()
			progress(0, done, total, nil)
		}
	}
	var mod nn.Module
	var shape string
	if fit := t.Arch.Learner.FitColumns; fit != nil {
		if in.Rules, err = arch.ParseRules(t.Settings.Rules); err != nil {
			return Result{}, err
		}
		mod, shape, err = fit(ctx, d, t.Arch.Task(), classes, in, tick)
	} else {
		mod, shape, err = t.Arch.Learner.Fit(ctx, d, t.Arch.Task(), classes, tick)
	}
	if err != nil {
		if ge := (groupError{}); errors.As(err, &ge) {
			return Result{}, ge.err // the group failed, not the table
		}
		if ctx.Err() != nil {
			return Result{}, context.Cause(ctx)
		}
		return Result{}, fmt.Errorf("%w: %v", ErrBadTable, err)
	}
	switch {
	case t.learnsShared():
		// Every member grew the whole model; member 0 scores it and hands
		// it back.
		if t.Group.Rank() != 0 {
			return Result{Spec: spec, Features: l.Features, Columns: l.Columns}, nil
		}
	case t.learnsInParts():
		if mod, shape, err = mergeParts(ctx, t, mod, shape, d.Rows()); err != nil {
			return Result{}, err
		}
		if mod == nil {
			// Member 0 scores the model of all the parts and hands it back.
			return Result{Spec: spec, Features: l.Features, Columns: l.Columns}, nil
		}
	}
	lossFn, scores := loss.Func(loss.CrossEntropy), []func() metrics.Metric{metrics.Accuracy}
	if t.Arch.Answers() == arch.Number {
		lossFn, scores = numberLoss(spec.TargetStd), numberScores(spec.TargetStd)
	}
	ep := store.Epoch{Epoch: 1, Millis: time.Since(start).Milliseconds()}
	if passed != nil {
		if err := passed(mod, 1); err != nil {
			return Result{}, err
		}
	}
	// Scored by walking the trees here when it is a tree model: far
	// faster than its tensor steps for deep trees, with the same answers.
	run := scoring(mod)
	if m, err := train.Evaluate(ctx, run, rows, lossFn); err == nil {
		ep.Loss = m["val_loss"]
	}
	// Nothing held out: score on what it learned from, as Fit does.
	scored := l.Test
	if scored == nil {
		scored = realOnly(rows)
	}
	m, err := train.Evaluate(ctx, run, scored, lossFn, scores...)
	if err != nil {
		return Result{}, err
	}
	if l.Test != nil {
		ep.ValLoss = m["val_loss"]
	}
	ep.Accuracy, ep.MAE = m["accuracy"], m["mae"]
	history := []store.Epoch{ep}
	progress(1, 0, 1, history)

	// The report, as Fit makes one: the run page explains the scores
	// from it. One that can't be made leaves the run without one.
	report, err := Score(ctx, run, scored, t.Arch, spec.Labels)
	if err == nil {
		report.OnTraining = l.Test == nil
		report.Made, report.Copies = l.Made, l.Copies
		report.TaughtRows, report.HeldBack = rowsTaught(l, t.Arch)
		if t.learnsInParts() {
			report.Parts = t.Group.Size()
		}
		if len(report.Curves) > 0 {
			report.Learned = labelCounts(l.Train, len(spec.Labels))
		}
		ScoreTaught(ctx, report, run, realOnly(rows), t.Arch, spec.Labels)
		report.Method = MethodOf(shape)
		real := d
		if l.Made > 0 {
			if r, err := collect(ctx, realOnly(rows)); err == nil {
				real = r
			}
		}
		var kept int
		if l.Test != nil {
			kept = setRows(l.Test)
		}
		report.Story = Story(ctx, real, t.Arch.Answers() == arch.Number, l.Columns, spec.Labels, kept, l.HeldOutBy, t.Arch.Name, shape, mod)
		if report.Story != nil && t.learnsInParts() {
			// The story's sums come from member 0's share, a random one;
			// it learned from every member's.
			report.Story.Rows = setRows(realOnly(l.Train))
		}
	} else if ctx.Err() != nil {
		return Result{}, context.Cause(ctx)
	}

	var buf bytes.Buffer
	if err := mim.Save(ctx, &buf, mod, &mim.SaveOptions{Metadata: map[string]any{arch.ShapeKey: shape}}); err != nil {
		return Result{}, fmt.Errorf("couldn't save the model: %w", err)
	}
	if report != nil {
		report.SizeBytes = int64(buf.Len())
	}
	return Result{Weights: buf.Bytes(), History: history, Spec: spec, Features: l.Features, Columns: l.Columns, Report: report}, nil
}

// scoring returns what answers for mod while it is scored: a tree
// model's trees themselves, else mod.
func scoring(mod nn.Module) nn.Module {
	if tm, ok := mod.(*tree.Module); ok {
		if m, err := tm.Model(); err == nil {
			return m.Walker()
		}
	}
	return mod
}

// collect reads every batch of s into one table.
func collect(ctx context.Context, s Set) (tabular.Data, error) {
	var d tabular.Data
	for b, err := range s.All(ctx) {
		if err != nil {
			return d, err
		}
		x, err := b.X.Data[float32](ctx)
		if err != nil {
			return d, err
		}
		shape := b.X.Shape()
		d.Features = len(x) / max(shape[0], 1)
		if d.X == nil {
			// Room for every row at once: growing as it goes would hold
			// the table twice over at the end.
			n := max(setRows(s), shape[0])
			d.X, d.Y = make([]float32, 0, n*d.Features), make([]float32, 0, n)
		}
		d.X = append(d.X, x...)
		if b.Y.DType() == tensor.Int32 {
			y, err := b.Y.Data[int32](ctx)
			if err != nil {
				return d, err
			}
			for _, v := range y {
				d.Y = append(d.Y, float32(v))
			}
			continue
		}
		y, err := b.Y.Data[float32](ctx)
		if err != nil {
			return d, err
		}
		d.Y = append(d.Y, y...)
	}
	return d, nil
}

// learnCells fits a Learner that reads a table's cells themselves.
// teachFile builds a File architecture's model from scratch from a
// table, by its Teach: the result's weights are the whole Mimir Model
// file.
func teachFile(ctx context.Context, t Task, progress Progress) (Result, error) {
	if t.Source.Kind != store.DatasetTable {
		return Result{}, fmt.Errorf("%w: %s learns from a table; upload a CSV", ErrBadTable, t.Arch.Title)
	}
	c, err := readCells(t.Source)
	if err != nil {
		return Result{}, err
	}
	start, last := time.Now(), time.Time{}
	progress(0, 0, 1, nil)
	got, err := t.Arch.Teach(ctx, c, func(done, total int) {
		if time.Since(last) > time.Second || done == total {
			last = time.Now()
			progress(0, done, total, nil)
		}
	})
	if err != nil {
		if ctx.Err() != nil {
			return Result{}, ctx.Err()
		}
		return Result{}, fmt.Errorf("%w: %v", ErrBadTable, err)
	}
	history := []store.Epoch{{Epoch: 1, Millis: time.Since(start).Milliseconds(), Accuracy: got.Accuracy}}
	progress(1, 0, 1, history)
	return Result{Weights: got.File, History: history}, nil
}

func learnCells(ctx context.Context, t Task, progress Progress) (Result, error) {
	if t.Source.Kind != store.DatasetTable {
		return Result{}, fmt.Errorf("%w: %s learns from a table; upload a CSV", ErrBadTable, t.Arch.Title)
	}
	c, err := readCells(t.Source)
	if err != nil {
		return Result{}, err
	}
	c.Also = arch.ParseAlso(t.Settings.Also)
	c.Groups = t.Settings.Groups
	c.DaysOff = cellsDaysOff(t.Settings.DaysOff)
	start, last := time.Now(), time.Time{}
	progress(0, 0, 1, nil)
	got, err := t.Arch.Learner.Cells(ctx, c, func(done, total int) {
		if time.Since(last) > time.Second {
			last = time.Now()
			progress(0, done, total, nil)
		}
	})
	if err != nil {
		if ctx.Err() != nil {
			return Result{}, ctx.Err()
		}
		return Result{}, fmt.Errorf("%w: %v", ErrBadTable, err)
	}
	history := []store.Epoch{{Epoch: 1, Millis: time.Since(start).Milliseconds(), Accuracy: got.Accuracy, MAE: got.MAE}}
	progress(1, 0, 1, history)
	var buf bytes.Buffer
	if err := mim.Save(ctx, &buf, got.Module, &mim.SaveOptions{Metadata: map[string]any{arch.ShapeKey: got.Shape}}); err != nil {
		return Result{}, fmt.Errorf("couldn't save the model: %w", err)
	}
	for i, c := range got.Columns {
		for _, was := range t.Source.Columns {
			if was.Name == c.Name {
				got.Columns[i].Reads = was.Reads
			}
		}
	}
	features := schema.Features(got.Columns)
	var report *store.Report
	if p := got.Plan; p != nil {
		report = &store.Report{
			Kind: "plan", Examples: p.Journeys, SizeBytes: int64(buf.Len()),
			PlanLogged: p.Logged, PlanValue: p.Plan, PlanLow: p.Low, PlanHigh: p.High,
			PlanEffective: p.Effective, PlanAgrees: p.Agrees, PlanSteps: p.Steps,
		}
	} else if got.Grouping != nil {
		// A grouping has no answers to score; its report says how the
		// groups came out, for the run's pictures.
		report = &store.Report{Kind: "groups", Examples: got.Grouping.Rows, OnTraining: true, SizeBytes: int64(buf.Len()), Groups: got.Grouping}
	}
	if m := got.Map; m != nil {
		report = &store.Report{Kind: "map", Examples: len(c.Rows), OnTraining: true, SizeBytes: int64(buf.Len()), Across: m.Across, Up: m.Up, Tag: m.Tag, Shown: m.Shown}
		for _, s := range m.Spots {
			report.Spots = append(report.Spots, store.Spot{X: s.X, Y: s.Y, Tag: s.Tag})
		}
	}
	return Result{
		Weights: buf.Bytes(), History: history, Features: features, Columns: got.Columns,
		Spec: arch.Spec{InputShape: []int{len(features)}, Labels: got.Labels}, Report: report,
	}, nil
}

// readCells reads a source's CSV as text.
func readCells(src Source) (arch.Cells, error) {
	cr := csv.NewReader(bytes.NewReader(src.CSV))
	cr.TrimLeadingSpace = true
	header, err := cr.Read()
	if err != nil {
		return arch.Cells{}, fmt.Errorf("%w: the first row must name the columns", ErrBadTable)
	}
	for i := range header {
		header[i] = strings.TrimSpace(strings.TrimPrefix(header[i], "\ufeff"))
	}
	c := arch.Cells{Header: header, Target: src.Target, Kinds: src.Hints()}
	if c.Target == "" {
		c.Target = header[len(header)-1]
	}
	for line := 2; ; line++ {
		rec, err := cr.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return arch.Cells{}, fmt.Errorf("%w: line %d: %v", ErrBadTable, line, err)
		}
		if len(c.Rows) == MaxRows {
			return arch.Cells{}, fmt.Errorf("%w: at most %d rows", ErrBadTable, MaxRows)
		}
		c.Rows = append(c.Rows, rec)
	}
	if len(c.Rows) < MinRows {
		return arch.Cells{}, fmt.Errorf("%w: at least %d rows are needed to learn anything", ErrBadTable, MinRows)
	}
	return c, nil
}

// cellsDaysOff converts a run's days off for a Learner; a bad date is
// left out, as it was checked when the run was made.
func cellsDaysOff(ds []store.DayOff) []arch.DayOff {
	var out []arch.DayOff
	for _, d := range ds {
		first, err := time.Parse(time.DateOnly, d.Date)
		if err != nil {
			continue
		}
		last := first
		if d.End != "" {
			if e, err := time.Parse(time.DateOnly, d.End); err == nil && !e.Before(first) {
				last = e
			}
		}
		out = append(out, arch.DayOff{First: first, Last: last, Name: d.Name})
	}
	return out
}

// rowsTaught counts the real rows in the share l learns from, and those
// of them a model of type a keeps back to know when to stop.
func rowsTaught(l Loaded, a arch.Architecture) (taught, heldBack int) {
	if l.Train == nil {
		return 0, 0
	}
	return setRows(realOnly(l.Train)), a.Learner.HeldBack(setRows(l.Train))
}
