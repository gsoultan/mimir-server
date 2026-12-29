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
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/forecast"
)

func day(t *testing.T, s string) int {
	t.Helper()
	d, ok := forecast.ParseDay(s)
	if !ok {
		t.Fatalf("bad date %q", s)
	}
	return d
}

// TestPeriodWindows checks the calendar rules on fixed dates: short
// months, 29 February, the last day, weeks from Monday, quarters, half
// years and years, counting, skipping and the rest of a period.
func TestPeriodWindows(t *testing.T) {
	for _, c := range []struct {
		name     string
		q        Question
		on       string
		from, to string // to is the last day covered
	}{
		{"days", Question{Ahead: 30}, "2026-12-29", "2026-12-29", "2027-01-27"},
		{"next day", Question{Period: Day}, "2026-12-31", "2027-01-01", "2027-01-01"},
		{"rest of day", Question{Period: Day, Rest: true}, "2026-12-31", "2026-12-31", "2026-12-31"},
		{"next week from a Tuesday", Question{Period: Week}, "2026-12-29", "2027-01-04", "2027-01-10"},
		{"next week from a Monday", Question{Period: Week}, "2026-12-28", "2027-01-04", "2027-01-10"},
		{"next week from a Sunday", Question{Period: Week}, "2027-01-03", "2027-01-04", "2027-01-10"},
		{"rest of week on Sunday", Question{Period: Week, Rest: true}, "2027-01-03", "2027-01-03", "2027-01-03"},
		{"next month from the 31st", Question{Period: Month}, "2027-01-31", "2027-02-01", "2027-02-28"},
		{"next month into a leap February", Question{Period: Month}, "2028-01-30", "2028-02-01", "2028-02-29"},
		{"next month from 29 February", Question{Period: Month}, "2028-02-29", "2028-03-01", "2028-03-31"},
		{"next month on the last day", Question{Period: Month}, "2026-11-30", "2026-12-01", "2026-12-31"},
		{"next month on the first day", Question{Period: Month}, "2026-12-01", "2027-01-01", "2027-01-31"},
		{"rest of month", Question{Period: Month, Rest: true}, "2026-09-10", "2026-09-10", "2026-09-30"},
		{"rest of September and 3 more", Question{Period: Month, Rest: true, Count: 4}, "2026-09-10", "2026-09-10", "2026-12-31"},
		{"next 3 months", Question{Period: Month, Count: 3}, "2026-12-29", "2027-01-01", "2027-03-31"},
		{"month after next", Question{Period: Month, Skip: 1}, "2026-08-31", "2026-10-01", "2026-10-31"},
		{"next quarter", Question{Period: Quarter}, "2026-11-15", "2027-01-01", "2027-03-31"},
		{"next quarter from its last day", Question{Period: Quarter}, "2026-09-30", "2026-10-01", "2026-12-31"},
		{"rest of quarter", Question{Period: Quarter, Rest: true}, "2026-05-02", "2026-05-02", "2026-06-30"},
		{"next half year", Question{Period: Semester}, "2026-03-01", "2026-07-01", "2026-12-31"},
		{"next half year in July", Question{Period: Semester}, "2026-07-01", "2027-01-01", "2027-06-30"},
		{"next year", Question{Period: Year}, "2026-12-31", "2027-01-01", "2027-12-31"},
		{"next 2 years after 1", Question{Period: Year, Count: 2, Skip: 1}, "2026-06-01", "2028-01-01", "2029-12-31"},
	} {
		from, to := c.q.Window(day(t, c.on))
		if got, want := forecast.Date(from)+" "+forecast.Date(to-1), c.from+" "+c.to; got != want {
			t.Errorf("%s: on %s got %s, want %s", c.name, c.on, got, want)
		}
	}
}

func TestPeriodStartAndNext(t *testing.T) {
	for _, c := range []struct{ p, on, start, next string }{
		{Week, "1970-01-01", "1969-12-29", "1970-01-05"}, // a Thursday, before day 0's week
		{Week, "1969-12-28", "1969-12-22", "1969-12-29"}, // before day 0
		{Month, "2024-02-29", "2024-02-01", "2024-03-01"},
		{Quarter, "2026-12-31", "2026-10-01", "2027-01-01"},
		{Semester, "2026-06-30", "2026-01-01", "2026-07-01"},
		{Year, "2028-02-29", "2028-01-01", "2029-01-01"},
		{Day, "2026-03-29", "2026-03-29", "2026-03-30"}, // clocks change in Europe; days don't care
	} {
		d := day(t, c.on)
		if got := forecast.Date(PeriodStart(c.p, d)); got != c.start {
			t.Errorf("%s start of %s: %s, want %s", c.p, c.on, got, c.start)
		}
		if got := forecast.Date(PeriodNext(c.p, d)); got != c.next {
			t.Errorf("%s after %s: %s, want %s", c.p, c.on, got, c.next)
		}
	}
}

func TestPeriodQuestion(t *testing.T) {
	log := "who,day,amount\n" +
		"a,2026-01-05,10\n" +
		"a,2026-01-31,1\n" +
		"a,2026-02-01,7\n" +
		"a,2026-02-28,2\n" +
		"a,2026-03-01,100\n"
	s := Spec{Logs: []Log{{Name: "invoices", Who: "who", When: "day"}},
		Measures: []Measure{{Agg: Count}, {Agg: Sum, Column: "amount"}},
		Question: Question{Kind: Number, Column: "amount", Period: Month},
		Look:     Lookback{Recent: 30, Longer: 60}}
	if err := s.Check(); err != nil {
		t.Fatal(err)
	}
	if got := s.AnswerColumn(); got != "amount_next_month" {
		t.Errorf("answer column %q", got)
	}
	cols := s.Columns()
	if !strings.Contains(strings.Join(cols, ","), "days_until_next_month,next_month_days") {
		t.Errorf("columns %v", cols)
	}
	h, err := Read(s, [][]byte{[]byte(log)}, nil, today)
	if err != nil {
		t.Fatal(err)
	}
	// Asked on 20 January: all of February, 7 and 2, not 1 March.
	jan20 := day(t, "2026-01-20")
	if got := h.answer(h.ents["a"], jan20); got != 9 {
		t.Errorf("next month from 20 Jan: %v, want 9", got)
	}
	f, _ := h.At(jan20, "a")
	if f["days_until_next_month"] != "12" || f["next_month_days"] != "28" {
		t.Errorf("clues %v", f)
	}
	h.Spec.Question = Question{Kind: Number, Column: "amount", Period: Month, Rest: true}
	if got := h.answer(h.ents["a"], jan20); got != 1 { // 31 January only
		t.Errorf("rest of January: %v, want 1", got)
	}
	h.Spec.Question = Question{Kind: Number, Column: "amount", Period: Month, Count: 2}
	if got := h.answer(h.ents["a"], jan20); got != 109 { // February and March
		t.Errorf("next 2 months: %v, want 109", got)
	}
}

func TestPeriodCheck(t *testing.T) {
	base := Spec{Logs: []Log{{Name: "invoices", Who: "who", When: "day"}}, Measures: []Measure{{Agg: Count}}}
	for _, c := range []struct {
		q    Question
		want string
	}{
		{Question{Kind: YesNo, Period: "fortnight"}, "half year"},
		{Question{Kind: YesNo, Period: Month, Count: 20, Skip: 5}, "at most 24"},
		{Question{Kind: YesNo, Period: Month, Rest: true, Skip: 1}, "can't skip"},
		{Question{Kind: YesNo, Count: 2}, "pick a calendar period"},
	} {
		s := base
		s.Question = c.q
		if err := s.Check(); err == nil || !strings.Contains(err.Error(), c.want) {
			t.Errorf("%+v: %v, want %q", c.q, err, c.want)
		}
	}
	s := base
	s.Question = Question{Kind: YesNo, Period: Quarter, Rest: true, Count: 2}
	if err := s.Check(); err != nil {
		t.Error(err)
	}
	if got := s.AnswerColumn(); got != "invoice_rest_of_quarter_and_1_more" {
		t.Errorf("answer column %q", got)
	}
}

// TestPeriodExamplesEndWhenKnown: a date is an example only once its
// whole calendar window has passed.
func TestPeriodExamplesEndWhenKnown(t *testing.T) {
	var b strings.Builder
	b.WriteString("who,day,amount\n")
	start := day(t, "2025-01-01")
	for d := start; d < start+500; d += 3 {
		for _, who := range []string{"a", "b", "c", "d", "e", "f", "g", "h", "i", "j"} {
			if (d/3+len(who)+int(who[0]))%4 != 0 {
				b.WriteString(who + "," + forecast.Date(d) + ",5\n")
			}
		}
	}
	s := Spec{Logs: []Log{{Name: "invoices", Who: "who", When: "day"}},
		Measures: []Measure{{Agg: Count}},
		Question: Question{Kind: Many, Period: Quarter}}
	end := start + 500
	h, err := Read(s, [][]byte{[]byte(b.String())}, nil, end)
	if err != nil {
		t.Fatal(err)
	}
	ex, err := h.Examples(end)
	if err != nil {
		t.Fatal(err)
	}
	last := ""
	for _, line := range strings.Split(string(ex.Table), "\n")[1:] {
		if f := strings.Split(line, ","); len(f) > 1 {
			last = max(last, f[1])
		}
	}
	lastDay := day(t, last)
	if _, to := s.Normal().Question.Window(lastDay); to > h.QLast+1 {
		t.Errorf("the last date %s answers up to %s, past the last row %s", last, forecast.Date(to-1), forecast.Date(h.QLast))
	}
	if _, to := s.Normal().Question.Window(lastDay + 7); to <= h.QLast+1 {
		t.Errorf("a week after the last date %s would have been whole too", last)
	}
}
