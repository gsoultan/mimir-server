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

package history

import (
	"bytes"
	"encoding/csv"
	"errors"
	"slices"
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/forecast"
)

const today = 20_800 // 2026-12-14

func example(t *testing.T) *History {
	t.Helper()
	inv, vis, com := Example(today)
	h, err := Read(ExampleSpec(), [][]byte{inv, vis}, com, today)
	if err != nil {
		t.Fatal(err)
	}
	return h
}

func TestExampleTeaches(t *testing.T) {
	h := example(t)
	f := h.Find(today)
	if f.Problem != "" {
		t.Fatalf("problem: %s", f.Problem)
	}
	if f.Entities != ExampleCompanies || f.DetailRows != ExampleCompanies {
		t.Fatalf("entities %d, details %d", f.Entities, f.DetailRows)
	}
	ex, err := h.Examples(today)
	if err != nil {
		t.Fatal(err)
	}
	if ex.Rows < 5000 || ex.Happened < 0.2 || ex.Happened > 0.95 {
		t.Fatalf("rows %d, happened %.2f", ex.Rows, ex.Happened)
	}
	if len(ex.Leaks) > 0 {
		t.Fatalf("honest columns flagged as leaks: %v", ex.Leaks)
	}
	header, rows := readAll(t, ex.Table)
	want := append(append([]string{"company_id", AsOf}, h.Spec.Columns()...), "invoice_next_30d")
	if !slices.Equal(header, want) {
		t.Fatalf("header\n got %v\nwant %v", header, want)
	}
	for _, c := range []string{"invoices_last_30d", "total_amount_last_90d", "visits_last_30d", "invoices_trend_90d", "days_since_last_invoice", "avg_days_between_visit", "days_since_first_invoice", "category", "branch"} {
		if !slices.Contains(header, c) {
			t.Errorf("no column %s", c)
		}
	}
	// No answer reaches past the history.
	last := forecast.Date(h.QLast + 1 - 30)
	for _, r := range rows {
		if r[1] >= last {
			t.Fatalf("a date %s whose answer isn't whole (last row %s)", r[1], forecast.Date(h.QLast))
		}
	}
	if len(ex.Sample) < 5 || !slices.Equal(ex.Sample[0], header) {
		t.Fatalf("sample %v", ex.Sample)
	}
}

// The numbers of a date never change when everything from that date on
// is taken away: nothing from the future reaches them.
func TestNoFuture(t *testing.T) {
	inv, vis, com := Example(today)
	full, err := Read(ExampleSpec(), [][]byte{inv, vis}, com, today)
	if err != nil {
		t.Fatal(err)
	}
	cut := today - 200
	past, err := Read(ExampleSpec(), [][]byte{beforeDay(t, inv, "date", cut), beforeDay(t, vis, "visit_date", cut)}, com, today)
	if err != nil {
		t.Fatal(err)
	}
	for _, id := range full.ids[:40] {
		a, whyA := full.At(id, cut)
		b, whyB := past.At(id, cut)
		for k, v := range a {
			if b[k] != v {
				t.Fatalf("%s %s: %s with the future, %s without", id, k, v, b[k])
			}
		}
		if whyA != whyB {
			t.Fatalf("why: %q, %q", whyA, whyB)
		}
	}
}

func beforeDay(t *testing.T, b []byte, col string, day int) []byte {
	t.Helper()
	header, rows := readAll(t, b)
	at := slices.Index(header, col)
	var out bytes.Buffer
	w := csv.NewWriter(&out)
	w.Write(header)
	for _, r := range rows {
		if d, _ := forecast.ParseDay(r[at]); d < day {
			w.Write(r)
		}
	}
	w.Flush()
	return out.Bytes()
}

func readAll(t *testing.T, b []byte) ([]string, [][]string) {
	t.Helper()
	all, err := csv.NewReader(bytes.NewReader(b)).ReadAll()
	if err != nil {
		t.Fatal(err)
	}
	return all[0], all[1:]
}

func TestAnswersAndWindows(t *testing.T) {
	log := "who,day,amount,status\n" +
		"a,2026-01-01,10,ok\n" +
		"a,2026-01-20,5,late\n" +
		"a,2026-02-10,7,ok\n" +
		"a,2026-03-15,1,late\n"
	s := Spec{Logs: []Log{{Name: "invoices", Who: "who", When: "day"}},
		Measures: []Measure{{Agg: Count}, {Agg: Sum, Column: "amount"}, {Agg: Max, Column: "amount"}, {Agg: Count, Where: &Cond{Column: "status", Value: "LATE"}}},
		Question: Question{Kind: Number, Column: "amount", Ahead: 30},
		Look:     Lookback{Recent: 30, Longer: 60}}
	h, err := Read(s, [][]byte{[]byte(log)}, nil, today)
	if err != nil {
		t.Fatal(err)
	}
	day, _ := forecast.ParseDay("2026-02-15")
	f, why := h.At("a", day)
	want := map[string]string{
		"invoices_last_30d": "2", "invoices_last_60d": "3", // 20 Jan and 10 Feb; 1 Jan too
		"amount_last_30d": "12", "amount_last_60d": "22", "max_amount_last_60d": "10",
		"invoices_late_last_60d": "1", "days_since_last_invoice": "5", "avg_days_between_invoice": "20",
		"days_since_first_invoice": "45",
	}
	for k, v := range want {
		if f[k] != v {
			t.Errorf("%s = %s, want %s", k, f[k], v)
		}
	}
	if !strings.Contains(why, "2 invoices in the last 30 days") || !strings.HasSuffix(why, "the last one 5 days ago.") {
		t.Errorf("why %q", why)
	}
	if got := h.answer(h.ents["a"], day); got != 1 { // 15 Mar is within 30 days of 15 Feb
		t.Errorf("answer %v, want 1", got)
	}
	if got := h.answer(h.ents["a"], day-30); got != 12 { // 20 Jan and 10 Feb
		t.Errorf("answer %v, want 12", got)
	}
	// Someone never seen is described as such.
	f, why = h.At("zz", day)
	if f["invoices_last_30d"] != "0" || f["days_since_last_invoice"] != "365" || why != "No invoices yet." {
		t.Errorf("unknown: %v %q", f, why)
	}
}

func TestTooLittleHistory(t *testing.T) {
	inv, vis, com := Example(today)
	cut := today - 112
	short := afterDay(t, inv, "date", cut)
	h, err := Read(ExampleSpec(), [][]byte{short, afterDay(t, vis, "visit_date", cut)}, com, today)
	if err != nil {
		t.Fatal(err)
	}
	f := h.Find(today)
	if f.Problem == "" || f.ReadyOn == "" {
		t.Fatalf("no problem: %+v", f)
	}
	if len(f.Fixes) != 2 || f.Fixes[0].Kind != "longer" || f.Fixes[1].Kind != "ahead" {
		t.Fatalf("fixes %+v", f.Fixes)
	}
	// The fixes work.
	for _, fix := range f.Fixes {
		s := ExampleSpec()
		if fix.Kind == "longer" {
			s.Look.Longer = fix.Days
		} else {
			s.Question.Ahead, s.Question.Name = fix.Days, ""
		}
		h, err := Read(s, [][]byte{short, afterDay(t, vis, "visit_date", cut)}, com, today)
		if err != nil {
			t.Fatal(err)
		}
		if g := h.Find(today); g.Problem != "" {
			t.Fatalf("%+v still short: %s", fix, g.Problem)
		}
		if _, err := h.Examples(today); err != nil {
			t.Fatalf("%+v: %v", fix, err)
		}
	}
}

func afterDay(t *testing.T, b []byte, col string, day int) []byte {
	t.Helper()
	header, rows := readAll(t, b)
	at := slices.Index(header, col)
	var out bytes.Buffer
	w := csv.NewWriter(&out)
	w.Write(header)
	for _, r := range rows {
		if d, _ := forecast.ParseDay(r[at]); d >= day {
			w.Write(r)
		}
	}
	w.Flush()
	return out.Bytes()
}

func TestLeakFound(t *testing.T) {
	// A "closed" flag written once a company has stopped: it gives the
	// answer away.
	inv, _, _ := Example(today)
	s := ExampleSpec()
	s.Logs = s.Logs[:1]
	s.Measures = s.Measures[:2]
	s.Details = nil
	h, err := Read(s, [][]byte{inv}, nil, today)
	if err != nil {
		t.Fatal(err)
	}
	ex, err := h.Examples(today)
	if err != nil {
		t.Fatal(err)
	}
	if len(ex.Leaks) != 0 {
		t.Fatalf("leaks %v", ex.Leaks)
	}
	xs := [][]float64{}
	ys := []bool{}
	for i := range 1000 {
		y := i%3 == 0
		v := 0.0
		if y {
			v = 1
		}
		xs, ys = append(xs, []float64{v, float64(i % 7)}), append(ys, y)
	}
	if !leaks(xs, ys, 0) || leaks(xs, ys, 1) {
		t.Fatal("leak check")
	}
}

func TestCheck(t *testing.T) {
	cases := map[string]func(*Spec){
		"no history":        func(s *Spec) { s.Logs = nil },
		"no who":            func(s *Spec) { s.Logs[0].Who = "" },
		"no measures":       func(s *Spec) { s.Measures = nil },
		"sum needs column":  func(s *Spec) { s.Measures[1].Column = "" },
		"bad question":      func(s *Spec) { s.Question.Kind = "maybe" },
		"recent too short":  func(s *Spec) { s.Look.Recent = 3 },
		"longer not longer": func(s *Spec) { s.Look.Recent, s.Look.Longer = 60, 30 },
		"too far ahead":     func(s *Spec) { s.Question.Ahead = 400 },
		"same names":        func(s *Spec) { s.Measures[1].Name = "invoices" },
	}
	for name, change := range cases {
		s := ExampleSpec()
		change(&s)
		if err := s.Check(); !errors.Is(err, ErrSpec) {
			t.Errorf("%s: %v", name, err)
		}
	}
	if err := ExampleSpec().Check(); err != nil {
		t.Fatal(err)
	}
	s := ExampleSpec()
	s.Logs[0].Who = "customer"
	inv, vis, com := Example(today)
	if _, err := Read(s, [][]byte{inv, vis}, com, today); err == nil || !strings.Contains(err.Error(), "no column customer") {
		t.Fatalf("missing column: %v", err)
	}
}

func TestAgoAndOne(t *testing.T) {
	for days, want := range map[int]string{0: "today", 1: "1 day ago", 9: "9 days ago"} {
		if got := ago(days); got != want {
			t.Errorf("ago(%d) = %q, want %q", days, got, want)
		}
	}
	if got := one("orders"); got != "order" {
		t.Errorf("one(orders) = %q", got)
	}
}
