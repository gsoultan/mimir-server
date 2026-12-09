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
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// A solution can read its list through a saved connection, and reads it
// again every time it runs.
func TestSolutionFromQuery(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	modelID, _ := trainFruit(t, own)
	runSolutions(t)

	path := fruitDB(t, 3)
	cr, err := own.conns.CreateConnection(ctx, connect.NewRequest(&mimirv1.CreateConnectionRequest{Name: "Shop", Kind: "sqlite", Settings: &mimirv1.ConnectionSettings{Path: path}}))
	if err != nil {
		t.Fatal(err)
	}
	connID := cr.Msg.GetConnection().GetId()
	rows := &mimirv1.SolutionRows{Connection: &mimirv1.Connection{ConnectionId: connID}, Query: "SELECT width, height FROM fruit"}

	// A query needs a saved connection, and only one way to give rows.
	if _, err := sc.CheckSolution(ctx, connect.NewRequest(&mimirv1.CheckSolutionRequest{Rows: &mimirv1.SolutionRows{Query: "SELECT 1"}})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("no connection: %v", err)
	}
	if _, err := sc.CheckSolution(ctx, connect.NewRequest(&mimirv1.CheckSolutionRequest{Rows: &mimirv1.SolutionRows{Csv: []byte("a\n1\n"), Connection: rows.GetConnection(), Query: rows.GetQuery()}})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("two ways: %v", err)
	}

	// Checking and trying read the rows and keep nothing.
	chk, err := sc.CheckSolution(ctx, connect.NewRequest(&mimirv1.CheckSolutionRequest{Rows: rows, ModelIds: []string{modelID}}))
	if err != nil {
		t.Fatal(err)
	}
	if chk.Msg.GetRows() != 3 || len(chk.Msg.GetFits()) != 1 || !chk.Msg.GetFits()[0].GetFits() || len(chk.Msg.GetFits()[0].GetMissing()) != 0 {
		t.Fatalf("check %v", chk.Msg)
	}

	steps := &mimirv1.SolutionSteps{Questions: []*mimirv1.SolutionQuestion{{ModelId: modelID, Label: "Fruit"}}}
	made, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Shop fruit", About: "a fruit", Rows: rows, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	sol := made.Msg.GetSolution()
	if sol.GetSource() != "query" || sol.GetConnectionId() != connID || sol.GetQuery() != rows.GetQuery() || sol.GetSourceDetail() != "Shop" {
		t.Fatalf("made %v", sol)
	}
	if got := waitSolution(t, sc, sol.GetId()).GetSolution(); got.GetLatest().GetRows() != 3 {
		t.Fatalf("first run %v", got.GetLatest())
	}

	// New rows in the database are in the next run.
	addFruit(t, path, 2)
	if _, err := sc.RunSolution(ctx, connect.NewRequest(&mimirv1.RunSolutionRequest{Id: sol.GetId()})); err != nil {
		t.Fatal(err)
	}
	if got := waitSolution(t, sc, sol.GetId()).GetSolution(); got.GetLatest().GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || got.GetLatest().GetRows() != 5 {
		t.Fatalf("second run %v", got.GetLatest())
	}

	// The connection lists the solution as reading through it, so it
	// can't be deleted from under it.
	gc, err := own.conns.GetConnection(ctx, connect.NewRequest(&mimirv1.GetConnectionRequest{Id: connID}))
	if err != nil || len(gc.Msg.GetUses()) != 1 || gc.Msg.GetUses()[0].GetKind() != "solution" {
		t.Fatalf("uses %v %v", gc, err)
	}
	if _, err := own.conns.DeleteConnection(ctx, connect.NewRequest(&mimirv1.DeleteConnectionRequest{Id: connID})); err == nil {
		t.Fatal("deleted a connection a solution reads through")
	}

	// A list that stops reading fails the run and says why.
	if _, err := own.conns.UpdateConnection(ctx, connect.NewRequest(&mimirv1.UpdateConnectionRequest{Id: connID, Name: "Shop", Settings: &mimirv1.ConnectionSettings{Path: path + ".gone"}})); err != nil {
		t.Fatal(err)
	}
	if _, err := sc.RunSolution(ctx, connect.NewRequest(&mimirv1.RunSolutionRequest{Id: sol.GetId()})); err != nil {
		t.Fatal(err)
	}
	if got := waitSolution(t, sc, sol.GetId()).GetSolution(); got.GetLatest().GetStatus() != mimirv1.JobStatus_JOB_STATUS_FAILED || !strings.Contains(got.GetLatest().GetError(), "query") {
		t.Fatalf("after the connection changed %v", got.GetLatest())
	}

	// Changing it to an upload forgets the query.
	ch, err := sc.UpdateSolution(ctx, connect.NewRequest(&mimirv1.UpdateSolutionRequest{Id: sol.GetId(), Name: "Shop fruit", About: "a fruit", Rows: &mimirv1.SolutionRows{Csv: []byte("width,height\n1,1\n")}, Steps: steps}))
	if err != nil || ch.Msg.GetSolution().GetSource() != "upload" || ch.Msg.GetSolution().GetQuery() != "" {
		t.Fatalf("to an upload %v %v", ch, err)
	}
}
