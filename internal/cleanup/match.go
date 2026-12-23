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
	"fmt"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/gsoultan/mimir-server/internal/plain"
)

// Match picks the rows behind something a profile found, so people can
// see them. Kind is the finding's code.
type Match struct {
	Kind   string
	Column string
	Values []string
}

// Matchable reports whether rows can be picked for a finding's code.
func Matchable(kind string) bool {
	switch kind {
	case "duplicates", "empty", "code", "variants", "future":
		return true
	}
	return false
}

// Rows returns the rows of a table that m picks, in order. A date after
// today is in the future.
func Rows(header []string, rows [][]string, m Match, today time.Time) ([][]string, error) {
	if !Matchable(m.Kind) {
		return nil, fmt.Errorf("%w: mimir can't pick the rows for %q", ErrBad, m.Kind)
	}
	col := -1
	if m.Kind != "duplicates" {
		if col = slices.Index(header, m.Column); col < 0 {
			return nil, fmt.Errorf("%w: there's no %q column", ErrBad, m.Column)
		}
	}
	var pick func(row []string) bool
	switch m.Kind {
	case "duplicates":
		seen := make(map[string]bool, len(rows))
		pick = func(row []string) bool {
			k := strings.Join(row, "\x1f")
			if seen[k] {
				return true
			}
			seen[k] = true
			return false
		}
	case "empty":
		pick = func(row []string) bool { return plain.Empty(cell(row, col)) }
	case "code":
		var want []float64
		for _, v := range m.Values {
			if x, err := strconv.ParseFloat(strings.TrimSpace(v), 64); err == nil {
				want = append(want, x)
			}
		}
		pick = func(row []string) bool {
			x, err := strconv.ParseFloat(strings.TrimSpace(cell(row, col)), 64)
			return err == nil && slices.Contains(want, x)
		}
	case "variants":
		// The rows of every value that's written more than one way.
		ways := map[string]map[string]bool{}
		for _, row := range rows {
			v := cell(row, col)
			if strings.TrimSpace(v) == "" {
				continue
			}
			k := Key(v)
			if ways[k] == nil {
				ways[k] = map[string]bool{}
			}
			ways[k][v] = true
		}
		pick = func(row []string) bool {
			v := cell(row, col)
			return strings.TrimSpace(v) != "" && len(ways[Key(v)]) > 1
		}
	case "future":
		day := today.Format(time.DateOnly)
		pick = func(row []string) bool {
			v := strings.TrimSpace(cell(row, col))
			return len(v) >= 10 && v[:10] > day && v[4] == '-'
		}
	}
	var out [][]string
	for _, row := range rows {
		if pick(row) {
			out = append(out, row)
		}
	}
	return out, nil
}
