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
	"bytes"
	"encoding/csv"
	"errors"
	"io"
	"slices"
)

// RandomRow picks one row of a CSV table at random, in one pass over it,
// and returns it with the table's header. A row whose target cell is
// empty is left out, as teaching leaves it out; target "" keeps every
// row. pick(n) returns a whole number from 0 up to n. row is nil when no
// row is left.
func RandomRow(b []byte, target string, pick func(n int) int) (header, row []string) {
	cr := csv.NewReader(bytes.NewReader(b))
	cr.TrimLeadingSpace = true
	cr.FieldsPerRecord = -1
	at, seen := -1, 0
	for {
		rec, err := cr.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			continue // a broken line is skipped, as reading the table does
		}
		if header == nil {
			header = trimmed(rec)
			at = slices.Index(header, target)
			continue
		}
		if at >= 0 && (at >= len(rec) || isBlank(rec[at])) {
			continue
		}
		// Reservoir sampling: the nth row kept replaces the pick with a
		// chance of 1 in n, so each row ends up picked as often.
		seen++
		if pick(seen) == 0 {
			row = trimmed(rec)
		}
	}
	return header, row
}

func isBlank(s string) bool {
	for _, r := range s {
		if r != ' ' && r != '\t' {
			return false
		}
	}
	return true
}
