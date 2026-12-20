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
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// TestListModelData lists the database tables models were taught from, so
// a new model can start from the same rows: one entry for each query on a
// saved connection, and nothing for uploads or for people who can't query
// a database.
func TestListModelData(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)

	list := func(c clients) []*mimirv1.ModelData {
		t.Helper()
		res, err := c.datasets.ListModelData(ctx, connect.NewRequest(&mimirv1.ListModelDataRequest{}))
		if err != nil {
			t.Fatal(err)
		}
		return res.Msg.GetData()
	}
	if got := list(own); len(got) != 0 {
		t.Fatalf("no models yet: %v", got)
	}

	cr, err := own.conns.CreateConnection(ctx, connect.NewRequest(&mimirv1.CreateConnectionRequest{Name: "Shop", Kind: "sqlite", Settings: &mimirv1.ConnectionSettings{Path: fruitDB(t, 60)}}))
	if err != nil {
		t.Fatal(err)
	}
	connID := cr.Msg.GetConnection().GetId()
	const query = "SELECT width, height, kind FROM fruit"
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Shop fruit", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Connection: &mimirv1.Connection{ConnectionId: connID}, Query: query, Target: "kind"}))
	if err != nil {
		t.Fatal(err)
	}
	first := teach(t, own, ds.Msg.GetDataset().GetId(), "table-mlp", 1)
	second := teach(t, own, ds.Msg.GetDataset().GetId(), "table-mlp", 1)
	// An upload can't be read again, so it isn't listed.
	up, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Up", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(blobs(50)), Target: "kind"}))
	if err != nil {
		t.Fatal(err)
	}
	teach(t, own, up.Msg.GetDataset().GetId(), "table-mlp", 1)

	got := list(own)
	if len(got) != 1 {
		t.Fatalf("data = %v, want the one query both models share", got)
	}
	d := got[0]
	if d.GetModelId() != second.GetId() && d.GetModelId() != first.GetId() {
		t.Errorf("model = %q, want one taught from the query", d.GetModelId())
	}
	if d.GetConnectionId() != connID || d.GetConnectionName() != "Shop" || d.GetConnectionKind() != "sqlite" || d.GetQuery() != query || d.GetAnswer() != "kind" || d.GetWho() != "" || d.GetCreateTime() == nil {
		t.Errorf("data = %v", d)
	}

	// The rows it names read again as they are.
	pr, err := own.datasets.ProfileData(ctx, connect.NewRequest(&mimirv1.ProfileDataRequest{Connection: &mimirv1.Connection{ConnectionId: d.GetConnectionId()}, Query: d.GetQuery(), Answer: d.GetAnswer()}))
	if err != nil || pr.Msg.GetProfile().GetRows() != 60 {
		t.Fatalf("profile = %v, %v", pr, err)
	}

	// People who can't query a database see none.
	own.users.CreateUser(ctx, connect.NewRequest(&mimirv1.CreateUserRequest{Email: "e@example.com", Name: "E", Password: password, Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_EDITOR, AllModels: true}}))
	if got := list(signIn(t, srv, "e@example.com")); len(got) != 0 {
		t.Errorf("editor sees %v", got)
	}
}
