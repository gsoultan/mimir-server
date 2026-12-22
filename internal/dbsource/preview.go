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

package dbsource

import (
	"context"
	"errors"
	"fmt"
	"regexp"
	"strconv"
	"strings"
	"time"
)

// Limits on a preview: a few rows, quickly.
const (
	PreviewRows    = 20
	PreviewTimeout = 30 * time.Second
	CountTimeout   = 15 * time.Second
)

// Preview is a query's first rows and how many there are.
type Preview struct {
	Columns []string
	// Kinds says what each column's values look like: "number", "time",
	// "bool", "text", or "empty" when the sample has none.
	Kinds []string
	Rows  [][]string
	// Total is how many rows the query gives; -1 when counting took too
	// long or the database couldn't.
	Total int64
}

// PreviewQuery runs a SELECT read-only, the way Fetch does, and returns
// its first PreviewRows rows and how many rows it gives in all. Both
// steps have a short time limit, so a slow query can't hold the server.
func PreviewQuery(ctx context.Context, driver, dsn, query string, guard Guard) (Preview, error) {
	if driver == Remote {
		var p Preview
		return p, describe(ctx, dsn, "preview", query, nil, &p)
	}
	query = strings.TrimRight(strings.TrimSpace(query), "; \n\t")
	if query == "" {
		return Preview{}, fmt.Errorf("%w: the query is empty", ErrBadQuery)
	}
	if _, ok := Drivers[driver]; !ok {
		return Preview{}, fmt.Errorf("%w: only database queries can be tried here", ErrBadQuery)
	}
	if first := strings.ToLower(word.FindString(query)); first != "select" && first != "with" && first != "values" {
		return Preview{}, fmt.Errorf("%w: only a SELECT can be tried; mimir never changes your database", ErrBadQuery)
	}
	rctx, cancel := context.WithTimeout(ctx, PreviewTimeout)
	defer cancel()
	r, err := run(rctx, driver, dsn, query, PreviewRows, guard, 1)
	if errors.Is(rctx.Err(), context.DeadlineExceeded) {
		return Preview{}, fmt.Errorf("%w: the query took longer than %d seconds; pick fewer rows or columns", ErrBadQuery, int(PreviewTimeout/time.Second))
	}
	if err != nil {
		return Preview{}, err
	}
	p := Preview{Columns: r.Columns, Rows: r.Rows, Total: -1}
	for i := range r.Columns {
		p.Kinds = append(p.Kinds, kindOfValues(r.Rows, i))
	}
	if len(r.Rows) < PreviewRows {
		p.Total = int64(len(r.Rows))
		return p, nil
	}
	cctx, cancel := context.WithTimeout(ctx, CountTimeout)
	defer cancel()
	// A count that fails or runs out of time leaves the total unknown;
	// the rows are still worth showing.
	if c, err := run(cctx, driver, dsn, "SELECT COUNT(*) FROM ("+query+") mimir_preview", 1, guard, 1); err == nil && len(c.Rows) == 1 {
		if n, err := strconv.ParseInt(c.Rows[0][0], 10, 64); err == nil {
			p.Total = n
		}
	}
	return p, nil
}

var (
	numberValue = regexp.MustCompile(`^-?[0-9]+(\.[0-9]+)?([eE][-+]?[0-9]+)?$`)
	timeValue   = regexp.MustCompile(`^[0-9]{4}-[0-9]{2}-[0-9]{2}([ T][0-9]{2}:[0-9]{2}(:[0-9]{2}(\.[0-9]+)?)?)?(Z|[+-][0-9]{2}(:?[0-9]{2})?)?$`)
)

// kindOfValues says what the values of column i look like, ignoring
// empty ones.
func kindOfValues(rows [][]string, i int) string {
	kind := "empty"
	for _, r := range rows {
		v := strings.TrimSpace(r[i])
		if v == "" {
			continue
		}
		var k string
		switch {
		case numberValue.MatchString(v):
			k = "number"
		case timeValue.MatchString(v):
			k = "time"
		case strings.EqualFold(v, "true") || strings.EqualFold(v, "false"):
			k = "bool"
		default:
			return "text"
		}
		if kind != "empty" && kind != k {
			return "text"
		}
		kind = k
	}
	return kind
}
