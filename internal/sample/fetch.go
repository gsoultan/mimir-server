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

package sample

import (
	"context"
	"time"

	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/memguard"
)

// Seed is the seed every sample of a query uses, so a profile, a
// dataset and each pass of keep-learning pick the same rows.
const Seed = 0x6d696d6972 // "mimir"

// Memory is the memory a server has for training when no budget was
// set: what the Go runtime, the container or the machine allows.
func Memory() int64 {
	n, _ := memguard.Detect()
	return n
}

// Fetch runs query read-only, as dbsource.Fetch does, and keeps the rows
// p picks of all it gives.
func Fetch(ctx context.Context, driver, dsn, query string, guard dbsource.Guard, p Plan) (dbsource.Result, Report, error) {
	if p.Seed == 0 {
		p.Seed = Seed
	}
	var s *Sampler
	var res dbsource.Result
	found, err := dbsource.Each(ctx, driver, dsn, query, guard,
		func(cols []string) error {
			res.Columns = cols
			s = New(cols, p)
			return nil
		},
		func(row []string) bool {
			s.Add(row)
			return !s.Full()
		})
	if err != nil {
		return dbsource.Result{}, Report{}, err
	}
	res.Found = found
	var r Report
	res.Rows, r = s.Done()
	return res, r, nil
}

// Part is one table of a history, sampled on its own: its rows, what
// happened, and the columns it is read by.
type Part struct {
	Result    *dbsource.Result
	Report    *Report
	Who, When string
}

// Align makes the tables of one history keep the same ids and the same
// time: tables sampled by whole ids each kept the ids under their own
// threshold, so every table keeps those under the lowest; tables sampled
// by time each kept their own newest rows, so every table starts from
// the latest start. A part with no rows to align is left as it is.
func Align(parts []Part, seed uint64) {
	if seed == 0 {
		seed = Seed
	}
	thresh, from := 2.0, ""
	for _, p := range parts {
		if p.Report == nil {
			continue
		}
		if p.Report.Method == Whole {
			thresh = min(thresh, p.Report.Threshold)
		}
		if p.Report.Method == Recent && p.Report.From > from {
			from = p.Report.From
		}
	}
	if thresh >= 2 && from == "" {
		return
	}
	cut := 0
	if from != "" {
		t, _ := time.Parse(time.DateOnly, from)
		cut = int(t.Unix() / 86400)
	}
	for _, p := range parts {
		if p.Result == nil {
			continue
		}
		wi, ti := index(p.Result.Columns, p.Who), index(p.Result.Columns, p.When)
		kept := p.Result.Rows[:0]
		for _, row := range p.Result.Rows {
			if thresh < 2 && wi >= 0 && GroupKey(seed, row[wi]) >= thresh {
				continue
			}
			if cut != 0 && ti >= 0 {
				if d, ok := forecast.ParseDay(row[ti]); ok && d < cut {
					continue
				}
			}
			kept = append(kept, row)
		}
		clear(p.Result.Rows[len(kept):])
		p.Result.Rows = kept
		if p.Report != nil {
			p.Report.Kept = int64(len(kept))
		}
	}
}
