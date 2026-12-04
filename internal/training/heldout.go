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
	"slices"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
)

// HeldOutRows returns which rows of a table a run with settings s kept
// aside for scoring, as indexes among the rows that have an answer, in
// file order: the same rows the run scored the model on, as a run splits
// them the same way every time, and the date column whose latest rows
// were held out, if they were. It returns nil when nothing was held out.
// Only a plain table (store.DatasetTable) can be split again this way.
func HeldOutRows(ctx context.Context, src Source, a arch.Architecture, s store.Settings) ([]int, string, error) {
	if src.Kind != store.DatasetTable {
		return nil, "", ErrBadTable
	}
	l, err := Load(ctx, src, a, s, 42)
	if err != nil {
		return nil, "", err
	}
	e, ok := l.Test.(*examples)
	if !ok || e == nil {
		return nil, "", nil
	}
	rows := slices.Clone(e.rows)
	slices.Sort(rows)
	return rows, l.HeldOutBy, nil
}

// Wilson is the range a share of right answers, right out of n, likely
// falls in on new examples, 95% of the time.
func Wilson(right, n float64) (lo, hi float64) { return wilson(right, n) }
