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

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// A visit list built from rules alone: a customer owing over 1 billion
// drops to the bottom, online customers are left out, and the top half
// by value is marked. Every rule's answer is an ordinary column the
// result, downloads and the API see.
func TestSolutionRules(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	runSolutions(t)

	list := []byte("customer,category,chance,amount,debt\n" +
		"c1,Retail,0.5,1000,0\n" +
		"c2,Wholesale,0.9,5000,1500000000\n" +
		"c3,Online,0.8,900,0\n" +
		"c4,Retail,0.2,2000,200000000\n")
	rows := &mimirv1.SolutionRows{Csv: list}
	cond := func(col, op, v string) *mimirv1.SolutionCondition {
		return &mimirv1.SolutionCondition{Column: col, Op: op, Value: v}
	}
	steps := &mimirv1.SolutionSteps{
		Combines: []*mimirv1.SolutionCombine{
			{Name: "Value", Math: "chance * amount"},
			{Name: "Value", Replace: true, Rules: []*mimirv1.SolutionRule{
				{Math: "0", When: []*mimirv1.SolutionCondition{cond("debt", "over", "1 billion")}},
				{Math: "Value * 0.5", When: []*mimirv1.SolutionCondition{cond("debt", "over", "100 juta")}},
			}},
			{Kind: "keep", Name: "Not online", When: []*mimirv1.SolutionCondition{cond("category", "not", "online")}},
			{Name: "Action", Rules: []*mimirv1.SolutionRule{
				{Label: "Visit this week", Match: "all", When: []*mimirv1.SolutionCondition{cond("Value", "at_least", "400"), cond("category", "one_of", "Retail, Wholesale")}},
			}, Otherwise: "No visit"},
			{Name: "Half", Rules: []*mimirv1.SolutionRule{{Label: "Top half", When: []*mimirv1.SolutionCondition{cond("Value", "top", "50%")}}}, Otherwise: "Rest"},
		},
		Result: &mimirv1.SolutionResult{Shape: "ranked", By: "Value", Key: "customer"},
	}
	try, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	want := []string{"customer", "category", "chance", "amount", "debt", "Value", "Action", "Half", "problem"}
	if !slices.Equal(try.Msg.GetColumns(), want) || try.Msg.GetRead() != 4 || len(try.Msg.GetRows()) != 3 {
		t.Fatalf("try %v", try.Msg)
	}
	got := map[string][]string{}
	for _, r := range try.Msg.GetRows() {
		got[r.GetValues()[0]] = r.GetValues()
	}
	if got["c1"][5] != "500" || got["c2"][5] != "0" || got["c4"][5] != "200" || got["c3"] != nil {
		t.Fatalf("values %v", got)
	}
	if got["c1"][6] != "Visit this week" || got["c2"][6] != "No visit" || got["c1"][7] != "Top half" || got["c2"][7] != "Rest" {
		t.Fatalf("decisions %v", got)
	}
	// The ranked result puts the customer owing over a billion last.
	if res := try.Msg.GetResult(); len(res) != 3 || res[0].GetValues()[1] != "c1" || res[2].GetValues()[1] != "c2" {
		t.Fatalf("ranked %v", res)
	}

	// Each step says what it did, so the builder can warn about a rule
	// that never holds.
	checks := try.Msg.GetChecks()
	if len(checks) != 5 || checks[0].GetKind() != "math" || checks[0].GetRows() != 4 ||
		!slices.Equal(checks[1].GetRules(), []int32{1, 1, 2}) ||
		checks[2].GetKind() != "keep" || checks[2].GetKept() != 3 ||
		!slices.Equal(checks[3].GetRules(), []int32{1, 2}) || checks[4].GetRows() != 3 {
		t.Fatalf("checks %v", checks)
	}

	// Mistakes are named in plain words.
	for _, bad := range []*mimirv1.SolutionCombine{
		{Name: "X", Rules: []*mimirv1.SolutionRule{{Label: "y", When: []*mimirv1.SolutionCondition{cond("nope", "over", "1")}}}},
		{Name: "X", Rules: []*mimirv1.SolutionRule{{Label: "y", When: []*mimirv1.SolutionCondition{cond("debt", "over", "lots")}}}},
		{Kind: "keep", When: []*mimirv1.SolutionCondition{cond("debt", "bigger", "1")}},
		{Name: "chance", Replace: true, Math: "nope(1)"},
	} {
		s := &mimirv1.SolutionSteps{Combines: []*mimirv1.SolutionCombine{bad}}
		if _, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: s})); code(err) != connect.CodeInvalidArgument {
			t.Fatalf("%v: %v", bad, err)
		}
	}

	// Saved, it runs every row, keeps the rules and downloads like any
	// other solution.
	cr, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Visits", About: "a customer", Rows: rows, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	id := cr.Msg.GetSolution().GetId()
	done := waitSolution(t, sc, id)
	if r := done.GetSolution().GetResult(); r.GetRows() != 4 || r.GetResults() != 3 {
		t.Fatalf("run %v", done)
	}
	saved := done.GetSolution().GetSteps().GetCombines()
	if len(saved) != 5 || !saved[1].GetReplace() || saved[2].GetKind() != "keep" || saved[1].GetRules()[0].GetMath() != "0" || saved[3].GetRules()[0].GetWhen()[1].GetOp() != "one_of" {
		t.Fatalf("saved %v", saved)
	}
	status, res := download(t, srv, srv.URL+"/api/solutions/"+id+"/results", own.jar.cookie)
	if status != http.StatusOK || len(res) != 4 || res[1][1] != "c1" || !slices.Contains(res[0], "Action") {
		t.Fatalf("download %d %v", status, res)
	}
	// The API answers every row sent, in line: a row a whole run would
	// leave out still gets its answers, and says so.
	ans, err := sc.AnswerSolution(ctx, connect.NewRequest(&mimirv1.AnswerSolutionRequest{Id: id, Rows: []*mimirv1.SolutionInput{
		{Fields: map[string]string{"customer": "x", "category": "Online", "chance": "1", "amount": "1", "debt": "0"}},
		{Fields: map[string]string{"customer": "y", "category": "Retail", "chance": "1", "amount": "900", "debt": "0"}},
	}}))
	if err != nil {
		t.Fatal(err)
	}
	if a := ans.Msg.GetAnswers(); len(a) != 2 || !strings.Contains(a[0].GetProblem(), "leave this row out") || a[0].GetValues()["Action"] != "No visit" || a[1].GetValues()["Action"] != "Visit this week" {
		t.Fatalf("answer %v", ans.Msg)
	}
}

// Debt kept in another list: its invoices are added up for each
// customer and a rule pushes those owing over a billion to the bottom.
func TestSolutionJoinAnotherList(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	runSolutions(t)

	rows := &mimirv1.SolutionRows{Csv: []byte("customer,value\nc1,500\nc2,900\nc3,100\n")}
	receivables := &mimirv1.SolutionList{Name: "Receivables", Rows: &mimirv1.SolutionRows{Csv: []byte("cust,outstanding\nc2,600000000\nc2,700000000\nc3,5\n")}}
	steps := &mimirv1.SolutionSteps{
		Lists: []*mimirv1.SolutionList{receivables},
		Joins: []*mimirv1.SolutionJoin{{List: "receivables", Column: "customer", ListColumn: "cust", Bring: []string{"outstanding"}, Several: "sum"}},
		Combines: []*mimirv1.SolutionCombine{
			{Name: "value", Replace: true, Rules: []*mimirv1.SolutionRule{{Math: "0", When: []*mimirv1.SolutionCondition{{Column: "outstanding", Op: "over", Value: "1 billion"}}}}},
		},
		Result: &mimirv1.SolutionResult{Shape: "ranked", By: "value"},
	}
	try, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(try.Msg.GetColumns(), []string{"customer", "value", "outstanding", "problem"}) {
		t.Fatalf("columns %v", try.Msg.GetColumns())
	}
	got := map[string][]string{}
	for _, r := range try.Msg.GetRows() {
		got[r.GetValues()[0]] = r.GetValues()
	}
	if got["c1"][2] != "" || got["c2"][2] != "1300000000" || got["c2"][1] != "0" || got["c3"][1] != "100" {
		t.Fatalf("joined %v", got)
	}
	if res := try.Msg.GetResult(); res[len(res)-1].GetValues()[1] != "c2" {
		t.Fatalf("ranked %v", res)
	}
	// Saved, the list is kept with the solution and read on every run.
	cr, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Debt check", About: "a customer", Rows: rows, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	done := waitSolution(t, sc, cr.Msg.GetSolution().GetId())
	if r := done.GetSolution().GetResult(); done.GetSolution().GetLatest().GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || r.GetResults() != 3 || len(done.GetSolution().GetSteps().GetJoins()) != 1 {
		t.Fatalf("run %v", done)
	}
	// A join to a list that isn't there is named.
	bad := &mimirv1.SolutionSteps{Joins: []*mimirv1.SolutionJoin{{List: "Nope", Bring: []string{"x"}}}, Combines: steps.GetCombines()}
	if _, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: bad})); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "Nope") {
		t.Fatalf("missing list: %v", err)
	}
}
