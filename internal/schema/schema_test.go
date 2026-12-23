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
	"hash/fnv"
	"math"
	"slices"
	"strings"
	"testing"
	"time"
)

// referenceText is the text encoding as first written, word by word.
func referenceText(s string, dims int) []float32 {
	out := make([]float32, dims)
	words := Words(s)
	for _, w := range words[:min(len(words), MaxWords)] {
		h := fnv.New32a()
		h.Write([]byte(w))
		out[h.Sum32()%uint32(dims)]++
	}
	var norm float64
	for i, n := range out {
		if n > 0 {
			out[i] = float32(math.Log1p(float64(n)))
			norm += float64(out[i] * out[i])
		}
	}
	if norm > 0 {
		scale := float32(1 / math.Sqrt(norm))
		for i := range out {
			out[i] *= scale
		}
	}
	return out
}

var texts = []string{
	"",
	"   ",
	"hello",
	"Hello, World!",
	"the THE The tHe",
	"it's a dog-eat-dog world; 42 dogs, 7 cats.",
	"Ünïcödé wörds, ÀÉÎÕÜ and straße and İstanbul",
	"日本語のテキスト、そして English mixed",
	"emoji 😀 split words 😀here",
	"bad utf8 \xff\xfe bytes",
	strings.Repeat("word ", MaxWords+50),
	strings.Repeat("a b ", MaxWords),
	"trailing word",
	"leading!!word",
}

func TestEncodeTextMatchesReference(t *testing.T) {
	for _, s := range texts {
		for _, dims := range []int{TextDims, WideText} {
			want := referenceText(s, dims)
			got := encodeText(nil, s, dims)
			if !slices.Equal(got, want) {
				t.Errorf("encodeText(%q, %d) differs from the reference encoding", s, dims)
			}
			// Appended after other numbers, and the same.
			if got := encodeText([]float32{1, 2}, s, dims); !slices.Equal(got[2:], want) || got[0] != 1 || got[1] != 2 {
				t.Errorf("encodeText(%q, %d) appended wrongly", s, dims)
			}
		}
		if got, want := CountWords(s), len(Words(s)); got != want {
			t.Errorf("CountWords(%q) = %d, want %d", s, got, want)
		}
	}
}

func TestEncodeRowReportsUnreadableNumbers(t *testing.T) {
	cols := []Column{{Name: "n", Kind: Number, Fill: 2.5}, {Name: "c", Kind: Category, Values: []string{"a", "b"}}, {Name: "t", Kind: Text}}
	var missed []int
	got := EncodeRow(nil, cols, []string{"x", "b", "hi"}, func(j int) { missed = append(missed, j) })
	if !slices.Equal(missed, []int{0}) {
		t.Fatalf("missed %v, want [0]", missed)
	}
	if len(got) != Width(cols) || got[0] != 2.5 || got[1] != 0 || got[2] != 1 {
		t.Fatalf("got %v", got[:3])
	}
	missed = nil
	EncodeRow(nil, cols, []string{"", "a", ""}, func(j int) { missed = append(missed, j) })
	if len(missed) != 0 {
		t.Fatalf("an empty cell counted as unreadable: %v", missed)
	}
	// Encode reads the same row the same way.
	if want := Encode(nil, cols, func(i int) string { return []string{"x", "b", "hi"}[i] }); !slices.Equal(want, got) {
		t.Fatal("Encode and EncodeRow differ")
	}
}

func TestDetectKeepsNumberRange(t *testing.T) {
	cols := Detect([]string{"n", "c"}, [][]string{{"3", "-1.5", "", "10"}, {"a", "b", "a", "a"}}, nil)
	if c := cols[0]; c.Kind != Number || c.Min != -1.5 || c.Max != 10 {
		t.Errorf("number column %+v: want range -1.5 to 10", c)
	}
	if c := cols[1]; c.Min != 0 || c.Max != 0 {
		t.Errorf("category column %+v has a range", c)
	}
	hinted := Detect([]string{"n"}, [][]string{{"7", "x", "2"}}, map[string]Kind{"n": Number})
	if c := hinted[0]; c.Min != 2 || c.Max != 7 {
		t.Errorf("hinted number column %+v: want range 2 to 7", c)
	}
}

// TestDetectDates checks that a column of dates becomes four numbers, not
// the many a text column does, and that a cell that holds no date reads
// as the column's middle.
func TestDetectDates(t *testing.T) {
	var days, words, codes []string
	for i := range 400 {
		days = append(days, fmt2(2024, 1+i%12, 1+i%28))
		words = append(words, "a long note about order "+strings.Repeat("x", i%7))
		codes = append(codes, "P"+strings.Repeat("1", 1+i%9))
	}
	days[3] = ""
	cols := Detect([]string{"ordered", "note", "code"}, [][]string{days, words, codes}, nil)
	if cols[0].Kind != Date || cols[0].Width() != DateWidth {
		t.Fatalf("ordered read as %s of %d numbers, want date of %d", cols[0].Kind, cols[0].Width(), DateWidth)
	}
	if cols[0].Fill < 2024 || cols[0].Fill > 2025 {
		t.Fatalf("its middle is %v, want within 2024", cols[0].Fill)
	}
	if cols[1].Kind == Date || cols[2].Kind == Date {
		t.Fatalf("note and code read as %s and %s", cols[1].Kind, cols[2].Kind)
	}
	got := EncodeRow(nil, cols[:1], []string{"2024-07-02"}, nil)
	if want := []float32{float32(2024 + 183.0/366), 7, 2, 2}; !slices.Equal(got, want) {
		t.Fatalf("2024-07-02 reads as %v, want %v", got, want)
	}
	got = EncodeRow(nil, cols[:1], []string{"soon"}, nil)
	if want := []float32{float32(cols[0].Fill), 0, 0, 0}; !slices.Equal(got, want) {
		t.Fatalf("a cell with no date reads as %v, want %v", got, want)
	}
	if !Date.Valid() {
		t.Fatal("a date column can't be picked")
	}
}

func fmt2(y, m, d int) string {
	return time.Date(y, time.Month(m), d, 0, 0, 0, 0, time.UTC).Format(time.DateOnly)
}

// An id is left out: UUIDs, codes and number columns named like an id
// that differ on every row. Amounts, messages and times that differ on
// every row are kept, and so is any column of a short table.
func TestDetectIDs(t *testing.T) {
	const n = 300
	names := []string{"order_id", "uuid_col", "invoice", "amount", "message", "created", "region"}
	values := make([][]string, len(names))
	for i := range n {
		values[0] = append(values[0], fmt.Sprint(1000+i))
		values[1] = append(values[1], fmt.Sprintf("%08x-1d2c-4b3a-9f8e-%012x", i*7919, i))
		values[2] = append(values[2], fmt.Sprintf("INV-%06d", i))
		values[3] = append(values[3], fmt.Sprintf("%d.%02d", 100+i*13, i%100))
		values[4] = append(values[4], fmt.Sprintf("please call me back about order %d today", i))
		values[5] = append(values[5], fmt.Sprintf("2024-01-%02dT%02d:%02d:00Z", 1+i%28, i%24, i%60))
		values[6] = append(values[6], []string{"north", "south"}[i%2])
	}
	want := []Kind{ID, ID, ID, Number, Text, Date, Category}
	for j, c := range Detect(names, values, nil) {
		if c.Kind != want[j] {
			t.Errorf("%s is %s, want %s", c.Name, c.Kind, want[j])
		}
		if c.Kind == ID && (c.Width() != 0 || len(c.Features()) != 0) {
			t.Errorf("id %s becomes %d numbers", c.Name, c.Width())
		}
	}
	short := Detect([]string{"order_id"}, [][]string{{"1", "2", "3"}}, nil)
	if short[0].Kind == ID {
		t.Error("a 3-row table's column is an id")
	}
	if c := Detect([]string{"order_id"}, [][]string{values[0]}, map[string]Kind{"order_id": Number}); c[0].Kind != Number {
		t.Errorf("a hint of number gave %s", c[0].Kind)
	}
	cols := Detect(names, values, nil)
	if got := EncodeRow(nil, cols, []string{"1", "u", "INV-1", "5", "hi there friend", "2024-01-01", "north"}, nil); len(got) != Width(cols) {
		t.Errorf("a row became %d numbers, want %d", len(got), Width(cols))
	}
}

func TestIDName(t *testing.T) {
	for _, c := range []struct {
		name string
		want bool
	}{{"id", true}, {"order_id", true}, {"customerId", true}, {"OrderID", true}, {"invoice_no", true}, {"UUID", true}, {"paid", false}, {"valid", false}, {"amount", false}, {"Grid", false}} {
		if IDName(c.name) != c.want {
			t.Errorf("IDName(%q) = %v", c.name, !c.want)
		}
	}
}

// TestTextColumnWidth checks that a text column found now becomes
// WideText numbers, several share the budget, and one read before Dims
// was kept still becomes TextDims, as the models made from it expect.
func TestTextColumnWidth(t *testing.T) {
	cols := Detect([]string{"note"}, [][]string{{"the parcel came late", "great service"}}, map[string]Kind{"note": Text})
	if cols[0].Dims != WideText || cols[0].Width() != WideText || len(cols[0].Features()) != WideText {
		t.Fatalf("a new text column: dims %d, width %d, want %d", cols[0].Dims, cols[0].Width(), WideText)
	}
	if got := EncodeRow(nil, cols, []string{"great service"}, nil); len(got) != WideText {
		t.Fatalf("a new text column encodes %d numbers, want %d", len(got), WideText)
	}
	old := Column{Name: "note", Kind: Text}
	if old.Width() != TextDims || len(EncodeRow(nil, []Column{old}, []string{"great service"}, nil)) != TextDims {
		t.Fatalf("a text column read before Dims was kept must stay %d numbers", TextDims)
	}
	for n, want := range map[int]int{1: 1024, 2: 1024, 3: 512, 4: 512, 8: 256, 16: 128, 40: 128} {
		if got := textDimsFor(n); got != want {
			t.Errorf("textDimsFor(%d) = %d, want %d", n, got, want)
		}
	}
}
