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
	"errors"
	"slices"
	"strings"
	"testing"
)

func TestCompareTables(t *testing.T) {
	old := []byte("a,b,y\n1,2,x\n3,4,z\n5,6,x\n")
	cases := []struct {
		name, newer      string
		added, removed   []string
		rows, overlap    int
		identical, alike bool
	}{
		{"same rows, other order and column order", "b,a,y\n6,5,x\n2,1,x\n4,3,z\n", nil, nil, 3, 3, true, true},
		{"more rows", "a,b,y\n1,2,x\n3,4,z\n5,6,x\n7,8,z\n", nil, nil, 4, 3, false, true},
		{"a row repeated", "a,b,y\n1,2,x\n1,2,x\n3,4,z\n", nil, nil, 3, 3, false, true},
		{"new rows only", "a,b,y\n9,9,x\n", nil, nil, 1, 0, false, true},
		{"a column added and one gone", "a,c,y\n1,0,x\n", []string{"c"}, []string{"b"}, 1, 1, false, false},
		{"spaces trimmed", "a, b,y\n 1, 2 ,x\n", nil, nil, 1, 1, false, true},
	}
	for _, c := range cases {
		got, err := CompareTables(old, []byte(c.newer), "y")
		if err != nil {
			t.Fatalf("%s: %v", c.name, err)
		}
		if !slices.Equal(got.Added, c.added) || !slices.Equal(got.Removed, c.removed) || got.Rows != c.rows || got.Overlap != c.overlap || got.Identical != c.identical || got.SameColumns() != c.alike {
			t.Errorf("%s: %+v", c.name, got)
		}
	}
	// With the old rows gone, nothing overlaps.
	if got, err := CompareTables(nil, old, "y"); err != nil || got.Overlap != 0 || got.Rows != 3 || got.Identical {
		t.Fatalf("no old rows: %+v, %v", got, err)
	}
}

func TestAddRows(t *testing.T) {
	old := []byte("a,b,y\n1,2,x\n3,4,z\n")
	out, added, dups, err := AddRows(old, []byte("y,b,a\nz,4,3\nx,6,5\nx,6,5\n"))
	if err != nil || added != 2 || dups != 1 {
		t.Fatalf("AddRows = %d added, %d left out, %v", added, dups, err)
	}
	if want := "a,b,y\n1,2,x\n3,4,z\n5,6,x\n5,6,x\n"; string(out) != want {
		t.Fatalf("rows %q, want %q", out, want)
	}
	if _, _, _, err := AddRows(old, []byte("a,c,y\n1,2,x\n")); !errors.Is(err, ErrBadTable) || !strings.Contains(err.Error(), "same columns") {
		t.Fatalf("other columns: %v", err)
	}
}
