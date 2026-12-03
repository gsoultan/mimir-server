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

// Package exam has a version of a table model answer the test questions
// its people saved, and says how many it got right: what decides whether
// a version keep-learning makes may go live.
package exam

import (
	"context"
	"fmt"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/ask"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// Asker runs one question, encoded as the version reads it.
type Asker func(ctx context.Context, input []float32) (runtime.Result, error)

// Result is how a version answered one test question.
type Result struct {
	QuestionID string
	Label      string
	Value      float64
	Right      bool
	// Err says why it couldn't answer; Right is false then.
	Err string
}

// Score is how a version did on a model's test questions.
type Score struct {
	Right, Total int
	Results      []Result
}

// Fewer reports whether s got fewer questions right than was.
func (s Score) Fewer(was Score) bool { return s.Right < was.Right }

// Supported says why model m can't have known answers or test
// questions, or "" when it can: they are for models asked by column name
// that pick an answer or give a number.
func Supported(m store.Model, a arch.Architecture) string {
	switch {
	case a.Answers() != arch.Class && a.Answers() != arch.Number:
		return "Known answers and test questions are for models that pick an answer or give a number."
	case len(m.Columns) == 0:
		return "Known answers and test questions are for models asked by column name, such as models taught from a table."
	}
	return ""
}

// Labels returns the labels m picks from, as it answers.
func Labels(m store.Model, a arch.Architecture) []string {
	return arch.Resolve(a, arch.Spec{InputShape: m.InputShape, Labels: m.Labels}).Labels
}

// Take has version m, whose weights ask runs, answer qs. cutoff is the
// model's cut-off, for a yes/no model that answers by one.
func Take(ctx context.Context, a arch.Architecture, m store.Model, cutoff runtime.Cutoff, qs []store.TestQuestion, run Asker) Score {
	spec := arch.Resolve(a, arch.Spec{InputShape: m.InputShape, Labels: m.Labels})
	number := a.Answers() == arch.Number
	if a.Answers() != arch.Class || !cutoff.Fits(spec.Labels) {
		cutoff = runtime.Cutoff{}
	}
	s := Score{Total: len(qs), Results: make([]Result, 0, len(qs))}
	for _, q := range qs {
		res := Result{QuestionID: q.ID}
		input, err := ask.Encode(a, m.Columns, m.Features, q.Fields, nil, nil)
		if err == nil {
			var r runtime.Result
			if r, err = run(ctx, input); err == nil {
				got := store.Answer{Number: number}
				if number {
					if len(r.Output) > 0 {
						got.Value = float64(r.Output[0])
					}
				} else if top := r.TopWith(spec.Labels, 1, cutoff); len(top) > 0 {
					got.Label = top[0].Label
				}
				res.Label, res.Value = got.Label, got.Value
				res.Right = got.Judge(q.Label, q.Value)
			}
		}
		if err != nil {
			if ctx.Err() != nil {
				res.Err = "It was stopped before it answered."
			} else {
				res.Err = fmt.Sprintf("It couldn't answer: %v", err)
			}
		}
		if res.Right {
			s.Right++
		}
		s.Results = append(s.Results, res)
	}
	return s
}

// FromWeights returns an Asker for version m of architecture a with these
// weights, which aren't in any cache: one made for the exam, whose model
// close frees.
func FromWeights(a arch.Architecture, m store.Model, weights []byte) (run Asker, close func()) {
	c := runtime.NewCache(0)
	spec := arch.Resolve(a, arch.Spec{InputShape: m.InputShape, Labels: m.Labels})
	load := runtime.InMemory(func() ([]byte, error) { return weights, nil })
	run = func(ctx context.Context, input []float32) (runtime.Result, error) {
		return c.Predict(ctx, "exam", "exam", a, spec, load, input)
	}
	return run, func() { c.Forget("exam") }
}
