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
	"hash/fnv"
	"math"
	"slices"
	"strings"
	"testing"
	"time"
)

// referenceText is the text encoding as first written, word by word.
func referenceText(s string) []float32 {
	out := make([]float32, TextDims)
	words := Words(s)
	for _, w := range words[:min(len(words), MaxWords)] {
		h := fnv.New32a()
		h.Write([]byte(w))
		out[h.Sum32()%TextDims]++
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
		want := referenceText(s)
		got := encodeText(nil, s)
		if !slices.Equal(got, want) {
			t.Errorf("encodeText(%q) differs from the reference encoding", s)
		}
		// Appended after other numbers, and the same.
		if got := encodeText([]float32{1, 2}, s); !slices.Equal(got[2:], want) || got[0] != 1 || got[1] != 2 {
			t.Errorf("encodeText(%q) appended wrongly", s)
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
