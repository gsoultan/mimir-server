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
	"slices"
	"testing"
	"time"
)

func TestOffStep(t *testing.T) {
	day := func(s string) time.Time { d, _ := time.Parse(time.DateOnly, s); return d }
	rs := offRanges([]DayOff{
		{First: day("2026-12-24"), Last: day("2026-12-25")},
		{First: day("2026-12-10"), Last: day("2026-12-10")},
	})
	at := civil(day("2026-12-20"))
	if got := offStep(rs, at, 1); !slices.Equal(got, []float32{0, 4, 10}) {
		t.Errorf("a day: %v", got)
	}
	if got := offStep(rs, at, 7); !slices.Equal(got, []float32{2.0 / 7, 0, 10}) {
		t.Errorf("a week: %v", got)
	}
	if got := offStep(nil, at, 1); !slices.Equal(got, []float32{0, farOff, farOff}) {
		t.Errorf("none: %v", got)
	}
	// A month's slot covers its own days, February's 28 in 2026.
	months := cadences[3].cadence
	first, n := months.days(months.slot(day("2026-02-14")))
	if first != civil(day("2026-02-01")) || n != 28 {
		t.Errorf("February: %d, %d days", first, n)
	}
	if first, n := cadences[0].cadence.days(cadences[0].cadence.slot(day("2026-12-20").Add(15 * time.Hour))); first != at || n != 1 {
		t.Errorf("an hour: %d, %d", first, n)
	}
}
