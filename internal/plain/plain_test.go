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

package plain

import "testing"

func TestNumber(t *testing.T) {
	for _, tc := range []struct {
		in    string
		style Style
		want  string // "" is not a number
		mark  Mark
	}{
		{"1250", Usual, "1250", NoMark},
		{"08012", Usual, "08012", NoMark},
		{"-3.5", Usual, "-3.5", Commas},
		{"1.250", Usual, "1.250", EitherDot},
		{"1.250", Comma, "1250", EitherDot},
		{"1,250", Usual, "1250", EitherComma},
		{"1,250", Comma, "1.2500", EitherComma},
		{"1.2500", Comma, "1.2500", Commas},
		{"1.250,50", Usual, "1250.50", Dots},
		{"1,250.50", Comma, "1250.50", Commas},
		{"1.250.000", Usual, "1250000", Dots},
		{"12,34,567", Usual, "1234567", Commas},
		{"0,75", Usual, "0.75", Dots},
		{"0,755", Usual, "0.755", Dots},
		{"0.755", Comma, "0.755", Commas},
		{"Rp 1.250.000", Usual, "1250000", Dots},
		{"Rp15.000,-", Comma, "15000", EitherDot},
		{"-Rp 1.250,5", Comma, "-1250.5", Dots},
		{"IDR 2.500.000,00", Usual, "2500000.00", Dots},
		{"$40", Usual, "40", NoMark},
		{"US$ 1,250.75", Usual, "1250.75", Commas},
		{"-$40", Usual, "-40", NoMark},
		{"40 USD", Usual, "40", NoMark},
		{"(500)", Usual, "-500", NoMark},
		{"($1,500.25)", Usual, "-1500.25", Commas},
		{"500-", Usual, "-500", NoMark},
		{"12%", Usual, "12", NoMark},
		{"12,5 %", Usual, "12.5", Dots},
		{"1 250 000", Usual, "1250000", NoMark},
		{"1\u00a0250,5", Usual, "1250.5", NoMark},
		{"1'250.5", Usual, "1250.5", NoMark},
		{"1.2e6", Usual, "1.2e6", NoMark},
		{"\u22125", Usual, "-5", NoMark},
		{"1.2.3", Usual, "", NoMark},
		{"192.168.1.1", Usual, "", NoMark},
		{"31.12.2026", Usual, "", NoMark},
		{"2026-12-31", Usual, "", NoMark},
		{"0812 3456 789", Usual, "", NoMark},
		{"+62812345678", Usual, "+62812345678", NoMark},
		{"021-555", Usual, "", NoMark},
		{"0x10", Usual, "", NoMark},
		{"NaN", Usual, "", NoMark},
		{"Inf", Usual, "", NoMark},
		{"12 kg", Usual, "", NoMark},
		{"-", Usual, "", NoMark},
		{"Rp", Usual, "", NoMark},
		{"%", Usual, "", NoMark},
		{"()", Usual, "", NoMark},
	} {
		got, mark, ok := Number(tc.in, tc.style)
		if got != tc.want || ok != (tc.want != "") || ok && mark != tc.mark {
			t.Errorf("Number(%q, %s) = %q, %d, %v; want %q, %d", tc.in, tc.style, got, mark, ok, tc.want, tc.mark)
		}
		// What it writes reads the same again.
		if again, _, _ := Number(got, tc.style); ok && again != got && tc.in != tc.want {
			t.Errorf("Number(%q, %s) = %q, which reads as %q again", tc.in, tc.style, got, again)
		}
	}
}

func TestDate(t *testing.T) {
	for _, tc := range []struct {
		in    string
		style Style
		want  string
		order Order
	}{
		{"31/12/2026", Usual, "2026-12-31", DayFirst},
		{"31-12-2026", Usual, "2026-12-31", DayFirst},
		{"31.12.2026", Usual, "2026-12-31", DayFirst},
		{"31/12/26", Usual, "2026-12-31", DayFirst},
		{"5/12/2026", Usual, "2026-12-05", EitherOrder},
		{"5/12/2026", MonthFirst, "2026-05-12", EitherOrder},
		{"12/31/2026", Usual, "2026-12-31", MonthSecond},
		{"05/05/2026", Usual, "2026-05-05", AnyOrder},
		{"31 Desember 2026", Usual, "2026-12-31", AnyOrder},
		{"1 Agustus 2026", Usual, "2026-08-01", AnyOrder},
		{"31-Dec-26", Usual, "2026-12-31", AnyOrder},
		{"Kamis, 31 Des 2026", Usual, "2026-12-31", AnyOrder},
		{"December 31, 2026", Usual, "2026-12-31", AnyOrder},
		{"20261231", Usual, "2026-12-31", AnyOrder},
		{"2026/12/31", Usual, "2026-12-31", AnyOrder},
		{"2026-12-31", MonthFirst, "2026-12-31", AnyOrder},
		{"2026-12-31 08:30:00+07:00", Usual, "2026-12-31T08:30:00+07:00", AnyOrder},
		{"2026-12-31 08:30:00 +0700", Usual, "2026-12-31T08:30:00+07:00", AnyOrder},
		{"2026-12-31 08:30:00.123456+07", Usual, "2026-12-31T08:30:00+07:00", AnyOrder},
		{"2026-12-31T08:30:00Z", Usual, "2026-12-31T08:30:00Z", AnyOrder},
		{"31/12/2026 08:30", Usual, "2026-12-31T08:30:00", DayFirst},
		{"12/31/2026 8:30 PM", Usual, "2026-12-31T20:30:00", MonthSecond},
		{"31/12/2026 08:30 WIB", Usual, "2026-12-31T08:30:00+07:00", DayFirst},
		{"12/2026", Usual, "2026-12", AnyOrder},
		{"Des 2026", Usual, "2026-12", AnyOrder},
		{"46387", Serial, "2026-12-31", AnyOrder},
		{"46387.5", Serial, "2026-12-31T12:00:00", AnyOrder},
		{"1798675200", Unix, "2026-12-31T00:00:00", AnyOrder},
		{"1798675200000", Unix, "2026-12-31T00:00:00", AnyOrder},
		{"46387", Usual, "", AnyOrder},
		{"31/02/2026", Usual, "", AnyOrder},
		{"32/13/2026", Usual, "", AnyOrder},
		{"20261331", Usual, "", AnyOrder},
		{"1.2.3", Usual, "", AnyOrder},
		{"08:30", Usual, "", AnyOrder},
		{"hello world", Usual, "", AnyOrder},
		{"021-555-1234", Usual, "", AnyOrder},
	} {
		got, order, ok := Date(tc.in, tc.style)
		if got != tc.want || ok && order != tc.order {
			t.Errorf("Date(%q, %s) = %q, %d, %v; want %q, %d", tc.in, tc.style, got, order, ok, tc.want, tc.order)
		}
	}
}

func TestEmpty(t *testing.T) {
	for _, v := range []string{"", " ", "NULL", "null", "N/A", "#N/A", "NaN", "-", "--", `\N`, "(null)"} {
		if !Empty(v) {
			t.Errorf("Empty(%q) = false", v)
		}
	}
	for _, v := range []string{"0", "no", "none", "nil", "North", "-5"} {
		if Empty(v) {
			t.Errorf("Empty(%q) = true", v)
		}
	}
}

func TestYesNo(t *testing.T) {
	for v, want := range map[string]bool{"Ya": true, "YA": true, "yes": true, "1": true, "TRUE": true, "Tidak": false, "no": false, "0": false, "salah": false} {
		if yes, ok := YesNo(v); !ok || yes != want {
			t.Errorf("YesNo(%q) = %v, %v", v, yes, ok)
		}
	}
	if _, ok := YesNo("maybe"); ok {
		t.Error("YesNo(maybe) is ok")
	}
}
