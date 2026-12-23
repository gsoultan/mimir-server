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
	"context"

	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/sample"
)

// fetchOrders reads a forecast's orders, and its visits when vq is set,
// from a database. When a query gives more rows than limit, the newest
// are kept, of every customer, and both tables start on the same
// day; sampled then says so, and is nil when every row was kept.
func fetchOrders(ctx context.Context, driver, dsn, oq, vq string, guard dbsource.Guard, limit int) (orders, visits []byte, sampled *forecast.Sampled, err error) {
	read := func(q string, columns func([]string) (string, string)) (*dbsource.Result, *sample.Report, error) {
		r, rep, err := sample.Fetch(ctx, driver, dsn, q, guard, sample.Plan{
			Max: limit, Newest: true,
			Decide: func(cols []string, _ [][]string) (string, string, string) {
				who, when := columns(cols)
				return "", who, when
			},
		})
		return &r, &rep, err
	}
	o, orep, err := read(oq, forecast.OrderColumns)
	if err != nil {
		return nil, nil, nil, err
	}
	who, when := forecast.OrderColumns(o.Columns)
	parts := []sample.Part{{Result: o, Report: orep, Who: who, When: when}}
	if vq != "" {
		v, vrep, err := read(vq, forecast.VisitColumns)
		if err != nil {
			return nil, nil, nil, err
		}
		who, when := forecast.VisitColumns(v.Columns)
		parts = append(parts, sample.Part{Result: v, Report: vrep, Who: who, When: when})
	}
	sample.Align(parts, sample.Seed)
	for _, p := range parts {
		r := p.Report
		if r.Method == sample.All && !r.Capped {
			continue
		}
		if sampled == nil {
			sampled = &forecast.Sampled{}
		}
		sampled.Capped = sampled.Capped || r.Capped
		sampled.From = max(sampled.From, r.From)
	}
	if sampled != nil {
		for _, p := range parts {
			sampled.Seen += p.Report.Seen
			sampled.Kept += int64(len(p.Result.Rows))
		}
	}
	orders = o.CSV()
	if vq != "" {
		visits = parts[1].Result.CSV()
	}
	return orders, visits, sampled, nil
}
