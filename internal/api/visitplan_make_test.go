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
	"time"

	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/store"
)

func TestVisitDay(t *testing.T) {
	d := func(s string) time.Time { v, _ := time.Parse(time.DateOnly, s); return v }
	// Mon to Sat, no Sunday.
	dates := []time.Time{d("2026-12-07"), d("2026-12-08"), d("2026-12-09"), d("2026-12-10"), d("2026-12-11"), d("2026-12-12"), d("2026-12-14")}
	today := forecast.Day(dates[0])
	for likely, want := range map[int]int{0: 0, 1: 1, 2: 1, 3: 2, 6: 5, 7: 6, 8: 6, 9: 7} {
		if got := visitDay(dates, today, likely); got != want {
			t.Errorf("likely day %d: visit on day %d, want %d", likely, got, want)
		}
	}
}

func TestOwnColumns(t *testing.T) {
	cs := []customer{
		{weight: 1, PlanStop: store.PlanStop{Value: 100}},
		{weight: 3, own: 500, PlanStop: store.PlanStop{Value: 100}},
		{weight: 0, PlanStop: store.PlanStop{Value: 100}, boost: 1.4},
	}
	ownColumns(cs)
	// The average priority is (1 + 3 + 0) / 3.
	if cs[0].boost != 0 || cs[1].Value != 500 || cs[1].boost != 3*3.0/4 || cs[2].boost != 0 {
		t.Fatalf("%+v", cs)
	}
}

func TestPaceOf(t *testing.T) {
	cs := make([]customer, 10)
	for i := range cs {
		cs[i].CustomerID, cs[i].Priority, cs[i].Value = string(rune('a'+i)), 0.5, float64(100*(i+1))
	}
	sp := store.PlanSalesperson{ID: "S-01", Target: 1000, Sold: 200}
	// On the 16th of a 30-day month half is gone: 200 of 1000 is behind.
	p := paceOf(sp, cs, nil, time.Date(2026, 11, 16, 0, 0, 0, 0, time.UTC))
	if !p.behind || p.target != 1000 || p.sold != 200 {
		t.Fatalf("%+v", p)
	}
	boosted := 0
	for _, c := range cs {
		if c.boost == targetBoost {
			boosted++
			if !strings.Contains(c.Reason, "target") || c.Value < 900 {
				t.Errorf("boosted %+v", c)
			}
		}
	}
	if boosted != 2 {
		t.Fatalf("%d boosted", boosted)
	}
	// On the 1st nobody is behind; no target, no pace.
	if p := paceOf(sp, cs, nil, time.Date(2026, 12, 1, 0, 0, 0, 0, time.UTC)); p.behind {
		t.Fatalf("on the 1st: %+v", p)
	}
	if p := paceOf(store.PlanSalesperson{ID: "S-02"}, cs, nil, time.Now()); p != (targetPace{}) {
		t.Fatalf("no target: %+v", p)
	}
}
