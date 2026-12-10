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

package api

import (
	"sync"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// stepChecks counts, while a try answers its rows, what each step did:
// how many rows each rule held for, how many a keep step kept, how many
// and how many rows math couldn't work out. (The first row's answers are
// in the try's rows.) The builder
// shows them next to each step, so a rule that never holds, or always
// does, is plain to see. A nil *stepChecks counts nothing.
type stepChecks struct {
	mu    sync.Mutex
	asks  []int
	seen  []int
	rules [][]int
	kept  []int
	empty []int
}

func newStepChecks(p solutionPlan) *stepChecks {
	c := &stepChecks{
		asks: make([]int, len(p.questions)), seen: make([]int, len(p.combines)), rules: make([][]int, len(p.combines)),
		kept: make([]int, len(p.combines)), empty: make([]int, len(p.combines)),
	}
	for i, cb := range p.combines {
		c.rules[i] = make([]int, len(cb.rules)+1)
	}
	return c
}

func (c *stepChecks) asked(q int) {
	if c == nil {
		return
	}
	c.mu.Lock()
	c.asks[q]++
	c.mu.Unlock()
}

func (c *stepChecks) worked(i, rule int, keep bool, cell string) {
	if c == nil {
		return
	}
	c.mu.Lock()
	defer c.mu.Unlock()
	c.seen[i]++
	if rule >= 0 && rule < len(c.rules[i]) {
		c.rules[i][rule]++
	}
	if keep {
		c.kept[i]++
	}
	if cell == "" {
		c.empty[i]++
	}
}

// proto is the counts for a try's answer.
func (c *stepChecks) proto(p solutionPlan) []*mimirv1.SolutionStepCheck {
	c.mu.Lock()
	defer c.mu.Unlock()
	var out []*mimirv1.SolutionStepCheck
	for i, q := range p.questions {
		out = append(out, &mimirv1.SolutionStepCheck{Kind: "question", Name: q.label, Rows: int32(c.asks[i])})
	}
	for i, cb := range p.combines {
		sc := &mimirv1.SolutionStepCheck{Name: cb.name, Rows: int32(c.seen[i])}
		switch {
		case cb.keep != nil:
			sc.Kind, sc.Kept = "keep", int32(c.kept[i])
		case cb.math != nil:
			sc.Kind, sc.Empty = "math", int32(c.empty[i])
		default:
			sc.Kind, sc.Empty = "decision", int32(c.empty[i])
			for _, n := range c.rules[i] {
				sc.Rules = append(sc.Rules, int32(n))
			}
		}
		out = append(out, sc)
	}
	return out
}
