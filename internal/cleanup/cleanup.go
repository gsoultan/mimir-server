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

// Package cleanup makes the fixes people pick for a table's rows: one
// value written several ways read as one, a code such as -999 read as
// empty, exact copies of a row left out, a column's empty cells filled in
// or the column left out.
//
// A fix belongs to a dataset, not to one file: it is made again on the
// rows each time they are read anew, so a refreshed query or a newer file
// comes out cleaned the same way. Every fix gives the same rows when made
// twice, so making them again on rows already cleaned changes nothing.
package cleanup

import (
	"bytes"
	"encoding/csv"
	"errors"
	"fmt"
	"slices"
	"strconv"
	"strings"
)

// Kind is what a fix does.
type Kind string

const (
	// Spellings reads one value written several ways ("Jakarta",
	// "jakarta", "JAKARTA ") as the way most rows write it.
	Spellings Kind = "spellings"
	// Code reads Values in Column, codes for "no value" such as -999, as
	// empty cells.
	Code Kind = "code"
	// Duplicates leaves out rows that are exact copies of an earlier one.
	Duplicates Kind = "duplicates"
	// Fill fills the empty cells of Column with its usual value: the
	// middle number of a column of numbers, the most common value of any
	// other.
	Fill Kind = "fill"
	// Drop leaves Column out.
	Drop Kind = "drop"
)

// Fix is one fix a person picked.
type Fix struct {
	Kind   Kind     `json:"kind"`
	Column string   `json:"column,omitempty"`
	Values []string `json:"values,omitempty"`
	// Changed counts the cells (or, for Duplicates, the rows) the fix
	// changed the last time the rows were read.
	Changed int64 `json:"changed,omitempty"`
}

// ErrBad is a fix that can't be made on a table.
var ErrBad = errors.New("cleanup: bad fix")

// Check says whether fixes can be made on a table with these columns,
// whose answer is answer, in words for people.
func Check(fixes []Fix, header []string, answer string) error {
	seen := map[string]bool{}
	dropped := map[string]bool{}
	for _, f := range fixes {
		key := string(f.Kind) + "\x00" + f.Column
		if seen[key] {
			return fmt.Errorf("%w: that fix is there already", ErrBad)
		}
		seen[key] = true
		switch f.Kind {
		case Duplicates:
			if f.Column != "" || len(f.Values) > 0 {
				return fmt.Errorf("%w: leaving out repeated rows takes no column", ErrBad)
			}
			continue
		case Spellings, Fill, Drop:
		case Code:
			if len(f.Values) == 0 {
				return fmt.Errorf("%w: say which values in %s mean no value", ErrBad, f.Column)
			}
			for _, v := range f.Values {
				if _, err := strconv.ParseFloat(strings.TrimSpace(v), 64); err != nil {
					return fmt.Errorf("%w: %q isn't a number", ErrBad, v)
				}
			}
		default:
			return fmt.Errorf("%w: mimir doesn't know the fix %q", ErrBad, f.Kind)
		}
		if !slices.Contains(header, f.Column) {
			return fmt.Errorf("%w: there's no %q column", ErrBad, f.Column)
		}
		if dropped[f.Column] {
			return fmt.Errorf("%w: %s is left out already", ErrBad, f.Column)
		}
		if f.Kind == Drop {
			if f.Column == answer && answer != "" {
				return fmt.Errorf("%w: %s is the answer, so it can't be left out", ErrBad, f.Column)
			}
			dropped[f.Column] = true
		}
	}
	return nil
}

// Apply makes fixes on the CSV b, in order, and returns the rows they
// give and the fixes with what each changed. No fixes, or a table that
// can't be read, gives b back as it is.
func Apply(b []byte, fixes []Fix) ([]byte, []Fix) {
	out := slices.Clone(fixes)
	if len(fixes) == 0 {
		return b, out
	}
	r := csv.NewReader(bytes.NewReader(b))
	r.FieldsPerRecord = -1
	r.LazyQuotes = true
	recs, err := r.ReadAll()
	if err != nil || len(recs) == 0 {
		return b, out
	}
	header, rows := recs[0], recs[1:]
	for i := range out {
		out[i].Changed = 0
		col := slices.Index(header, out[i].Column)
		switch out[i].Kind {
		case Duplicates:
			rows, out[i].Changed = dedupe(rows)
		case Spellings:
			if col >= 0 {
				out[i].Changed = spellings(rows, col)
			}
		case Code:
			if col >= 0 {
				out[i].Changed = codes(rows, col, out[i].Values)
			}
		case Fill:
			if col >= 0 {
				out[i].Changed = fill(rows, col)
			}
		case Drop:
			if col >= 0 {
				header = slices.Delete(slices.Clone(header), col, col+1)
				for j, row := range rows {
					if col < len(row) {
						rows[j] = slices.Delete(row, col, col+1)
					}
				}
				out[i].Changed = int64(len(rows))
			}
		}
	}
	var buf bytes.Buffer
	w := csv.NewWriter(&buf)
	if err := w.Write(header); err != nil {
		return b, out
	}
	if err := w.WriteAll(rows); err != nil {
		return b, out
	}
	return buf.Bytes(), out
}

// cell is row's cell col, or "" when the row is short.
func cell(row []string, col int) string {
	if col < len(row) {
		return row[col]
	}
	return ""
}

// Key is how Spellings tells values apart: without case and with the
// spaces evened out.
func Key(v string) string { return strings.Join(strings.Fields(strings.ToLower(v)), " ") }

func dedupe(rows [][]string) ([][]string, int64) {
	seen := make(map[string]bool, len(rows))
	kept := rows[:0]
	var left int64
	for _, row := range rows {
		k := strings.Join(row, "\x1f")
		if seen[k] {
			left++
			continue
		}
		seen[k] = true
		kept = append(kept, row)
	}
	return kept, left
}

func spellings(rows [][]string, col int) int64 {
	counts := map[string]int{}
	for _, row := range rows {
		if v := cell(row, col); strings.TrimSpace(v) != "" {
			counts[v]++
		}
	}
	// Each group reads as the way most of its rows write it; a tie goes
	// to the one that sorts first, so the choice never changes between
	// reads.
	best := map[string]string{}
	for v, n := range counts {
		k := Key(v)
		b, ok := best[k]
		if !ok || n > counts[b] || n == counts[b] && v < b {
			best[k] = v
		}
	}
	var changed int64
	for _, row := range rows {
		v := cell(row, col)
		if strings.TrimSpace(v) == "" {
			continue
		}
		if b := best[Key(v)]; b != v {
			row[col] = b
			changed++
		}
	}
	return changed
}

func codes(rows [][]string, col int, values []string) int64 {
	want := make([]float64, 0, len(values))
	for _, v := range values {
		if x, err := strconv.ParseFloat(strings.TrimSpace(v), 64); err == nil {
			want = append(want, x)
		}
	}
	var changed int64
	for _, row := range rows {
		x, err := strconv.ParseFloat(strings.TrimSpace(cell(row, col)), 64)
		if err == nil && slices.Contains(want, x) {
			row[col] = ""
			changed++
		}
	}
	return changed
}

func fill(rows [][]string, col int) int64 {
	var nums []float64
	counts := map[string]int{}
	numbers := true
	for _, row := range rows {
		v := strings.TrimSpace(cell(row, col))
		if v == "" {
			continue
		}
		counts[v]++
		if x, err := strconv.ParseFloat(v, 64); err == nil {
			nums = append(nums, x)
		} else {
			numbers = false
		}
	}
	if len(counts) == 0 {
		return 0
	}
	var usual string
	if numbers {
		slices.Sort(nums)
		m := nums[len(nums)/2]
		if len(nums)%2 == 0 {
			m = (nums[len(nums)/2-1] + nums[len(nums)/2]) / 2
		}
		usual = strconv.FormatFloat(m, 'f', -1, 64)
	} else {
		for v, n := range counts {
			if usual == "" || n > counts[usual] || n == counts[usual] && v < usual {
				usual = v
			}
		}
	}
	var changed int64
	for j, row := range rows {
		if strings.TrimSpace(cell(row, col)) != "" {
			continue
		}
		for len(row) <= col {
			row = append(row, "")
		}
		row[col] = usual
		rows[j] = row
		changed++
	}
	return changed
}
