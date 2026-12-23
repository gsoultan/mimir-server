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
	"github.com/gsoultan/mimir-server/internal/schema"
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
		a, whyA := full.At(cut, id)
		b, whyB := past.At(cut, id)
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
	f, why := h.At(day, "a")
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
	f, why = h.At(day, "zz")
	if f["invoices_last_30d"] != "0" || f["days_since_last_invoice"] != "365" || why != "No invoices yet." {
		t.Errorf("unknown: %v %q", f, why)
	}
}

func TestWhyNamesEveryLog(t *testing.T) {
	orders := "who,day,kind\n" +
		"a,2026-01-20,Drinks\n" +
		"a,2026-02-01,Snacks\n" +
		"a,2026-02-10,Snacks\n"
	visits := "who,day,outcome\n" +
		"a,2026-01-30,order\n" +
		"a,2026-02-05,no order\n" +
		"a,2026-02-12,no order\n"
	s := Spec{Logs: []Log{{Name: "orders", Who: "who", When: "day"}, {Name: "visits", Who: "who", When: "day"}},
		Measures: []Measure{{Agg: Count}, {Log: 1, Agg: Count}, {Log: 1, Agg: Count, Where: &Cond{Column: "outcome", Value: "no order"}, Name: "visits_no_order"}},
		Question: Question{Kind: YesNo, Where: &Cond{Column: "kind", Value: "Drinks"}, Ahead: 30},
		Look:     Lookback{Recent: 30, Longer: 60}}
	h, err := Read(s, [][]byte{[]byte(orders), []byte(visits)}, nil, today)
	if err != nil {
		t.Fatal(err)
	}
	day, _ := forecast.ParseDay("2026-02-15")
	_, why := h.At(day, "a")
	want := "1 order where kind is Drinks in the last 30 days and 1 in the last 60; the last one 26 days ago. " +
		"3 visits in the last 30 days (2 where outcome is no order), the last one 3 days ago."
	if why != want {
		t.Errorf("why\n got %q\nwant %q", why, want)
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

// TestSeveralColumns asks about machines at sites: the readings name
// both, the visits only the site, and the details only the machine model.
func TestSeveralColumns(t *testing.T) {
	readings := "site,machine,at,wear\n" +
		"north,m1,2026-01-01,10\n" +
		"north,m1,2026-02-01,5\n" +
		"north,m2,2026-02-05,7\n" +
		"south,m1,2026-02-09,3\n" +
		"south,,2026-02-09,99\n" + // names no machine
		"south,m1,2026-03-01,4\n"
	visits := "place,on\nnorth,2025-06-01\nnorth,2026-02-10\nnorth,2026-02-11\nwest,2026-02-12\n"
	list := "type,made_by\nm1,Acme\nm2,Bolt\nm3,Cog\n"
	s := Spec{Logs: []Log{
		{Name: "readings", Who: "site", Also: []string{"machine"}, When: "at"},
		{Name: "visits", Who: "place", Also: []string{""}, When: "on"},
	},
		Measures: []Measure{{Agg: Count}, {Agg: Sum, Column: "wear"}, {Log: 1, Agg: Count}},
		Details:  &Details{Also: []string{"type"}, Columns: []string{"made_by"}},
		Question: Question{Kind: Number, Column: "wear", Ahead: 30},
		Look:     Lookback{Recent: 30, Longer: 60}}
	h, err := Read(s, [][]byte{[]byte(readings), []byte(visits)}, []byte(list), today)
	if err != nil {
		t.Fatal(err)
	}
	if h.Entities() != 3 || h.Rows[0] != 5 || h.Skipped[0] != 1 || h.Rows[1] != 4 || h.DetailRows != 2 {
		t.Fatalf("entities %d, rows %v, skipped %v, details %d", h.Entities(), h.Rows, h.Skipped, h.DetailRows)
	}
	// A visit before any reading doesn't make the history longer.
	if got := forecast.Date(h.First); got != "2026-01-01" {
		t.Errorf("first %s", got)
	}
	day, _ := forecast.ParseDay("2026-02-15")
	for _, c := range []struct {
		who  []string
		want map[string]string
	}{
		{[]string{"north", "m1"}, map[string]string{"site": "north", "machine": "m1", "readings_last_60d": "2", "wear_last_60d": "15", "visits_last_30d": "2", "made_by": "Acme", "days_since_first_reading": "45"}},
		{[]string{"north", " m2 "}, map[string]string{"machine": "m2", "wear_last_60d": "7", "visits_last_30d": "2", "made_by": "Bolt", "days_since_first_reading": "10"}},
		{[]string{"south", "m1"}, map[string]string{"wear_last_60d": "3", "visits_last_30d": "0", "made_by": "Acme"}},
		// Never read there, but the site and the machine are known.
		{[]string{"west", "m3"}, map[string]string{"site": "west", "readings_last_60d": "0", "visits_last_30d": "1", "made_by": "Cog"}},
		{[]string{"nowhere", "m9"}, map[string]string{"visits_last_30d": "0", "made_by": ""}},
	} {
		f, _ := h.At(day, c.who...)
		for k, v := range c.want {
			if f[k] != v {
				t.Errorf("%v: %s = %q, want %q", c.who, k, f[k], v)
			}
		}
	}
}

// TestSeveralColumnsTeachTheSame makes the same examples from an id in
// two columns as from the two written together in one.
func TestSeveralColumnsTeachTheSame(t *testing.T) {
	inv, _, _ := Example(today)
	header, rows := readAll(t, inv)
	id := slices.Index(header, "company_id")
	write := func(cols []string, cells func(r []string, n int) []string) []byte {
		var b bytes.Buffer
		w := csv.NewWriter(&b)
		w.Write(append(slices.Clone(header), cols...))
		for n, r := range rows {
			w.Write(append(slices.Clone(r), cells(r, n)...))
		}
		w.Flush()
		return b.Bytes()
	}
	product := func(n int) string { return []string{"tea", "coffee", "milk"}[n%3] }
	two := write([]string{"product"}, func(_ []string, n int) []string { return []string{product(n)} })
	one := write([]string{"both"}, func(r []string, n int) []string { return []string{r[id] + "\x1f" + product(n)} })

	spec := ExampleSpec()
	spec.Logs, spec.Details, spec.Measures = spec.Logs[:1], nil, []Measure{{Agg: Count}, {Agg: Sum, Column: "total_amount"}}
	teach := func(b []byte, who string, also ...string) ([]string, [][]string) {
		s := spec
		s.Logs = []Log{spec.Logs[0]}
		s.Logs[0].Who, s.Logs[0].Also = who, also
		h, err := Read(s, [][]byte{b}, nil, today)
		if err != nil {
			t.Fatal(err)
		}
		ex, err := h.Examples(today)
		if err != nil {
			t.Fatal(err)
		}
		return readAll(t, ex.Table)
	}
	h2, r2 := teach(two, "company_id", "product")
	h1, r1 := teach(one, "both")
	if !slices.Equal(h2[:3], []string{"company_id", "product", AsOf}) || !slices.Equal(h2[2:], h1[1:]) || len(r1) != len(r2) {
		t.Fatalf("headers %v and %v, %d and %d rows", h1, h2, len(r1), len(r2))
	}
	for i := range r1 {
		if r1[i][0] != r2[i][0]+"\x1f"+r2[i][1] || !slices.Equal(r1[i][1:], r2[i][2:]) {
			t.Fatalf("row %d: %v and %v", i, r1[i], r2[i])
		}
	}
}

func TestCheckSeveralColumns(t *testing.T) {
	for name, c := range map[string]struct {
		change func(*Spec)
		says   string
	}{
		"empty in the main":   {func(s *Spec) { s.Logs[0].Also = []string{""} }, "is empty"},
		"twice":               {func(s *Spec) { s.Logs[0].Also = []string{"Company_ID"} }, "twice"},
		"too many":            {func(s *Spec) { s.Logs[0].Also = []string{"a", "b", "c", "d", "e"} }, "at most 5"},
		"none in the visits":  {func(s *Spec) { s.Logs[1].Who, s.Logs[1].Also = "", []string{""} }, "say which column of the visits"},
		"more in the visits":  {func(s *Spec) { s.Logs[1].Also = []string{"product"} }, "more columns"},
		"none in the details": {func(s *Spec) { s.Details.Who = "" }, "details table"},
		"a detail too":        {func(s *Spec) { s.Logs[0].Also = []string{"product"}; s.Keep = []Keep{{Column: "product"}} }, "product already says"},
	} {
		s := ExampleSpec()
		s.Logs = slices.Clone(s.Logs)
		d := *s.Details
		s.Details = &d
		c.change(&s)
		if err := s.Check(); !errors.Is(err, ErrSpec) || !strings.Contains(err.Error(), c.says) {
			t.Errorf("%s: %v", name, err)
		}
	}
	if got := Words([]string{"a", "b", "c"}); got != "a, b and c" {
		t.Errorf("words %q", got)
	}
}

// Days between two dates of a row are a number like any other, below 0
// when the second comes first, and stay out until both have come.
func TestDaysBetween(t *testing.T) {
	log := "ticket,who,opened,due,closed\n" +
		"1,a,2026-03-01,2026-03-05,2026-03-15\n" + // 10 late
		"2,a,2026-03-02,2026-03-10,2026-03-08\n" + // 2 early
		"3,a,2026-03-03,2026-03-10,2026-04-20\n" + // closed later than the day asked about
		"4,a,2026-03-04,2026-03-10,\n" // still open
	s := Spec{Logs: []Log{{Name: "tickets", Who: "who", When: "opened"}},
		Measures: []Measure{{Agg: Count}, {Agg: Avg, Column: "closed", From: "due"}, {Agg: Min, Column: "closed", From: "due", Name: "best"}},
		Question: Question{Kind: YesNo, Ahead: 30}}
	h, err := Read(s, [][]byte{[]byte(log)}, nil, today)
	if err != nil {
		t.Fatal(err)
	}
	day, _ := forecast.ParseDay("2026-03-20")
	got, _ := h.At(day, "a")
	for k, want := range map[string]string{"tickets_last_30d": "4", "avg_days_due_to_closed_last_30d": "4", "best_last_30d": "-2"} {
		if got[k] != want {
			t.Errorf("%s is %q, want %q", k, got[k], want)
		}
	}
	s.Measures[1].From = "closed"
	if err := s.Check(); err == nil {
		t.Error("days from a date to itself were taken")
	}
	s.Measures[1].From = "gone"
	if _, err := Read(s, [][]byte{[]byte(log)}, nil, today); err == nil {
		t.Error("a missing date column was taken")
	}
}

// In plain form a history reads Indonesian numbers and dates, leaves out
// cells that say nothing, averages yes and no as the share of yes, and
// has nothing to say of rows it doesn't have.
func TestPlainly(t *testing.T) {
	log := "pelanggan;tanggal;jumlah;lunas;status\n" +
		"a;01/03/2026;1.250;Ya;aktif\n" +
		"a;02/03/2026;950;TIDAK;aktif\n" +
		"a;03/03/2026;2.500;ya;aktif\n" +
		"a;13/03/2026;NULL;ya;batal\n" +
		"b;2 Maret 2026;1.000;;aktif\n" +
		"NULL;03/03/2026;9.000;ya;aktif\n" +
		"c;01/10/2025;5.000;ya;aktif\n"
	s := Spec{Logs: []Log{{Name: "orders", Who: "pelanggan", When: "tanggal"}},
		Measures: []Measure{{Agg: Count}, {Agg: Sum, Column: "jumlah"}, {Agg: Avg, Column: "jumlah"}, {Agg: Avg, Column: "lunas"},
			{Agg: Count, Name: "paid", Where: &Cond{Column: "lunas", Value: "true"}}},
		Question: Question{Kind: YesNo, Ahead: 30}, Reads: Plainly}
	h, err := Read(s, [][]byte{[]byte(log)}, nil, today)
	if err != nil {
		t.Fatal(err)
	}
	day, _ := forecast.ParseDay("2026-03-20")
	for who, wants := range map[string]map[string]string{
		"a": {"orders_last_30d": "4", "jumlah_last_30d": "4700", "avg_jumlah_last_30d": "1566.67", "avg_lunas_last_30d": "0.75", "paid_last_30d": "3"},
		"b": {"orders_last_30d": "1", "jumlah_last_30d": "1000", "avg_lunas_last_30d": "", "paid_last_30d": "0"},
		"c": {"orders_last_30d": "0", "jumlah_last_30d": "0", "avg_jumlah_last_30d": "", "avg_lunas_last_30d": ""},
	} {
		got, _ := h.At(day, who)
		for k, want := range wants {
			if v, ok := got[k]; !ok || v != want {
				t.Errorf("%s: %s is %q (there: %v), want %q", who, k, v, ok, want)
			}
		}
	}
	if slices.ContainsFunc(h.ids, func(id string) bool { return strings.EqualFold(id, "null") }) {
		t.Errorf("NULL became someone: %v", h.ids)
	}

	// A history from before reads as it did: 1.250 is one and a quarter,
	// and an average of no rows is 0.
	s.Reads = 0
	old := "pelanggan,tanggal,jumlah,lunas,status\na,2026-03-01,1.250,yes,aktif\nb,2025-10-01,3,yes,aktif\n"
	if h, err = Read(s, [][]byte{[]byte(old)}, nil, today); err != nil {
		t.Fatal(err)
	}
	a, _ := h.At(day, "a")
	b, _ := h.At(day, "b")
	if a["jumlah_last_30d"] != "1.25" || a["paid_last_30d"] != "0" || b["avg_jumlah_last_30d"] != "0" {
		t.Errorf("an old history reads %v and %v", a, b)
	}
}

func TestKindsLeavesOutWhoAndWhen(t *testing.T) {
	s := Spec{Logs: []Log{{Name: "invoices", Who: "customer", When: "date"}}}
	k := s.Kinds()
	if k["customer"] != schema.ID || k[AsOf] != schema.ID || len(k) != 2 {
		t.Errorf("kinds %v, want the id and the date alone, as ids", k)
	}
}
