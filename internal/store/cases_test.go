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

package store

import "testing"

func TestPickKnown(t *testing.T) {
	ks := []KnownAnswer{
		{ID: "a", Match: map[string]string{"customer": "1042"}, Label: "VIP"},
		{ID: "b", Match: map[string]string{"customer": "1042", "region": "Surabaya"}, Label: "Regular"},
		{ID: "c", Match: map[string]string{}, Label: "never"},
	}
	for _, tc := range []struct {
		fields map[string]string
		want   string
	}{
		{map[string]string{"customer": "1042"}, "a"},
		{map[string]string{"Customer": " 1042 ", "region": "Jakarta"}, "a"},
		{map[string]string{"customer": "1042", "REGION": "surabaya"}, "b"},
		{map[string]string{"customer": "10420"}, ""},
		{map[string]string{"region": "Surabaya"}, ""},
		{nil, ""},
	} {
		k, ok := PickKnown(ks, tc.fields)
		if got := map[bool]string{true: k.ID, false: ""}[ok]; got != tc.want {
			t.Errorf("PickKnown(%v) = %q, want %q", tc.fields, got, tc.want)
		}
	}
}
