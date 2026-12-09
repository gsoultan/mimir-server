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
	"strings"
	"testing"
)

func TestBuildRenamesAndMeasures(t *testing.T) {
	// The invoices case: columns renamed to the names mimir expects.
	q, err := Build("postgres", Spec{Table: "invoices", Columns: []string{"date", "company_id", "total_amount"},
		Renames: []Rename{{Column: "date", Name: "order_date"}, {Column: "company_id", Name: "customer_id"}, {Column: "total_amount", Name: "amount"}}})
	if err != nil {
		t.Fatal(err)
	}
	if want := "SELECT date AS order_date, company_id AS customer_id, total_amount AS amount\nFROM invoices"; q != want {
		t.Errorf("renames: got\n%s\nwant\n%s", q, want)
	}
	// Totals per customer, from a linked table too, sorted by a measure.
	s := Spec{Table: "orders", Columns: []string{"customer_id"},
		Join:     &Join{Table: "customers", Column: "customer_id", Ref: "id", Columns: []string{"Region"}},
		Renames:  []Rename{{Column: "Region", Joined: true, Name: "area"}},
		Filters:  []Filter{{Column: "status", Op: "eq", Value: "done"}},
		Measures: []Measure{{Fn: "count"}, {Fn: "sum", Column: "amount", Name: "total spent"}, {Fn: "count_distinct", Column: "product_id"}},
		OrderBy:  "total spent", Desc: true, Limit: 10}
	want := map[string]string{
		"postgres": `SELECT t.customer_id, j."Region" AS area, COUNT(*) AS row_count, SUM(t.amount) AS "total spent", COUNT(DISTINCT t.product_id) AS count_distinct_product_id
FROM orders t
JOIN customers j ON j.id = t.customer_id
WHERE t.status = 'done'
GROUP BY t.customer_id, j."Region"
ORDER BY "total spent" DESC
LIMIT 10`,
		"mysql": "SELECT t.customer_id, j.`Region` AS area, COUNT(*) AS row_count, SUM(t.amount) AS `total spent`, COUNT(DISTINCT t.product_id) AS count_distinct_product_id\nFROM orders t\nJOIN customers j ON j.id = t.customer_id\nWHERE t.status = 'done'\nGROUP BY t.customer_id, j.`Region`\nORDER BY `total spent` DESC\nLIMIT 10",
	}
	for driver, w := range want {
		if q, err := Build(driver, s); err != nil || q != w {
			t.Errorf("%s: got\n%s\nwant\n%s (%v)", driver, q, w, err)
		}
	}
	// Just a count, no columns.
	if q, err := Build("sqlite", Spec{Table: "orders", Measures: []Measure{{Fn: "count"}}}); err != nil || q != "SELECT COUNT(*) AS row_count\nFROM orders" {
		t.Errorf("count only: %q, %v", q, err)
	}
	for name, bad := range map[string]Spec{
		"same name twice":      {Table: "x", Columns: []string{"a", "b"}, Renames: []Rename{{Column: "b", Name: "A"}}},
		"measure named a col":  {Table: "x", Columns: []string{"amount"}, Measures: []Measure{{Fn: "sum", Column: "amount", Name: "amount"}}},
		"unknown fn":           {Table: "x", Columns: []string{"a"}, Measures: []Measure{{Fn: "median", Column: "a"}}},
		"sum without a column": {Table: "x", Columns: []string{"a"}, Measures: []Measure{{Fn: "sum"}}},
		"joined without join":  {Table: "x", Columns: []string{"a"}, Measures: []Measure{{Fn: "sum", Column: "b", Joined: true}}},
		"long name":            {Table: "x", Columns: []string{"a"}, Renames: []Rename{{Column: "a", Name: strings.Repeat("n", MaxName+1)}}},
	} {
		if _, err := Build("postgres", bad); err == nil {
			t.Errorf("%s: no error", name)
		}
	}
	// A name with quotes in it can't break out of its quotes.
	if q, _ := Build("postgres", Spec{Table: "x", Columns: []string{"a"}, Renames: []Rename{{Column: "a", Name: `b"; DROP TABLE x; --`}}}); q != "SELECT a AS \"b\"\"; DROP TABLE x; --\"\nFROM x" {
		t.Errorf("quoted rename: %s", q)
	}
}

func TestPreviewQuery(t *testing.T) {
	ctx := context.Background()
	path := harvestDB(t, 30)
	p, err := PreviewQuery(ctx, "sqlite", path, "SELECT id, weight_grams, picked_at, fruit, notes, NULL AS nada FROM harvest;", nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(p.Rows) != PreviewRows || p.Total != 30 {
		t.Fatalf("%d rows of %d", len(p.Rows), p.Total)
	}
	if got := strings.Join(p.Kinds, ","); got != "number,number,time,text,text,empty" {
		t.Errorf("kinds = %s", got)
	}
	// Fewer rows than a page are counted without asking again.
	if p, err := PreviewQuery(ctx, "sqlite", path, "SELECT id FROM harvest LIMIT 3", nil); err != nil || p.Total != 3 || len(p.Columns) != 1 {
		t.Fatalf("small: %+v, %v", p, err)
	}
	// A grouped query built by picking runs.
	q, err := Build("sqlite", Spec{Table: "harvest", Columns: []string{"fruit"}, Measures: []Measure{{Fn: "count"}, {Fn: "avg", Column: "weight_grams", Name: "average weight"}}, OrderBy: "fruit"})
	if err != nil {
		t.Fatal(err)
	}
	if p, err := PreviewQuery(ctx, "sqlite", path, q, nil); err != nil || p.Total != 2 || strings.Join(p.Columns, ",") != "fruit,row_count,average weight" {
		t.Fatalf("%s: %+v, %v", q, p, err)
	}
	for _, q := range []string{"", "DELETE FROM harvest", "DROP TABLE harvest", "SELECT * FROM nowhere"} {
		if _, err := PreviewQuery(ctx, "sqlite", path, q, nil); err == nil {
			t.Errorf("%q: no error", q)
		}
	}
	if p, _ := PreviewQuery(ctx, "sqlite", path, "SELECT COUNT(*) FROM harvest", nil); p.Rows[0][0] != "30" {
		t.Errorf("rows were deleted: %v", p.Rows)
	}
}

func TestFloatText(t *testing.T) {
	for v, want := range map[float64]string{45178500: "45178500", 170.5: "170.5", 0: "0", 1e-9: "1e-09", 0.25: "0.25"} {
		if got := text(v); got != want {
			t.Errorf("text(%v) = %q, want %q", v, got, want)
		}
	}
}
