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
