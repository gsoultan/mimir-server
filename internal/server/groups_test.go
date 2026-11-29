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

// A grouping run keeps how its groups came out, and can be told how many
// groups to make.
func TestGroupPictures(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Fruit", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(rareFruit(300)), Target: "kind"}))
	if err != nil {
		t.Fatal(err)
	}
	id := ds.Msg.GetDataset().GetId()
	run := func(groups int32) *mimirv1.Job {
		t.Helper()
		j, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Kinds", Architecture: "find-groups", DatasetId: id, Settings: &mimirv1.TrainingSettings{Groups: groups}}))
		if err != nil {
			t.Fatal(err)
		}
		if j.Msg.GetJob().GetSettings().GetGroups() != groups {
			t.Fatalf("the run keeps groups %d, want %d", j.Msg.GetJob().GetSettings().GetGroups(), groups)
		}
		runner.Tick(ctx)
		got, err := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: j.Msg.GetJob().GetId()}))
		if err != nil || got.Msg.GetJob().GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
			t.Fatalf("groups %d: %v, %v", groups, got, err)
		}
		return got.Msg.GetJob()
	}

	best := run(0)
	r := best.GetReport()
	g := r.GetGroups()
	if r.GetKind() != "groups" || !r.GetOnTraining() || r.GetExamples() != 300 || g.GetRows() != 300 || g.GetForced() || len(g.GetFits()) != 7 {
		t.Fatalf("report %v", r)
	}
	if int(g.GetChosen()) != len(g.GetGroups()) || len(g.GetPoints()) != 300 || g.GetKept() <= 0 {
		t.Fatalf("chosen %d of %d groups, %d points, kept %v", g.GetChosen(), len(g.GetGroups()), len(g.GetPoints()), g.GetKept())
	}
	for _, s := range g.GetGroups() {
		if s.GetName() == "" || s.GetRows() == 0 || len(s.GetFitBins()) != 20 {
			t.Fatalf("group %v", s)
		}
	}

	forced := run(6).GetReport().GetGroups()
	if forced.GetChosen() != 6 || !forced.GetForced() || len(forced.GetGroups()) != 6 {
		t.Fatalf("forced %d groups (%v), %d described", forced.GetChosen(), forced.GetForced(), len(forced.GetGroups()))
	}

	// Only a grouping takes a number of groups, and only 2 to 8.
	for _, c := range []struct {
		arch   string
		groups int32
	}{{"table-forest", 3}, {"find-groups", 1}, {"find-groups", 9}, {"find-groups", -2}} {
		_, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "No", Architecture: c.arch, DatasetId: id, Settings: &mimirv1.TrainingSettings{Groups: c.groups}}))
		if code(err) != connect.CodeInvalidArgument {
			t.Errorf("%s with %d groups: %v", c.arch, c.groups, err)
		}
	}

	// The architecture says it can be told how many groups.
	as, err := own.models.ListArchitectures(ctx, connect.NewRequest(&mimirv1.ListArchitecturesRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	for _, a := range as.Msg.GetArchitectures() {
		if a.GetGroups() != (a.GetName() == "find-groups") {
			t.Errorf("%s says groups %v", a.GetName(), a.GetGroups())
		}
	}
}
