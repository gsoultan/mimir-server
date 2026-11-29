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
	"context"
	"fmt"
	"slices"
	"strings"

	"github.com/gsoultan/mimir/metrics"
	"github.com/gsoultan/mimir/nn/loss"
	"github.com/gsoultan/mimir/train"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// TableChange is what differs between the rows a model learned from and
// a newer file of them.
type TableChange struct {
	// Added and Removed are the columns the newer file has that the old
	// rows don't, and the other way round; the answer column is never
	// among them.
	Added, Removed []string
	// Rows counts the newer file's rows, Overlap how many of them the old
	// rows have too, matched on the columns both have.
	Rows, Overlap int
	// Identical says the newer file has the same columns and the same
	// rows, in any order.
	Identical bool
}

// SameColumns reports whether both files have the same columns, in any
// order.
func (c TableChange) SameColumns() bool { return len(c.Added) == 0 && len(c.Removed) == 0 }

// CompareTables says what changed between old, the rows a model learned
// from, and newer, a newer file of them; both are CSVs with a header.
// target is the answer column. old may be empty, when the rows are gone.
func CompareTables(old, newer []byte, target string) (TableChange, error) {
	nh, nrows, err := readRecords(newer)
	if err != nil {
		return TableChange{}, err
	}
	var oh []string
	var orows [][]string
	if len(old) > 0 {
		if oh, orows, err = readRecords(old); err != nil {
			return TableChange{}, err
		}
	}
	c := TableChange{Rows: len(nrows)}
	for _, h := range nh {
		if h != target && !slices.Contains(oh, h) && len(oh) > 0 {
			c.Added = append(c.Added, h)
		}
	}
	for _, h := range oh {
		if h != target && !slices.Contains(nh, h) {
			c.Removed = append(c.Removed, h)
		}
	}
	if len(oh) == 0 {
		return c, nil
	}
	common := make([]string, 0, len(nh))
	for _, h := range nh {
		if slices.Contains(oh, h) {
			common = append(common, h)
		}
	}
	slices.Sort(common)
	seen := make(map[string]int, len(orows))
	ok := byName(oh, common)
	for _, r := range orows {
		seen[ok(r)]++
	}
	nk := byName(nh, common)
	left := make(map[string]int, len(seen))
	for k, n := range seen {
		left[k] = n
	}
	for _, r := range nrows {
		k := nk(r)
		if seen[k] > 0 {
			c.Overlap++
		}
		left[k]--
	}
	if c.SameColumns() && len(nrows) == len(orows) {
		c.Identical = true
		for _, n := range left {
			if n != 0 {
				c.Identical = false
				break
			}
		}
	}
	return c, nil
}

// byName returns a function that keys a row of a table with header by
// the cells of cols, in that order, trimmed as the table reader trims
// them. A row short of a column keys that cell as empty.
func byName(header, cols []string) func([]string) string {
	at := make([]int, len(cols))
	for i, c := range cols {
		at[i] = slices.Index(header, c)
	}
	cells := make([]string, len(cols))
	return func(row []string) string {
		for i, j := range at {
			cells[i] = ""
			if j >= 0 && j < len(row) {
				cells[i] = row[j]
			}
		}
		return key(cells)
	}
}

// AddRows returns old with the rows of newer that old doesn't have
// added at the end, in old's column order, and how many it added and
// left out as already there. Both must have the same columns, in any
// order. A row newer repeats is added each time, as it may be another
// case alike.
func AddRows(old, newer []byte) (out []byte, added, duplicates int, err error) {
	oh, orows, err := readRecords(old)
	if err != nil {
		return nil, 0, 0, err
	}
	nh, nrows, err := readRecords(newer)
	if err != nil {
		return nil, 0, 0, err
	}
	sorted := slices.Sorted(slices.Values(oh))
	if !slices.Equal(sorted, slices.Sorted(slices.Values(nh))) {
		return nil, 0, 0, fmt.Errorf("%w: to add rows, the file needs the same columns as the examples (%s)", ErrBadTable, strings.Join(oh, ", "))
	}
	ok, nk := byName(oh, sorted), byName(nh, sorted)
	have := make(map[string]bool, len(orows))
	for _, r := range orows {
		have[ok(r)] = true
	}
	at := make([]int, len(oh))
	for i, h := range oh {
		at[i] = slices.Index(nh, h)
	}
	rows := make([][]string, 0, 1+len(orows)+len(nrows))
	rows = append(rows, oh)
	rows = append(rows, orows...)
	for _, r := range nrows {
		if have[nk(r)] {
			duplicates++
			continue
		}
		row := make([]string, len(oh))
		for i, j := range at {
			if j < len(r) {
				row[i] = r[j]
			}
		}
		rows = append(rows, row)
		added++
	}
	return writeRecords(rows), added, duplicates, nil
}

// ScoreBase scores the model a pass continued from on the examples the
// pass is scored on: the same rows kept aside, as Fit picks them from src
// with s. A pass is then put live only if it does at least as well on
// the same rows, not against a score from other ones. ok is false when
// it can't be scored so: the base reads other columns or gives other
// answers than the examples now have, or the model learns in a way Fit
// doesn't pick the rows for.
func ScoreBase(ctx context.Context, src Source, a arch.Architecture, s store.Settings, base store.Model, weights []byte) (score float64, ok bool, err error) {
	if a.Answers() == arch.Written || (a.Learner != nil && (a.Learner.Cells != nil || a.Learner.Boxes != nil)) || len(weights) == 0 {
		return 0, false, nil
	}
	l, err := Load(ctx, src, a, s, 42)
	if err != nil {
		return 0, false, err
	}
	spec := arch.Resolve(a, l.Spec)
	bs := arch.Resolve(a, arch.Spec{InputShape: base.InputShape, Labels: base.Labels})
	if !slices.Equal(bs.Labels, spec.Labels) || !slices.Equal(base.Features, l.Features) {
		return 0, false, nil
	}
	mod, err := runtime.Build(a, bs, weights)
	if err != nil {
		return 0, false, nil
	}
	set := l.Test
	if set == nil {
		set = realOnly(l.Train)
	}
	lossFn, scores := loss.Func(loss.CrossEntropy), []func() metrics.Metric{metrics.Accuracy}
	if a.Answers() == arch.Number {
		lossFn, scores = numberLoss(spec.TargetStd), numberScores(spec.TargetStd)
	}
	m, err := train.Evaluate(ctx, mod, set, lossFn, scores...)
	if err != nil {
		return 0, false, err
	}
	return m["accuracy"], true, nil
}
