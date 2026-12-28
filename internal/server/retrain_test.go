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
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// A model set to learn again on its own does, when its accuracy in use
// drops: it fetches its database rows again and queues a pass that says
// why. A model that can't be taught again on its own can't be set to.
func TestRetrainOnAlert(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	path := fruitDB(t, 200)
	conn := &mimirv1.Connection{Driver: "sqlite", Dsn: path}
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Shop fruit", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Connection: conn, Query: "SELECT width, height, kind FROM fruit", Target: "kind"}))
	if err != nil {
		t.Fatal(err)
	}
	job, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Sorter", Architecture: "table-mlp", DatasetId: ds.Msg.GetDataset().GetId(), Settings: &mimirv1.TrainingSettings{Epochs: 6, LearningRate: 0.01}}))
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	j, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: job.Msg.GetJob().GetId()}))
	modelID := j.Msg.GetJob().GetModelId()
	if modelID == "" {
		t.Fatalf("first pass %v", j.Msg.GetJob())
	}

	set, err := own.models.SetRetrainOnAlert(ctx, connect.NewRequest(&mimirv1.SetRetrainOnAlertRequest{ModelId: modelID, On: true}))
	if err != nil || !set.Msg.GetModel().GetRetrainOnAlert() {
		t.Fatalf("SetRetrainOnAlert = %v, %v", set, err)
	}
	// A model uploaded as a file has no examples to learn from again.
	up := createModel(t, own, "digits", "mnist-mlp")
	if _, err := own.models.SetRetrainOnAlert(ctx, connect.NewRequest(&mimirv1.SetRetrainOnAlertRequest{ModelId: up.GetId(), On: true})); code(err) != connect.CodeFailedPrecondition {
		t.Fatalf("SetRetrainOnAlert on an uploaded model: %v", err)
	}
	// Viewers can't change it.
	own.users.CreateUser(ctx, connect.NewRequest(&mimirv1.CreateUserRequest{Email: "v@example.com", Name: "V", Password: password, Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_VIEWER, AllModels: true}}))
	v := signIn(t, srv, "v@example.com")
	if _, err := v.models.SetRetrainOnAlert(ctx, connect.NewRequest(&mimirv1.SetRetrainOnAlertRequest{ModelId: modelID})); code(err) != connect.CodePermissionDenied {
		t.Fatalf("viewer SetRetrainOnAlert: %v", err)
	}

	// Every answer checked is wrong: far below its score when taught.
	for i := range 25 {
		p, err := own.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: modelID, Fields: map[string]string{"width": fmt.Sprint(1 + i%3), "height": "1"}}))
		if err != nil {
			t.Fatal(err)
		}
		wrong := "apple"
		if p.Msg.GetGuesses()[0].GetLabel() == wrong {
			wrong = "pear"
		}
		if _, err := own.predict.SendFeedback(ctx, connect.NewRequest(&mimirv1.SendFeedbackRequest{PredictionId: p.Msg.GetPredictionId(), Label: wrong})); err != nil {
			t.Fatal(err)
		}
	}
	if err := svc.FlushAnswers(ctx); err != nil {
		t.Fatal(err)
	}
	q, _ := own.models.GetModelQuality(ctx, connect.NewRequest(&mimirv1.GetModelQualityRequest{ModelId: modelID}))
	if !q.Msg.GetDropped() {
		t.Fatalf("not dropped: %v", q.Msg)
	}
	addFruit(t, path, 50)
	if err := svc.CheckQuality(ctx); err != nil {
		t.Fatal(err)
	}
	ls, _ := own.training.ListJobs(ctx, connect.NewRequest(&mimirv1.ListJobsRequest{}))
	var pass *mimirv1.Job
	for _, j := range ls.Msg.GetJobs() {
		if j.GetBaseModelId() == modelID && j.GetStatus() == mimirv1.JobStatus_JOB_STATUS_QUEUED {
			pass = j
		}
	}
	if pass == nil || !strings.Contains(pass.GetNote(), "on its own") || !strings.Contains(pass.GetNote(), "right in the last week") {
		t.Fatalf("no pass taught on its own: %v", pass)
	}
	runner.Tick(ctx)

	// Turned off, nothing more starts.
	if set, err := own.models.SetRetrainOnAlert(ctx, connect.NewRequest(&mimirv1.SetRetrainOnAlertRequest{ModelId: modelID})); err != nil || set.Msg.GetModel().GetRetrainOnAlert() {
		t.Fatalf("SetRetrainOnAlert off = %v, %v", set, err)
	}
}

// The column that says when each row happened can be picked, and stays
// with the dataset until another is.
func TestPickDateColumn(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	var csv strings.Builder
	csv.WriteString("signup,period_code,size,kind\n")
	for i := range 120 {
		day := (i * 37) % 120
		fmt.Fprintf(&csv, "2025-%02d-%02d,P%d,%d,%s\n", 1+day/28, 1+day%28, i%7, i%10, []string{"a", "b"}[i%2])
	}
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Signups", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(csv.String()), Target: "kind"}))
	if err != nil {
		t.Fatal(err)
	}
	id := ds.Msg.GetDataset().GetId()
	check := func(date *string, apply bool) *mimirv1.DataCheck {
		t.Helper()
		res, err := own.datasets.CheckDataset(ctx, connect.NewRequest(&mimirv1.CheckDatasetRequest{DatasetId: id, DateColumn: date, Apply: apply}))
		if err != nil {
			t.Fatal(err)
		}
		return res.Msg.GetCheck()
	}
	pick := func(s string) *string { return &s }

	c := check(nil, false)
	if c.GetDateColumn() != "" || len(c.GetDateColumns()) != 2 {
		t.Fatalf("before a pick: date %q, from %v", c.GetDateColumn(), c.GetDateColumns())
	}
	if c = check(pick("signup"), true); c.GetDateColumn() != "signup" || c.GetDatePicked() != "signup" {
		t.Fatalf("picked signup: date %q, picked %q", c.GetDateColumn(), c.GetDatePicked())
	}
	if c = check(nil, false); c.GetDateColumn() != "signup" {
		t.Fatalf("the pick wasn't kept: date %q", c.GetDateColumn())
	}
	if c = check(pick("period_code"), false); c.GetDateColumn() != "" || !hasNote(c, "doesn't hold dates") {
		t.Fatalf("picked a column with no dates: date %q, notes %v", c.GetDateColumn(), c.GetNotes())
	}
	if _, err := own.datasets.CheckDataset(ctx, connect.NewRequest(&mimirv1.CheckDatasetRequest{DatasetId: id, DateColumn: pick("kind")})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("picked the answer column: %v", err)
	}
	if c = check(pick(""), true); c.GetDatePicked() != "" || c.GetDateColumn() != "" {
		t.Fatalf("let mimir pick: date %q, picked %q", c.GetDateColumn(), c.GetDatePicked())
	}
}

func hasNote(c *mimirv1.DataCheck, part string) bool {
	for _, n := range c.GetNotes() {
		if strings.Contains(n.GetTitle(), part) {
			return true
		}
	}
	return false
}
