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
	"slices"
	"testing"
)

func TestPage(t *testing.T) {
	b := []byte("name, age\nann, 30\nbob,41\ncid,52\n")
	header, rows, total := Page(b, 1, 5)
	if !slices.Equal(header, []string{"name", "age"}) || total != 3 || len(rows) != 2 || rows[0][0] != "bob" || rows[1][1] != "52" {
		t.Fatalf("Page = %v %v %d", header, rows, total)
	}
	if _, rows, total := Page(b, 10, 5); len(rows) != 0 || total != 3 {
		t.Fatalf("past the end = %v %d", rows, total)
	}
	if header, rows, total := Page(nil, 0, 5); header != nil || rows != nil || total != 0 {
		t.Fatalf("empty = %v %v %d", header, rows, total)
	}
}
