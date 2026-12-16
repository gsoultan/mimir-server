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
)

// A model that reads a database learns again when asked: the rows are
// fetched again and a pass continues from the model as a new version.
func TestTeachAgain(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	path := fruitDB(t, 200)
	conn := &mimirv1.Connection{Driver: "sqlite", Dsn: path}
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Shop fruit", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Connection: conn, Query: "SELECT width, height, kind FROM fruit", Target: "kind"}))
	if err != nil {
		t.Fatal(err)
	}
	d := ds.Msg.GetDataset()
	job, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Sorter", Architecture: "table-mlp", DatasetId: d.GetId(), Settings: &mimirv1.TrainingSettings{Epochs: 6, LearningRate: 0.01}}))
	if err != nil {
		t.Fatal(err)
	}
	first := job.Msg.GetJob().GetId()
	runner.Tick(ctx)
	j1, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: first}))
	modelID := j1.Msg.GetJob().GetModelId()
	if modelID == "" {
		t.Fatalf("first pass %v", j1.Msg.GetJob())
	}

	addFruit(t, path, 100)
	res, err := own.models.TeachAgain(ctx, connect.NewRequest(&mimirv1.TeachAgainRequest{ModelId: modelID}))
	if err != nil || res.Msg.GetJobId() == "" || res.Msg.GetRows() != 300 {
		t.Fatalf("TeachAgain = %v, %v", res, err)
	}
	// One pass at a time.
	if _, err := own.models.TeachAgain(ctx, connect.NewRequest(&mimirv1.TeachAgainRequest{ModelId: modelID})); code(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "learning already") {
		t.Fatalf("TeachAgain while waiting: %v", err)
	}
	runner.Tick(ctx)
	j2, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: res.Msg.GetJobId()}))
	pass := j2.Msg.GetJob()
	if pass.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || pass.GetBaseModelId() != modelID || pass.GetModelId() != modelID || pass.GetParentId() != first {
		t.Fatalf("pass %v", pass)
	}
	vs, err := own.models.ListModelVersions(ctx, connect.NewRequest(&mimirv1.ListModelVersionsRequest{ModelId: modelID}))
	if err != nil || len(vs.Msg.GetVersions()) != 2 || vs.Msg.GetVersions()[0].GetJobId() != pass.GetId() {
		t.Fatalf("ListModelVersions = %v, %v", vs, err)
	}
	if ms, _ := own.models.ListModels(ctx, connect.NewRequest(&mimirv1.ListModelsRequest{})); len(ms.Msg.GetModels()) != 1 {
		t.Fatalf("models: %d", len(ms.Msg.GetModels()))
	}

	// A keep-learning schedule moves to the pass taught by hand.
	if _, err := own.training.SetRepeat(ctx, connect.NewRequest(&mimirv1.SetRepeatRequest{Id: pass.GetId(), RepeatSeconds: 86400})); err != nil {
		t.Fatal(err)
	}
	res, err = own.models.TeachAgain(ctx, connect.NewRequest(&mimirv1.TeachAgainRequest{ModelId: modelID}))
	if err != nil {
		t.Fatal(err)
	}
	ls, _ := own.training.ListJobs(ctx, connect.NewRequest(&mimirv1.ListJobsRequest{}))
	for _, j := range ls.Msg.GetJobs() {
		if want := map[bool]int64{true: 86400, false: 0}[j.GetId() == res.Msg.GetJobId()]; j.GetRepeatSeconds() != want {
			t.Fatalf("job %s repeats every %d, want %d", j.GetId(), j.GetRepeatSeconds(), want)
		}
	}
	runner.Tick(ctx)

	// A model taught from an uploaded file learns from a newer file.
	up, _ := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Up", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(blobs(50))}))
	uj, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Uploaded", Architecture: "table-mlp", DatasetId: up.Msg.GetDataset().GetId(), Settings: &mimirv1.TrainingSettings{Epochs: 2, LearningRate: 0.01}}))
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	uj2, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: uj.Msg.GetJob().GetId()}))
	if _, err := own.models.TeachAgain(ctx, connect.NewRequest(&mimirv1.TeachAgainRequest{ModelId: uj2.Msg.GetJob().GetModelId()})); code(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "Upload a newer file") {
		t.Fatalf("TeachAgain on an upload: %v", err)
	}

	// Only people who can teach models may.
	own.users.CreateUser(ctx, connect.NewRequest(&mimirv1.CreateUserRequest{Email: "v@example.com", Name: "V", Password: password, Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_VIEWER, AllModels: true}}))
	v := signIn(t, srv, "v@example.com")
	if _, err := v.models.TeachAgain(ctx, connect.NewRequest(&mimirv1.TeachAgainRequest{ModelId: modelID})); code(err) != connect.CodePermissionDenied {
		t.Fatalf("viewer TeachAgain: %v", err)
	}
}
