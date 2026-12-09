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

package forecast

import (
	"fmt"
	"strconv"
	"strings"
	"unicode"
)

// unread keeps why a table's rows couldn't be read: for each reason, how
// many rows it left out and the first value it saw. A table that gives
// nothing can then say what went wrong instead of repeating what it needs.
type unread struct {
	reasons []reason
}

type reason struct {
	key, text string
	rows      int
}

// skip notes a row left out. key groups rows that fail the same way, such
// as "amount:not a number"; text says it for people, with the first value
// seen, such as `amount "abc" isn't a number`.
func (u *unread) skip(key, text string) {
	for i := range u.reasons {
		if u.reasons[i].key == key {
			u.reasons[i].rows++
			return
		}
	}
	u.reasons = append(u.reasons, reason{key: key, text: text, rows: 1})
}

// empty is skip for a value that isn't there.
func (u *unread) empty(column string) {
	u.skip(column+":empty", column+" was empty")
}

// bad is skip for a value that is there but can't be read as what.
func (u *unread) bad(column, value, what string) {
	if r := []rune(value); len(r) > 40 {
		value = string(r[:40]) + "…"
	}
	u.skip(column+":"+what, fmt.Sprintf("%s %q isn't %s", column, value, what))
}

// explain says why none of rows rows could be read, such as `none of the
// 3 orders could be read: company_id was empty in all 3 rows`; one and
// many name a row, as "order" and "orders". It names the three reasons
// that left out the most rows.
func (u *unread) explain(one, many string, rows int) string {
	things := many
	if rows == 0 {
		return "the " + things + " have no rows: when they come from a database query, the query returned nothing, so check its WHERE filter and that it reads the right database"
	}
	rs := append([]reason(nil), u.reasons...)
	for i := 1; i < len(rs); i++ {
		for j := i; j > 0 && rs[j].rows > rs[j-1].rows; j-- {
			rs[j], rs[j-1] = rs[j-1], rs[j]
		}
	}
	var parts []string
	for i, r := range rs {
		if i == 3 {
			break
		}
		switch {
		case r.rows == rows && rows == 1:
			parts = append(parts, r.text)
		case r.rows == rows:
			parts = append(parts, fmt.Sprintf("%s in all %s rows", r.text, thousands(rows)))
		case r.rows == 1:
			parts = append(parts, fmt.Sprintf("%s in 1 row", r.text))
		default:
			parts = append(parts, fmt.Sprintf("%s in %s rows", r.text, thousands(r.rows)))
		}
	}
	if len(parts) == 0 {
		return "none of the " + things + " could be read"
	}
	if rows == 1 {
		return fmt.Sprintf("the only %s couldn't be read: %s", one, parts[0])
	}
	return fmt.Sprintf("none of the %s %s could be read: %s", thousands(rows), things, strings.Join(parts, "; "))
}

// thousands writes n with commas: 71,718.
func thousands(n int) string {
	s := strconv.Itoa(n)
	for i := len(s) - 3; i > 0 && s[i-1] != '-'; i -= 3 {
		s = s[:i] + "," + s[i:]
	}
	return s
}

// parseAmount reads an amount the ways tables and databases write one:
// 1234.5, 1,234.50, 1.234,50 or 1.234.567 (dots for thousands), with a
// currency sign or code such as $, Rp or IDR, and (12.00) for a negative
// one.
func parseAmount(s string) (float64, bool) {
	s = strings.Map(func(r rune) rune {
		if unicode.IsSpace(r) || unicode.Is(unicode.Sc, r) || r == '\'' || r == '_' {
			return -1
		}
		return r
	}, s)
	neg := false
	if strings.HasPrefix(s, "(") && strings.HasSuffix(s, ")") {
		neg, s = true, s[1:len(s)-1]
	}
	if strings.HasPrefix(s, "-") {
		neg = !neg
		s = s[1:]
	}
	// A currency code in letters, before or after: Rp 15.000, 12.50 USD.
	s = strings.TrimFunc(s, unicode.IsLetter)
	s = strings.TrimSuffix(strings.TrimPrefix(s, "."), ".")
	if strings.HasPrefix(s, "-") {
		neg = !neg
		s = s[1:]
	}
	if s == "" {
		return 0, false
	}
	dots, commas := strings.Count(s, "."), strings.Count(s, ",")
	switch {
	case dots > 0 && commas > 0:
		// The last one is the decimal point.
		if strings.LastIndex(s, ",") > strings.LastIndex(s, ".") {
			s = strings.ReplaceAll(s, ".", "")
			s = strings.Replace(s, ",", ".", 1)
		} else {
			s = strings.ReplaceAll(s, ",", "")
		}
	case dots > 1:
		s = strings.ReplaceAll(s, ".", "")
	case commas > 1:
		s = strings.ReplaceAll(s, ",", "")
	case commas == 1:
		// 1,234 is a thousand; 12,5 is twelve and a half.
		if i := strings.Index(s, ","); len(s)-i-1 == 3 {
			s = strings.ReplaceAll(s, ",", "")
		} else {
			s = strings.Replace(s, ",", ".", 1)
		}
	}
	for _, r := range s {
		if !unicode.IsDigit(r) && !strings.ContainsRune(".eE+-", r) {
			return 0, false
		}
	}
	a, err := strconv.ParseFloat(s, 64)
	if err != nil || a != a || a > 1e300 || a < -1e300 {
		return 0, false
	}
	if neg {
		a = -a
	}
	return a, true
}
