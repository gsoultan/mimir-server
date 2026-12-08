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

package forecast

import (
	"bytes"
	"encoding/csv"
	"fmt"
	"slices"
	"strings"
	"testing"
)

func TestReadDaysOff(t *testing.T) {
	// The names people use for the columns read too.
	if ds, err := ReadDaysOff([]byte("off_date,until_date,sales_id,reason\n2026-12-21,2026-12-22,S-001,Leave\n")); err != nil || len(ds) != 1 || ds[0].End != day("2026-12-22") || ds[0].Salesperson != "S-001" || ds[0].Name != "Leave" {
		t.Fatalf("other names: %v, %v", ds, err)
	}
	ds, err := ReadDaysOff([]byte("date,end_date,salesperson_id,name\n" +
		"2026-12-25,,,Christmas\n2026-12-21,2026-12-22,S-001,Leave\nnot a date,,,\n2026-12-24,,,Cuti bersama\n"))
	if err != nil {
		t.Fatal(err)
	}
	want := []DayOff{
		{Start: day("2026-12-21"), End: day("2026-12-22"), Salesperson: "S-001", Name: "Leave"},
		{Start: day("2026-12-24"), End: day("2026-12-24"), Name: "Cuti bersama"},
		{Start: day("2026-12-25"), End: day("2026-12-25"), Name: "Christmas"},
	}
	if !slices.Equal(ds, want) {
		t.Fatalf("days off = %+v", ds)
	}
	// A header alone is no days off, not a mistake.
	if ds, err := ReadDaysOff([]byte("date,name\n")); err != nil || ds == nil || len(ds) != 0 {
		t.Fatalf("no rows: %v, %v", ds, err)
	}
	for _, bad := range []string{"name\nChristmas\n", "date,end_date\n2026-12-25,2026-12-20\n", "date,end_date\n2026-01-01,2026-06-01\n"} {
		if _, err := ReadDaysOff([]byte(bad)); err == nil {
			t.Fatalf("%q read", bad)
		}
	}
	if d, ok := OffFor(want, "s-001", day("2026-12-22")); !ok || d.Name != "Leave" {
		t.Fatalf("leave: %v %v", d, ok)
	}
	if _, ok := OffFor(want, "S-002", day("2026-12-22")); ok {
		t.Fatal("someone else's leave")
	}
	if d, ok := OffFor(want, "S-002", day("2026-12-25")); !ok || d.Name != "Christmas" {
		t.Fatalf("everyone's: %v %v", d, ok)
	}
}

func TestDaysOffColumns(t *testing.T) {
	h, err := Read([]byte("customer_id,order_date,amount\nA,2026-11-01,10\nA,2026-12-01,10\n"), nil)
	if err != nil {
		t.Fatal(err)
	}
	c := h.Customers["A"]
	at := day("2026-12-21")
	if f := h.describe(c, at, 7, c.At(at)); len(f.Columns()) != len(FeatureColumns) || len(f.Values()) != len(FeatureColumns) {
		t.Fatal("without days off, the models read only FeatureColumns")
	}
	h.SetDaysOff([]DayOff{
		{Start: day("2026-12-10"), End: day("2026-12-11"), Name: "Past"},
		{Start: day("2026-12-21"), End: day("2026-12-22"), Salesperson: "S-001", Name: "Leave"},
		{Start: day("2026-12-24"), End: day("2026-12-25"), Name: "Christmas"},
	})
	f := h.describe(c, at, 7, c.At(at))
	cols := f.Columns()
	if len(cols) != len(FeatureColumns)+len(DaysOffColumns) || len(f.Values()) != len(cols) || !slices.Equal(cols[len(FeatureColumns):], DaysOffColumns) {
		t.Fatalf("columns = %v", cols)
	}
	// One person's leave isn't a day off for the customers.
	if f.WorkDays != 5 || f.ToDayOff != 3 || f.SinceDayOff != 10 {
		t.Fatalf("7 days from Dec 21: %v working, %v to the next, %v since the last", f.WorkDays, f.ToDayOff, f.SinceDayOff)
	}
	if g := h.describe(c, day("2026-12-25"), 1, c.At(day("2026-12-25"))); g.WorkDays != 0 || g.ToDayOff != 0 {
		t.Fatalf("on Christmas: %+v", g)
	}
	// An empty list still reads the columns, with nothing near.
	h.SetDaysOff([]DayOff{})
	if g := h.describe(c, at, 7, c.At(at)); len(g.Columns()) != len(cols) || g.WorkDays != 7 || g.ToDayOff != farDayOff || g.SinceDayOff != farDayOff {
		t.Fatalf("no days off: %+v", g)
	}
}

func TestDaysOffTeachingAndFindings(t *testing.T) {
	today := day("2026-12-08")
	orders, visits, _ := Example(today)
	h, err := Read(orders, visits)
	if err != nil {
		t.Fatal(err)
	}
	ds, err := ReadDaysOff(ExampleDaysOff(today))
	if err != nil {
		t.Fatal(err)
	}
	h.SetDaysOff(ds)
	f := h.Find(today)
	d := f.DaysOff
	if d == nil || d.Days != 7 || d.Leave != 0 || d.SoonCount != 1 || len(d.Soon) != 1 || d.Soon[0] != Date(today+9) {
		t.Fatalf("days off found: %+v", d)
	}
	ex, err := h.Examples(today, f.OrderDelay)
	if err != nil {
		t.Fatal(err)
	}
	header, err := csv.NewReader(bytes.NewReader(ex.Chance)).Read()
	if err != nil {
		t.Fatal(err)
	}
	for _, col := range DaysOffColumns {
		if !slices.Contains(header, col) {
			t.Fatalf("the examples have no %s: %v", col, header)
		}
	}
	if o := h.Outlook("C-0001", today, 14); !slices.Contains(o.Columns(), ColWorkDays) || o.Map()[ColWorkDays] != "13" {
		t.Fatalf("outlook: %v", o.Map())
	}
}

// Orders that stock up before a holiday and stop after it show in the
// findings.
func TestDayOffLift(t *testing.T) {
	var b strings.Builder
	b.WriteString("customer_id,order_date,amount\n")
	first, last := day("2026-01-01"), day("2026-06-30")
	hol := day("2026-03-20")
	for d := first; d <= last; d++ {
		n := 2
		switch {
		case d >= hol-14 && d < hol:
			n = 4
		case d >= hol && d <= hol+7:
			n = 0
		}
		for i := range n {
			fmt.Fprintf(&b, "C%d,%s,10\n", i, Date(d))
		}
	}
	h, err := Read([]byte(b.String()), nil)
	if err != nil {
		t.Fatal(err)
	}
	h.SetDaysOff([]DayOff{{Start: hol, End: hol + 1, Name: "Lebaran"}, {Start: day("2026-05-01"), End: day("2026-05-01"), Name: "Labour Day"}})
	d := h.FindDaysOff(last)
	if d.Name != "Lebaran" || d.Before < 1.8 || d.After > 0.6 {
		t.Fatalf("lift: %+v", d)
	}
}
