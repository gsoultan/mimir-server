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

// TestReviewQueue sends unsure answers to the review queue; a correction
// there is feedback, and checked answers become rows it learns from.
func TestReviewQueue(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	c := owner(t, srv)
	fruit, _ := trainFruit(t, c)

	list := func() *mimirv1.ListReviewsResponse {
		t.Helper()
		r, err := c.models.ListReviews(ctx, connect.NewRequest(&mimirv1.ListReviewsRequest{ModelId: fruit}))
		if err != nil {
			t.Fatal(err)
		}
		return r.Msg
	}
	ask := func(w, h string) *mimirv1.PredictResponse {
		t.Helper()
		p, err := c.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: fruit, Fields: map[string]string{"width": w, "height": h}}))
		if err != nil {
			t.Fatal(err)
		}
		return p.Msg
	}

	ask("0.05", "-0.02")
	if l := list(); l.GetWaiting() != 0 || len(l.GetAnswers()) != 0 {
		t.Fatalf("with no review set, %d wait", l.GetWaiting())
	}
	set, err := c.models.SetReviewBelow(ctx, connect.NewRequest(&mimirv1.SetReviewBelowRequest{ModelId: fruit, Percent: 99}))
	if err != nil || set.Msg.GetModel().GetReviewBelow() != 99 {
		t.Fatalf("set review: %v, %v", set, err)
	}
	// Points near the line between apples and pears; how sure the model
	// is of each depends on how it learned, so the queue is checked
	// against what it said.
	var unsure []*mimirv1.PredictResponse
	for _, q := range [][2]string{{"0.05", "-0.02"}, {"0.02", "0.01"}, {"-0.03", "0.04"}, {"0.2", "-0.25"}, {"-0.1", "0.08"}, {"1.5", "1.4"}} {
		p := ask(q[0], q[1])
		if q[0] != "1.5" && p.GetGuesses()[0].GetProbability() < 0.99 {
			unsure = append(unsure, p)
		}
	}
	if len(unsure) == 0 {
		t.Fatal("the model is sure of every point on the line between apples and pears")
	}
	l := list()
	if l.GetWaiting() < int64(len(unsure)) || len(l.GetAnswers()) != int(l.GetWaiting()) || l.GetChecked() != 0 {
		t.Fatalf("waiting %d for %d unsure answers, listed %d, checked %d", l.GetWaiting(), len(unsure), len(l.GetAnswers()), l.GetChecked())
	}
	for _, a := range l.GetAnswers() {
		if a.GetConfidence() >= 0.99 || a.GetLabel() == "" || a.GetFields()["width"] == "" {
			t.Fatalf("waiting %v", a)
		}
	}
	first := l.GetAnswers()[0]
	if newest := unsure[len(unsure)-1]; first.GetId() != newest.GetPredictionId() {
		t.Fatalf("newest waiting is %v, want %s", first, newest.GetPredictionId())
	}

	// Correct it: it leaves the queue and counts as checked.
	right := "apple"
	if first.GetLabel() == "apple" {
		right = "pear"
	}
	if _, err := c.predict.SendFeedback(ctx, connect.NewRequest(&mimirv1.SendFeedbackRequest{PredictionId: first.GetId(), Label: right})); err != nil {
		t.Fatal(err)
	}
	after := list()
	if after.GetWaiting() != l.GetWaiting()-1 || after.GetChecked() != 1 {
		t.Fatalf("after a correction: waiting %d, checked %d", after.GetWaiting(), after.GetChecked())
	}

	teach, err := c.datasets.TeachCheckedAnswers(ctx, connect.NewRequest(&mimirv1.TeachCheckedAnswersRequest{ModelId: fruit}))
	if err != nil {
		t.Fatal(err)
	}
	if teach.Msg.GetAnswers() != 1 || teach.Msg.GetAddedRows() != 1 || teach.Msg.GetJob().GetId() == "" || teach.Msg.GetJob().GetTrainedRows() != 201 {
		t.Fatalf("teach: %v", teach.Msg)
	}
	if _, err := c.datasets.TeachCheckedAnswers(ctx, connect.NewRequest(&mimirv1.TeachCheckedAnswersRequest{ModelId: fruit})); code(err) != connect.CodeFailedPrecondition {
		t.Errorf("teaching the same answers again: %v", err)
	}

	if _, err := c.models.SetReviewBelow(ctx, connect.NewRequest(&mimirv1.SetReviewBelowRequest{ModelId: fruit, Percent: 100})); code(err) != connect.CodeInvalidArgument {
		t.Errorf("a percent of 100: %v", err)
	}
	off, err := c.models.SetReviewBelow(ctx, connect.NewRequest(&mimirv1.SetReviewBelowRequest{ModelId: fruit}))
	if err != nil || off.Msg.GetModel().GetReviewBelow() != 0 || list().GetWaiting() != 0 {
		t.Fatalf("turning review off: %v, %v", off, err)
	}
}
