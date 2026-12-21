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
	"testing"

	"github.com/gsoultan/mimir-server/internal/store"
)

// A row an app sends alone is never in the top 20% or above the average
// of a list of one, so the per row API leaves out only keep steps that
// don't compare with the whole list.
func TestWithoutListKeeps(t *testing.T) {
	known := []string{"customer_id", "chance"}
	mk := func(c store.SolutionCombine) combiner {
		t.Helper()
		cb, err := newCombiner(c, known, nil)
		if err != nil {
			t.Fatal(err)
		}
		return cb
	}
	top := mk(store.SolutionCombine{Kind: "keep", When: []store.SolutionCondition{{Column: "chance", Op: "top", Value: "20"}}})
	over := mk(store.SolutionCombine{Kind: "keep", When: []store.SolutionCondition{{Column: "chance", Op: "over", Value: "0.5"}}})
	if !top.listWide() || over.listWide() {
		t.Fatalf("list-wide: top %v, over %v", top.listWide(), over.listWide())
	}
	p := solutionPlan{combines: []combiner{over, top}, split: 1}.withoutListKeeps()
	if len(p.combines) != 1 || p.combines[0].listWide() || p.split != 1 {
		t.Fatalf("kept %d steps, split %d", len(p.combines), p.split)
	}
}
