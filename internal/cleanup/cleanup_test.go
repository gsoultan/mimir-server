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

package cleanup

import (
	"errors"
	"strings"
	"testing"
	"time"
)

const table = `city,temp,size,ok
Jakarta,20,1,yes
jakarta,-999,,no
JAKARTA ,21,3,yes
Bandung,-999,,yes
Bandung,22,5,
Jakarta,20,1,yes
`

func TestApply(t *testing.T) {
	for _, tc := range []struct {
		what    string
		fixes   []Fix
		want    string
		changed []int64
	}{
		{"spellings", []Fix{{Kind: Spellings, Column: "city"}}, `city,temp,size,ok
Jakarta,20,1,yes
Jakarta,-999,,no
Jakarta,21,3,yes
Bandung,-999,,yes
Bandung,22,5,
Jakarta,20,1,yes
`, []int64{2}},
		{"code", []Fix{{Kind: Code, Column: "temp", Values: []string{"-999"}}}, `city,temp,size,ok
Jakarta,20,1,yes
jakarta,,,no
JAKARTA ,21,3,yes
Bandung,,,yes
Bandung,22,5,
Jakarta,20,1,yes
`, []int64{2}},
		{"duplicates", []Fix{{Kind: Duplicates}}, `city,temp,size,ok
Jakarta,20,1,yes
jakarta,-999,,no
JAKARTA ,21,3,yes
Bandung,-999,,yes
Bandung,22,5,
`, []int64{1}},
		{"fill numbers and words", []Fix{{Kind: Fill, Column: "size"}, {Kind: Fill, Column: "ok"}}, `city,temp,size,ok
Jakarta,20,1,yes
jakarta,-999,2,no
JAKARTA ,21,3,yes
Bandung,-999,2,yes
Bandung,22,5,yes
Jakarta,20,1,yes
`, []int64{2, 1}},
		{"drop", []Fix{{Kind: Drop, Column: "temp"}}, `city,size,ok
Jakarta,1,yes
jakarta,,no
JAKARTA ,3,yes
Bandung,,yes
Bandung,5,
Jakarta,1,yes
`, []int64{6}},
		{"in order", []Fix{{Kind: Spellings, Column: "city"}, {Kind: Duplicates}}, `city,temp,size,ok
Jakarta,20,1,yes
Jakarta,-999,,no
Jakarta,21,3,yes
Bandung,-999,,yes
Bandung,22,5,
`, []int64{2, 1}},
	} {
		t.Run(tc.what, func(t *testing.T) {
			got, fixes := Apply([]byte(table), tc.fixes)
			if string(got) != tc.want {
				t.Fatalf("got\n%s\nwant\n%s", got, tc.want)
			}
			for i, f := range fixes {
				if f.Changed != tc.changed[i] {
					t.Errorf("fix %d changed %d, want %d", i, f.Changed, tc.changed[i])
				}
			}
			again, _ := Apply(got, tc.fixes)
			if string(again) != string(got) {
				t.Errorf("made twice, the rows changed again:\n%s", again)
			}
		})
	}
}

func TestApplyNothing(t *testing.T) {
	if got, _ := Apply([]byte(table), nil); string(got) != table {
		t.Fatal("no fixes changed the rows")
	}
}

func TestCheck(t *testing.T) {
	header := []string{"city", "temp", "size", "ok"}
	for _, tc := range []struct {
		what  string
		fixes []Fix
		ok    bool
	}{
		{"fine", []Fix{{Kind: Spellings, Column: "city"}, {Kind: Duplicates}, {Kind: Code, Column: "temp", Values: []string{"-999"}}}, true},
		{"no column", []Fix{{Kind: Fill, Column: "price"}}, false},
		{"twice", []Fix{{Kind: Duplicates}, {Kind: Duplicates}}, false},
		{"the answer", []Fix{{Kind: Drop, Column: "ok"}}, false},
		{"after dropped", []Fix{{Kind: Drop, Column: "size"}, {Kind: Fill, Column: "size"}}, false},
		{"code not a number", []Fix{{Kind: Code, Column: "temp", Values: []string{"x"}}}, false},
		{"unknown", []Fix{{Kind: "paint", Column: "city"}}, false},
	} {
		err := Check(tc.fixes, header, "ok")
		if (err == nil) != tc.ok {
			t.Errorf("%s: err %v", tc.what, err)
		}
		if err != nil && !errors.Is(err, ErrBad) {
			t.Errorf("%s: %v isn't ErrBad", tc.what, err)
		}
	}
}

func TestRows(t *testing.T) {
	header := []string{"city", "temp", "when"}
	rows := [][]string{
		{"Jakarta", "20", "2026-01-02"},
		{"jakarta", "-999", "2027-05-01"},
		{"Bandung", "", "2026-01-03 10:00"},
		{"Jakarta", "20", "2026-01-02"},
	}
	today := time.Date(2026, 12, 23, 0, 0, 0, 0, time.UTC)
	for _, tc := range []struct {
		m    Match
		want string
	}{
		{Match{Kind: "duplicates"}, "Jakarta"},
		{Match{Kind: "empty", Column: "temp"}, "Bandung"},
		{Match{Kind: "code", Column: "temp", Values: []string{"-999"}}, "jakarta"},
		{Match{Kind: "variants", Column: "city"}, "Jakarta|jakarta|Jakarta"},
		{Match{Kind: "future", Column: "when"}, "jakarta"},
	} {
		got, err := Rows(header, rows, tc.m, today)
		if err != nil {
			t.Fatalf("%s: %v", tc.m.Kind, err)
		}
		var names []string
		for _, r := range got {
			names = append(names, r[0])
		}
		if s := strings.Join(names, "|"); s != tc.want {
			t.Errorf("%s: got %s, want %s", tc.m.Kind, s, tc.want)
		}
	}
	if _, err := Rows(header, rows, Match{Kind: "gap"}, today); err == nil {
		t.Error("a gap has rows to show")
	}
}
