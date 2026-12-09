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
	"context"
	"log/slog"
	"slices"
	"testing"
	"time"

	"github.com/gsoultan/mimir-server/internal/store"
)

func TestParseNumber(t *testing.T) {
	for in, want := range map[string]float64{
		"1,000,000": 1e6, "1.000.000": 1e6, "1,5": 1.5, "2.5": 2.5, "30%": 0.3, "1 billion": 1e9,
		"2 juta": 2e6, "1.5 million": 1.5e6, "1B": 1e9, "1.234,5": 1234.5, "1,234.5": 1234.5, "-3": -3, "100 rb": 1e5,
	} {
		if got, ok := parseNumber(in); !ok || got != want {
			t.Errorf("parseNumber(%q) = %v %v, want %v", in, got, ok, want)
		}
	}
	for _, in := range []string{"", "abc", "2026-01-02", "1 apple"} {
		if _, ok := parseNumber(in); ok {
			t.Errorf("parseNumber(%q) should fail", in)
		}
	}
}

func TestSolutionConditions(t *testing.T) {
	solutionNow = func() time.Time { return time.Date(2026, 12, 9, 10, 0, 0, 0, time.UTC) }
	defer func() { solutionNow = time.Now }()
	known := []string{"debt", "chance", "category", "languages", "lang", "last_order", "due", "was", "flag", "note"}
	row := map[string]string{
		"debt": "1,500,000,000", "chance": "0.22", "category": " Retail ", "languages": "en, id", "lang": "ID",
		"last_order": "2026-08-01", "due": "2026-12-12", "was": "100", "flag": "ya", "note": "Call Back later",
	}
	env := &mathEnv{get: func(c string) string { return row[c] }}
	for _, tc := range []struct {
		c    store.SolutionCondition
		want bool
	}{
		{store.SolutionCondition{Column: "debt", Op: "over", Value: "1 billion"}, true},
		{store.SolutionCondition{Column: "debt", Op: "at_most", Value: "1,000,000,000"}, false},
		{store.SolutionCondition{Column: "chance", Op: "under", Value: "30%"}, true},
		{store.SolutionCondition{Column: "chance", Op: "between", Value: "0.2", Value2: "0.25"}, true},
		{store.SolutionCondition{Column: "chance", Op: "at_least", Value: "22%"}, true},
		{store.SolutionCondition{Column: "category", Op: "equal", Value: "retail"}, true},
		{store.SolutionCondition{Column: "category", Op: "one_of", Value: "Wholesale, Retail"}, true},
		{store.SolutionCondition{Column: "category", Op: "not_one_of", Value: "Wholesale, Retail"}, false},
		{store.SolutionCondition{Column: "lang", Op: "one_of", ValueColumn: "languages"}, true},
		{store.SolutionCondition{Column: "note", Op: "contains", Value: "call  back"}, true},
		{store.SolutionCondition{Column: "note", Op: "starts", Value: "call"}, true},
		{store.SolutionCondition{Column: "note", Op: "ends", Value: "now"}, false},
		{store.SolutionCondition{Column: "note", Op: "empty"}, false},
		{store.SolutionCondition{Column: "flag", Op: "yes"}, true},
		{store.SolutionCondition{Column: "last_order", Op: "days_ago_over", Value: "90"}, true},
		{store.SolutionCondition{Column: "last_order", Op: "within_last", Value: "30"}, false},
		{store.SolutionCondition{Column: "due", Op: "within_next", Value: "7"}, true},
		{store.SolutionCondition{Column: "last_order", Op: "before", ValueColumn: "due"}, true},
		{store.SolutionCondition{Column: "last_order", Op: "month", Value: "8"}, true},
		{store.SolutionCondition{Column: "due", Op: "after", Value: "today"}, true},
		{store.SolutionCondition{Column: "last_order", Op: "after", Value: "Today"}, false},
		{store.SolutionCondition{Column: "due", Op: "weekday", Value: "6"}, true},
		{store.SolutionCondition{Column: "debt", Op: "changed_over", Value: "50", ValueColumn: "was"}, true},
		{store.SolutionCondition{Column: "debt", Op: "over", ValueColumn: "was"}, true},
	} {
		g, err := newCondGroup("t", "", []store.SolutionCondition{tc.c}, known)
		if err != nil {
			t.Fatalf("%+v: %v", tc.c, err)
		}
		if got := g.holds(env); got != tc.want {
			t.Errorf("%+v holds = %v, want %v", tc.c, got, tc.want)
		}
	}
	for _, bad := range []store.SolutionCondition{
		{Column: "missing", Op: "over", Value: "1"},
		{Column: "debt", Op: "bigger", Value: "1"},
		{Column: "debt", Op: "over", Value: "lots"},
		{Column: "debt", Op: "over"},
		{Column: "due", Op: "before", Value: "next week"},
		{Column: "due", Op: "weekday", Value: "9"},
		{Column: "debt", Op: "top", ValueColumn: "was"},
	} {
		if _, err := newCondGroup("t", "", []store.SolutionCondition{bad}, known); err == nil {
			t.Errorf("%+v should be refused", bad)
		}
	}
	any, _ := newCondGroup("t", "any", []store.SolutionCondition{{Column: "debt", Op: "under", Value: "1"}, {Column: "flag", Op: "yes"}}, known)
	none, _ := newCondGroup("t", "none", []store.SolutionCondition{{Column: "debt", Op: "under", Value: "1"}, {Column: "flag", Op: "yes"}}, known)
	if !any.holds(env) || none.holds(env) {
		t.Fatal("any or none joined wrongly")
	}
}

func TestSolutionMathFunctions(t *testing.T) {
	solutionNow = func() time.Time { return time.Date(2026, 12, 9, 10, 0, 0, 0, time.UTC) }
	defer func() { solutionNow = time.Now }()
	row := map[string]string{"a": "3.4", "b": "-7", "visit": "2026-12-01", "discharge": "2026-12-20"}
	env := &mathEnv{get: func(c string) string { return row[c] }}
	for src, want := range map[string]string{
		"max(a, b, 0)":         "3.4",
		"min(a, b)":            "-7",
		"round(a)":             "3",
		"roundup(a)":           "4",
		"rounddown(a)":         "3",
		"abs(b)":               "7",
		"round(a * 2.123, 1)":  "7.2",
		"days(visit, today())": "8",
		"today - visit":        "8",
		"discharge + 2":        "2026-12-22",
		"adddays(visit, 10)":   "2026-12-11",
		"larger(a, 10)":        "10",
	} {
		n, err := parseMath(src)
		if err != nil {
			t.Fatalf("%s: %v", src, err)
		}
		if got := mathCell(n, env); got != want {
			t.Errorf("%s = %q, want %q", src, got, want)
		}
	}
	for _, src := range []string{"visit * 2", "visit + discharge", "days(a, b)"} {
		n, err := parseMath(src)
		if err != nil {
			t.Fatalf("%s: %v", src, err)
		}
		if got := mathCell(n, env); got != "" {
			t.Errorf("%s = %q, want nothing", src, got)
		}
	}
	for _, src := range []string{"nope(a)", "max()", "round(a, 1, 2)", "rank(a, 2)", "rank(mean(a))"} {
		if _, err := parseMath(src); err == nil {
			t.Errorf("%q should be refused", src)
		}
	}
}

// fakeAsker answers "Value" from the list's amount column.
func fakeAsker(col int) rowAsker {
	return rowAsker{added: []string{"answer", colProblem}, ask: func(row []string) asked {
		return asked{cells: []string{row[col], ""}}
	}}
}

func TestSolutionPlanSteps(t *testing.T) {
	header := []string{"customer_id", "category", "amount"}
	rows := [][]string{
		{"c1", "Retail", "100"},
		{"c2", "Retail", "300"},
		{"c3", "Wholesale", "1000"},
		{"c4", "Online", "50"},
	}
	debts := [][]string{{"c1", "10"}, {"c1", "20"}, {"c3", "2,000,000,000"}}
	src := &stepSource{readList: func(_ store.SolutionSteps, name string) ([]string, [][]string, error) {
		return []string{"customer", "debt"}, debts, nil
	}}
	st := store.SolutionSteps{
		Joins: []store.SolutionJoin{{List: "Receivables", Column: "customer_id", ListColumn: "customer", Bring: []string{"debt"}, Several: "sum"}},
		Combines: []store.SolutionCombine{
			{Name: "Value", Math: "amount * 2"},
			{Name: "Value", Replace: true, Rules: []store.SolutionRule{
				{Math: "0", When: []store.SolutionCondition{{Column: "debt", Op: "over", Value: "1 billion"}}},
				{Math: "Value * 0.5", When: []store.SolutionCondition{{Column: "debt", Op: "over", Value: "15"}}},
			}},
			{Kind: store.CombineKeep, When: []store.SolutionCondition{{Column: "category", Op: "not", Value: "online"}}},
			{Name: "Tier", Rules: []store.SolutionRule{{Label: "Top", When: []store.SolutionCondition{{Column: "Value", Op: "top", Value: "50%"}}}}, Otherwise: "Rest"},
		},
	}
	s := &Service{log: slog.Default()}
	p, failure := s.planSolution(context.Background(), header, st, src, 1, []string{"x"})
	if failure != "" {
		t.Fatal(failure)
	}
	if want := []string{"customer_id", "category", "amount", "debt", "Value", "Tier", colProblem}; !slices.Equal(p.columns, want) {
		t.Fatalf("columns %v, want %v", p.columns, want)
	}
	if !p.listWide() {
		t.Fatal("the tier step compares with the whole list")
	}
	out := s.answerAll(context.Background(), p, rows)
	got := map[string][]string{}
	for _, r := range out {
		got[r[0]] = r
	}
	if len(out) != 3 || got["c4"] != nil {
		t.Fatalf("the online customer should be left out: %v", out)
	}
	// c1 owes 30 (two rows added up): half of 200. c3 owes 2 billion: 0.
	if got["c1"][3] != "30" || got["c1"][4] != "100" || got["c3"][4] != "0" || got["c2"][4] != "600" {
		t.Fatalf("values %v", out)
	}
	if got["c2"][5] != "Top" || got["c3"][5] != "Rest" {
		t.Fatalf("tiers %v", out)
	}

	// Only ask when: a model asked only for retail rows.
	p2 := solutionPlan{header: header, columns: []string{"customer_id", "category", "amount", "answer", colProblem}}
	only, err := newCondGroup("q", "", []store.SolutionCondition{{Column: "category", Op: "equal", Value: "retail"}}, header)
	if err != nil {
		t.Fatal(err)
	}
	p2.questions = []planQuestion{{label: "Q", q: fakeAsker(2), names: []string{"answer"}, only: &only}}
	p2.split = 0
	p2.at = map[string]int{"customer_id": 0, "category": 1, "amount": 2, "answer": 3}
	o, _ := p2.answer(rows[2])
	if o[3] != "" {
		t.Fatalf("a wholesale row was asked: %v", o)
	}
	o, _ = p2.answer(rows[1])
	if o[3] != "300" {
		t.Fatalf("a retail row wasn't asked: %v", o)
	}
}

func TestSolutionLookup(t *testing.T) {
	known := []string{"id", "category"}
	targets := [][]string{{"Retail", "5"}, {"Wholesale", "9"}}
	l, err := newLookup(store.SolutionJoin{List: "Targets", Column: "category", Bring: []string{"target"}, None: "drop"}, known, []string{"category", "target"}, targets)
	if err != nil {
		t.Fatal(err)
	}
	if c, drop := l.cells([]string{"1", "retail "}); drop || c[0] != "5" {
		t.Fatalf("got %v %v", c, drop)
	}
	if _, drop := l.cells([]string{"1", "Online"}); !drop {
		t.Fatal("no match should drop the row")
	}
	all, err := newLookup(store.SolutionJoin{List: "Targets", Bring: []string{"target"}, Several: "max"}, known, []string{"category", "target"}, targets)
	if err != nil {
		t.Fatal(err)
	}
	if c, _ := all.cells([]string{"1", "x"}); c[0] != "9" {
		t.Fatalf("whole list max %v", c)
	}
	for _, bad := range []store.SolutionJoin{
		{List: "T", Column: "nope", Bring: []string{"target"}},
		{List: "T", Column: "category", Bring: []string{"nope"}},
		{List: "T", Bring: nil},
		{List: "T", Bring: []string{"target"}, Several: "median"},
	} {
		if _, err := newLookup(bad, known, []string{"category", "target"}, targets); err == nil {
			t.Errorf("%+v should be refused", bad)
		}
	}
}

func TestProfileColumns(t *testing.T) {
	header := []string{"name", "chance", "amount", "when", "active", "region"}
	rows := [][]string{
		{"a", "0.2", "1,000", "2026-01-02", "yes", "North"},
		{"b", "0.9", "2500000", "2026-02-03", "no", "South"},
		{"c", "", "300", "2026-03-04", "Yes", "North"},
	}
	got := profileColumns(header, rows)
	kinds := []string{}
	for _, c := range got {
		kinds = append(kinds, c.GetKind())
	}
	if !slices.Equal(kinds, []string{"words", "chance", "number", "date", "yesno", "words"}) {
		t.Fatalf("kinds %v", kinds)
	}
	if got[2].GetMin() != 300 || got[2].GetMax() != 2500000 || !slices.Equal(got[5].GetValues(), []string{"North", "South"}) {
		t.Fatalf("columns %v", got)
	}
}
