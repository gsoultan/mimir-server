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
	"cmp"
	"math"
	"slices"
	"strings"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// columnSample is how many rows the builder looks at to tell what each
// column holds, and columnValues how many of a column's values it offers
// to pick from.
const (
	columnSample = 2000
	columnValues = 30
)

// profileColumns says what each column holds, from a sample of rows, so
// the builder offers only the comparisons that fit it and lets people
// pick a value instead of typing one. kind is "number", "chance" (every
// value between 0 and 1, or a percent), "date", "yesno" or "words".
// values are a words column's most common values, most common first.
func profileColumns(header []string, rows [][]string) []*mimirv1.SolutionColumn {
	out := make([]*mimirv1.SolutionColumn, len(header))
	for i, name := range header {
		counts := map[string]int{}
		numbers, dates, yesno, chance, filled := 0, 0, 0, 0, 0
		lo, hi := math.Inf(1), math.Inf(-1)
		for _, r := range rows {
			if i >= len(r) {
				continue
			}
			v := strings.TrimSpace(r[i])
			if v == "" {
				continue
			}
			filled++
			if len(counts) < 1000 {
				counts[v]++
			}
			if _, ok := truth(v); ok && !isDigits(v) {
				yesno++
			}
			if _, ok := parseDate(v); ok {
				dates++
				continue
			}
			if n, ok := parseNumber(v); ok {
				numbers++
				lo, hi = min(lo, n), max(hi, n)
				if n >= 0 && n <= 1 && (n != math.Trunc(n) || strings.HasSuffix(v, "%")) || strings.HasSuffix(v, "%") {
					chance++
				}
			}
		}
		c := &mimirv1.SolutionColumn{Name: name, Kind: "words", Distinct: int32(len(counts))}
		switch {
		case filled == 0:
		case yesno == filled:
			c.Kind = "yesno"
		case dates == filled:
			c.Kind = "date"
		case numbers == filled:
			c.Kind, c.Min, c.Max = "number", lo, hi
			if chance > 0 && lo >= 0 && hi <= 1 {
				c.Kind = "chance"
			}
		}
		if c.Kind == "words" || c.Kind == "yesno" {
			vals := make([]string, 0, len(counts))
			for v := range counts {
				vals = append(vals, v)
			}
			slices.SortFunc(vals, func(a, b string) int { return cmp.Or(counts[b]-counts[a], strings.Compare(a, b)) })
			c.Values = vals[:min(len(vals), columnValues)]
		}
		out[i] = c
	}
	return out
}

func isDigits(s string) bool {
	return strings.Trim(s, "0123456789") == ""
}
