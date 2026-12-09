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
	"slices"
	"strings"
	"testing"
	"time"
)

func day(s string) int {
	t, err := time.Parse(time.DateOnly, s)
	if err != nil {
		panic(err)
	}
	return Day(t)
}

func TestFeaturesAndWindows(t *testing.T) {
	orders := "customer_id,order_date,amount\n" +
		"A,2026-01-01,100\nA,2026-01-11,100\nA,2026-01-21,200\n" +
		"A,2026-02-10 09:30:00,300\n"
	visits := "customer_id,visit_date,outcome\nA,2026-02-08,no_order\nA,2026-02-10,ordered\n"
	h, err := Read([]byte(orders), []byte(visits))
	if err != nil {
		t.Fatal(err)
	}
	c := h.Customers["A"]
	f := c.At(day("2026-02-15"))
	if f.SinceOrder != 5 || f.Gap != 40.0/3 || f.Orders30 != 2 || f.Orders90 != 4 || f.Total90 != 700 {
		t.Fatalf("features = %+v", f)
	}
	if f.SinceVisit != 5 || f.VisitNoOrder != 1 {
		t.Fatalf("visits: since %v, without order %v", f.SinceVisit, f.VisitNoOrder)
	}
	// What happens on the day isn't known on it.
	if g := c.At(day("2026-02-10")); g.SinceOrder != 20 || g.Orders90 != 3 {
		t.Fatalf("on the order's day = %+v", g)
	}
	if n, sum := c.window(day("2026-01-11"), 11); n != 2 || sum != 300 {
		t.Fatalf("window = %d, %v", n, sum)
	}
	if n, _ := c.window(day("2026-01-12"), 9); n != 0 {
		t.Fatalf("window that ends the day before an order = %d", n)
	}
}

func TestReadNeedsColumns(t *testing.T) {
	_, err := Read([]byte("customer,when\nA,2026-01-01\n"), nil)
	if err == nil || !strings.Contains(err.Error(), "order_date") || !strings.Contains(err.Error(), "amount") {
		t.Fatalf("err = %v", err)
	}
}

func TestExampleTeaches(t *testing.T) {
	today := day("2026-12-01")
	o, v, _ := Example(today)
	h, err := Read(o, v)
	if err != nil {
		t.Fatal(err)
	}
	f := h.Find(today)
	if f.Problem != "" || f.Customers != ExampleCustomers || f.Days < 360 {
		t.Fatalf("findings = %+v", f)
	}
	if f.OrderDelay < 1 || f.OrderDelay > 3 {
		t.Fatalf("order delay = %d, want 1 to 3", f.OrderDelay)
	}
	if f.Stopped == 0 || f.Dropping == 0 || f.Growing == 0 {
		t.Fatalf("trends = %+v", f)
	}
	ex, err := h.Examples(today, f.OrderDelay)
	if err != nil {
		t.Fatal(err)
	}
	if ex.Step != 7 || ex.Bought < 0.1 || ex.Bought > 0.9 || ex.AmountRows == 0 {
		t.Fatalf("examples = %d rows, bought %.2f, step %d", ex.ChanceRows, ex.Bought, ex.Step)
	}
	rows, err := csv.NewReader(bytes.NewReader(ex.Chance)).ReadAll()
	if err != nil {
		t.Fatal(err)
	}
	if rows[0][2] != ColWindow || rows[0][len(rows[0])-1] != ColBuys || len(rows)-1 != ex.ChanceRows {
		t.Fatalf("header = %v", rows[0])
	}
	last := Date(today - f.OrderDelay)
	for _, r := range rows[1:] {
		if r[1] >= last {
			t.Fatalf("a snapshot on %s is within the order delay", r[1])
		}
	}
	// Longer windows buy more often.
	short, long := rate(rows, "1"), rate(rows, "31")
	if !(long > short) {
		t.Fatalf("bought within 1 day %.2f, within 31 days %.2f", short, long)
	}
}

func rate(rows [][]string, window string) float64 {
	yes, n := 0, 0
	for _, r := range rows[1:] {
		if r[2] == window {
			n++
			if r[len(r)-1] == "yes" {
				yes++
			}
		}
	}
	return float64(yes) / float64(max(n, 1))
}

func TestOutlookBoostsAndReasons(t *testing.T) {
	orders := "customer_id,order_date,amount\n"
	add := func(id string, days []string) {
		for _, d := range days {
			orders += id + "," + d + ",100\n"
		}
	}
	// Stopped: every 10 days until mid-September.
	add("stop", []string{"2026-07-01", "2026-07-11", "2026-07-21", "2026-07-31", "2026-08-10", "2026-08-20", "2026-08-30", "2026-09-09", "2026-09-19"})
	// Due: every 10 days, last 12 days ago.
	add("due", []string{"2026-10-10", "2026-10-20", "2026-10-30", "2026-11-09", "2026-11-19"})
	// Soon: every 10 days, last 4 days ago.
	add("soon", []string{"2026-10-07", "2026-10-17", "2026-10-27", "2026-11-06", "2026-11-16", "2026-11-27"})
	h, err := Read([]byte(orders), nil)
	if err != nil {
		t.Fatal(err)
	}
	today := day("2026-12-01")
	if o := h.Outlook("stop", today, 5); o.Boost != BoostStopped || !strings.HasPrefix(o.Reason, "Stopped ordering") {
		t.Fatalf("stopped = %+v", o)
	}
	if o := h.Outlook("due", today, 5); o.Boost != 1 || o.LikelyDay != 1 || !strings.HasPrefix(o.Reason, "Due:") {
		t.Fatalf("due = %+v", o)
	}
	if o := h.Outlook("soon", today, 10); o.LikelyDay != 7 || !strings.HasPrefix(o.Reason, "Next order likely on day 7") {
		t.Fatalf("soon = %+v", o)
	}
	if o := h.Outlook("nobody", today, 5); o.Reason != "No orders yet." || o.SinceOrder != never {
		t.Fatalf("new = %+v", o)
	}
}

func TestExampleProductsAndSeasons(t *testing.T) {
	today := Day(time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC))
	orders, visits, _ := Example(today)
	h, err := Read(orders, visits)
	if err != nil {
		t.Fatal(err)
	}
	if h.Products < 10 {
		t.Fatalf("%d products", h.Products)
	}
	// Rows of one order are one order.
	lines := bytes.Count(orders, []byte("\n")) - 1
	if h.Orders >= lines {
		t.Fatalf("%d orders from %d rows", h.Orders, lines)
	}
	suggested, seasons := 0, 0
	for id, c := range h.Customers {
		got := h.Suggest(id)
		if len(got) > MaxSuggestions {
			t.Fatalf("%s: %v", id, got)
		}
		for _, p := range got {
			for _, o := range c.Orders {
				if slices.Contains(o.Products, p) {
					t.Fatalf("%s already buys %s", id, p)
				}
			}
		}
		if len(got) > 0 {
			suggested++
		}
		if o := h.Outlook(id, today, 7); strings.Contains(o.Reason, "Season") {
			seasons++
		}
	}
	if suggested < 50 || seasons == 0 {
		t.Fatalf("%d customers with suggestions, %d with a season", suggested, seasons)
	}
	if got := (&History{}).Suggest("C-0001"); got != nil {
		t.Fatalf("no products: %v", got)
	}
	t.Logf("%d products, %d orders from %d rows, %d customers with suggestions, %d in season; C-0001: %v", h.Products, h.Orders, lines, suggested, seasons, h.Suggest("C-0001"))
}

func TestRecentKeepsTheLastMonths(t *testing.T) {
	today := Day(time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC))
	orders, visits, _ := Example(today)
	h, err := Read(orders, visits)
	if err != nil {
		t.Fatal(err)
	}
	all, last := h.Orders, h.Last
	if err := h.Recent(0); err != nil || h.Orders != all {
		t.Fatalf("0 months changed it: %v, %d orders", err, h.Orders)
	}
	if err := h.Recent(6); err != nil {
		t.Fatal(err)
	}
	months := 6.0
	from := last - int(months*MonthDays)
	if h.Orders >= all || h.Orders == 0 || h.First < from || h.Last != last {
		t.Fatalf("6 months: %d of %d orders, days %d..%d, from %d", h.Orders, all, h.First, h.Last, from)
	}
	n := 0
	for _, c := range h.Customers {
		for _, o := range c.Orders {
			if o.Day < from {
				t.Fatalf("order on day %d kept", o.Day)
			}
		}
		n += len(c.Orders)
	}
	if n != h.Orders {
		t.Fatalf("counted %d, h says %d", n, h.Orders)
	}
	// A window longer than the history keeps it all.
	before := h.Orders
	if err := h.Recent(60); err != nil || h.Orders != before {
		t.Fatalf("60 months: %v, %d of %d", err, h.Orders, before)
	}
}

func TestLookback(t *testing.T) {
	c := &Customer{ID: "A", Orders: []Order{{Day: 100, Amount: 10}, {Day: 140, Amount: 20}, {Day: 180, Amount: 30}}}
	d := c.At(200)
	if d.Orders30 != 1 || d.Orders90 != 2 || d.Total90 != 50 {
		t.Fatalf("default: %+v", d)
	}
	l := Lookback{Recent: 70, Longer: 110}
	f := c.AtWith(200, l)
	if f.Orders30 != 2 || f.Orders90 != 3 || f.Total90 != 60 || f.Before90 != 0 {
		t.Fatalf("70 and 110 days: %+v", f)
	}
	cols := f.Columns()
	if cols[2] != "orders_last_70d" || cols[3] != "orders_last_110d" || cols[4] != "order_total_last_110d" || cols[9] != "visits_last_70d" || cols[5] != ColAvgAmount {
		t.Fatalf("columns %v", cols)
	}
	if !slices.Equal(d.Columns(), FeatureColumns) {
		t.Fatalf("default columns %v", d.Columns())
	}
	for _, bad := range []Lookback{{Recent: 3}, {Recent: 60, Longer: 30}, {Average: 1000}} {
		if bad.Check() == nil {
			t.Errorf("%+v passed", bad)
		}
	}
	if (Lookback{}).Check() != nil || l.Check() != nil {
		t.Fatal("good lookbacks refused")
	}
}
