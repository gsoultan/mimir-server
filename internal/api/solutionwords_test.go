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
)

// TestNormWord gives what it always gave, and nothing new for a word
// already plain.
func TestNormWord(t *testing.T) {
	for _, s := range []string{"", "yes", "jakarta", "new york", "New York", " new york", "new  york", "new york ", "a\tb", "Ünïcode", "x y", " ", "  ", "abc123-_./"} {
		want := strings.ToLower(strings.Join(strings.Fields(s), " "))
		if got := normWord(s); got != want {
			t.Errorf("normWord(%q) = %q, want %q", s, got, want)
		}
	}
	if n := testing.AllocsPerRun(100, func() { _ = normWord("new york") }); n != 0 {
		t.Errorf("normWord of a plain word allocates %v times", n)
	}
}

// TestColAt finds a column whatever its case, with nothing made.
func TestColAt(t *testing.T) {
	at := map[string]int{"customer": 0, "amount due": 1, "ünit": 2}
	for col, want := range map[string]int{"customer": 0, "Customer": 0, "AMOUNT DUE": 1, "Ünit": 2, "ünit": 2, "missing": -1, strings.Repeat("A", 200): -1} {
		i, ok := colAt(at, col)
		if (want < 0 && ok) || (want >= 0 && (!ok || i != want)) {
			t.Errorf("colAt(%q) = %d, %v; want %d", col, i, ok, want)
		}
	}
	if n := testing.AllocsPerRun(100, func() { colAt(at, "Customer") }); n != 0 {
		t.Errorf("colAt allocates %v times", n)
	}
}
