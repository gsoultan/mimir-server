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

package server_test

import (
	"bytes"
	"context"
	"database/sql"
	"encoding/csv"
	"path/filepath"
	"slices"
	"strings"
	"testing"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// historyDB is a team's own database holding tables, each a CSV; columns
// that are all numbers are kept as numbers.
func historyDB(t *testing.T, tables map[string][]byte) string {
	t.Helper()
	path := filepath.Join(t.TempDir(), "sales.db")
	db, err := sql.Open("sqlite", path)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	for name, b := range tables {
		rows, err := csv.NewReader(bytes.NewReader(b)).ReadAll()
		if err != nil {
			t.Fatal(err)
		}
		tx, err := db.Begin()
		if err != nil {
			t.Fatal(err)
		}
		if _, err := tx.Exec("CREATE TABLE " + name + " (" + strings.Join(rows[0], " NUMERIC, ") + " NUMERIC)"); err != nil {
			t.Fatal(err)
		}
		marks := strings.TrimSuffix(strings.Repeat("?,", len(rows[0])), ",")
		for _, r := range rows[1:] {
			vals := make([]any, len(r))
			for i, v := range r {
				vals[i] = v
			}
			if _, err := tx.Exec("INSERT INTO "+name+" VALUES ("+marks+")", vals...); err != nil {
				t.Fatal(err)
			}
		}
		if err := tx.Commit(); err != nil {
			t.Fatal(err)
		}
	}
	return path
}

// TestHistoryModelFromAChangedQuery puts right the query of a model from
// a history: the new query is read before anything is kept, then the
// model is taught again on its rows and reads them from then on.
func TestHistoryModelFromAChangedQuery(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	ex, err := vc.GetHistoryExample(ctx, connect.NewRequest(&mimirv1.GetHistoryExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	path := historyDB(t, map[string][]byte{"invoices": ex.Msg.GetLogCsvs()[0], "visits": ex.Msg.GetLogCsvs()[1], "companies": ex.Msg.GetDetailsCsv()})
	some := func(table, last string) string {
		return "SELECT * FROM " + table + " WHERE company_id <= '" + last + "'"
	}
	spec := proto.Clone(ex.Msg.GetSpec()).(*mimirv1.HistorySpec)
	spec.Logs[0].Query, spec.Logs[1].Query, spec.Details.Query = some("invoices", "CO-0020"), "SELECT * FROM visits", "SELECT * FROM companies"
	made, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{Name: "Buys again?", History: spec, Connection: &mimirv1.Connection{Driver: "sqlite", Dsn: path}, Teach: true}))
	if err != nil {
		t.Fatal(err)
	}
	id := made.Msg.GetForecast().GetId()
	get := func() *mimirv1.VisitForecast {
		t.Helper()
		r, err := vc.GetVisitForecast(ctx, connect.NewRequest(&mimirv1.GetVisitForecastRequest{Id: id}))
		if err != nil {
			t.Fatal(err)
		}
		return r.Msg.GetForecast()
	}
	set := func(table string, log int32, q string) (*mimirv1.VisitForecast, error) {
		r, err := vc.SetVisitForecastQuery(ctx, connect.NewRequest(&mimirv1.SetVisitForecastQueryRequest{Id: id, Table: table, Log: log, Query: q, Teach: true}))
		if err != nil {
			return nil, err
		}
		return r.Msg.GetForecast(), nil
	}
	if _, err := set("log", 0, some("invoices", "CO-0040")); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("while it is being taught: %v", err)
	}
	runner.Tick(ctx)
	before := get()
	qs := before.GetQueries()
	if !before.GetReady() || len(qs) != 3 || qs[0].GetTable() != "log" || qs[0].GetQuery() != spec.Logs[0].Query || qs[2].GetTable() != "details" ||
		!slices.Contains(qs[0].GetColumns(), "company_id") || !slices.Contains(qs[0].GetColumns(), "total_amount") || !slices.Contains(qs[2].GetColumns(), "category") {
		t.Fatalf("before: %v", before)
	}

	// A query that fails, lacks a column or gives no rows changes nothing.
	for name, bad := range map[string]string{
		"broken": "SELECT * FROM nothing", "no column": "SELECT company_id FROM invoices", "no rows": "SELECT * FROM invoices WHERE 1 = 0", "empty": " ",
	} {
		if _, err := set("log", 0, bad); connect.CodeOf(err) != connect.CodeInvalidArgument {
			t.Fatalf("%s: %v", name, err)
		}
	}
	if _, err := set("orders", 0, "SELECT 1"); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("a table it doesn't read: %v", err)
	}
	if g := get(); g.GetQueries()[0].GetQuery() != spec.Logs[0].Query || g.GetTeaches() != 1 || g.GetError() != "" {
		t.Fatalf("a bad query changed it: %v", g)
	}

	// The right query is learned from, and the model before answers until
	// the new one is made.
	right := some("invoices", "CO-0040")
	g, err := set("log", 0, right)
	if err != nil {
		t.Fatal(err)
	}
	if g.GetQueries()[0].GetQuery() != right || g.GetHistory().GetLogs()[0].GetQuery() != right || g.GetHistory().GetLogs()[1].GetQuery() != "SELECT * FROM visits" ||
		g.GetTeaches() != 2 || g.GetChanceModelId() != before.GetChanceModelId() || g.GetHistoryFindings().GetExamples() <= before.GetHistoryFindings().GetExamples() {
		t.Fatalf("after the change: %v", g)
	}
	runner.Tick(ctx)
	if g := get(); !g.GetReady() || g.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || g.GetChanceModelId() == before.GetChanceModelId() {
		t.Fatalf("taught again: %v", g)
	}

	// People who may not query databases neither see nor change it.
	if _, err := own.users.CreateUser(ctx, connect.NewRequest(&mimirv1.CreateUserRequest{Email: "v@example.com", Name: "V", Password: password, Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_VIEWER, AllModels: true}})); err != nil {
		t.Fatal(err)
	}
	vv := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(signIn(t, srv, "v@example.com").jar))
	seen, err := vv.GetVisitForecast(ctx, connect.NewRequest(&mimirv1.GetVisitForecastRequest{Id: id}))
	if err != nil || len(seen.Msg.GetForecast().GetQueries()) != 0 {
		t.Fatalf("a viewer sees %v, %v", seen, err)
	}
	if _, err := vv.SetVisitForecastQuery(ctx, connect.NewRequest(&mimirv1.SetVisitForecastQueryRequest{Id: id, Table: "log", Query: right})); connect.CodeOf(err) != connect.CodePermissionDenied {
		t.Fatalf("a viewer changes it: %v", err)
	}
}

// TestOrdersModelFromAChangedQuery puts right the orders query of a model
// taught from orders.
func TestOrdersModelFromAChangedQuery(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	ex, err := vc.GetVisitForecastExample(ctx, connect.NewRequest(&mimirv1.GetVisitForecastExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	path := historyDB(t, map[string][]byte{"orders": ex.Msg.GetOrdersCsv()})
	made, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{Name: "Orders?", Question: "chance", Connection: &mimirv1.Connection{Driver: "sqlite", Dsn: path},
		OrdersQuery: "SELECT * FROM orders LIMIT 5000"}))
	if err != nil {
		t.Fatal(err)
	}
	id := made.Msg.GetForecast().GetId()
	r, err := vc.SetVisitForecastQuery(ctx, connect.NewRequest(&mimirv1.SetVisitForecastQueryRequest{Id: id, Table: "orders", Query: "SELECT * FROM orders", Teach: true}))
	if err != nil {
		t.Fatal(err)
	}
	if g := r.Msg.GetForecast(); g.GetQueries()[0].GetQuery() != "SELECT * FROM orders" || g.GetChanceJobId() == "" {
		t.Fatalf("after the change: %v", g)
	}
}
