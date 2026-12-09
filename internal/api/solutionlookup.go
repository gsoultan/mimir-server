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

package api

import (
	"fmt"
	"slices"
	"strings"

	"github.com/gsoultan/mimir-server/internal/store"
)

// "Add columns from another list": a lookup brings columns of another
// list into each row, matched by a key column, before any question is
// asked. The list is read once for each run (or try), held in memory and
// indexed by its key.

// lookupPlan is a lookup ready to answer rows.
type lookupPlan struct {
	name string
	// key is the row's column the list is matched by; -1 when every row
	// takes the whole list.
	key     int
	index   map[string][]int
	rows    [][]string
	bring   []int
	names   []string
	several string
	drop    bool
}

// maxLookupRows is how many rows a list to look up in may have.
const maxLookupRows = 1_000_000

// newLookup makes a lookup ready, for rows whose columns are known, from
// the list's header and rows.
func newLookup(l store.SolutionLookup, known []string, header []string, rows [][]string) (lookupPlan, error) {
	name := cmpOr(strings.TrimSpace(l.List), "another list")
	p := lookupPlan{name: name, key: -1, several: cmpOr(strings.ToLower(l.Several), "first")}
	switch p.several {
	case "first", "sum", "avg", "count", "min", "max":
	default:
		return p, fmt.Errorf("%s: when several rows match, take the first, sum, avg, count, min or max", name)
	}
	switch strings.ToLower(l.None) {
	case "", "empty":
	case "drop":
		p.drop = true
	default:
		return p, fmt.Errorf("%s: when no row matches, leave it empty or drop the row", name)
	}
	if len(rows) > maxLookupRows {
		return p, fmt.Errorf("%s has more than %d rows", name, maxLookupRows)
	}
	at := func(cols []string, c string) int {
		return slices.IndexFunc(cols, func(k string) bool { return strings.EqualFold(k, strings.TrimSpace(c)) })
	}
	listKey := -1
	if col := strings.TrimSpace(l.Column); col != "" {
		if p.key = at(known, col); p.key < 0 {
			return p, fmt.Errorf("%s: there's no column called %s in your list", name, col)
		}
		if listKey = at(header, cmpOr(strings.TrimSpace(l.ListColumn), col)); listKey < 0 {
			return p, fmt.Errorf("%s has no column called %s to match with", name, cmpOr(l.ListColumn, col))
		}
	}
	if len(l.Bring) == 0 {
		return p, fmt.Errorf("%s: pick at least one column to bring in", name)
	}
	for _, b := range l.Bring {
		i := at(header, b)
		if i < 0 {
			return p, fmt.Errorf("%s has no column called %s", name, b)
		}
		p.bring = append(p.bring, i)
		p.names = append(p.names, header[i])
	}
	p.rows = rows
	if listKey >= 0 {
		p.index = make(map[string][]int, len(rows))
		for i, r := range rows {
			if listKey < len(r) {
				k := normWord(r[listKey])
				p.index[k] = append(p.index[k], i)
			}
		}
	}
	return p, nil
}

// cells returns what the lookup brings into row; drop is true when no
// list row matches and such rows are left out.
func (p lookupPlan) cells(row []string) (cells []string, drop bool) {
	var match []int
	if p.key < 0 {
		match = make([]int, len(p.rows))
		for i := range match {
			match[i] = i
		}
	} else if p.key < len(row) {
		match = p.index[normWord(row[p.key])]
	}
	cells = make([]string, len(p.bring))
	if len(match) == 0 {
		if p.several == "count" {
			for i := range cells {
				cells[i] = "0"
			}
		}
		return cells, p.drop
	}
	for i, b := range p.bring {
		cell := func(r int) string {
			if b < len(p.rows[r]) {
				return strings.TrimSpace(p.rows[r][b])
			}
			return ""
		}
		if p.several == "first" {
			cells[i] = cell(match[0])
			continue
		}
		var n int
		var sum, lo, hi float64
		for _, r := range match {
			c := cell(r)
			if c == "" {
				continue
			}
			if p.several == "count" {
				n++
				continue
			}
			v, ok := parseNumber(c)
			if !ok {
				continue
			}
			if n == 0 || v < lo {
				lo = v
			}
			if n == 0 || v > hi {
				hi = v
			}
			sum += v
			n++
		}
		switch {
		case p.several == "count":
			cells[i] = fmt.Sprint(n)
		case n == 0:
		case p.several == "sum":
			cells[i] = roundCell(sum)
		case p.several == "avg":
			cells[i] = roundCell(sum / float64(n))
		case p.several == "min":
			cells[i] = roundCell(lo)
		default:
			cells[i] = roundCell(hi)
		}
	}
	return cells, false
}
