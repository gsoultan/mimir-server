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
	"encoding/json"
	"strings"
	"testing"

	"github.com/gsoultan/caduceus"

	"github.com/gsoultan/mimir-server/internal/testdb"
)

// Serve, the worker's side of a read, runs every op on a real database;
// a rows read hands add one reused row, which must be copied to keep.
func TestServePostgres(t *testing.T) {
	url := testdb.URL(t)
	ctx := context.Background()
	conn, err := caduceus.Connect(ctx, url, caduceus.Options{})
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close(ctx)
	if _, err := conn.Exec(ctx, "CREATE TABLE t AS SELECT g AS id, g*2 AS twice FROM generate_series(1, 300) g"); err != nil {
		t.Fatal(err)
	}
	var cols []string
	var cells []string
	var prev []string
	reused := true
	_, _, err = Serve(ctx, "rows", "postgres", url, "SELECT id, twice FROM t ORDER BY id", nil,
		func(c []string) error { cols = c; return nil },
		func(row []string) bool {
			if prev != nil && &prev[0] != &row[0] {
				reused = false
			}
			prev = row
			cells = append(cells, row...)
			return true
		})
	if err != nil || strings.Join(cols, ",") != "id,twice" || len(cells) != 600 || cells[598] != "300" || cells[599] != "600" || !reused {
		t.Fatalf("rows: %v %d cells, reused %v, %v", cols, len(cells), reused, err)
	}
	_, b, err := Serve(ctx, "tables", "postgres", url, "", nil, nil, nil)
	var tables []Table
	if err != nil || json.Unmarshal(b, &tables) != nil || len(tables) != 1 || tables[0].Name != "t" {
		t.Fatalf("tables: %s, %v", b, err)
	}
	arg, _ := json.Marshal(tables)
	if _, b, err = Serve(ctx, "explain", "postgres", url, "SELECT * FROM t", arg, nil, nil); err != nil || !strings.Contains(string(b), "RowsRead") {
		t.Fatalf("explain: %s, %v", b, err)
	}
	var p Preview
	if _, b, err = Serve(ctx, "preview", "postgres", url, "SELECT * FROM t", nil, nil, nil); err != nil || json.Unmarshal(b, &p) != nil || p.Total != 300 {
		t.Fatalf("preview: %s, %v", b, err)
	}
	if _, _, err := Serve(ctx, "drop", "postgres", url, "", nil, nil, nil); err == nil {
		t.Fatal("an unknown op ran")
	}
}

// BenchmarkServeRows is the worker's side of a read: what a row costs
// past the values the database sends.
func BenchmarkServeRows(b *testing.B) {
	url := testdb.URL(b)
	b.ReportAllocs()
	for range b.N {
		n := 0
		if _, _, err := Serve(context.Background(), "rows", "postgres", url, "SELECT g, g*2 FROM generate_series(1, 100000) g", nil,
			func([]string) error { return nil }, func([]string) bool { n++; return true }); err != nil || n != 100_000 {
			b.Fatal(n, err)
		}
	}
}
