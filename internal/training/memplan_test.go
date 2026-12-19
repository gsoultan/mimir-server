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
	"bytes"
	"fmt"
	"testing"

	"github.com/gsoultan/mimir-server/internal/arch"
)

// TestFitMemory checks that a table too big for a run's memory is
// narrowed to the rows that fit, each answer keeping its share, and that
// one that fits is left whole.
func TestFitMemory(t *testing.T) {
	var b bytes.Buffer
	b.WriteString("a,b,answer\n")
	for i := range 20000 {
		answer := "no"
		if i%10 == 0 {
			answer = "yes"
		}
		fmt.Fprintf(&b, "%d,%d,%s\n", i%97, i%13, answer)
	}
	parse := func() *Table {
		tb, err := ParseTable(bytes.NewReader(b.Bytes()), "answer", nil)
		if err != nil {
			t.Fatal(err)
		}
		return tb
	}
	a, ok := arch.Lookup("table-boost")
	if !ok {
		t.Fatal("no table-boost")
	}
	whole := parse()
	if left := whole.fitMemory(a, NeedMemory(a, whole.Rows, len(whole.Features))); left != 0 || whole.Rows != 20000 {
		t.Fatalf("a table that fits lost %d rows", left)
	}
	small := parse()
	budget := NeedMemory(a, 5000, len(small.Features))
	left := small.fitMemory(a, budget)
	if small.Rows+left != 20000 || small.Rows > 5000 || small.Rows < 4900 {
		t.Fatalf("kept %d rows and left %d, want about 5,000 kept", small.Rows, left)
	}
	if len(small.Y) != small.Rows || len(small.X) != small.Rows*len(small.Features) {
		t.Fatalf("%d rows but %d answers and %d numbers", small.Rows, len(small.Y), len(small.X))
	}
	yes := 0
	for _, y := range small.Y {
		if small.Classes[y] == "yes" {
			yes++
		}
	}
	if share := float64(yes) / float64(small.Rows); share < 0.095 || share > 0.105 {
		t.Fatalf("yes is %.3f of the rows kept, want 0.1", share)
	}
	again := parse()
	again.fitMemory(a, budget)
	if fmt.Sprint(again.X[:50]) != fmt.Sprint(small.X[:50]) {
		t.Fatal("the rows kept differ from one run to the next")
	}
}
