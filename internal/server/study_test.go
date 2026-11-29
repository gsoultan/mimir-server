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

// A study teaches a finished run's model again on parts of its examples,
// in the background, and leaves the run and its model alone.
func TestStudy(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Fruit", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(rareFruit(300)), Target: "kind"}))
	if err != nil {
		t.Fatal(err)
	}
	id := ds.Msg.GetDataset().GetId()
	create := func(arch string) string {
		t.Helper()
		j, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Kinds", Architecture: arch, DatasetId: id}))
		if err != nil {
			t.Fatal(err)
		}
		return j.Msg.GetJob().GetId()
	}
	start := func(id string) (*mimirv1.Job, error) {
		r, err := own.training.StartStudy(ctx, connect.NewRequest(&mimirv1.StartStudyRequest{JobId: id}))
		if err != nil {
			return nil, err
		}
		return r.Msg.GetStudy(), nil
	}
	get := func(id string) *mimirv1.GetStudyResponse {
		t.Helper()
		r, err := own.training.GetStudy(ctx, connect.NewRequest(&mimirv1.GetStudyRequest{JobId: id}))
		if err != nil {
			t.Fatal(err)
		}
		return r.Msg
	}

	run := create("table-forest")
	// Not yet finished: nothing to study.
	if _, err := start(run); code(err) != connect.CodeFailedPrecondition {
		t.Fatalf("study of a queued run: %v", err)
	}
	if g := get(run); g.GetCanStudy() || g.GetWhyNot() == "" {
		t.Fatalf("a queued run can be studied: %v", g)
	}
	runner.Tick(ctx)
	before, err := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: run}))
	if err != nil || before.Msg.GetJob().GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
		t.Fatalf("run: %v, %v", before, err)
	}
	models, err := own.models.ListModels(ctx, connect.NewRequest(&mimirv1.ListModelsRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	g := get(run)
	if !g.GetCanStudy() || g.GetStudy() != nil || g.GetFits() != 10 {
		t.Fatalf("before a study: %v", g)
	}

	st, err := start(run)
	if err != nil {
		t.Fatal(err)
	}
	// Asking again while it waits returns the same study.
	if again, err := start(run); err != nil || again.GetId() != st.GetId() {
		t.Fatalf("second ask: %v, %v", again, err)
	}
	// It isn't listed among the runs.
	list, err := own.training.ListJobs(ctx, connect.NewRequest(&mimirv1.ListJobsRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	for _, j := range list.Msg.GetJobs() {
		if j.GetId() == st.GetId() {
			t.Fatal("the study is listed among the runs")
		}
	}
	// A study can't be studied.
	if _, err := start(st.GetId()); code(err) != connect.CodeFailedPrecondition {
		t.Fatalf("study of a study: %v", err)
	}

	runner.Tick(ctx)
	g = get(run)
	s := g.GetStudy()
	if s.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || s.GetModelId() != "" {
		t.Fatalf("study %v", s)
	}
	r := s.GetReport()
	sr := r.GetStudy()
	if r.GetKind() != "study" || len(sr.GetCurve()) != 5 || len(sr.GetSplits()) != 5 || sr.GetFits() != 10 || len(sr.GetPasses()) != 0 {
		t.Fatalf("report %v", r)
	}
	for _, v := range sr.GetSplits() {
		if v < 0.8 {
			t.Errorf("a split scored %.2f on fruit a forest tells apart", v)
		}
	}
	// The run and the models stay as they were.
	after, err := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: run}))
	if err != nil || after.Msg.GetJob().GetModelId() != before.Msg.GetJob().GetModelId() || after.Msg.GetJob().GetReport().GetKind() != "class" {
		t.Fatalf("the run changed: %v, %v", after, err)
	}
	now, err := own.models.ListModels(ctx, connect.NewRequest(&mimirv1.ListModelsRequest{}))
	if err != nil || len(now.Msg.GetModels()) != len(models.Msg.GetModels()) {
		t.Fatalf("the study made a model: %d models, then %d", len(models.Msg.GetModels()), len(now.Msg.GetModels()))
	}
	// Studied again, a new one is made; stopped, it says so, and another
	// can start.
	next, err := start(run)
	if err != nil || next.GetId() == st.GetId() {
		t.Fatalf("a second study: %v, %v", next, err)
	}
	if _, err := own.training.CancelJob(ctx, connect.NewRequest(&mimirv1.CancelJobRequest{Id: next.GetId()})); err != nil {
		t.Fatal(err)
	}
	if g := get(run); g.GetStudy().GetId() != next.GetId() || g.GetStudy().GetStatus() != mimirv1.JobStatus_JOB_STATUS_CANCELLED || !g.GetCanStudy() {
		t.Fatalf("a stopped study: %v", g)
	}
	if third, err := start(run); err != nil || third.GetId() == next.GetId() {
		t.Fatalf("after a stopped study: %v, %v", third, err)
	}

	// A grouping can't be studied.
	groups := create("find-groups")
	runner.Tick(ctx)
	if g := get(groups); g.GetCanStudy() {
		t.Fatal("a grouping can be studied")
	}
	if _, err := start(groups); code(err) != connect.CodeFailedPrecondition {
		t.Fatalf("study of a grouping: %v", err)
	}

	// Its studies go with a deleted run.
	if _, err := own.training.DeleteJob(ctx, connect.NewRequest(&mimirv1.DeleteJobRequest{Id: run})); err != nil {
		t.Fatal(err)
	}
	if _, err := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: st.GetId()})); code(err) != connect.CodeNotFound {
		t.Fatalf("the study outlived its run: %v", err)
	}
	if _, err := start("nope"); code(err) != connect.CodeNotFound {
		t.Fatalf("study of no run: %v", err)
	}
}
