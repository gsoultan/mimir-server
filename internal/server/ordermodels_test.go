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
	"slices"
	"strconv"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// TestModelsFromOrders teaches "Will they order?" and "How much?" as two
// models of their own from raw orders, and puts them together in a
// solution that knows customers only by id.
func TestModelsFromOrders(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	runSolutions(t)

	ex, err := vc.GetVisitForecastExample(ctx, connect.NewRequest(&mimirv1.GetVisitForecastExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	orders := firstCustomers(ex.Msg.GetOrdersCsv(), 40)
	if _, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{OrdersCsv: orders, Question: "both"})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("an unknown question: %v", err)
	}
	// How far back it looks is set with a question only, and checked.
	if _, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{OrdersCsv: orders, RecentDays: 45})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("a lookback on an order forecast: %v", err)
	}
	if _, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{OrdersCsv: orders, Question: "chance", RecentDays: 120, LongerDays: 60})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("a longer window shorter than the recent one: %v", err)
	}
	teach := func(name, question string) *mimirv1.VisitForecast {
		req := &mimirv1.CreateVisitForecastRequest{Name: name, OrdersCsv: orders, Question: question, Teach: true}
		if question == "chance" {
			// Its own windows: the last 45 and 120 days, about the next 14.
			req.RecentDays, req.LongerDays, req.AheadDays = 45, 120, 14
		}
		made, err := vc.CreateVisitForecast(ctx, connect.NewRequest(req))
		if err != nil {
			t.Fatal(err)
		}
		f := made.Msg.GetForecast()
		// Only its own run starts.
		if f.GetQuestion() != question || (f.GetChanceJobId() != "") != (question == "chance") || (f.GetAmountJobId() != "") != (question == "amount") {
			t.Fatalf("%s: %v", name, f)
		}
		return f
	}
	will, much := teach("Will they order?", "chance"), teach("How much?", "amount")
	runner.Tick(ctx)
	runner.Tick(ctx)
	for _, f := range []*mimirv1.VisitForecast{will, much} {
		got, err := vc.GetVisitForecast(ctx, connect.NewRequest(&mimirv1.GetVisitForecastRequest{Id: f.GetId()}))
		if err != nil {
			t.Fatal(err)
		}
		g := got.Msg.GetForecast()
		if !g.GetReady() || g.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || (g.GetChanceModelId() != "") != (f.GetQuestion() == "chance") || (g.GetAmountModelId() != "") != (f.GetQuestion() == "amount") {
			t.Fatalf("after teaching %s: %v", f.GetName(), g)
		}
	}
	// Each run names the model from orders that started it, so the
	// Training page lists it under that one.
	tc := mimirv1connect.NewTrainingServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	jobs, err := tc.ListJobs(ctx, connect.NewRequest(&mimirv1.ListJobsRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	for _, j := range jobs.Msg.GetJobs() {
		want := map[string]string{will.GetChanceJobId(): will.GetId(), much.GetAmountJobId(): much.GetId()}[j.GetId()]
		if j.GetForecastId() != want {
			t.Fatalf("run %s names forecast %q, not %q", j.GetName(), j.GetForecastId(), want)
		}
	}

	// The chance model reads its own windows' columns.
	mc := mimirv1connect.NewModelServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	got, err := vc.GetVisitForecast(ctx, connect.NewRequest(&mimirv1.GetVisitForecastRequest{Id: will.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	m, err := mc.GetModel(ctx, connect.NewRequest(&mimirv1.GetModelRequest{Id: got.Msg.GetForecast().GetChanceModelId()}))
	if err != nil {
		t.Fatal(err)
	}
	if f := m.Msg.GetModel().GetFeatures(); !slices.Contains(f, "orders_last_45d") || !slices.Contains(f, "order_total_last_120d") || slices.Contains(f, "orders_last_30d") || got.Msg.GetForecast().GetAheadDays() != 14 {
		t.Fatalf("features %v", f)
	}

	// A list of customer ids is all the two need.
	rows := &mimirv1.SolutionRows{Csv: []byte("customer_id\n" + firstID(orders) + "\nnobody\n")}
	chk, err := sc.CheckSolution(ctx, connect.NewRequest(&mimirv1.CheckSolutionRequest{Rows: rows, ForecastIds: []string{will.GetId(), much.GetId()}}))
	if err != nil {
		t.Fatal(err)
	}
	for _, f := range chk.Msg.GetFits() {
		// The chance model answers a chance, the amount model a number.
		want := "number"
		if f.GetModelId() == will.GetId() {
			want = "chance"
		}
		if !f.GetFits() || f.GetAnswers() != want || len(f.GetAdds()) != 1 || f.GetAdds()[0] != "why" {
			t.Fatalf("fit %v", f)
		}
	}
	steps := &mimirv1.SolutionSteps{
		Questions: []*mimirv1.SolutionQuestion{{ForecastId: will.GetId(), Label: "Chance"}, {ForecastId: much.GetId(), Label: "Amount"}},
		Combines:  []*mimirv1.SolutionCombine{{Name: "Expected sales", Math: "Chance * Amount"}},
	}
	try, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	cols := try.Msg.GetColumns()
	at := func(name string) int {
		for i, c := range cols {
			if c == name {
				return i
			}
		}
		t.Fatalf("no %s in %v", name, cols)
		return -1
	}
	row := try.Msg.GetRows()[0].GetValues()
	p, err1 := strconv.ParseFloat(row[at("Chance")], 64)
	amt, err2 := strconv.ParseFloat(row[at("Amount")], 64)
	exp, err3 := strconv.ParseFloat(row[at("Expected sales")], 64)
	if err1 != nil || err2 != nil || err3 != nil || p < 0 || p > 1 || amt <= 0 || exp < 0 || row[at("Chance why")] == "" {
		t.Fatalf("answers %v %v", cols, row)
	}

	// A plan ranks by an order forecast or a solution, not by one of these.
	cex, err := vc.GetVisitPlanExample(ctx, connect.NewRequest(&mimirv1.GetVisitPlanExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	set := &mimirv1.VisitPlanSettings{ForecastId: will.GetId(), CustomersCsv: cex.Msg.GetCustomersCsv(), SalespeopleCsv: cex.Msg.GetSalespeopleCsv(), Days: 3}
	if _, err := vc.SimulateVisitPlan(ctx, connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: set})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("a plan by one model: %v", err)
	}
}

// firstID is the customer of the first order in orders.
func firstID(orders []byte) string {
	// The first row's customer_id: the orders start with an order_id, so
	// the first column would name an order, which no customer has.
	lines := strings.SplitN(string(orders), "\n", 3)
	if len(lines) < 2 {
		return ""
	}
	header, row := strings.Split(lines[0], ","), strings.Split(lines[1], ",")
	for i, h := range header {
		if h == "customer_id" && i < len(row) {
			return row[i]
		}
	}
	return ""
}
