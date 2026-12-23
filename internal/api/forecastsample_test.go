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
	"database/sql"
	"path/filepath"
	"strings"
	"testing"

	_ "modernc.org/sqlite"

	"github.com/gsoultan/mimir-server/internal/forecast"
)

// TestFetchOrdersNewest keeps the newest orders and visits of every
// customer when the queries give more than the limit, starts both on the
// same day, and says so; under the limit it keeps them all.
func TestFetchOrdersNewest(t *testing.T) {
	path := filepath.Join(t.TempDir(), "shop.db")
	db, err := sql.Open("sqlite", path)
	if err != nil {
		t.Fatal(err)
	}
	for _, q := range []string{
		"CREATE TABLE orders (customer_id TEXT, order_date TEXT, amount REAL)",
		"CREATE TABLE visits (customer_id TEXT, visit_date TEXT)",
		// 500 customers, an order each every day for 40 days: 20,000 rows.
		"WITH RECURSIVE n(x) AS (SELECT 0 UNION ALL SELECT x+1 FROM n WHERE x < 19999) INSERT INTO orders SELECT 'C'||(x % 500), date('2026-01-01', '+'||(x / 500)||' days'), 10 + x % 7 FROM n",
		"WITH RECURSIVE n(x) AS (SELECT 0 UNION ALL SELECT x+1 FROM n WHERE x < 3999) INSERT INTO visits SELECT 'C'||(x % 500), date('2026-01-01', '+'||(x / 100)||' days') FROM n",
	} {
		if _, err := db.Exec(q); err != nil {
			t.Fatal(err)
		}
	}
	db.Close()
	ctx := context.Background()
	orders, visits, sampled, err := fetchOrders(ctx, "sqlite", path, "SELECT * FROM orders", "SELECT * FROM visits", nil, 12_000)
	if err != nil {
		t.Fatal(err)
	}
	if sampled == nil || sampled.Seen != 24_000 || sampled.From == "" {
		t.Fatalf("sampled %+v", sampled)
	}
	_, orows, _ := forecast.ReadCSV(orders)
	_, vrows, _ := forecast.ReadCSV(visits)
	if int64(len(orows)+len(vrows)) != sampled.Kept {
		t.Errorf("kept %d orders and %d visits, report says %d", len(orows), len(vrows), sampled.Kept)
	}
	who := map[string]bool{}
	for _, r := range orows {
		who[r[0]] = true
		if r[1] < sampled.From {
			t.Fatalf("an order of %s is before %s", r[1], sampled.From)
		}
	}
	for _, r := range vrows {
		if r[1] < sampled.From {
			t.Fatalf("a visit of %s is before %s", r[1], sampled.From)
		}
	}
	if len(who) != 500 || len(orows) > 12_000 || !strings.HasPrefix(sampled.From, "2026-01") {
		t.Errorf("%d customers, %d orders, from %s", len(who), len(orows), sampled.From)
	}

	orders, _, sampled, err = fetchOrders(ctx, "sqlite", path, "SELECT * FROM orders", "", nil, 100_000)
	if _, orows, _ = forecast.ReadCSV(orders); err != nil || sampled != nil || len(orows) != 20_000 {
		t.Errorf("kept %d of 20000, sampled %+v, err %v", len(orows), sampled, err)
	}
}
