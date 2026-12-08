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
	"math"
	"testing"
	"time"
)

func TestAUC(t *testing.T) {
	rows := []BackRow{{Ordered: true}, {Ordered: false}, {Ordered: true}, {Ordered: false}}
	if a := AUC(rows, []float64{0.9, 0.1, 0.8, 0.2}); a != 1 {
		t.Fatalf("perfect: %v", a)
	}
	if a := AUC(rows, []float64{0.1, 0.9, 0.2, 0.8}); a != 0 {
		t.Fatalf("backwards: %v", a)
	}
	if a := AUC(rows, []float64{0.5, 0.5, 0.5, 0.5}); a != 0.5 {
		t.Fatalf("ties: %v", a)
	}
}

func TestBacktestAndProve(t *testing.T) {
	today := Day(time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC))
	orders, visits, _ := Example(today)
	h, err := Read(orders, visits)
	if err != nil {
		t.Fatal(err)
	}
	rows, err := h.Backtest(today, 1)
	if err != nil {
		t.Fatal(err)
	}
	if len(rows) < 6*150 {
		t.Fatalf("%d rows", len(rows))
	}
	// A stand-in forecast: the more overdue, the likelier; the usual
	// amount as the amount.
	chance, amount := make([]float64, len(rows)), make([]float64, len(rows))
	for i, r := range rows {
		chance[i] = math.Min(0.95, 0.05+0.4*math.Min(r.F.Due, 2))
		amount[i] = r.F.AvgAmount
	}
	c := Prove(rows, chance, amount)
	if c.Ordered == 0 || c.Rate <= 0 || c.Rate >= 1 || len(c.Gain) != 10 || len(c.Calibration) == 0 || len(c.Sizes) != 3 || len(c.Points) == 0 {
		t.Fatalf("check: %+v", c)
	}
	last := c.Gain[9]
	if math.Abs(last.Orders-1) > 1e-9 || math.Abs(last.Sales-1) > 1e-9 {
		t.Fatalf("all customers reach all orders: %+v", last)
	}
	for i := 1; i < 10; i++ {
		if c.Gain[i].Orders < c.Gain[i-1].Orders {
			t.Fatalf("gain falls at %d: %+v", i, c.Gain)
		}
	}
	// Ranking by how overdue does better than guessing at the top.
	if c.Gain[1].Orders <= 0.2 || c.AUC <= 0.55 {
		t.Fatalf("top 20%% reach %.2f of orders, AUC %.2f", c.Gain[1].Orders, c.AUC)
	}
	n := 0
	for _, b := range c.Calibration {
		n += b.Customers
		if b.Given < b.From || b.Given > b.To {
			t.Fatalf("bin %+v", b)
		}
	}
	if n != len(rows) {
		t.Fatalf("bins hold %d of %d", n, len(rows))
	}
	if s := Shuffled(rows, 0); len(s) != len(rows) || s[0][ColSnapshot] == "" {
		t.Fatalf("shuffled: %d", len(s))
	}
	t.Logf("%d rows, %.0f%% ordered; top 20%%: %.0f%% of orders, %.0f%% of sales; overdue rule %.0f%%; AUC %.2f", c.Rows, c.Rate*100, c.Gain[1].Orders*100, c.Gain[1].Sales*100, c.Gain[1].Overdue*100, c.AUC)
}
