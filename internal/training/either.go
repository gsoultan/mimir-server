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
	"math"
	"time"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
)

// hasRival says t's model type is a Learner with a network to try beside
// it (arch.Architecture.Rival), and that both can be compared: rows are
// kept aside, one machine teaches it, and no rule holds the answer to a
// direction, which a network can't promise.
func hasRival(t Task, l Loaded) bool {
	return t.Arch.Rival != nil && l.Test != nil && !t.grouped() && t.Settings.Rules == ""
}

// fitEither teaches t's Learner and its Rival on the same rows and
// returns the one with the lower loss on the rows kept aside, with the
// task that made it. Its report says how both did.
func fitEither(ctx context.Context, t Task, l Loaded, progress Progress) (Result, Task, error) {
	// Each takes half of the run's one pass, as progress shows it.
	half := func(from int) Progress {
		return func(epoch, step, steps int, _ []store.Epoch) {
			steps = max(steps, 1)
			passes := 1
			if from > 0 {
				passes = networkEpochs(t.Settings)
			}
			all := passes * steps
			progress(0, from*all+min(epoch*steps+step, all), 2*all, nil)
		}
	}
	start := time.Now()
	trees, err := fitLoaded(ctx, t, l, half(0), nil)
	if err != nil {
		return trees, t, err
	}
	treesTook := time.Since(start)

	rt := t
	rt.Arch = *t.Arch.Rival
	rt.Settings.Epochs = networkEpochs(t.Settings)
	// It learns from scratch each time, beside trees that do too.
	rt.History, rt.CheckpointDir = nil, ""
	rt.BaseWeights, rt.BaseLabels, rt.BaseFeatures = nil, nil, nil
	start = time.Now()
	net, err := fitLoaded(ctx, rt, l, half(1), nil)
	if ctx.Err() != nil {
		return Result{}, t, context.Cause(ctx)
	}
	netTook := time.Since(start)

	treesLoss, netLoss := heldOutLoss(trees), math.Inf(1)
	if err == nil {
		netLoss = heldOutLoss(net)
	}
	won, by := trees, t
	kind := "boost"
	if netLoss < treesLoss {
		won, by, kind = net, rt, "network"
		won.History = []store.Epoch{bestPass(net.History, netTook)}
	}
	if won.Report != nil {
		won.Report.Method = methodOfEither(kind, t.Arch.Answers() == arch.Number, trees, net, treesLoss, netLoss, treesTook, netTook)
	}
	progress(1, 0, 1, won.History)
	return won, by, nil
}

// networkEpochs is how many passes a Rival takes: those asked for, or
// the usual for a table when the run is set up for a Learner's one.
func networkEpochs(s store.Settings) int {
	if s.Epochs > 1 {
		return s.Epochs
	}
	return TableDefaults.Epochs
}

// heldOutLoss is a model's lowest loss on the rows kept aside, which is
// that of the pass kept; infinite when it has none.
func heldOutLoss(r Result) float64 {
	best := math.Inf(1)
	for _, e := range r.History {
		if e.ValLoss < best { // false for NaN
			best = e.ValLoss
		}
	}
	return best
}

// bestPass is the pass of a network that was kept, as the one pass of a
// run that took took.
func bestPass(history []store.Epoch, took time.Duration) store.Epoch {
	var best store.Epoch
	for i, e := range history {
		if i == 0 || e.ValLoss <= best.ValLoss {
			best = e
		}
	}
	best.Epoch, best.Millis = 1, took.Milliseconds()
	return best
}

// methodOfEither says how the trees and the network did, the better one
// first.
func methodOfEither(kept string, number bool, trees, net Result, treesLoss, netLoss float64, treesTook, netTook time.Duration) *store.Method {
	m := &store.Method{Kind: kept, Metric: "log loss"}
	if number {
		m.Metric = "rmse"
	}
	trial := func(kind string, r Result, loss float64, took time.Duration) store.MethodTrial {
		mt := store.MethodTrial{Kind: kind, Millis: took.Milliseconds()}
		if math.IsInf(loss, 0) || r.Report == nil {
			mt.Failed = true
			return mt
		}
		mt.Score, mt.Plain = loss, r.Report.Accuracy
		if number {
			mt.Score, mt.Plain = r.Report.RMSE, r.Report.R2
		}
		return mt
	}
	m.Trials = []store.MethodTrial{trial("boost", trees, treesLoss, treesTook), trial("network", net, netLoss, netTook)}
	if kept == "network" {
		m.Trials[0], m.Trials[1] = m.Trials[1], m.Trials[0]
	}
	return m
}
