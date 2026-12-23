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

// Package plain reads the cells of a table the ways people write them,
// 1.250,50, Rp 15.000, 31 Desember 2026 or N/A, and writes them the one
// way the rest of mimir reads: 1250.5, 15000, 2026-12-31 or nothing.
//
// Some cells can be read two ways: 1.250 is one and a quarter in one
// country and one thousand two hundred and fifty in another. The column
// tells which, so it is worked out once from all of its cells (see
// package tidy) and kept as a Style.
package plain

import (
	"math"
	"strconv"
	"strings"
	"time"
	"unicode/utf8"
)

// Style says how the cells of one column are written, where a cell alone
// doesn't tell. "" is no style: a column read before styles were kept,
// whose cells are read as they always were.
type Style string

const (
	// Usual is 1,250.5 and, for a date with the day and the month as
	// numbers, the day first.
	Usual Style = "usual"
	// Comma is 1.250,5: the comma before the decimals, the dot between
	// thousands.
	Comma Style = "comma"
	// MonthFirst is a date with the month before the day, 12/31/2026.
	MonthFirst Style = "month_first"
	// Serial is a date as spreadsheets keep it: days since 1899-12-30.
	Serial Style = "serial"
	// Unix is a date as seconds, or milliseconds, since 1970.
	Unix Style = "unix"
)

// Empty reports whether a cell says that nothing is known: it is blank,
// a dash, or a word that programs write for a missing value.
func Empty(v string) bool {
	v = strings.TrimSpace(v)
	if len(v) > 9 {
		return false
	}
	switch strings.ToLower(v) {
	case "", "-", "--", "---", "—", "–", "null", "(null)", "<null>", `\n`, "n/a", "#n/a", "<na>", "nan", "nat", "#null!", "#value!", "#ref!", "#div/0!", "#num!", "#name?":
		return true
	}
	return false
}

// EmptyWord reports whether a cell is a word that says nothing is known
// in a column of numbers, dates or yes and no, but may be a value of its
// own in a column of words, like "none".
func EmptyWord(v string) bool {
	switch strings.ToLower(strings.TrimSpace(v)) {
	case "none", "na", "nil", "n.a.", "kosong", "tidak ada", "unknown", "?":
		return true
	}
	return false
}

// YesNo reads a yes-or-no cell, in English or Indonesian. T is true, as
// databases write it; tidy tells a column of Y and T, for ya and tidak.
func YesNo(v string) (yes, ok bool) {
	if len(v) > 12 {
		return false, false
	}
	switch strings.ToLower(strings.TrimSpace(v)) {
	case "yes", "y", "true", "t", "1", "ya", "iya", "benar":
		return true, true
	case "no", "n", "false", "f", "0", "tidak", "tdk", "nggak", "salah":
		return false, true
	}
	return false, false
}

// Mark is what a number cell shows of how its column is written.
type Mark int

const (
	// NoMark: the cell reads the same in either style, like 950.
	NoMark Mark = iota
	// Dots: only the style with dots between thousands reads it well,
	// like 1.250.000 or 0,75.
	Dots
	// Commas: only the usual style reads it well, like 1,250.5 or 0.755.
	Commas
	// EitherDot is one dot before three digits, like 1.250.
	EitherDot
	// EitherComma is one comma before three digits, like 1,250.
	EitherComma
)

// money are the signs and words written beside an amount, longest first.
var money = []string{"us$", "idr", "usd", "eur", "gbp", "jpy", "sgd", "myr", "aud", "rp.", "rp", "rm", "s$", "a$", "$", "€", "£", "¥", "₹"}

// Rupiah reports whether a cell is an amount in rupiah, which is written
// with dots between thousands.
func Rupiah(v string) bool {
	v = strings.ToLower(strings.TrimLeft(v, " \t(-+"))
	return strings.HasPrefix(v, "rp") || strings.HasPrefix(v, "idr") || strings.HasSuffix(v, "idr")
}

// Number reads a number cell written in style s and writes it plainly:
// digits, a dot before the decimals and a minus sign. A cell that is
// plain already comes back as it is. mark says what the cell shows of its
// column's style.
//
// It never writes a number that reads another way in another style, so
// reading its answer again gives the same number: 1,125 with a comma
// before the decimals becomes 1.1250.
func Number(v string, s Style) (out string, mark Mark, ok bool) {
	v = strings.TrimSpace(v)
	if v == "" {
		return "", NoMark, false
	}
	if digits(v) {
		return v, NoMark, true
	}
	body, neg, touched := strip(v)
	if body == "" {
		return "", NoMark, false
	}
	// Only digits, dots, commas and thousands apart by spaces are left in
	// a number people write; 1.2e6, as programs do, reads as it is.
	dots, commas, gaps := 0, 0, 0
	for i := 0; i < len(body); i++ {
		switch c := body[i]; {
		case c >= '0' && c <= '9':
		case c == '.':
			dots++
		case c == ',':
			commas++
		case c == ' ' || c == '\'' || c == '_':
			gaps++
		default:
			if !touched {
				if f, err := strconv.ParseFloat(v, 64); err == nil && !math.IsNaN(f) && !math.IsInf(f, 0) && !strings.ContainsAny(v, "xX") {
					return v, NoMark, true
				}
			}
			return "", NoMark, false
		}
	}
	if gaps > 0 {
		whole, rest := body, ""
		if i := strings.IndexAny(body, ".,"); i >= 0 {
			whole, rest = body[:i], body[i:]
		}
		sep := " "
		for _, c := range []string{"'", "_"} {
			if strings.Contains(whole, c) {
				sep = c
			}
		}
		if strings.Count(whole, sep) != gaps || !grouped(whole, sep[0]) || dots+commas > 1 {
			return "", NoMark, false
		}
		body, touched = strings.ReplaceAll(whole, sep, "")+strings.Replace(rest, ",", ".", 1), true
		dots, commas = dots+commas, 0
		return write(body, neg, touched, v), NoMark, valid(body)
	}
	switch {
	case dots == 0 && commas == 0:
	case dots > 0 && commas > 0:
		// The last one comes before the decimals.
		if strings.LastIndexByte(body, ',') > strings.LastIndexByte(body, '.') {
			i := strings.IndexByte(body, ',')
			if commas > 1 || !grouped(body[:i], '.') {
				return "", NoMark, false
			}
			body, mark = strings.ReplaceAll(body[:i], ".", "")+"."+body[i+1:], Dots
		} else {
			i := strings.IndexByte(body, '.')
			if dots > 1 || !grouped(body[:i], ',') {
				return "", NoMark, false
			}
			body, mark = strings.ReplaceAll(body[:i], ",", "")+body[i:], Commas
		}
		touched = true
	case dots > 1:
		if !grouped(body, '.') {
			return "", NoMark, false
		}
		body, mark, touched = strings.ReplaceAll(body, ".", ""), Dots, true
	case commas > 1:
		if !grouped(body, ',') {
			return "", NoMark, false
		}
		body, mark, touched = strings.ReplaceAll(body, ",", ""), Commas, true
	case dots == 1:
		mark = Commas
		if grouped(body, '.') {
			mark = EitherDot
			if s == Comma {
				body, touched = strings.Replace(body, ".", "", 1), true
			}
		}
	default:
		mark = Dots
		if grouped(body, ',') {
			mark = EitherComma
		}
		touched = true
		if mark == EitherComma && s != Comma {
			body = strings.Replace(body, ",", "", 1)
		} else {
			body = strings.Replace(body, ",", ".", 1)
		}
	}
	if !valid(body) {
		return "", NoMark, false
	}
	return write(body, neg, touched, v), mark, true
}

// digits reports whether v is digits alone.
func digits(v string) bool {
	for i := 0; i < len(v); i++ {
		if v[i] < '0' || v[i] > '9' {
			return false
		}
	}
	return v != ""
}

// valid reports whether body is digits with at most one dot.
func valid(body string) bool {
	n := 0
	for i := 0; i < len(body); i++ {
		switch {
		case body[i] >= '0' && body[i] <= '9':
			n++
		case body[i] != '.':
			return false
		}
	}
	return n > 0 && strings.Count(body, ".") <= 1
}

// grouped reports whether v is digits in groups apart by sep, with three
// in the last one and two or three in those before it, as in India: the
// first group is one to three digits and doesn't start with 0. Without a
// sep, any digits will do.
func grouped(v string, sep byte) bool {
	parts := strings.Split(v, string(sep))
	if len(parts) == 1 {
		return digits(v)
	}
	for i, p := range parts {
		n := len(p)
		switch {
		case !digits(p):
			return false
		case i == 0 && (n > 3 || p[0] == '0'):
			return false
		case i == len(parts)-1 && n != 3:
			return false
		case i > 0 && i < len(parts)-1 && n != 3 && n != 2:
			return false
		}
	}
	return true
}

// write gives body its sign. An untouched cell stays as it was written.
func write(body string, neg, touched bool, was string) string {
	if !touched {
		return was
	}
	if strings.HasPrefix(body, ".") {
		body = "0" + body
	}
	body = strings.TrimSuffix(body, ".")
	// Three decimals after one to three digits could be thousands.
	if i := strings.IndexByte(body, '.'); i > 0 && grouped(body, '.') {
		body += "0"
	}
	if neg {
		return "-" + body
	}
	return body
}

// strip takes the sign, the money and the percent sign off a number.
// touched is whether what is left must be written anew.
func strip(v string) (body string, neg, touched bool) {
	if v[0] >= '0' && v[0] <= '9' && v[len(v)-1] >= '0' && v[len(v)-1] <= '9' && !strings.Contains(v, "\u00a0") {
		return v, false, false
	}
	b := strings.TrimSpace(strings.NewReplacer("\u00a0", " ", "\u202f", " ", "\u2212", "-", "’", "'").Replace(v))
	if b != v {
		touched = true
	}
	if len(b) > 2 && b[0] == '(' && b[len(b)-1] == ')' {
		b, neg, touched = strings.TrimSpace(b[1:len(b)-1]), true, true
	}
	sign := func() {
		if b == "" || neg {
			return
		}
		switch {
		case b[0] == '-':
			b, neg = strings.TrimSpace(b[1:]), true
		case b[0] == '+' && len(b) > 1 && b[1] != '0' && len(b) < 9: // a longer one is a phone number
			b, touched = b[1:], true
		}
	}
	sign()
	low := strings.ToLower(b)
	for _, m := range money {
		if rest, ok := strings.CutPrefix(low, m); ok && len(rest) > 0 {
			b, touched = strings.TrimSpace(b[len(b)-len(rest):]), true
			// Rp 15.000,- has no cents.
			b = strings.TrimSuffix(strings.TrimSuffix(b, ",-"), ".-")
			break
		}
		if rest, ok := strings.CutSuffix(low, m); ok && len(rest) > 0 {
			b, touched = strings.TrimSpace(b[:len(rest)]), true
			break
		}
	}
	sign()
	if strings.HasSuffix(b, "%") {
		b, touched = strings.TrimSpace(b[:len(b)-1]), true
	}
	if n := len(b) - 1; n > 0 && b[n] == '-' && !neg { // 500-, as SAP writes it
		b, neg, touched = b[:n], true, true
	}
	return b, neg, touched
}

// months are the months' names and what they are cut short to, in
// English and Indonesian.
var months = map[string]time.Month{
	"jan": 1, "january": 1, "januari": 1,
	"feb": 2, "february": 2, "februari": 2, "pebruari": 2, "peb": 2,
	"mar": 3, "march": 3, "maret": 3,
	"apr": 4, "april": 4,
	"may": 5, "mei": 5,
	"jun": 6, "june": 6, "juni": 6,
	"jul": 7, "july": 7, "juli": 7,
	"aug": 8, "august": 8, "agustus": 8, "agu": 8, "ags": 8, "agt": 8, "agust": 8,
	"sep": 9, "sept": 9, "september": 9,
	"oct": 10, "october": 10, "okt": 10, "oktober": 10,
	"nov": 11, "november": 11, "nop": 11, "nopember": 11,
	"dec": 12, "december": 12, "des": 12, "desember": 12,
}

// days are the names of weekdays, which may come before a date.
var days = map[string]bool{
	"mon": true, "tue": true, "wed": true, "thu": true, "fri": true, "sat": true, "sun": true,
	"monday": true, "tuesday": true, "wednesday": true, "thursday": true, "friday": true, "saturday": true, "sunday": true,
	"senin": true, "selasa": true, "rabu": true, "kamis": true, "jumat": true, "jum'at": true, "sabtu": true, "minggu": true,
	"sen": true, "sel": true, "rab": true, "kam": true, "jum": true, "sab": true, "min": true, "ahad": true,
}

// Order is what a date cell shows of which comes first.
type Order int

const (
	// AnyOrder: the cell reads one way only, like 2026-12-31, or doesn't
	// tell, like 05/05/2026.
	AnyOrder Order = iota
	// DayFirst is 31/12/2026, and MonthSecond 12/31/2026.
	DayFirst
	MonthSecond
	// EitherOrder is 05/12/2026.
	EitherOrder
)

// Date reads a date cell written in style s, with a time or without, and
// writes it as 2026-12-31 or 2026-12-31T08:30:00, with the zone when it
// has one. A month alone is 2026-12.
func Date(v string, s Style) (out string, order Order, ok bool) {
	v = strings.TrimSpace(v)
	if len(v) < 5 || len(v) > 48 {
		return "", AnyOrder, false
	}
	switch s {
	case Serial:
		if t, ok := SerialDate(v); ok {
			return t, AnyOrder, true
		}
	case Unix:
		if t, ok := UnixDate(v); ok {
			return t, AnyOrder, true
		}
	}
	if len(v) == 8 && digits(v) {
		t, ok := date(num(v[:4]), num(v[4:6]), num(v[6:]))
		return t, AnyOrder, ok
	}
	day, clock := splitTime(v)
	out, order, ok = dayOf(day, s)
	if !ok {
		return "", AnyOrder, false
	}
	if clock == "" || len(out) < 10 {
		return out, order, clock == ""
	}
	c, ok := clockOf(clock)
	if !ok {
		return "", AnyOrder, false
	}
	return out + "T" + c, order, true
}

func num(v string) int {
	n, err := strconv.Atoi(v)
	if err != nil {
		return -1
	}
	return n
}

// splitTime parts a date cell where its time starts: at the T of
// 2026-12-31T08:30, or before the first word with a colon.
func splitTime(v string) (day, clock string) {
	if len(v) > 11 && (v[10] == 'T' || v[10] == 't') && v[4] == '-' {
		return v[:10], v[11:]
	}
	i := strings.IndexByte(v, ':')
	if i < 0 {
		return v, ""
	}
	j := strings.LastIndexByte(v[:i], ' ')
	if j < 0 {
		return v, ""
	}
	return strings.TrimRight(v[:j], " ,"), v[j+1:]
}

// clockLayouts are the ways a time of day is written.
var clockLayouts = []string{"15:04:05", "15:04", "3:04:05 PM", "3:04 PM", "3:04:05PM", "3:04PM", "15.04.05"}

func clockOf(v string) (string, bool) {
	v = strings.TrimSpace(v)
	// A zone: Z, +07, +07:00, +0700, WIB, WITA, WIT or UTC, right after
	// the time or after a space.
	zone := ""
	up := strings.ToUpper(v)
	for _, z := range [...][2]string{{"UTC", "Z"}, {"GMT", "Z"}, {"WIB", "+07:00"}, {"WITA", "+08:00"}, {"WIT", "+09:00"}, {"Z", "Z"}} {
		if rest, ok := strings.CutSuffix(up, z[0]); ok {
			v, zone = strings.TrimSpace(v[:len(rest)]), z[1]
			break
		}
	}
	if i := strings.LastIndexAny(v, "+-"); zone == "" && i > 0 {
		z := strings.ReplaceAll(v[i+1:], ":", "")
		if !digits(z) || len(z) != 2 && len(z) != 4 {
			return "", false
		}
		zone, v = v[i:i+1]+z[:2]+":"+(z + "00")[2:4], strings.TrimSpace(v[:i])
	}
	if i := strings.LastIndexByte(v, '.'); i > 0 && strings.Count(v, ":") == 2 { // parts of a second
		if !digits(v[i+1:]) {
			return "", false
		}
		v = v[:i]
	}
	v = strings.ToUpper(v)
	for _, l := range clockLayouts {
		if t, err := time.Parse(l, v); err == nil {
			return t.Format("15:04:05") + zone, true
		}
	}
	return "", false
}

// dayOf reads the date part of a cell.
func dayOf(v string, s Style) (string, Order, bool) {
	parts := strings.FieldsFunc(v, func(r rune) bool { return r == '/' || r == '-' || r == '.' || r == ' ' || r == ',' })
	if len(parts) == 4 && days[strings.ToLower(parts[0])] {
		parts = parts[1:]
	}
	n := len(parts)
	if n < 2 || n > 3 || !sameMarks(v) {
		return "", AnyOrder, false
	}
	month := func(p string) int {
		if p[0] >= '0' && p[0] <= '9' || len(p) > 12 {
			return 0
		}
		return int(months[strings.ToLower(p)])
	}
	if n == 2 { // a month: 12/2026, 2026-12, Des 2026
		m, y := parts[0], parts[1]
		if len(m) == 4 && digits(m) {
			m, y = y, m
		}
		mm := month(m)
		if mm == 0 && digits(m) && len(m) <= 2 {
			mm = num(m)
		}
		if mm < 1 || mm > 12 || len(y) != 4 || !digits(y) || !inYears(num(y)) || strings.ContainsAny(v, ".,") {
			return "", AnyOrder, false
		}
		return y + "-" + two(mm), AnyOrder, true
	}
	a, b, c := parts[0], parts[1], parts[2]
	if m := month(b); m > 0 { // 31 Desember 2026, 31-Dec-26
		t, ok := date(year(c), m, short(a))
		return t, AnyOrder, ok
	}
	if m := month(a); m > 0 { // December 31, 2026
		t, ok := date(year(c), m, short(strings.TrimRight(b, "stndrh")))
		return t, AnyOrder, ok
	}
	if !digits(a) || !digits(b) || !digits(c) || strings.ContainsAny(v, " ,") {
		return "", AnyOrder, false
	}
	if len(a) == 4 { // 2026-12-31
		t, ok := date(num(a), short(b), short(c))
		return t, AnyOrder, ok
	}
	x, y, z := short(a), short(b), year(c)
	order := EitherOrder
	switch {
	case x > 12 && y > 12, x < 1, y < 1:
		return "", AnyOrder, false
	case x > 12:
		order = DayFirst
	case y > 12:
		order = MonthSecond
	case x == y:
		order = AnyOrder
	}
	if order == MonthSecond || order == EitherOrder && s == MonthFirst {
		x, y = y, x
	}
	t, ok := date(z, y, x)
	return t, order, ok
}

// sameMarks reports whether the marks between a date's parts are ones a
// date has: a 1/2.2026 is something else.
func sameMarks(v string) bool {
	slash, dash, dot := strings.Count(v, "/"), strings.Count(v, "-"), strings.Count(v, ".")
	return (slash == 0 || dash == 0 && dot == 0) && (dash == 0 || dot == 0)
}

// short is a day or a month of one or two digits; -1 otherwise.
func short(v string) int {
	if len(v) > 2 || !digits(v) {
		return -1
	}
	return num(v)
}

// year is a year of four digits, or two: 26 is 2026 and 85 is 1985.
func year(v string) int {
	if !digits(v) {
		return -1
	}
	switch n := num(v); {
	case len(v) == 4:
		return n
	case len(v) == 2 && n < 70:
		return 2000 + n
	case len(v) == 2:
		return 1900 + n
	}
	return -1
}

func inYears(y int) bool { return y >= 1800 && y < 2200 || y == 9999 || y == 1 }

func two(n int) string {
	if n < 10 {
		return "0" + strconv.Itoa(n)
	}
	return strconv.Itoa(n)
}

// date writes a day that exists. A year far from any real one, such as
// 9999 for "no end", is kept.
func date(y, m, d int) (string, bool) {
	if !inYears(y) || m < 1 || m > 12 || d < 1 || d > 31 {
		return "", false
	}
	t := time.Date(y, time.Month(m), d, 0, 0, 0, 0, time.UTC)
	if t.Day() != d {
		return "", false
	}
	return t.Format(time.DateOnly), true
}

// SerialDate reads a day number of a spreadsheet, from 1954 to 2119.
func SerialDate(v string) (string, bool) {
	if len(v) < 5 || v[0] < '1' || v[0] > '9' {
		return "", false
	}
	f, err := strconv.ParseFloat(v, 64)
	if err != nil || f < 20000 || f >= 80000 {
		return "", false
	}
	day, part := math.Modf(f)
	t := time.Date(1899, 12, 30, 0, 0, 0, 0, time.UTC).AddDate(0, 0, int(day))
	if part < 1.0/86400 {
		return t.Format(time.DateOnly), true
	}
	return t.Add(time.Duration(math.Round(part*86400)) * time.Second).Format("2006-01-02T15:04:05"), true
}

// UnixDate reads seconds, or milliseconds, since 1970, from 2001 on.
func UnixDate(v string) (string, bool) {
	if len(v) < 10 || v[0] < '1' || v[0] > '9' {
		return "", false
	}
	f, err := strconv.ParseFloat(v, 64)
	const from, to = 978307200, 4102444800 // 2001-01-01 and 2100-01-01
	switch {
	case err != nil:
		return "", false
	case f >= from && f < to:
	case f >= from*1000 && f < to*1000:
		f /= 1000
	default:
		return "", false
	}
	return time.Unix(int64(f), 0).UTC().Format("2006-01-02T15:04:05"), true
}

// Clean is v with the spaces tables pick up, such as no-break ones, gone
// from its ends.
func Clean(v string) string {
	if len(v) > 0 && v[0] < utf8.RuneSelf && v[len(v)-1] < utf8.RuneSelf {
		return strings.TrimSpace(v)
	}
	return strings.Trim(v, " \t\r\n\u00a0\u200b\ufeff\u202f")
}
