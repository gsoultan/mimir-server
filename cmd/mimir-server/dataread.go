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

package main

import (
	"context"
	"errors"

	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/worker"
)

// dataReader reads databases on the worker's network for the console,
// when the worker's page in the console says it may.
type dataReader struct{}

var _ worker.DataReader = dataReader{}

func (dataReader) Read(ctx context.Context, op, driver, dsn, query string, arg []byte, begin func([]string) error, add func([]string) bool) (string, []byte, error) {
	return dbsource.Serve(ctx, op, driver, dsn, query, arg, begin, add)
}

func (dataReader) BadQuery(err error) bool { return errors.Is(err, dbsource.ErrBadQuery) }
