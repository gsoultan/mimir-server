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
	"testing"
	"time"

	"github.com/gsoultan/mimir-server/internal/store"
)

func TestLastDue(t *testing.T) {
	jkt, _ := time.LoadLocation("Asia/Jakarta")
	// Wednesday 9 December 2026, 10:30 in Jakarta.
	now := time.Date(2026, 12, 9, 10, 30, 0, 0, jkt)
	at := func(d, h, m int) time.Time { return time.Date(2026, 12, d, h, m, 0, 0, jkt) }
	for _, c := range []struct {
		sc   store.SolutionSchedule
		want time.Time
	}{
		{store.SolutionSchedule{Every: "day", At: "06:00", TimeZone: "Asia/Jakarta"}, at(9, 6, 0)},
		{store.SolutionSchedule{Every: "day", At: "11:00", TimeZone: "Asia/Jakarta"}, at(8, 11, 0)},
		{store.SolutionSchedule{Every: "hour", At: "00:45", TimeZone: "Asia/Jakarta"}, at(9, 9, 45)},
		{store.SolutionSchedule{Every: "week", Weekday: 1, At: "07:00", TimeZone: "Asia/Jakarta"}, at(7, 7, 0)},
		{store.SolutionSchedule{Every: "week", Weekday: 3, At: "11:00", TimeZone: "Asia/Jakarta"}, at(2, 11, 0)},
		{store.SolutionSchedule{Every: "day", TimeZone: "Asia/Jakarta"}, at(9, 6, 0)},
	} {
		if got := lastDue(c.sc, now); !got.Equal(c.want) {
			t.Errorf("%+v: got %v, want %v", c.sc, got, c.want)
		}
	}
	if got := lastDue(store.SolutionSchedule{After: "x"}, now); !got.IsZero() {
		t.Errorf("after only: %v", got)
	}
}

// TestLastDueByCalendar checks monthly to yearly schedules on fixed dates:
// the last day, a day past a short month's end, 29 February, the month of
// a quarter, half year or year, and a run time a clock change skips.
func TestLastDueByCalendar(t *testing.T) {
	jkt, _ := time.LoadLocation("Asia/Jakarta")
	ber, _ := time.LoadLocation("Europe/Berlin")
	in := func(loc *time.Location, y int, m time.Month, d, h, min int) time.Time {
		return time.Date(y, m, d, h, min, 0, 0, loc)
	}
	for _, c := range []struct {
		name string
		sc   store.SolutionSchedule
		now  time.Time
		want time.Time
	}{
		{"month, last day, before it", store.SolutionSchedule{Every: "month", At: "06:00", TimeZone: "Asia/Jakarta"},
			in(jkt, 2026, 12, 29, 10, 0), in(jkt, 2026, 11, 30, 6, 0)},
		{"month, last day, on it", store.SolutionSchedule{Every: "month", At: "06:00", TimeZone: "Asia/Jakarta"},
			in(jkt, 2026, 12, 31, 6, 0), in(jkt, 2026, 12, 31, 6, 0)},
		{"month, day 31 in February", store.SolutionSchedule{Every: "month", Day: 31, At: "06:00", TimeZone: "Asia/Jakarta"},
			in(jkt, 2027, 3, 15, 0, 0), in(jkt, 2027, 2, 28, 6, 0)},
		{"month, day 30 in a leap February", store.SolutionSchedule{Every: "month", Day: 30, At: "06:00", TimeZone: "Asia/Jakarta"},
			in(jkt, 2028, 3, 1, 0, 0), in(jkt, 2028, 2, 29, 6, 0)},
		{"month, day 1 across the year", store.SolutionSchedule{Every: "month", Day: 1, At: "08:00", TimeZone: "Asia/Jakarta"},
			in(jkt, 2027, 1, 1, 7, 59), in(jkt, 2026, 12, 1, 8, 0)},
		{"quarter, last day", store.SolutionSchedule{Every: "quarter", At: "06:00", TimeZone: "Asia/Jakarta"},
			in(jkt, 2026, 12, 29, 0, 0), in(jkt, 2026, 9, 30, 6, 0)},
		{"quarter, first day of its first month", store.SolutionSchedule{Every: "quarter", Day: 1, Month: 1, At: "06:00", TimeZone: "Asia/Jakarta"},
			in(jkt, 2026, 12, 29, 0, 0), in(jkt, 2026, 10, 1, 6, 0)},
		{"quarter, 15th of its second month, not yet", store.SolutionSchedule{Every: "quarter", Day: 15, Month: 2, At: "06:00", TimeZone: "Asia/Jakarta"},
			in(jkt, 2026, 11, 14, 0, 0), in(jkt, 2026, 8, 15, 6, 0)},
		{"half year, last day", store.SolutionSchedule{Every: "semester", At: "06:00", TimeZone: "Asia/Jakarta"},
			in(jkt, 2026, 12, 29, 0, 0), in(jkt, 2026, 6, 30, 6, 0)},
		{"year, last day", store.SolutionSchedule{Every: "year", At: "23:00", TimeZone: "Asia/Jakarta"},
			in(jkt, 2026, 12, 31, 22, 0), in(jkt, 2025, 12, 31, 23, 0)},
		{"year, 29 February", store.SolutionSchedule{Every: "year", Month: 2, Day: 29, At: "06:00", TimeZone: "Asia/Jakarta"},
			in(jkt, 2027, 6, 1, 0, 0), in(jkt, 2027, 2, 28, 6, 0)},
		{"month, at a time the clocks skip", store.SolutionSchedule{Every: "month", At: "02:30", TimeZone: "Europe/Berlin"},
			in(ber, 2026, 4, 2, 0, 0), in(ber, 2026, 3, 31, 2, 30)},
		{"month, day the clocks go back", store.SolutionSchedule{Every: "month", Day: 25, At: "02:30", TimeZone: "Europe/Berlin"},
			in(ber, 2026, 10, 26, 0, 0), in(ber, 2026, 10, 25, 2, 30)},
	} {
		if got := lastDue(c.sc, c.now); !got.Equal(c.want) {
			t.Errorf("%s: got %v, want %v", c.name, got, c.want)
		}
	}
	// A clock change in the day itself: 29 March 2026 has no 02:30 in
	// Berlin; the run still comes, once, that day.
	sc := store.SolutionSchedule{Every: "month", Day: 29, At: "02:30", TimeZone: "Europe/Berlin"}
	got := lastDue(sc, in(ber, 2026, 3, 30, 0, 0))
	if y, m, d := got.Date(); y != 2026 || m != 3 || d != 29 {
		t.Errorf("clocks forward: %v", got)
	}
}
