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

package runtime

import (
	"context"
	"fmt"
	"math"

	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/tree"
)

// A tree model answers far faster walking its trees on the CPU, as
// tree.Model.Predict does, than through tree.Module's tensor operations:
// 5 to 28 times faster, for one question or many. So a built model that
// is a tree.Module is turned into a tree.Model once, when it loads, and
// answers with that, the same numbers Forward gives.

// treeRunner answers questions with the trees of a tree.Module.
type treeRunner struct {
	link    tree.Link
	classes int
	sums    *tree.Model // the trees, with an Identity link: Predict gives their sums
}

// newTreeRunner returns a runner for mod, or nil when mod is not a tree
// model or its trees cannot be read.
func newTreeRunner(mod nn.Module) *treeRunner {
	tm, ok := mod.(*tree.Module)
	if !ok {
		return nil
	}
	m, err := tm.Model()
	if err != nil {
		return nil
	}
	if m.Features <= 0 {
		return nil
	}
	sums := *m
	sums.Link = tree.Identity
	return &treeRunner{link: m.Link, classes: m.Classes, sums: &sums}
}

// run computes the outputs of n inputs, x, as a batcher does: what the
// module's Forward answers for each.
func (t *treeRunner) run(ctx context.Context, x []float32, n int) ([][]float32, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	if n < 1 || len(x) != n*t.sums.Features {
		return nil, fmt.Errorf("%w: %d numbers for %d rows of %d features", tensor.ErrShape, len(x), n, t.sums.Features)
	}
	raw := t.sums.Predict(x)
	return split(t.answer(raw, n), n), nil
}

// answer turns raw, n rows of tree sums, into Forward's answer.
func (t *treeRunner) answer(raw []float32, n int) []float32 {
	switch {
	case t.link == tree.Sigmoid:
		// Logits 0 and the log-odds have the sigmoid's probabilities.
		out := make([]float32, 2*n)
		for i, v := range raw {
			out[2*i+1] = v
		}
		return out
	case t.link == tree.Isolation:
		for i, v := range raw {
			raw[i] = float32(math.Exp2(-float64(v)))
		}
	case t.link == tree.Exp:
		for i, v := range raw {
			raw[i] = float32(math.Exp(float64(v)))
		}
	case t.link == tree.Identity && t.classes > 0:
		// A forest averages probabilities: their logs are logits.
		for i, v := range raw {
			raw[i] = float32(math.Log(float64(max(v, math.SmallestNonzeroFloat32))))
		}
	}
	return raw
}
