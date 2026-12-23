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
	"fmt"
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/plain"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/tidy"
)

// shopFile is a table as a program set to Indonesian writes it: prices
// from 100 to 5.050, one in five unknown, and dear from 2.500 up.
func shopFile() []byte {
	var b strings.Builder
	b.WriteString("harga;lunas;kelas\n")
	for i := range 100 {
		v := 100 + i*50
		price := fmt.Sprint(v)
		if v >= 1000 {
			price = fmt.Sprintf("%d.%03d", v/1000, v%1000)
		}
		if i%5 == 4 {
			price = "NULL"
		}
		paid := []string{"Ya", "tidak", "", "TIDAK"}[i%4]
		class := "murah"
		if v >= 2500 {
			class = "mahal"
		}
		fmt.Fprintf(&b, "%s;%s;%s\n", price, paid, class)
	}
	return []byte(b.String())
}

func columnOf(t *testing.T, cols []schema.Column, name string) schema.Column {
	t.Helper()
	for _, c := range cols {
		if c.Name == name {
			return c
		}
	}
	t.Fatalf("no column %s in %v", name, cols)
	return schema.Column{}
}

func TestParseTableKeepsUnknownApart(t *testing.T) {
	td := tidy.Read(shopFile(), tidy.Options{})
	tb, err := ParseTable(strings.NewReader(string(td.CSV)), "kelas", nil, td.Known()...)
	if err != nil {
		t.Fatal(err)
	}
	price, paid := columnOf(t, tb.Columns, "harga"), columnOf(t, tb.Columns, "lunas")
	if price.Kind != schema.Number || price.Reads != plain.Comma || !price.Blank || price.Max != 5000 || price.Min != 100 {
		t.Fatalf("harga is %+v", price)
	}
	if paid.Kind != schema.YesNo || !paid.Blank {
		t.Fatalf("lunas is %+v", paid)
	}
	if want := []string{"harga", "harga" + schema.IsEmpty, "lunas", "lunas" + schema.IsEmpty}; fmt.Sprint(tb.Features) != fmt.Sprint(want) {
		t.Fatalf("features %v, want %v", tb.Features, want)
	}
	// Row 4 has no price: its column says so, and no other row's does.
	for i := range tb.Rows {
		if got, want := tb.X[i*4+1] != 0, i%5 == 4; got != want {
			t.Fatalf("row %d: empty is %v", i, got)
		}
		if got, want := tb.X[i*4+3] != 0, i%4 == 2; got != want {
			t.Fatalf("row %d: lunas empty is %v", i, got)
		}
	}
	// A column stays as it was taught when fresh rows leave fewer empty.
	again, err := ParseTable(strings.NewReader("harga,lunas,kelas\n"+strings.Repeat("100,ya,murah\n3000,tidak,mahal\n", 20)), "kelas", nil, tb.Columns...)
	if err != nil || !columnOf(t, again.Columns, "harga").Blank {
		t.Fatalf("a second read: %v, %v", again, err)
	}
}

// A dataset from before columns said how they are written keeps its
// reading: its models learned 1.250 as one and a quarter.
func TestOldDatasetsReadAsBefore(t *testing.T) {
	old := store.Dataset{Columns: []schema.Column{{Name: "harga", Kind: schema.Number}, {Name: "lunas", Kind: schema.YesNo}}}
	b := []byte("harga,lunas,kelas\n1.250,YES,mahal\n950,,murah\n")
	got, known := Tidy(b, old)
	if string(got) != string(b) || known != nil {
		t.Fatalf("an old dataset's rows became %q, %v", got, known)
	}
	csv := "harga,lunas,kelas\n" + strings.Repeat("1.250,yes,mahal\n950,,murah\n,no,murah\n", 20)
	tb, err := ParseTable(strings.NewReader(csv), "kelas", nil)
	if err != nil {
		t.Fatal(err)
	}
	c := columnOf(t, tb.Columns, "harga")
	if c.Reads != "" || c.Blank || c.Min != 1.25 || len(tb.Features) != 2 {
		t.Fatalf("harga is %+v, features %v", c, tb.Features)
	}
	if v := c.Plain("1.250"); v != "1.250" {
		t.Fatalf("an old model is asked with %q", v)
	}
	// One with a style reads fresh rows the way it did.
	now := store.Dataset{Columns: []schema.Column{{Name: "harga", Kind: schema.Number, Reads: plain.Comma, Blank: true}, {Name: "kelas", Kind: schema.Category, Reads: plain.Usual}}}
	got, known = Tidy([]byte("harga;kelas\n1.250;mahal\nn/a;murah\n"), now)
	if string(got) != "harga,kelas\n1250,mahal\n,murah\n" || !columnOf(t, known, "harga").Blank {
		t.Fatalf("fresh rows became %q, %v", got, known)
	}
}
