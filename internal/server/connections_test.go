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
	"context"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

func TestSavedConnections(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	path := fruitDB(t, 200)

	// Test before saving: it says what it found.
	tc, err := own.conns.TestConnection(ctx, connect.NewRequest(&mimirv1.TestConnectionRequest{Kind: "sqlite", Settings: &mimirv1.ConnectionSettings{Path: path}}))
	if err != nil || !tc.Msg.GetOk() || tc.Msg.GetTables() != 1 {
		t.Fatalf("TestConnection = %v, %v", tc, err)
	}
	// A database that isn't there is a result to read, not an error.
	tc, err = own.conns.TestConnection(ctx, connect.NewRequest(&mimirv1.TestConnectionRequest{Kind: "postgres",
		Settings: &mimirv1.ConnectionSettings{Host: "127.0.0.1", Port: 1, Database: "shop", User: "reader", Ssl: "disable"}, Secret: "pw"}))
	if err != nil || tc.Msg.GetOk() || tc.Msg.GetMessage() == "" {
		t.Fatalf("TestConnection unreachable = %v, %v", tc, err)
	}
	// Missing fields are refused by name.
	if _, err := own.conns.CreateConnection(ctx, connect.NewRequest(&mimirv1.CreateConnectionRequest{Name: "Shop", Kind: "postgres", Settings: &mimirv1.ConnectionSettings{Host: "db"}})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("missing fields: %v", err)
	}
	// The server's own files and database are refused when saving.
	ownFile := filepath.Join(svc.DataDir(), "conn.db")
	if b, err := os.ReadFile(path); err != nil || os.WriteFile(ownFile, b, 0o600) != nil {
		t.Fatal(err)
	}
	if _, err := own.conns.CreateConnection(ctx, connect.NewRequest(&mimirv1.CreateConnectionRequest{Name: "Mine", Kind: "sqlite", Settings: &mimirv1.ConnectionSettings{Path: ownFile}})); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "own data") {
		t.Fatalf("own file: %v", err)
	}
	if _, err := own.conns.CreateConnection(ctx, connect.NewRequest(&mimirv1.CreateConnectionRequest{Name: "Ours", Kind: "postgres", Settings: &mimirv1.ConnectionSettings{Raw: true}, Secret: dbURL})); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "own database") {
		t.Fatalf("own database: %v", err)
	}

	cr, err := own.conns.CreateConnection(ctx, connect.NewRequest(&mimirv1.CreateConnectionRequest{Name: "Shop", Kind: "sqlite", Settings: &mimirv1.ConnectionSettings{Path: path}}))
	if err != nil {
		t.Fatal(err)
	}
	c := cr.Msg.GetConnection()
	if c.GetSummary() != path || c.GetKind() != "sqlite" {
		t.Fatalf("connection %v", c)
	}
	if _, err := own.conns.CreateConnection(ctx, connect.NewRequest(&mimirv1.CreateConnectionRequest{Name: "Shop", Kind: "sqlite", Settings: &mimirv1.ConnectionSettings{Path: path}})); code(err) != connect.CodeAlreadyExists {
		t.Fatalf("same name: %v", err)
	}
	// Testing it saved records the result.
	if _, err := own.conns.TestConnection(ctx, connect.NewRequest(&mimirv1.TestConnectionRequest{Id: c.GetId()})); err != nil {
		t.Fatal(err)
	}
	gc, err := own.conns.GetConnection(ctx, connect.NewRequest(&mimirv1.GetConnectionRequest{Id: c.GetId()}))
	if err != nil || !gc.Msg.GetConnection().GetCheckOk() || gc.Msg.GetConnection().GetCheckTime() == nil {
		t.Fatalf("GetConnection = %v, %v", gc, err)
	}

	// Browse the tables, build a query, and check it.
	lt, err := own.conns.ListTables(ctx, connect.NewRequest(&mimirv1.ListTablesRequest{ConnectionId: c.GetId()}))
	if err != nil || len(lt.Msg.GetTables()) != 1 || lt.Msg.GetTables()[0].GetName() != "fruit" || len(lt.Msg.GetTables()[0].GetColumns()) != 3 {
		t.Fatalf("ListTables = %v, %v", lt, err)
	}
	bq, err := own.conns.BuildQuery(ctx, connect.NewRequest(&mimirv1.BuildQueryRequest{ConnectionId: c.GetId(), Spec: &mimirv1.QuerySpec{
		Table: "fruit", Columns: []string{"width", "height", "kind"},
		Filters: []*mimirv1.QueryFilter{{Column: "kind", Op: "not_empty"}}}}))
	if err != nil || !strings.Contains(bq.Msg.GetQuery(), "FROM fruit") {
		t.Fatalf("BuildQuery = %v, %v", bq, err)
	}
	ck, err := own.conns.CheckQuery(ctx, connect.NewRequest(&mimirv1.CheckQueryRequest{ConnectionId: c.GetId(), Query: "SELECT * FROM fruit", Target: "kind"}))
	if err != nil || len(ck.Msg.GetTips()) == 0 {
		t.Fatalf("CheckQuery = %v, %v", ck, err)
	}
	if _, err := own.conns.CheckQuery(ctx, connect.NewRequest(&mimirv1.CheckQueryRequest{ConnectionId: c.GetId(), Query: "DELETE FROM fruit"})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("CheckQuery delete: %v", err)
	}
	// Build a renamed, grouped query, and preview it.
	bq, err = own.conns.BuildQuery(ctx, connect.NewRequest(&mimirv1.BuildQueryRequest{ConnectionId: c.GetId(), Spec: &mimirv1.QuerySpec{
		Table: "fruit", Columns: []string{"kind"}, Renames: []*mimirv1.QueryRename{{Column: "kind", Name: "fruit"}},
		Measures: []*mimirv1.QueryMeasure{{Fn: "count"}, {Fn: "avg", Column: "width", Name: "average width"}}}}))
	if err != nil {
		t.Fatalf("BuildQuery grouped = %v", err)
	}
	pv, err := own.conns.PreviewQuery(ctx, connect.NewRequest(&mimirv1.PreviewQueryRequest{ConnectionId: c.GetId(), Query: bq.Msg.GetQuery()}))
	if err != nil || len(pv.Msg.GetColumns()) != 3 || pv.Msg.GetColumns()[0].GetName() != "fruit" || pv.Msg.GetColumns()[1].GetKind() != "number" || pv.Msg.GetRows() != int64(len(pv.Msg.GetSample())) {
		t.Fatalf("PreviewQuery grouped = %v, %v", pv, err)
	}
	pv, err = own.conns.PreviewQuery(ctx, connect.NewRequest(&mimirv1.PreviewQueryRequest{ConnectionId: c.GetId(), Query: "SELECT * FROM fruit"}))
	if err != nil || pv.Msg.GetRows() != 200 || len(pv.Msg.GetSample()) != 20 {
		t.Fatalf("PreviewQuery = %v, %v", pv, err)
	}
	if _, err := own.conns.PreviewQuery(ctx, connect.NewRequest(&mimirv1.PreviewQueryRequest{ConnectionId: c.GetId(), Query: "DELETE FROM fruit"})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("PreviewQuery delete: %v", err)
	}

	// Use it for a dataset by id; the dataset is listed as using it.
	conn := &mimirv1.Connection{ConnectionId: c.GetId()}
	query := "SELECT width, height, kind FROM fruit"
	if tq, err := own.datasets.TestQuery(ctx, connect.NewRequest(&mimirv1.TestQueryRequest{Connection: conn, Query: query})); err != nil || tq.Msg.GetRows() != 200 {
		t.Fatalf("TestQuery by connection = %v, %v", tq, err)
	}
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Shop fruit", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Connection: conn, Query: query, Target: "kind"}))
	if err != nil {
		t.Fatal(err)
	}
	if d := ds.Msg.GetDataset(); strings.Contains(fmt.Sprint(d), path) || d.GetRows() != 200 {
		t.Fatalf("dataset %v", d)
	}
	gc, err = own.conns.GetConnection(ctx, connect.NewRequest(&mimirv1.GetConnectionRequest{Id: c.GetId()}))
	if err != nil || len(gc.Msg.GetUses()) != 1 || gc.Msg.GetUses()[0].GetName() != "Shop fruit" || gc.Msg.GetConnection().GetUses() != 1 {
		t.Fatalf("uses = %v, %v", gc, err)
	}
	// It can't be deleted while used.
	if _, err := own.conns.DeleteConnection(ctx, connect.NewRequest(&mimirv1.DeleteConnectionRequest{Id: c.GetId()})); code(err) != connect.CodeFailedPrecondition {
		t.Fatalf("delete in use: %v", err)
	}

	// Moving the file and editing the connection reaches the dataset.
	moved := filepath.Join(t.TempDir(), "moved.db")
	if err := os.Rename(path, moved); err != nil {
		t.Fatal(err)
	}
	if _, err := own.conns.UpdateConnection(ctx, connect.NewRequest(&mimirv1.UpdateConnectionRequest{Id: c.GetId(), Name: "Shop", Settings: &mimirv1.ConnectionSettings{Path: moved}, KeepSecret: true})); err != nil {
		t.Fatal(err)
	}
	addFruit(t, moved, 10)
	rd, err := own.datasets.RefreshDataset(ctx, connect.NewRequest(&mimirv1.RefreshDatasetRequest{Id: ds.Msg.GetDataset().GetId()}))
	if err != nil || rd.Msg.GetDataset().GetRows() != 210 {
		t.Fatalf("refresh after edit = %v, %v", rd, err)
	}

	// Others' connections read as missing, and editors can't use any.
	own.users.CreateUser(ctx, connect.NewRequest(&mimirv1.CreateUserRequest{Email: "e@example.com", Name: "E", Password: password, Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_EDITOR, AllModels: true}}))
	e := signIn(t, srv, "e@example.com")
	if _, err := e.conns.ListConnections(ctx, connect.NewRequest(&mimirv1.ListConnectionsRequest{})); code(err) != connect.CodePermissionDenied {
		t.Fatalf("editor list: %v", err)
	}
	if _, err := own.conns.GetConnection(ctx, connect.NewRequest(&mimirv1.GetConnectionRequest{Id: "nope"})); code(err) != connect.CodeNotFound {
		t.Fatalf("missing: %v", err)
	}

	// Once nothing uses it, it can go.
	if _, err := own.datasets.DeleteDataset(ctx, connect.NewRequest(&mimirv1.DeleteDatasetRequest{Id: ds.Msg.GetDataset().GetId()})); err != nil {
		t.Fatal(err)
	}
	if _, err := own.conns.DeleteConnection(ctx, connect.NewRequest(&mimirv1.DeleteConnectionRequest{Id: c.GetId()})); err != nil {
		t.Fatal(err)
	}
	lc, err := own.conns.ListConnections(ctx, connect.NewRequest(&mimirv1.ListConnectionsRequest{}))
	if err != nil || len(lc.Msg.GetConnections()) != 0 {
		t.Fatalf("list after delete = %v, %v", lc, err)
	}
}
