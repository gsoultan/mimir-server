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

import "testing"

// TestHeldBack counts the rows boosting keeps back, and none for a
// learner that learns from all of them.
func TestHeldBack(t *testing.T) {
	boost, _ := Lookup("table-boost")
	forest, _ := Lookup("table-forest")
	for _, tc := range []struct {
		a          Architecture
		rows, want int
	}{
		{boost, 1000, 100}, {boost, 49, 0}, {boost, 50, 5}, {forest, 1000, 0},
	} {
		if got := tc.a.Learner.HeldBack(tc.rows); got != tc.want {
			t.Errorf("%s of %d rows holds back %d, want %d", tc.a.Name, tc.rows, got, tc.want)
		}
	}
	var none *Learner
	if none.HeldBack(1000) != 0 {
		t.Error("no learner held rows back")
	}
}
