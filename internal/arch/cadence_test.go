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

package arch

import (
	"fmt"
	"strings"
	"testing"
	"time"
)

// TestCadenceSlots checks each cadence's steps on fixed dates: weeks from
// Monday, months, quarters, half years and years by the calendar, before
// 1970 too.
func TestCadenceSlots(t *testing.T) {
	day := func(s string) time.Time { d, _ := time.Parse(time.DateOnly, s); return d }
	byName := map[string]cadence{}
	for _, c := range cadences {
		byName[c.name] = c.cadence
	}
	for _, c := range []struct {
		cad, on, first string
		n              int
	}{
		{"weeks", "2026-12-29", "2026-12-28", 7}, // a Tuesday
		{"weeks", "2026-12-28", "2026-12-28", 7}, // a Monday
		{"weeks", "2027-01-03", "2026-12-28", 7}, // a Sunday
		{"weeks", "1970-01-01", "1969-12-29", 7},
		{"weeks", "1969-12-28", "1969-12-22", 7},
		{"months", "2028-02-29", "2028-02-01", 29},
		{"quarters", "2026-12-31", "2026-10-01", 92},
		{"quarters", "2026-02-15", "2026-01-01", 90},
		{"half years", "2026-06-30", "2026-01-01", 181},
		{"half years", "2026-07-01", "2026-07-01", 184},
		{"years", "2028-07-01", "2028-01-01", 366},
		{"years", "1969-05-01", "1969-01-01", 365},
	} {
		cad := byName[c.cad]
		s := cad.slot(day(c.on))
		first, n := cad.days(s)
		if got := time.Unix(int64(first)*86400, 0).UTC().Format(time.DateOnly); got != c.first || n != c.n {
			t.Errorf("%s of %s: starts %s with %d days, want %s with %d", c.cad, c.on, got, n, c.first, c.n)
		}
		if got := slotTime(cad, s).Format(time.DateOnly); got != c.first {
			t.Errorf("%s of %s: slot time %s, want %s", c.cad, c.on, got, c.first)
		}
		if next := cad.slot(day(c.first).AddDate(0, 0, n)); next != s+1 {
			t.Errorf("%s of %s: the next step is %d, want %d", c.cad, c.on, next, s+1)
		}
	}
}

// TestCadenceOf: dates a quarter, half year or year apart are read as
// such.
func TestCadenceOf(t *testing.T) {
	for months, want := range map[int]string{1: "months", 3: "quarters", 6: "half years", 12: "years"} {
		var times []time.Time
		for i := range 10 {
			times = append(times, time.Date(2015, 1, 1, 0, 0, 0, 0, time.UTC).AddDate(0, i*months, 0))
		}
		if got := cadenceOf(times).name; got != want {
			t.Errorf("%d months apart: %s, want %s", months, got, want)
		}
	}
}

// TestForecastByQuarter teaches a forecast on 3 years of quarters per
// salesman, fewer than the 12 steps other cadences need.
func TestForecastByQuarter(t *testing.T) {
	var b strings.Builder
	for y := 2023; y <= 2025; y++ {
		for q := range 4 {
			for k, who := range []string{"andi", "budi"} {
				fmt.Fprintf(&b, "%d-%02d-01,%s,%d\n", y, q*3+1, who, 100+10*q+5*(y-2023)+20*k)
			}
		}
	}
	c := Cells{Header: []string{"quarter", "salesman", "sales"}, Target: "sales"}
	for _, l := range strings.Split(strings.TrimSpace(b.String()), "\n") {
		c.Rows = append(c.Rows, strings.Split(l, ","))
	}
	l, err := forecaster.Cells(t.Context(), c, nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(l.Columns) != 2 || l.Columns[1].Name != "quarters ahead" {
		t.Errorf("columns %+v", l.Columns)
	}
}
