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
	"strings"
	"testing"

	"github.com/gsoultan/caduceus"

	"github.com/gsoultan/mimir-server/internal/testdb"
)

// TestFetchPostgres renders each kind of column the way the CSV a model
// learns from has always held it.
func TestFetchPostgres(t *testing.T) {
	url := testdb.URL(t)
	ctx := context.Background()
	query := `SELECT 1::int2 AS a, 2::int4 AS b, 3::int8 AS c, 1.5::float4 AS d, 2.25::float8 AS e,
		12.340::numeric AS f, true AS g, 'hi'::text AS h, 'x'::varchar AS i,
		'2026-11-27 08:30:15.5+00'::timestamptz AS j, '2026-11-27'::date AS k,
		'2026-11-27 08:30:15'::timestamp AS l, '1 day 02:00:00'::interval AS m,
		'0b9e1a4c-8f2d-4e6a-9b1c-2d3e4f5a6b7c'::uuid AS n, '{"a": 1}'::jsonb AS o,
		'{"b":2}'::json AS p, '\x01ff'::bytea AS q, NULL::text AS r, '10.0.0.1'::inet AS s,
		'08:30:00'::time AS t, 'red'::text AS u`
	r, err := Fetch(ctx, "postgres", url, query, 10, nil)
	if err != nil {
		t.Fatal(err)
	}
	got := string(r.CSV())
	want := "a,b,c,d,e,f,g,h,i,j,k,l,m,n,o,p,q,r,s,t,u\n" +
		`1,2,3,1.5,2.25,12.340,1,hi,x,2026-11-27T08:30:15Z,2026-11-27T00:00:00Z,2026-11-27T08:30:15Z,1 day 02:00:00,0b9e1a4c-8f2d-4e6a-9b1c-2d3e4f5a6b7c,"{""a"": 1}","{""b"":2}",` + "\x01\xff" + `,,10.0.0.1,08:30:00,red` + "\n"
	if got != want {
		t.Fatalf("csv =\n%q\nwant\n%q", got, want)
	}

	if r, err := Fetch(ctx, "postgres", url, "SELECT g, g FROM generate_series(1, 50) g", 7, nil); err != nil || len(r.Rows) != 7 {
		t.Fatalf("limit: %d rows, %v", len(r.Rows), err)
	}
	for _, q := range []string{"SELECT 1", "SELECT * FROM nothing", "CREATE TABLE t (a int, b int)"} {
		if _, err := Fetch(ctx, "postgres", url, q, 10, nil); !errors.Is(err, ErrBadQuery) {
			t.Errorf("%q: %v, want ErrBadQuery", q, err)
		}
	}
	refuse := errors.New("not there")
	_, err = Fetch(ctx, "postgres", url, "SELECT 1, 2", 10, func(network, address, database string) error { return refuse })
	if err == nil || !strings.Contains(err.Error(), "not there") {
		t.Fatalf("guard: %v, want the guard's refusal", err)
	}
}

// TestInspectPostgres reads the catalog and a plan from a real server.
func TestInspectPostgres(t *testing.T) {
	url := testdb.URL(t)
	ctx := context.Background()
	conn, err := caduceus.Connect(ctx, url, caduceus.Options{})
	if err != nil {
		t.Fatal(err)
	}
	for _, s := range []string{
		"CREATE SCHEMA sales",
		"CREATE TABLE farms (id int PRIMARY KEY, region text NOT NULL)",
		"CREATE TABLE harvest (id bigint PRIMARY KEY, farm_id int REFERENCES farms(id), weight_grams real, picked_at timestamptz, notes jsonb, fruit text)",
		"CREATE TABLE sales.orders (id int, total numeric)",
		"CREATE INDEX ON sales.orders (total)",
		"INSERT INTO farms VALUES (1, 'north')",
		"INSERT INTO harvest SELECT g, 1, g % 50, now() - g * interval '1 hour', '{}', 'apple' FROM generate_series(1, 30000) g",
		"ANALYZE",
	} {
		if _, err := conn.Exec(ctx, s); err != nil {
			t.Fatalf("%s: %v", s, err)
		}
	}
	conn.Close(ctx)

	tabs, err := Tables(ctx, "postgres", url, nil)
	if err != nil {
		t.Fatal(err)
	}
	byName := map[string]Table{}
	for _, tb := range tabs {
		byName[tb.Name] = tb
	}
	h, orders := byName["harvest"], byName["sales.orders"]
	if h.Rows < 29000 || len(h.Columns) != 6 || orders.Name == "" {
		t.Fatalf("tables = %+v", tabs)
	}
	id, _ := h.Column("id")
	farm, _ := h.Column("farm_id")
	notes, _ := h.Column("notes")
	picked, _ := h.Column("picked_at")
	total, _ := orders.Column("total")
	if !id.Key || !id.Indexed || farm.RefTable != "farms" || farm.Indexed || !notes.Large || picked.Kind != "time" || !total.Indexed {
		t.Errorf("columns: id %+v farm %+v notes %+v picked %+v total %+v", id, farm, notes, picked, total)
	}

	q := "SELECT weight_grams, fruit FROM harvest WHERE weight_grams > 40"
	p, err := Explain(ctx, "postgres", url, q, tabs, nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(p.Steps) == 0 || p.Steps[0].Kind != "scan" || p.Steps[0].Table != "harvest" || len(p.Steps[0].Columns) != 1 || p.Steps[0].Columns[0] != "weight_grams" || p.RowsOut <= 0 {
		t.Fatalf("plan = %+v", p)
	}
	tips := Advise(Advice{Driver: "postgres", Query: q, Plan: p, Tables: tabs})
	if len(tips) == 0 || tips[0].SQL != "CREATE INDEX CONCURRENTLY harvest_weight_grams ON harvest (weight_grams);" {
		t.Errorf("tips = %+v", tips)
	}
	// Only reads are planned.
	if _, err := Explain(ctx, "postgres", url, "DELETE FROM farms", tabs, nil); !errors.Is(err, ErrBadQuery) {
		t.Errorf("explaining a DELETE: %v", err)
	}
}

// TestPreviewPostgres runs a built, grouped query on PostgreSQL and counts
// its rows.
func TestPreviewPostgres(t *testing.T) {
	url := testdb.URL(t)
	ctx := context.Background()
	query := `WITH orders AS (SELECT g % 3 AS customer_id, g * 1.5 AS "Total Amount", now() - (g || ' days')::interval AS "date" FROM generate_series(1, 90) g)
SELECT customer_id, COUNT(*) AS row_count, SUM("Total Amount") AS amount, MAX("date") AS last_order FROM orders GROUP BY customer_id ORDER BY customer_id`
	p, err := PreviewQuery(ctx, "postgres", url, query, nil)
	if err != nil {
		t.Fatal(err)
	}
	if p.Total != 3 || strings.Join(p.Kinds, ",") != "number,number,number,time" {
		t.Fatalf("preview = %+v", p)
	}
	p, err = PreviewQuery(ctx, "postgres", url, "SELECT g FROM generate_series(1, 500) g", nil)
	if err != nil || len(p.Rows) != PreviewRows || p.Total != 500 {
		t.Fatalf("big preview: %d rows of %d, %v", len(p.Rows), p.Total, err)
	}
	if _, err := PreviewQuery(ctx, "postgres", url, "CREATE TABLE t (a int)", nil); !errors.Is(err, ErrBadQuery) {
		t.Fatalf("create: %v", err)
	}
}
