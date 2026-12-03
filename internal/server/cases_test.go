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
	"database/sql"
	"fmt"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// TestKnownAnswersAlwaysWin pins answers for some questions: Predict
// gives them without asking the model, counts each hit, and they can be
// changed and removed at once.
func TestKnownAnswersAlwaysWin(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	modelID, _ := trainFruit(t, own)

	ask := func(c clients, w, h string) *mimirv1.PredictResponse {
		t.Helper()
		p, err := c.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: modelID, Fields: map[string]string{"width": w, "height": h}}))
		if err != nil || len(p.Msg.GetGuesses()) == 0 {
			t.Fatalf("Predict = %v, %v", p, err)
		}
		return p.Msg
	}
	if p := ask(own, "1", "1"); p.GetGuesses()[0].GetLabel() != "apple" || p.GetKnownAnswerId() != "" {
		t.Fatalf("before: %v", p)
	}
	save := func(c clients, k *mimirv1.KnownAnswer) (*mimirv1.KnownAnswer, error) {
		res, err := c.models.SaveKnownAnswer(ctx, connect.NewRequest(&mimirv1.SaveKnownAnswerRequest{ModelId: modelID, KnownAnswer: k}))
		if err != nil {
			return nil, err
		}
		return res.Msg.GetKnownAnswer(), nil
	}

	// Bad ones are refused with a reason.
	for _, bad := range []*mimirv1.KnownAnswer{
		{Match: map[string]string{"width": "1"}, Label: "plum"},
		{Match: map[string]string{"colour": "red"}, Label: "pear"},
		{Match: map[string]string{"width": " "}, Label: "pear"},
		{Label: "pear"},
		{Match: map[string]string{"width": "1"}, Label: "pear", Note: strings.Repeat("x", 501)},
	} {
		if _, err := save(own, bad); code(err) != connect.CodeInvalidArgument {
			t.Errorf("%v: %v", bad, err)
		}
	}
	if _, err := own.models.SaveKnownAnswer(ctx, connect.NewRequest(&mimirv1.SaveKnownAnswerRequest{ModelId: "nope", KnownAnswer: &mimirv1.KnownAnswer{Match: map[string]string{"width": "1"}, Label: "pear"}})); code(err) != connect.CodeNotFound {
		t.Errorf("no such model: %v", err)
	}
	digits := createModel(t, own, "Digits", "mnist-mlp")
	if _, err := own.models.ListKnownAnswers(ctx, connect.NewRequest(&mimirv1.ListKnownAnswersRequest{ModelId: digits.GetId()})); code(err) != connect.CodeFailedPrecondition {
		t.Errorf("a model not asked by column: %v", err)
	}

	// A known answer wins over the model, whatever case or spaces the
	// question is written in; others still get the model's answer.
	k, err := save(own, &mimirv1.KnownAnswer{Match: map[string]string{"Width": " 1 ", "height": "1"}, Label: "PEAR", Note: "Our pears are round."})
	if err != nil || k.GetId() == "" || k.GetLabel() != "pear" || k.GetMatch()["width"] != "1" {
		t.Fatalf("SaveKnownAnswer = %v, %v", k, err)
	}
	p := ask(own, "1", "1")
	if p.GetKnownAnswerId() != k.GetId() || len(p.GetGuesses()) != 1 || p.GetGuesses()[0].GetLabel() != "pear" || p.GetGuesses()[0].GetProbability() != 1 || p.GetPredictionId() != "" {
		t.Fatalf("known: %v", p)
	}
	if p := ask(own, "1", "1.0"); p.GetKnownAnswerId() != "" || p.GetGuesses()[0].GetLabel() != "apple" {
		t.Fatalf("another question: %v", p)
	}
	// The one naming more columns wins.
	wide, err := save(own, &mimirv1.KnownAnswer{Match: map[string]string{"width": "1"}, Label: "apple"})
	if err != nil {
		t.Fatal(err)
	}
	if p := ask(own, "1", "1"); p.GetKnownAnswerId() != k.GetId() {
		t.Fatalf("two match: %v", p)
	}
	if p := ask(own, "1", "5"); p.GetKnownAnswerId() != wide.GetId() || p.GetGuesses()[0].GetLabel() != "apple" {
		t.Fatalf("one matches: %v", p)
	}

	// Hits are counted.
	if err := svc.FlushAnswers(ctx); err != nil {
		t.Fatal(err)
	}
	list, err := own.models.ListKnownAnswers(ctx, connect.NewRequest(&mimirv1.ListKnownAnswersRequest{ModelId: modelID}))
	if err != nil || len(list.Msg.GetKnownAnswers()) != 2 {
		t.Fatalf("ListKnownAnswers = %v, %v", list, err)
	}
	if got := list.Msg.GetKnownAnswers()[0]; got.GetId() != k.GetId() || got.GetHits() != 2 || got.GetLastHitTime() == nil || got.GetNote() != "Our pears are round." {
		t.Fatalf("first: %v", got)
	}
	if got := list.Msg.GetKnownAnswers()[1]; got.GetHits() != 1 {
		t.Fatalf("second: %v", got)
	}

	// Someone who may only use the model gets known answers too, but
	// can't change them.
	if _, err := own.users.CreateUser(ctx, connect.NewRequest(&mimirv1.CreateUserRequest{Email: "v@example.com", Name: "V", Password: password, Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_VIEWER, AllModels: true}})); err != nil {
		t.Fatal(err)
	}
	viewer := signIn(t, srv, "v@example.com")
	if p := ask(viewer, "1", "1"); p.GetKnownAnswerId() != k.GetId() {
		t.Fatalf("viewer asks: %v", p)
	}
	if _, err := save(viewer, &mimirv1.KnownAnswer{Match: map[string]string{"width": "2"}, Label: "pear"}); code(err) != connect.CodePermissionDenied {
		t.Errorf("viewer saves: %v", err)
	}

	// Changed, it says the new answer at once and keeps its hits.
	k.Label = "apple"
	k2, err := save(own, k)
	if err != nil || k2.GetHits() != 2 || k2.GetLabel() != "apple" {
		t.Fatalf("change: %v, %v", k2, err)
	}
	if p := ask(own, "1", "1"); p.GetKnownAnswerId() != k.GetId() || p.GetGuesses()[0].GetLabel() != "apple" {
		t.Fatalf("after the change: %v", p)
	}
	// Removed, the model answers again.
	for _, id := range []string{k.GetId(), wide.GetId()} {
		if _, err := own.models.DeleteKnownAnswer(ctx, connect.NewRequest(&mimirv1.DeleteKnownAnswerRequest{ModelId: modelID, Id: id})); err != nil {
			t.Fatal(err)
		}
	}
	if _, err := own.models.DeleteKnownAnswer(ctx, connect.NewRequest(&mimirv1.DeleteKnownAnswerRequest{ModelId: modelID, Id: k.GetId()})); code(err) != connect.CodeNotFound {
		t.Errorf("delete twice: %v", err)
	}
	if p := ask(own, "1", "1"); p.GetKnownAnswerId() != "" || p.GetPredictionId() == "" {
		t.Fatalf("after removing: %v", p)
	}
}

// TestTestQuestions saves questions with expected answers, runs them on
// the live version, and has keep-learning keep a pass aside that gets
// fewer of them right than the version answering then.
func TestTestQuestions(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	path := fruitDB(t, 200)
	conn := &mimirv1.Connection{Driver: "sqlite", Dsn: path}
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Shop fruit", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Connection: conn, Query: "SELECT width, height, kind FROM fruit", Target: "kind"}))
	if err != nil {
		t.Fatal(err)
	}
	job, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Sorter", Architecture: "table-mlp", DatasetId: ds.Msg.GetDataset().GetId(), RepeatSeconds: 86400, Settings: &mimirv1.TrainingSettings{Epochs: 8, LearningRate: 0.01}}))
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	j1, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: job.Msg.GetJob().GetId()}))
	modelID := j1.Msg.GetJob().GetModelId()
	if modelID == "" {
		t.Fatalf("first pass %v", j1.Msg.GetJob())
	}
	save := func(q *mimirv1.TestQuestion) *mimirv1.TestQuestion {
		t.Helper()
		res, err := own.models.SaveTestQuestion(ctx, connect.NewRequest(&mimirv1.SaveTestQuestionRequest{ModelId: modelID, TestQuestion: q}))
		if err != nil {
			t.Fatalf("SaveTestQuestion(%v) = %v", q, err)
		}
		return res.Msg.GetTestQuestion()
	}
	if _, err := own.models.SaveTestQuestion(ctx, connect.NewRequest(&mimirv1.SaveTestQuestionRequest{ModelId: modelID, TestQuestion: &mimirv1.TestQuestion{Fields: map[string]string{"width": "1"}, Label: "plum"}})); code(err) != connect.CodeInvalidArgument {
		t.Errorf("an answer it can't give: %v", err)
	}

	// Run on the live version, each says what it answered and whether
	// that was right.
	sure := save(&mimirv1.TestQuestion{Fields: map[string]string{"width": "1.2", "height": "1"}, Label: "apple"})
	wrong := save(&mimirv1.TestQuestion{Fields: map[string]string{"width": "-1", "height": "-1.2"}, Label: "apple", Note: "On purpose"})
	run, err := own.models.RunTestQuestions(ctx, connect.NewRequest(&mimirv1.RunTestQuestionsRequest{ModelId: modelID}))
	if err != nil || run.Msg.GetTotal() != 2 || run.Msg.GetRight() != 1 || run.Msg.GetVersionNumber() != 1 || len(run.Msg.GetResults()) != 2 {
		t.Fatalf("RunTestQuestions = %v, %v", run, err)
	}
	if r := run.Msg.GetResults(); r[0].GetTestQuestionId() != sure.GetId() || !r[0].GetRight() || r[1].GetTestQuestionId() != wrong.GetId() || r[1].GetRight() || r[1].GetLabel() != "pear" {
		t.Fatalf("results %v", r)
	}
	if _, err := own.models.DeleteTestQuestion(ctx, connect.NewRequest(&mimirv1.DeleteTestQuestionRequest{ModelId: modelID, Id: wrong.GetId()})); err != nil {
		t.Fatal(err)
	}

	// Questions across the line between the two kinds, close together,
	// expecting what the live version says now: it gets them all right,
	// and a pass that draws the line anywhere else gets fewer right.
	for i := range 120 {
		x := fmt.Sprintf("%.3f", -0.3+float64(i)*0.005)
		y := x
		p, err := own.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: modelID, Fields: map[string]string{"width": x, "height": y}}))
		if err != nil {
			t.Fatal(err)
		}
		save(&mimirv1.TestQuestion{Fields: map[string]string{"width": x, "height": y}, Label: p.Msg.GetGuesses()[0].GetLabel()})
	}
	list, err := own.models.ListTestQuestions(ctx, connect.NewRequest(&mimirv1.ListTestQuestionsRequest{ModelId: modelID}))
	if err != nil || len(list.Msg.GetTestQuestions()) != 121 || list.Msg.GetTestQuestions()[0].GetId() != sure.GetId() {
		t.Fatalf("ListTestQuestions = %d, %v", len(list.Msg.GetTestQuestions()), err)
	}

	// New examples say pears grow a little bigger, so the next pass
	// draws the line elsewhere.
	db, err := sql.Open("sqlite", path)
	if err != nil {
		t.Fatal(err)
	}
	for i := range 100 {
		d := float64(i%20) * 0.01
		if _, err := db.Exec("INSERT INTO fruit VALUES (?, ?, ?)", fmt.Sprintf("%.3f", 0.1+d), fmt.Sprintf("%.3f", 0.1+d), "pear"); err != nil {
			t.Fatal(err)
		}
	}
	db.Close()
	runner.Now = func() time.Time { return time.Now().Add(25 * time.Hour) }
	defer func() { runner.Now = time.Now }()
	runner.Tick(ctx)
	vs, err := own.models.ListModelVersions(ctx, connect.NewRequest(&mimirv1.ListModelVersionsRequest{ModelId: modelID}))
	if err != nil || len(vs.Msg.GetVersions()) != 2 {
		t.Fatalf("ListModelVersions = %v, %v", vs, err)
	}
	v2 := vs.Msg.GetVersions()[0]
	r2, err := own.models.RunTestQuestions(ctx, connect.NewRequest(&mimirv1.RunTestQuestionsRequest{ModelId: modelID, VersionId: v2.GetId()}))
	if err != nil || r2.Msg.GetVersionNumber() != 2 || r2.Msg.GetTotal() != 121 {
		t.Fatalf("RunTestQuestions v2 = %v, %v", r2, err)
	}
	if strings.Contains(v2.GetNote(), "did worse than") {
		t.Skipf("the pass scored worse on its examples: %s", v2.GetNote())
	}
	if r2.Msg.GetRight() == 121 {
		if !v2.GetLive() {
			t.Fatalf("a pass as good on every test question wasn't put live: %v", v2)
		}
		t.Skip("the new pass answers every test question as the first did")
	}
	if v2.GetLive() || !strings.Contains(v2.GetNote(), "fewer of its test questions") {
		t.Fatalf("a pass with %d of 121 right went live: %v", r2.Msg.GetRight(), v2)
	}
	j2, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: v2.GetJobId()}))
	if !strings.Contains(j2.Msg.GetJob().GetNote(), fmt.Sprintf("it got 121 of the 121 test questions right, this pass %d", r2.Msg.GetRight())) {
		t.Fatalf("run note %q", j2.Msg.GetJob().GetNote())
	}
}
