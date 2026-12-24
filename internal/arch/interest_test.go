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
	"math"
	"testing"

	"github.com/gsoultan/mimir/recommend"
)

func TestInterestCountsPicksNotPieces(t *testing.T) {
	// One customer bought item 0 once, 1,000 pieces, and item 1 three
	// times, a piece each.
	got := interest([]recommend.Event{{User: 0, Item: 0, Value: 1000}, {User: 0, Item: 1, Value: 1}, {User: 0, Item: 1, Value: 1}, {User: 0, Item: 1, Value: 1}})
	if len(got) != 2 || !(got[1].Value > got[0].Value) {
		t.Errorf("interest %v, want one event an item, the one bought three times ahead", got)
	}
	// A table of totals has only the amounts to go by.
	got = interest([]recommend.Event{{User: 0, Item: 0, Value: 9}, {User: 0, Item: 1, Value: 1}})
	if want := float32(math.Log(10)); math.Abs(float64(got[0].Value-want)) > 1e-5 || !(got[0].Value > got[1].Value) {
		t.Errorf("interest from totals %v, want the log of 1 + the total", got)
	}
}

func TestHoldLastHidesSomethingNew(t *testing.T) {
	// User 0 bought 5, then 6, then 5 again; user 1 only ever 5.
	train, held := holdLast([]recommend.Event{{User: 0, Item: 5}, {User: 1, Item: 5}, {User: 0, Item: 6}, {User: 0, Item: 5}, {User: 0, Item: 6}, {User: 1, Item: 5}})
	if len(held) != 1 || held[0] != (recommend.Event{User: 0, Item: 6}) {
		t.Fatalf("held %v, want user 0's item 6", held)
	}
	for _, e := range train {
		if e == held[0] {
			t.Errorf("the hidden item is still in %v", train)
		}
	}
	if len(train) != 4 {
		t.Errorf("train %v, want the four rows of item 5", train)
	}
}

func TestByDateOrdersRows(t *testing.T) {
	c := Cells{Header: []string{"who", "item", "day"}, Rows: [][]string{{"a", "x", "2026-03-01"}, {"a", "y", "2026-01-01"}, {"a", "z", "2026-02-01"}}}
	got := byDate(c, []int{2})
	if got[0][1] != "y" || got[1][1] != "z" || got[2][1] != "x" {
		t.Errorf("rows %v, want oldest first", got)
	}
	if c.Rows[0][1] != "x" {
		t.Error("the table's own rows were reordered")
	}
}
