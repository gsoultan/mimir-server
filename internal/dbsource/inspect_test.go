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
	"database/sql"
	"fmt"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"strings"
	"testing"
)

// harvestDB makes a SQLite file with a big table that has no index on
// the column people filter on, and a small one it links to.
func harvestDB(t *testing.T, rows int) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "farm.db")
	db, err := sql.Open("sqlite", path)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	stmts := []string{
		"CREATE TABLE farms (id INTEGER PRIMARY KEY, region TEXT NOT NULL)",
		"CREATE TABLE harvest (id INTEGER PRIMARY KEY, farm_id INTEGER REFERENCES farms(id), weight_grams REAL, picked_at DATETIME, notes JSON, fruit TEXT)",
		"INSERT INTO farms VALUES (1, 'north'), (2, 'south')",
	}
	for _, s := range stmts {
		if _, err := db.Exec(s); err != nil {
			t.Fatal(err)
		}
	}
	tx, _ := db.Begin()
	for i := range rows {
		fruit := any("apple")
		if i%10 == 0 {
			fruit = nil
		}
		if _, err := tx.Exec("INSERT INTO harvest (farm_id, weight_grams, picked_at, notes, fruit) VALUES (?, ?, datetime('now', ?), '{}', ?)",
			i%2+1, 100+i%50, fmt.Sprintf("-%d days", i%700), fruit); err != nil {
			t.Fatal(err)
		}
	}
	tx.Commit()
	return path
}

func TestTablesSQLite(t *testing.T) {
	path := harvestDB(t, 20)
	tabs, err := Tables(context.Background(), "sqlite", path, nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(tabs) != 2 || tabs[0].Name != "farms" || tabs[1].Name != "harvest" {
		t.Fatalf("tables = %+v", tabs)
	}
	h := tabs[1]
	if h.Rows != 20 {
		t.Errorf("rows = %d, want 20", h.Rows)
	}
	id, _ := h.Column("id")
	farm, _ := h.Column("farm_id")
	picked, _ := h.Column("picked_at")
	notes, _ := h.Column("notes")
	weight, _ := h.Column("weight_grams")
	if !id.Key || !id.Indexed {
		t.Errorf("id = %+v, want the indexed key", id)
	}
	if farm.RefTable != "farms" || farm.RefColumn != "id" || farm.Indexed {
		t.Errorf("farm_id = %+v, want an unindexed link to farms.id", farm)
	}
	if picked.Kind != "time" || weight.Kind != "number" || !notes.Large || !picked.Nullable {
		t.Errorf("kinds: picked %+v weight %+v notes %+v", picked, weight, notes)
	}
}

func TestExplainAndAdviseSQLite(t *testing.T) {
	path := harvestDB(t, 200)
	ctx := context.Background()
	tabs, err := Tables(ctx, "sqlite", path, nil)
	if err != nil {
		t.Fatal(err)
	}
	// Pretend the table is big, as the advice only speaks up then.
	for i := range tabs {
		if tabs[i].Name == "harvest" {
			tabs[i].Rows = 1_200_000
		}
	}
	q := "SELECT weight_grams, fruit FROM harvest WHERE picked_at > datetime('now', '-12 months') ORDER BY picked_at DESC"
	p, err := Explain(ctx, "sqlite", path, q, tabs, nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(p.Steps) == 0 || p.Steps[0].Kind != "scan" || p.Steps[0].Table != "harvest" || p.Steps[0].Rows != 1_200_000 {
		t.Fatalf("plan = %+v", p)
	}
	// SQLite's plan has no conditions; the advice finds them from the
	// sort, and the answer column.
	tips := Advise(Advice{Driver: "sqlite", Query: q, Plan: p, Tables: tabs, Target: "fruit", KeepLearning: true})
	titles := map[string]Tip{}
	for _, tip := range tips {
		titles[tip.Title] = tip
	}
	if tip, ok := titles["Add an index on picked_at"]; !ok || tip.Level != "big" || tip.SQL != "CREATE INDEX harvest_picked_at ON harvest (picked_at);" {
		t.Errorf("index tip missing or wrong: %+v", tips)
	}
	ans, ok := titles["Your answer column can be empty"]
	if !ok || !strings.Contains(ans.Query, "AND fruit IS NOT NULL\nORDER BY picked_at DESC") {
		t.Errorf("answer tip: %+v", ans)
	}
	if _, ok := titles["Keep learning can read only recent rows"]; ok {
		t.Errorf("recent-rows tip given though the query already filters on picked_at")
	}
	// The rewritten query still runs.
	if _, err := Fetch(ctx, "sqlite", path, ans.Query, 10, nil); err != nil {
		t.Errorf("rewritten query: %v", err)
	}

	// SELECT * with a long text column, and a join on an unindexed link.
	star := Advise(Advice{Driver: "sqlite", Query: "SELECT * FROM harvest", Tables: tabs, KeepLearning: true})
	var cols, recent bool
	for _, tip := range star {
		if tip.Kind == "columns" && strings.Contains(tip.Why, "notes") && strings.HasPrefix(tip.Query, "SELECT id, farm_id, weight_grams, picked_at, fruit FROM ") {
			cols = true
		}
		if tip.Kind == "recent" && strings.Contains(tip.Query, "WHERE picked_at > datetime('now', '-12 months')") {
			recent = true
		}
	}
	if !cols || !recent {
		t.Errorf("SELECT * tips = %+v", star)
	}
	join := Advise(Advice{Driver: "postgres", Query: "SELECT h.weight_grams, f.region FROM harvest h JOIN farms f ON f.id = h.farm_id", Tables: tabs})
	if len(join) == 0 || join[0].Title != "Index the link to farms" || join[0].SQL != "CREATE INDEX CONCURRENTLY harvest_farm_id ON harvest (farm_id);" {
		t.Errorf("join tips = %+v", join)
	}
	if ok := Advise(Advice{Driver: "sqlite", Query: "SELECT region, id FROM farms", Tables: tabs}); len(ok) != 1 || ok[0].Level != "ok" {
		t.Errorf("small table tips = %+v", ok)
	}
}

func TestBuild(t *testing.T) {
	q, err := Build("postgres", Spec{
		Table: "harvest", Columns: []string{"weight_grams", "order"},
		Join:    &Join{Table: "farms", Column: "farm_id", Ref: "id", Columns: []string{"region"}},
		Filters: []Filter{{Column: "picked_at", Op: "last", Value: "12", Unit: "months"}, {Column: "fruit", Op: "eq", Value: "o'neil"}, {Column: "fruit", Op: "not_empty"}},
		OrderBy: "picked_at", Desc: true, Limit: 200000,
	})
	if err != nil {
		t.Fatal(err)
	}
	want := `SELECT t.weight_grams, t."order", j.region
FROM harvest t
JOIN farms j ON j.id = t.farm_id
WHERE t.picked_at > now() - interval '12 months'
  AND t.fruit = 'o''neil'
  AND t.fruit IS NOT NULL
ORDER BY t.picked_at DESC
LIMIT 200000`
	if q != want {
		t.Errorf("got\n%s\nwant\n%s", q, want)
	}
	if q, _ := Build("mysql", Spec{Table: "Sales Data", Columns: []string{"a"}, Filters: []Filter{{Column: "a", Op: "contains", Value: `50%\`}}}); q != "SELECT a\nFROM `Sales Data`\nWHERE a LIKE '%50\\\\%\\\\\\\\%' ESCAPE '\\\\'" {
		t.Errorf("mysql: %s", q)
	}
	for _, s := range []Spec{{}, {Table: "x"}, {Table: "x", Columns: []string{"a"}, Filters: []Filter{{Column: "a", Op: "drop"}}}} {
		if _, err := Build("sqlite", s); err == nil {
			t.Errorf("%+v: no error", s)
		}
	}
	// A built query runs.
	path := harvestDB(t, 30)
	q, _ = Build("sqlite", Spec{Table: "harvest", Columns: []string{"weight_grams", "fruit"},
		Join:    &Join{Table: "farms", Column: "farm_id", Ref: "id", Columns: []string{"region"}},
		Filters: []Filter{{Column: "picked_at", Op: "last", Value: "10", Unit: "days"}, {Column: "fruit", Op: "not_empty"}}, Limit: 5})
	r, err := Fetch(context.Background(), "sqlite", path, q, 100, nil)
	if err != nil || len(r.Rows) != 5 || len(r.Columns) != 3 {
		t.Fatalf("%s: %v rows, %v", q, len(r.Rows), err)
	}
}

func TestWebAPI(t *testing.T) {
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Header.Get("X-API-Key") != "sekret" {
			http.Error(w, "no", http.StatusUnauthorized)
			return
		}
		switch r.URL.Path {
		case "/v1/orders":
			if r.URL.Query().Get("limit") != "2" {
				t.Errorf("query = %s", r.URL.RawQuery)
			}
			w.Header().Set("Content-Type", "application/json")
			fmt.Fprint(w, `{"meta": {"page": 1}, "data": {"orders": [{"id": 1, "total": 9.5, "paid": true, "customer": {"city": "Bandung"}, "tags": ["a"]}, {"id": 2, "total": 12, "note": null}]}}`)
		case "/v1/export":
			w.Header().Set("Content-Type", "text/csv")
			fmt.Fprint(w, "a,b\n1,2\n3,4\n")
		default:
			http.NotFound(w, r)
		}
	}))
	defer srv.Close()
	c := APIConn{Address: srv.URL + "/v1/", Auth: "key", KeyIn: "header", KeyName: "X-API-Key", Secret: "sekret"}
	ctx := context.Background()
	r, err := Fetch(ctx, WebAPI, c.JSON(), "/orders?limit=2", 10, nil)
	if err != nil {
		t.Fatal(err)
	}
	if r.Found != "data.orders" || strings.Join(r.Columns, ",") != "customer.city,id,paid,tags,total,note" {
		t.Fatalf("found %q columns %v", r.Found, r.Columns)
	}
	if got := strings.Join(r.Rows[0], "|"); got != `Bandung|1|1|["a"]|9.5|` {
		t.Errorf("row 0 = %s", got)
	}
	if r, err := TestAPI(ctx, c, "export", 1); err != nil || len(r.Rows) != 1 || r.Columns[1] != "b" {
		t.Errorf("csv: %+v %v", r, err)
	}
	bad := c
	bad.Secret = "wrong"
	if _, err := TestAPI(ctx, bad, "orders", 5); err == nil || !strings.Contains(err.Error(), "refused to sign in") {
		t.Errorf("wrong key: %v", err)
	}
	for _, p := range []string{"https://elsewhere.example/x", "//elsewhere.example/x"} {
		if _, err := TestAPI(ctx, c, p, 5); err == nil {
			t.Errorf("%s: no error", p)
		}
	}
	if err := (APIConn{Address: "ftp://x"}).Check(); err == nil {
		t.Error("ftp address accepted")
	}
}
