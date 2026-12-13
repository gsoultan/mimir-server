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

package training

import (
	"math/rand/v2"
	"testing"
)

func TestRandomRow(t *testing.T) {
	b := []byte("age,city,bought\n30,Jakarta,yes\n41,Bandung,\n25,Surabaya,no\n")
	first := func(int) int { return 0 } // always takes the newest row seen
	header, row := RandomRow(b, "bought", first)
	if len(header) != 3 || header[1] != "city" {
		t.Fatalf("header = %v", header)
	}
	if row[0] != "25" {
		t.Fatalf("row = %v, want the last row with an answer", row)
	}
	never := func(n int) int { return n } // never picks a row
	if _, row = RandomRow(b, "bought", never); row != nil {
		t.Fatalf("row = %v, want none: pick never chose", row)
	}
	// Every row with an answer turns up; the one without never does.
	got := map[string]bool{}
	r := rand.New(rand.NewPCG(1, 2))
	for range 200 {
		_, row := RandomRow(b, "bought", r.IntN)
		got[row[1]] = true
	}
	if !got["Jakarta"] || !got["Surabaya"] || got["Bandung"] {
		t.Fatalf("rows picked = %v", got)
	}
	if _, row := RandomRow([]byte("a,b\n"), "", r.IntN); row != nil {
		t.Fatalf("row = %v from a table with no rows", row)
	}
}
