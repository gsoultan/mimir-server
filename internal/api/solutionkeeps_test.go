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

// The per row API answers every row it is sent: keep steps don't leave
// a row out, and leftOut says when a whole run would.
func TestForRows(t *testing.T) {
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
	double := mk(store.SolutionCombine{Name: "twice", Math: "chance * 2"})
	if !top.listWide() || over.listWide() {
		t.Fatalf("list-wide: top %v, over %v", top.listWide(), over.listWide())
	}
	full := solutionPlan{header: []string{"customer_id"}, combines: []combiner{over, double, top}, split: 2}
	full.at = map[string]int{"customer_id": 0, "chance": 1}
	p := full.forRows()
	if len(p.combines) != 1 || p.split != 1 || len(full.combines) != 3 {
		t.Fatalf("kept %d steps, split %d", len(p.combines), p.split)
	}
	if why := full.leftOut([]string{"A", "0.2", "0.4", ""}); why == "" {
		t.Fatal("a row under the limit: no reason given")
	}
	if why := full.leftOut([]string{"B", "0.9", "1.8", ""}); why != "" {
		t.Fatalf("a row over the limit: %s", why)
	}
}
