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
	"net/http"
	"slices"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// runSolutions runs the solution runner until the test ends.
func runSolutions(t *testing.T) {
	t.Helper()
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	go func() {
		defer close(done)
		svc.RunSolutions(ctx, 10*time.Millisecond)
	}()
	t.Cleanup(func() {
		cancel()
		<-done
	})
}

func waitSolution(t *testing.T, c mimirv1connect.SolutionServiceClient, id string) *mimirv1.GetSolutionResponse {
	t.Helper()
	for range 500 {
		got, err := c.GetSolution(context.Background(), connect.NewRequest(&mimirv1.GetSolutionRequest{Id: id}))
		if err != nil {
			t.Fatal(err)
		}
		if got.Msg.GetSolution().GetStatus() >= mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
			return got.Msg
		}
		time.Sleep(20 * time.Millisecond)
	}
	t.Fatalf("solution %s never finished", id)
	return nil
}

func TestBuildASolution(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	modelID, _ := trainFruit(t, own)
	runSolutions(t)

	// A list about crates, not customers: its columns have other names
	// than the ones the model reads.
	list := []byte("crate,w,h,price\nA,1.1,0.9,10\nB,-1.2,-0.8,4\nC,oops,1,7\n")
	rows := &mimirv1.SolutionRows{Csv: list}

	// The check names what the model reads and suggests nothing for w.
	chk, err := sc.CheckSolution(ctx, connect.NewRequest(&mimirv1.CheckSolutionRequest{Rows: rows, ModelIds: []string{modelID}}))
	if err != nil {
		t.Fatal(err)
	}
	if f := chk.Msg.GetFits(); chk.Msg.GetRows() != 3 || len(f) != 1 || !f[0].GetFits() || f[0].GetAnswers() != "label" || !slices.Equal(f[0].GetMissing(), []string{"width", "height"}) || len(f[0].GetFound()) != 0 {
		t.Fatalf("check %v", chk.Msg)
	}

	steps := &mimirv1.SolutionSteps{
		Questions: []*mimirv1.SolutionQuestion{{ModelId: modelID, Label: "Fruit", Matches: map[string]string{"width": "w", "height": "h"}}},
		Combines: []*mimirv1.SolutionCombine{
			{Name: "Worth", Math: "[Fruit confidence] * price"},
			{Name: "Do next", Rules: []*mimirv1.SolutionRule{{Label: "Buy", Column: "Fruit", Op: "equal", Value: "apple"}, {Label: "Look", Column: "price", Op: "over", Value: "5"}}, Otherwise: "Skip"},
		},
	}
	try, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	want := []string{"crate", "w", "h", "price", "Fruit", "Fruit confidence", "Worth", "Do next", "problem"}
	if !slices.Equal(try.Msg.GetColumns(), want) || len(try.Msg.GetRows()) != 3 || try.Msg.GetAdded() != 5 {
		t.Fatalf("try %v", try.Msg)
	}
	a, b, c := try.Msg.GetRows()[0].GetValues(), try.Msg.GetRows()[1].GetValues(), try.Msg.GetRows()[2].GetValues()
	if a[4] != "apple" || a[7] != "Buy" || a[6] == "" || b[4] != "pear" || b[7] != "Skip" {
		t.Fatalf("answers %v %v", a, b)
	}
	// A row a question can't read says why, and the rules still run.
	if c[4] != "" || !strings.HasPrefix(c[8], "Fruit: ") || c[7] != "Look" || c[6] != "" {
		t.Fatalf("bad row %v", c)
	}

	// Math that names a column the list doesn't have is refused.
	bad := &mimirv1.SolutionSteps{Questions: steps.GetQuestions(), Combines: []*mimirv1.SolutionCombine{{Name: "X", Math: "nope * 2"}}}
	if _, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: bad})); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "nope") {
		t.Fatalf("bad math: %v", err)
	}

	// Saved, it runs on every row and can be downloaded.
	cr, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Crate check", About: "a crate", Rows: rows, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	id := cr.Msg.GetSolution().GetId()
	got := waitSolution(t, sc, id)
	if s := got.GetSolution(); s.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || s.GetRows() != 3 || s.GetFailed() != 1 || s.GetRuns() != 1 || !slices.Equal(s.GetColumns(), want) || s.GetAbout() != "a crate" || s.GetSteps().GetQuestions()[0].GetModelName() != "Fruit" {
		t.Fatalf("finished %v", s)
	}
	status, res := download(t, srv, srv.URL+"/api/solutions/"+id+"/results", own.jar.cookie)
	if status != http.StatusOK || len(res) != 4 || res[1][7] != "Buy" {
		t.Fatalf("download %d %v", status, res)
	}

	// An app sends rows and gets every answer back.
	ans, err := sc.AnswerSolution(ctx, connect.NewRequest(&mimirv1.AnswerSolutionRequest{Id: id, Rows: []*mimirv1.SolutionInput{{Fields: map[string]string{"w": "-1", "h": "-1.1", "price": "9"}}}}))
	if err != nil {
		t.Fatal(err)
	}
	if v := ans.Msg.GetAnswers()[0].GetValues(); v["Fruit"] != "pear" || v["Do next"] != "Look" || ans.Msg.GetAnswers()[0].GetProblem() != "" {
		t.Fatalf("answer %v", ans.Msg)
	}

	// It can be pinned, listed, changed, run again and deleted.
	if _, err := sc.PinSolution(ctx, connect.NewRequest(&mimirv1.PinSolutionRequest{Pin: &mimirv1.SolutionPin{Kind: "own", Ref: id}})); err != nil {
		t.Fatal(err)
	}
	ls, err := sc.ListSolutions(ctx, connect.NewRequest(&mimirv1.ListSolutionsRequest{}))
	if err != nil || len(ls.Msg.GetSolutions()) != 1 {
		t.Fatalf("list %v %v", ls, err)
	}
	if _, err := sc.UpdateSolution(ctx, connect.NewRequest(&mimirv1.UpdateSolutionRequest{Id: id, Name: "Crates", About: "a crate", Steps: &mimirv1.SolutionSteps{Questions: steps.GetQuestions()}})); err != nil {
		t.Fatal(err)
	}
	if s := waitSolution(t, sc, id).GetSolution(); s.GetName() != "Crates" || s.GetRuns() != 2 || len(s.GetColumns()) != 7 {
		t.Fatalf("changed %v", s)
	}
	if _, err := sc.DeleteSolution(ctx, connect.NewRequest(&mimirv1.DeleteSolutionRequest{Id: id})); err != nil {
		t.Fatal(err)
	}
	pins, err := sc.ListSolutionPins(ctx, connect.NewRequest(&mimirv1.ListSolutionPinsRequest{}))
	if err != nil || len(pins.Msg.GetPins()) != 0 {
		t.Fatalf("pins after delete %v %v", pins, err)
	}
	if _, err := sc.GetSolution(ctx, connect.NewRequest(&mimirv1.GetSolutionRequest{Id: id})); code(err) != connect.CodeNotFound {
		t.Fatalf("deleted: %v", err)
	}
}
