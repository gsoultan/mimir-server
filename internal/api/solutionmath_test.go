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
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/store"
)

func TestSolutionMath(t *testing.T) {
	cells := map[string]string{"café": "2", "price": "10", "Will it fail? confidence": "0.9", "qty": "x"}
	get := func(c string) string { return cells[c] }
	for src, want := range map[string]float64{
		"price * 2":                          20,
		"[Will it fail? confidence] × price": 9,
		"[café] + 1":                         3,
		"-(price - 4) / 2 + 1":               -2,
		"price * 50%":                        5,
	} {
		n, err := parseMath(src)
		if err != nil {
			t.Fatalf("%s: %v", src, err)
		}
		if got, ok := n.eval(get); !ok || got != want {
			t.Fatalf("%s = %v %v, want %v", src, got, ok, want)
		}
	}
	for _, src := range []string{"qty * 2", "price / 0"} {
		n, _ := parseMath(src)
		if _, ok := n.eval(get); ok {
			t.Fatalf("%s should give no number", src)
		}
	}
	for _, src := range []string{"", "price *", "(price", "[price", "price ; drop", "os.Exit(1)"} {
		if _, err := parseMath(src); err == nil {
			t.Fatalf("%q should be refused", src)
		}
	}
	for v, want := range map[float64]string{1364.66110006: "1364.66", 0.81153: "0.8115", 20: "20", -0.00001: "0"} {
		if got := roundCell(v); got != want {
			t.Fatalf("roundCell(%v) = %s, want %s", v, got, want)
		}
	}
	c, err := newCombiner(store.SolutionCombine{Name: "Do next", Rules: []store.SolutionRule{
		{Label: "Stop now", Column: "Will it fail? confidence", Op: "over", Value: "80%"},
		{Label: "Check", Column: "qty", Op: "equal", Value: "X"},
	}, Otherwise: "Keep running"}, []string{"price", "Will it fail? confidence", "qty"}, nil)
	if err != nil {
		t.Fatal(err)
	}
	if got := c.work(get); got != "Stop now" {
		t.Fatalf("rules gave %q", got)
	}
	cells["Will it fail? confidence"] = "0.2"
	if got := c.work(get); got != "Check" {
		t.Fatalf("rules gave %q", got)
	}
	cells["qty"] = "1"
	if got := c.work(get); got != "Keep running" {
		t.Fatalf("rules gave %q", got)
	}
	not, err := newCombiner(store.SolutionCombine{Name: "Odd", Rules: []store.SolutionRule{
		{Label: "Not one", Column: "qty", Op: "not", Value: "1"},
	}, Otherwise: "One"}, []string{"qty"}, nil)
	if err != nil {
		t.Fatal(err)
	}
	if got := not.work(get); got != "One" {
		t.Fatalf("not rule gave %q for 1", got)
	}
	cells["qty"] = "2"
	if got := not.work(get); got != "Not one" {
		t.Fatalf("not rule gave %q for 2", got)
	}
	if _, err := newCombiner(store.SolutionCombine{Name: "X", Math: "missing + 1"}, []string{"price"}, nil); err == nil {
		t.Fatal("a missing column should be refused")
	}
}

// Math over an answer's reasons is refused, pointing to the answer's
// number instead of coming out empty for every row.
func TestMathRefusesAnswerWords(t *testing.T) {
	known := []string{"customer", "will they order?", "will they order? why"}
	words := map[string]string{"will they order? why": "will they order?"}
	_, err := newCombiner(store.SolutionCombine{Name: "likely", Math: "[will they order? why] * 100"}, known, words)
	if err == nil || !strings.Contains(err.Error(), "Use will they order? for the answer's number") {
		t.Fatalf("got %v", err)
	}
	if _, err := newCombiner(store.SolutionCombine{Name: "likely", Math: "[will they order?] * 100"}, known, words); err != nil {
		t.Fatal(err)
	}
	if _, err := newCombiner(store.SolutionCombine{Name: "likely", Rules: []store.SolutionRule{{Match: "all", When: []store.SolutionCondition{{Column: "customer", Op: "not_empty"}}, Math: "[Will They Order? Why] + 1"}}}, known, words); err == nil {
		t.Fatal("a rule's math over the reasons should be refused too")
	}
}
