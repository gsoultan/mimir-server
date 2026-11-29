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

import "testing"

func TestTopWith(t *testing.T) {
	labels := []string{"stays", "leaves"}
	first := func(p float32, c Cutoff, k int) []Guess {
		return Result{Probability: []float32{1 - p, p}}.TopWith(labels, k, c)
	}
	at30 := Cutoff{Label: "leaves", Percent: 30}
	cases := []struct {
		name string
		p    float32 // chance of leaves
		c    Cutoff
		want string
	}{
		{"below the cut-off", 0.29, at30, "stays"},
		{"at the cut-off", 0.30, at30, "leaves"},
		{"above it but not the likelier", 0.45, at30, "leaves"},
		{"the likelier anyway", 0.9, at30, "leaves"},
		{"a high cut-off holds back the likelier", 0.8, Cutoff{Label: "leaves", Percent: 85}, "stays"},
		{"a cut-off on the other label", 0.6, Cutoff{Label: "stays", Percent: 35}, "stays"},
		{"off", 0.45, Cutoff{}, "stays"},
		{"0 is off", 0.45, Cutoff{Label: "leaves"}, "stays"},
		{"100 is off", 0.45, Cutoff{Label: "leaves", Percent: 100}, "stays"},
		{"a label it doesn't answer", 0.45, Cutoff{Label: "maybe", Percent: 10}, "stays"},
		{"certain", 1, Cutoff{Label: "leaves", Percent: 99}, "leaves"},
		{"never", 0, Cutoff{Label: "leaves", Percent: 1}, "stays"},
	}
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {
			gs := first(tc.p, tc.c, 3)
			if len(gs) != 2 || gs[0].Label != tc.want {
				t.Fatalf("got %+v, want %s first", gs, tc.want)
			}
			// Each guess keeps its own chance.
			for _, g := range gs {
				if want := map[string]float32{"stays": 1 - tc.p, "leaves": tc.p}[g.Label]; g.Probability != want {
					t.Errorf("%s has %v, want %v", g.Label, g.Probability, want)
				}
			}
		})
	}
	if gs := first(0.45, at30, 1); len(gs) != 1 || gs[0].Label != "leaves" {
		t.Errorf("top 1: got %+v", gs)
	}
	// More than two answers: the cut-off doesn't apply.
	three := Result{Probability: []float32{0.5, 0.3, 0.2}}
	if gs := three.TopWith([]string{"a", "b", "c"}, 3, Cutoff{Label: "c", Percent: 10}); gs[0].Label != "a" {
		t.Errorf("three labels: got %+v", gs)
	}
}

func TestCutoffSaysLikeTheReport(t *testing.T) {
	// The report counts a chance in whole 1% steps; 0.2999 is step 29.
	c := Cutoff{Label: "x", Percent: 30}
	if c.Says(0.2999) || !c.Says(0.3001) || !c.Says(1) {
		t.Error("Says disagrees with the report's steps")
	}
}
