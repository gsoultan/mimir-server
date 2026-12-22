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

// A model taught from a wrong query is put right on its own page: it reads
// a changed query from now on and learns from scratch, as a new version
// of the same model, and the wrong version can be deleted.
func TestTeachAgainFromAChangedQuery(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	path := fruitDB(t, 200)
	conn := &mimirv1.Connection{Driver: "sqlite", Dsn: path}
	wrong := "SELECT width, height, kind FROM fruit LIMIT 60"
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Shop fruit", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Connection: conn, Query: wrong, Target: "kind"}))
	if err != nil {
		t.Fatal(err)
	}
	job, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Sorter", Architecture: "table-mlp", DatasetId: ds.Msg.GetDataset().GetId(), Settings: &mimirv1.TrainingSettings{Epochs: 4, LearningRate: 0.01}}))
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	j1, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: job.Msg.GetJob().GetId()}))
	modelID := j1.Msg.GetJob().GetModelId()
	if modelID == "" {
		t.Fatalf("first pass %v", j1.Msg.GetJob())
	}

	// The model's page gets the query to change, with its answer column.
	ef, err := own.datasets.ListExampleFiles(ctx, connect.NewRequest(&mimirv1.ListExampleFilesRequest{ModelId: modelID}))
	if err != nil || ef.Msg.GetQuery() != wrong || ef.Msg.GetAnswerColumn() != "kind" || ef.Msg.GetSource() != "database" {
		t.Fatalf("ListExampleFiles = %v, %v", ef, err)
	}

	// A query without the answer column stores nothing.
	if _, err := own.models.TeachAgain(ctx, connect.NewRequest(&mimirv1.TeachAgainRequest{ModelId: modelID, Query: "SELECT width, height FROM fruit"})); code(err) != connect.CodeFailedPrecondition {
		t.Fatalf("TeachAgain without the answer column: %v", err)
	}

	right := "SELECT width, height, kind FROM fruit"
	res, err := own.models.TeachAgain(ctx, connect.NewRequest(&mimirv1.TeachAgainRequest{ModelId: modelID, Query: right, Fresh: true}))
	if err != nil || res.Msg.GetRows() != 200 {
		t.Fatalf("TeachAgain with a changed query = %v, %v", res, err)
	}
	runner.Tick(ctx)
	j2, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: res.Msg.GetJobId()}))
	pass := j2.Msg.GetJob()
	if pass.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || pass.GetModelId() != modelID || pass.GetDatasetId() == ds.Msg.GetDataset().GetId() || !strings.Contains(pass.GetNote(), "from scratch, as asked") {
		t.Fatalf("pass %v", pass)
	}
	// The rows the first version learned from stay as they were.
	old, _ := own.datasets.GetDataset(ctx, connect.NewRequest(&mimirv1.GetDatasetRequest{Id: ds.Msg.GetDataset().GetId()}))
	if old.Msg.GetDataset().GetQuery() != wrong || old.Msg.GetDataset().GetRows() != 60 {
		t.Fatalf("old dataset %v", old.Msg.GetDataset())
	}
	// Learning from scratch goes live whatever the wrong version scored.
	vs, _ := own.models.ListModelVersions(ctx, connect.NewRequest(&mimirv1.ListModelVersionsRequest{ModelId: modelID}))
	versions := vs.Msg.GetVersions()
	if len(versions) != 2 || !versions[0].GetLive() || versions[0].GetJobId() != pass.GetId() {
		t.Fatalf("versions %v", versions)
	}
	// From now on it reads the changed query.
	ef, _ = own.datasets.ListExampleFiles(ctx, connect.NewRequest(&mimirv1.ListExampleFilesRequest{ModelId: modelID}))
	if ef.Msg.GetQuery() != right {
		t.Fatalf("query now %q", ef.Msg.GetQuery())
	}
	if ms, _ := own.models.ListModels(ctx, connect.NewRequest(&mimirv1.ListModelsRequest{})); len(ms.Msg.GetModels()) != 1 {
		t.Fatalf("models: %d", len(ms.Msg.GetModels()))
	}

	// The version answering now stays; the wrong one can go.
	if _, err := own.models.DeleteModelVersion(ctx, connect.NewRequest(&mimirv1.DeleteModelVersionRequest{ModelId: modelID, VersionId: versions[0].GetId()})); code(err) != connect.CodeFailedPrecondition {
		t.Fatalf("delete the live version: %v", err)
	}
	own.users.CreateUser(ctx, connect.NewRequest(&mimirv1.CreateUserRequest{Email: "v@example.com", Name: "V", Password: password, Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_VIEWER, AllModels: true}}))
	v := signIn(t, srv, "v@example.com")
	if _, err := v.models.DeleteModelVersion(ctx, connect.NewRequest(&mimirv1.DeleteModelVersionRequest{ModelId: modelID, VersionId: versions[1].GetId()})); code(err) != connect.CodePermissionDenied {
		t.Fatalf("viewer DeleteModelVersion: %v", err)
	}
	if _, err := v.datasets.ListExampleFiles(ctx, connect.NewRequest(&mimirv1.ListExampleFilesRequest{ModelId: modelID})); err != nil {
		t.Fatal(err)
	} else if ef, _ := v.datasets.ListExampleFiles(ctx, connect.NewRequest(&mimirv1.ListExampleFilesRequest{ModelId: modelID})); ef.Msg.GetQuery() != "" {
		t.Fatalf("a viewer sees the query %q", ef.Msg.GetQuery())
	}
	if _, err := own.models.DeleteModelVersion(ctx, connect.NewRequest(&mimirv1.DeleteModelVersionRequest{ModelId: modelID, VersionId: versions[1].GetId()})); err != nil {
		t.Fatal(err)
	}
	vs, _ = own.models.ListModelVersions(ctx, connect.NewRequest(&mimirv1.ListModelVersionsRequest{ModelId: modelID}))
	if len(vs.Msg.GetVersions()) != 1 || vs.Msg.GetVersions()[0].GetId() != versions[0].GetId() {
		t.Fatalf("versions after delete %v", vs.Msg.GetVersions())
	}
	if _, err := own.models.DeleteModelVersion(ctx, connect.NewRequest(&mimirv1.DeleteModelVersionRequest{ModelId: modelID, VersionId: versions[1].GetId()})); code(err) != connect.CodeNotFound {
		t.Fatalf("delete it twice: %v", err)
	}
}
