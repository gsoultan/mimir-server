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
	"errors"
	"slices"
	"strconv"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
	"github.com/gsoultan/mimir-server/internal/store"
)

// TestHistoryDataset checks a model from a history keeps one dataset of
// its own: built again each time it learns or is refreshed, picked like
// any other, with the rows each run learned from kept as versions.
func TestHistoryDataset(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	dc := mimirv1connect.NewDatasetServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	tc := mimirv1connect.NewTrainingServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))

	ex, err := vc.GetHistoryExample(ctx, connect.NewRequest(&mimirv1.GetHistoryExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	keep := map[string]bool{}
	for n := 1; n <= 30; n++ {
		keep["CO-"+strconv.Itoa(10000 + n)[1:]] = true
	}
	logs := [][]byte{onlyRows(t, ex.Msg.GetLogCsvs()[0], "company_id", keep), onlyRows(t, ex.Msg.GetLogCsvs()[1], "company_id", keep)}
	made, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{Name: "Buys again", History: ex.Msg.GetSpec(), LogCsvs: logs, DetailsCsv: ex.Msg.GetDetailsCsv(), Teach: true}))
	if err != nil {
		t.Fatal(err)
	}
	fcID := made.Msg.GetForecast().GetId()
	runner.Tick(ctx)

	// One dataset, named after the model, that its run learned a version of.
	lead := onlyDataset(t, dc, "Buys again")
	if lead.GetOrigin() != "history" || lead.GetVersions() != 1 || lead.GetRefreshTime() == nil || lead.GetRows() == 0 {
		t.Fatalf("history dataset %v", lead)
	}
	got, err := dc.GetDataset(ctx, connect.NewRequest(&mimirv1.GetDatasetRequest{Id: lead.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	if g := got.Msg; len(g.GetVersions()) != 1 || g.GetVersions()[0].GetVersionOf() != lead.GetId() || g.GetHistoryModelId() == "" ||
		!slices.ContainsFunc(g.GetVersionUses(), func(u *mimirv1.DatasetUse) bool { return u.GetKind() == "training_run" }) {
		t.Fatalf("get %v", g)
	}
	first := got.Msg.GetVersions()[0].GetId()
	list, err := dc.ListDatasets(ctx, connect.NewRequest(&mimirv1.ListDatasetsRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	if !slices.ContainsFunc(list.Msg.GetUses(), func(u *mimirv1.DatasetUse) bool { return u.GetDatasetId() == lead.GetId() && u.GetKind() == "model" }) {
		t.Fatalf("the model learned from a version shows on the dataset: %v", list.Msg.GetUses())
	}

	// Teaching again builds the same dataset again; the first run's rows stay.
	if _, err := vc.TeachVisitForecast(ctx, connect.NewRequest(&mimirv1.TeachVisitForecastRequest{Id: fcID})); err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	again := onlyDataset(t, dc, "Buys again")
	if again.GetId() != lead.GetId() || again.GetVersions() != 2 {
		t.Fatalf("after teaching again %v", again)
	}

	// Refresh builds it again without teaching; a version can't be.
	ref, err := dc.RefreshDataset(ctx, connect.NewRequest(&mimirv1.RefreshDatasetRequest{Id: lead.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	if r := ref.Msg.GetDataset(); r.GetRows() != lead.GetRows() || !r.GetRefreshTime().AsTime().After(lead.GetRefreshTime().AsTime()) {
		t.Fatalf("refreshed %v", r)
	}
	if _, err := dc.RefreshDataset(ctx, connect.NewRequest(&mimirv1.RefreshDatasetRequest{Id: first})); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("refresh a version: %v", err)
	}

	// Another model can learn from it: from a version of its own.
	job, err := tc.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Another", Architecture: "table-boost", DatasetId: lead.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	if id := job.Msg.GetJob().GetDatasetId(); id == lead.GetId() {
		t.Fatalf("a new run learns from the dataset itself, not a version")
	}
	if v := onlyDataset(t, dc, "Buys again"); v.GetVersions() != 3 {
		t.Fatalf("versions after another model %d", v.GetVersions())
	}

	// Deleting it, runs too, takes its versions.
	if _, err := dc.DeleteDataset(ctx, connect.NewRequest(&mimirv1.DeleteDatasetRequest{Id: lead.GetId(), DeleteRuns: true})); err == nil {
		t.Fatalf("deleted while the latest teaching needs it")
	}
	runner.Tick(ctx)
}

// TestHistoryDatasetGrouped checks a model from a history taught before
// it kept one dataset gets one at start, from the examples it saved
// last, with the earlier ones as versions and unused ones gone.
func TestHistoryDatasetGrouped(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	dc := mimirv1connect.NewDatasetServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	ex, err := vc.GetHistoryExample(ctx, connect.NewRequest(&mimirv1.GetHistoryExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	made, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{Name: "Old one", History: ex.Msg.GetSpec(), LogCsvs: ex.Msg.GetLogCsvs(), DetailsCsv: ex.Msg.GetDetailsCsv()}))
	if err != nil {
		t.Fatal(err)
	}
	st, err := store.Open(ctx, dbURL, dataDir)
	if err != nil {
		t.Fatal(err)
	}
	defer st.Close()
	fc, err := st.GetVisitForecast(ctx, made.Msg.GetForecast().GetId())
	if err != nil {
		t.Fatal(err)
	}
	table := []byte("company_id,invoices_last_30d,invoice_next_30d\nCO-0001,2,yes\nCO-0002,0,no\n")
	save := func(name string) store.Dataset {
		d, err := st.CreateDataset(ctx, store.Dataset{Name: name, Kind: store.DatasetTable, Rows: 2, Features: []string{"invoices_last_30d"}, Target: "invoice_next_30d", TeamID: fc.TeamID}, table)
		if err != nil {
			t.Fatal(err)
		}
		return d
	}
	taught := func(d store.Dataset) {
		if _, err := st.CreateJob(ctx, store.Job{Name: "Old one", Description: "Taught from a history; a solution asks it by id.", Architecture: "boosted_trees", DatasetID: d.ID, TeamID: fc.TeamID, Status: store.JobSucceeded}); err != nil {
			t.Fatal(err)
		}
	}
	a := save("Old one, 20 Dec 2026")
	taught(a)
	unused := save("Old one, 21 Dec 2026")
	b := save("Old one, 22 Dec 2026")
	taught(b)
	mine := save("Old one, my notes") // not one it saved

	svc.GroupHistoryDatasets(ctx)
	svc.GroupHistoryDatasets(ctx) // once is enough

	lead := onlyDataset(t, dc, "Old one")
	if lead.GetOrigin() != "history" || lead.GetVersions() != 2 {
		t.Fatalf("grouped %v", lead)
	}
	for _, d := range []store.Dataset{a, b} {
		if g, err := st.GetDataset(ctx, d.ID); err != nil || g.VersionOf != lead.GetId() {
			t.Fatalf("%s: %v %v", d.Name, g.VersionOf, err)
		}
	}
	if _, err := st.GetDataset(ctx, unused.ID); !errors.Is(err, store.ErrNotFound) {
		t.Fatalf("an unused copy stays: %v", err)
	}
	if g, err := st.GetDataset(ctx, mine.ID); err != nil || g.VersionOf != "" {
		t.Fatalf("a dataset of the person's own: %v %v", g, err)
	}
}

// onlyDataset returns the one dataset named name in the list, and fails
// if the list shows a version.
func onlyDataset(t *testing.T, dc mimirv1connect.DatasetServiceClient, name string) *mimirv1.Dataset {
	t.Helper()
	list, err := dc.ListDatasets(context.Background(), connect.NewRequest(&mimirv1.ListDatasetsRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	var found []*mimirv1.Dataset
	for _, d := range list.Msg.GetDatasets() {
		if d.GetName() == name || d.GetVersionOf() != "" {
			found = append(found, d)
		}
	}
	if len(found) != 1 {
		t.Fatalf("datasets named %q: %v", name, found)
	}
	return found[0]
}
