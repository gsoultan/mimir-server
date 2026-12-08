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
	"slices"
	"testing"
	"time"

	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/store"
)

func TestApplyDaysOff(t *testing.T) {
	d := func(s string) time.Time { v, _ := time.Parse(time.DateOnly, s); return v }
	// Mon Dec 21 to Sat Dec 26, Sunday skipped by the weekdays.
	dates := []time.Time{d("2026-12-21"), d("2026-12-22"), d("2026-12-23"), d("2026-12-24"), d("2026-12-25"), d("2026-12-26")}
	ds, err := forecast.ReadDaysOff([]byte("date,end_date,salesperson_id,name\n" +
		"2026-12-24,,,Cuti bersama\n2026-12-25,,,Christmas\n2026-12-21,2026-12-22,S-001,Leave\n2026-12-23,,s-002,Leave\n" +
		"2026-12-23,,S-999,Leave\n2027-01-01,,,New Year\n"))
	if err != nil {
		t.Fatal(err)
	}
	people := []store.PlanSalesperson{{ID: "S-001"}, {ID: "S-002"}, {ID: "S-003"}}
	off := applyDaysOff(dates, ds, people)
	if len(off.dates) != 4 || !off.dates[3].Equal(d("2026-12-26")) {
		t.Fatalf("dates left: %v", off.dates)
	}
	// Someone not in the plan, and a day after it, aren't kept.
	if len(off.kept) != 4 {
		t.Fatalf("kept %+v", off.kept)
	}
	if l := off.leave["S-001"]; !slices.Equal(l.days, []int{1, 2}) || len(l.rows) != 1 || l.rows[0].End != "2026-12-22" {
		t.Fatalf("S-001: %+v", l)
	}
	if l := off.leave["S-002"]; !slices.Equal(l.days, []int{3}) {
		t.Fatalf("S-002: %+v", l)
	}
	if _, ok := off.leave["S-003"]; ok {
		t.Fatal("S-003 has no leave")
	}
	// No days off leave the dates as they are.
	if off := applyDaysOff(dates, nil, people); len(off.dates) != len(dates) || off.kept != nil || off.leave != nil {
		t.Fatalf("no days off: %+v", off)
	}
	// Uploaded days off keep through the settings.
	if back := forecastDaysOff(storeDaysOff(ds)); !slices.Equal(back, ds) {
		t.Fatalf("round trip: %+v", back)
	}
}
