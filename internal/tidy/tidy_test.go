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

package tidy

import (
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/plain"
	"github.com/gsoultan/mimir-server/internal/schema"
)

// one is a table of one column after a column of row numbers.
func one(name string, cells ...string) []byte {
	var b strings.Builder
	b.WriteString("row,\"" + name + "\"\n")
	for i, c := range cells {
		b.WriteString(string(rune('1'+i)) + ",\"" + c + "\"\n")
	}
	return []byte(b.String())
}

// cellsOf are the cells of the second column.
func cellsOf(t *testing.T, b []byte) string {
	t.Helper()
	r := reader(b, ',')
	recs, err := r.ReadAll()
	if err != nil {
		t.Fatal(err)
	}
	var out []string
	for _, rec := range recs[1:] {
		out = append(out, rec[1])
	}
	return strings.Join(out, "|")
}

func TestRead(t *testing.T) {
	for _, tc := range []struct {
		what  string
		name  string
		cells []string
		o     Options
		want  string
		reads plain.Style
		doubt Doubt
	}{
		{"dots and a comma", "amount", []string{"1.250,50", "950", "1.250"}, Options{}, "1250.50|950|1250", plain.Comma, ""},
		{"rupiah", "nilai", []string{"Rp 1.250.000", "Rp 15.000", "Rp 500"}, Options{}, "1250000|15000|500", plain.Comma, ""},
		{"rupiah thousands alone", "nilai", []string{"Rp 15.000", "Rp 20.000"}, Options{}, "15000|20000", plain.Comma, ""},
		{"the usual style", "amount", []string{"1,250.50", "950", "1,250"}, Options{}, "1250.50|950|1250", plain.Usual, ""},
		{"thousands beside small numbers", "qty", []string{"950", "1.250", "2.100", "12.000"}, Options{}, "950|1250|2100|12000", plain.Comma, Thousands},
		{"decimals of any length", "kg", []string{"1.250", "1.5", "2"}, Options{}, "1.250|1.5|2", plain.Usual, ""},
		{"a leading zero", "kg", []string{"1.250", "0.755", "2"}, Options{}, "1.250|0.755|2", plain.Usual, ""},
		{"big numbers without dots", "x", []string{"1.250", "1.350", "1.450", "1250", "3"}, Options{}, "1.250|1.350|1.450|1250|3", plain.Usual, ""},
		{"three decimals throughout", "weight", []string{"1.250", "3.125"}, Options{}, "1.250|3.125", plain.Usual, Decimals},
		{"money with three digits", "harga", []string{"15.000", "12.500"}, Options{}, "15000|12500", plain.Comma, Thousands},
		{"money from a database", "harga", []string{"950.000", "12.500"}, Options{Query: true}, "950.000|12.500", plain.Usual, ""},
		{"known to be commas", "weight", []string{"1.250", "3.125"}, Options{Known: []schema.Column{{Name: "weight", Reads: plain.Comma}}}, "1250|3125", plain.Comma, ""},
		{"percent, brackets and dollars", "x", []string{"12%", "(500)", "$40", "7.5"}, Options{}, "12|-500|40|7.5", plain.Usual, ""},
		{"no value", "x", []string{"5", "NULL", "N/A", "-", "none", ""}, Options{}, "5|||||", plain.Usual, ""},
		{"none among words", "colour", []string{"red", "none", "N/A", "blue"}, Options{}, "red|none||blue", plain.Usual, ""},
		{"an id", "order_no", []string{"1.250", "1.251"}, Options{}, "1.250|1.251", plain.Usual, ""},
		{"a phone number", "phone", []string{"0812 3456 789", "08123"}, Options{}, "0812 3456 789|08123", plain.Usual, ""},
		{"day first", "date", []string{"31/12/2026", "05/12/2026"}, Options{}, "2026-12-31|2026-12-05", plain.Usual, ""},
		{"month first", "date", []string{"12/31/2026", "05/12/2026"}, Options{}, "2026-12-31|2026-05-12", plain.MonthFirst, ""},
		{"either", "date", []string{"05/12/2026", "06/12/2026"}, Options{}, "2026-12-05|2026-12-06", plain.Usual, DayFirst},
		{"months in words", "tanggal", []string{"31 Desember 2026", "1 Agustus 2026"}, Options{}, "2026-12-31|2026-08-01", plain.Usual, ""},
		{"digits alone", "date_key", []string{"20261231", "20260101"}, Options{}, "2026-12-31|2026-01-01", plain.Usual, ""},
		{"a spreadsheet's days", "tanggal", []string{"46022", "46023"}, Options{}, "2025-12-31|2026-01-01", plain.Serial, ""},
		{"numbers like those days", "distance", []string{"46022", "46023"}, Options{}, "46022|46023", plain.Usual, ""},
		{"seconds since 1970", "created_at", []string{"1798675200", "1798675260"}, Options{}, "2026-12-31T00:00:00|2026-12-31T00:01:00", plain.Unix, ""},
		{"a zone after a space", "at", []string{"2026-12-31 08:30:00+07:00"}, Options{}, "2026-12-31T08:30:00+07:00", plain.Usual, ""},
		{"plain dates", "date", []string{"2026-12-31", "2026-12-31 08:30:00", "2026-12"}, Options{}, "2026-12-31|2026-12-31 08:30:00|2026-12", plain.Usual, ""},
		{"yes in any capitals", "member", []string{"Ya", "ya", "YA", "Ya", "Tidak", "NULL"}, Options{}, "Ya|Ya|Ya|Ya|Tidak|", plain.Usual, ""},
		{"Y and T", "member", []string{"Y", "T", "Y"}, Options{}, "ya|tidak|ya", plain.Usual, ""},
		{"T and F", "member", []string{"T", "F", "T"}, Options{}, "T|F|T", plain.Usual, ""},
		{"words", "city", []string{"Bandung", "Jakarta"}, Options{}, "Bandung|Jakarta", plain.Usual, ""},
	} {
		t.Run(tc.what, func(t *testing.T) {
			got := Read(one(tc.name, tc.cells...), tc.o)
			if s := cellsOf(t, got.CSV); s != tc.want {
				t.Errorf("cells %s, want %s", s, tc.want)
			}
			c := got.Columns[1]
			if c.Reads != tc.reads || c.Doubt != tc.doubt {
				t.Errorf("reads %q in doubt %q, want %q in doubt %q", c.Reads, c.Doubt, tc.reads, tc.doubt)
			}
			// What it wrote is plain, so reading it as known changes nothing.
			again := Read(got.CSV, Options{Known: got.Known(), Query: tc.o.Query})
			if s := cellsOf(t, again.CSV); s != tc.want {
				t.Errorf("read again: %s, want %s", s, tc.want)
			}
		})
	}
}

// A column that doesn't tell is read as the rest of its file is written.
func TestReadTheFileTells(t *testing.T) {
	got := Read([]byte("berat;total\n1,250;2.500.000\n3,125;1.000.000\n"), Options{})
	if want := "berat,total\n1.2500,2500000\n3.1250,1000000\n"; string(got.CSV) != want {
		t.Errorf("got %q, want %q", got.CSV, want)
	}
}

func TestSeparators(t *testing.T) {
	for in, want := range map[string]string{
		"a;b\n1,5;x\n2,5;y\n":            "a,b\n1.5,x\n2.5,y\n",
		"a\tb\n1\tx, y\n":                "a,b\n1,\"x, y\"\n",
		"a|b\n1|2\n":                     "a,b\n1,2\n",
		"sep=;\r\na;b\r\n1;2\r\n":        "a,b\n1,2\n",
		"\ufeffa;b\n1;2\n":               "a,b\n1,2\n",
		"\"a;b\",c\n1,2\n":               "\"a;b\",c\n1,2\n",
		"note;x\n\"one\ntwo\";1\nb;2\n":  "note,x\n\"one\ntwo\",1\nb,2\n",
		"note,x\nhello; world,1\nb,2\n":  "note,x\nhello; world,1\nb,2\n",
		"only\n1\n2\n":                   "only\n1\n2\n",
		"":                               "",
		"a;b\n1;\"broken\n":              "a;b\n1;\"broken\n",
		"id;name\n1;\"PT Maju; Jaya\"\n": "id,name\n1,PT Maju; Jaya\n",
	} {
		if got := string(Read([]byte(in), Options{}).CSV); got != want {
			t.Errorf("Read(%q) = %q, want %q", in, got, want)
		}
	}
	if got := string(Commas([]byte("a;b\n1.250;NULL\n"))); got != "a,b\n1.250,NULL\n" {
		t.Errorf("Commas = %q", got)
	}
}

// A table that is plain already isn't copied.
func TestReadLeavesPlain(t *testing.T) {
	b := []byte("id,when,x,ok\n1,2026-12-31,1.5,yes\n2,2026-12-30,2,no\n")
	if got := Read(b, Options{}); &got.CSV[0] != &b[0] {
		t.Error("a plain table was written again")
	}
}
