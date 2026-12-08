// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial

package arch

import "testing"

func codes(rs []Reason) map[string]bool {
	m := map[string]bool{}
	for _, r := range rs {
		m[r.Code] = true
	}
	return m
}

func TestRecommend(t *testing.T) {
	big := TableProfile{Rows: 20_000, Inputs: 12, Categories: 5, Numbers: 7, Labels: 2, Rare: 0.12, RareLabel: "leaves", Empty: 0.05}
	for _, tc := range []struct {
		name string
		p    TableProfile
		goal Goal
		want string
	}{
		{"a big table", big, GoalBest, "boost"},
		{"few rows", TableProfile{Rows: 300, Inputs: 12, Labels: 2}, GoalBest, "forest"},
		{"a tiny table", TableProfile{Rows: 100, Inputs: 4, Labels: 2}, GoalBest, "linear"},
		{"easy to explain", big, GoalExplain, "linear"},
		{"small and fast", big, GoalSmall, "linear"},
	} {
		t.Run(tc.name, func(t *testing.T) {
			got := Recommend(tc.p, tc.goal)
			if len(got) == 0 || got[0].Family != tc.want {
				t.Fatalf("recommended %+v, want %s", got, tc.want)
			}
		})
	}
	got := Recommend(big, GoalBest)
	if c := codes(got[0].Reasons); !c["boost_usual"] || !c["categories_trees"] || !c["empty_trees"] || !c["rare_answer"] {
		t.Errorf("boosted trees' reasons %+v", got[0].Reasons)
	}
	for _, k := range got {
		if k.Family == "svm" && !k.Poor {
			t.Errorf("an SVM on 20,000 rows isn't marked a poor fit")
		}
	}
	// A number answer has no naive Bayes, and its kinds answer numbers.
	for _, k := range Recommend(TableProfile{Rows: 2000, Inputs: 3, Number: true}, GoalBest) {
		if k.Family == "bayes" || k.Arch[:7] != "number-" {
			t.Errorf("number kind %+v", k)
		}
	}
}
