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

package schema

import (
	"fmt"
	"testing"
)

func TestSizedFindsALostTextWidth(t *testing.T) {
	want := []Column{{Name: "price", Kind: Number}, {Name: "note", Kind: Text, Dims: 1024}, {Name: "note#2", Kind: Text, Dims: 512}}
	lost := []Column{want[0], {Name: "note", Kind: Text}, {Name: "note#2", Kind: Text}}
	got := Sized(lost, Features(want))
	if Width(got) != Width(want) || got[1].Dims != 1024 || got[2].Dims != 512 {
		t.Fatalf("got %+v", got)
	}
	if lost[1].Dims != 0 {
		t.Fatal("changed the columns it was given")
	}
	old := []Column{{Name: "note", Kind: Text}}
	if got := Sized(old, Features(old)); got[0].Dims != 0 {
		t.Fatalf("a column of the old width changed: %+v", got[0])
	}
}

// An order's id is on each of the order's lines, so it repeats. It is
// still an id, and not text to read words in.
func TestRepeatedUUIDIsAnID(t *testing.T) {
	var ids, notes []string
	for i := range 3000 {
		ids = append(ids, fmt.Sprintf("%032x", (i/5*4+min(i%5, 3))*7919))
		notes = append(notes, fmt.Sprintf("arrived late and broken, case %d of the week", i))
	}
	cols := Detect([]string{"order", "note"}, [][]string{ids, notes}, nil)
	if cols[0].Kind != ID || cols[1].Kind != Text {
		t.Fatalf("order reads as %s and note as %s", cols[0].Kind, cols[1].Kind)
	}
}
