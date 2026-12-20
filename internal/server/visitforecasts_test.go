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
	"encoding/csv"
	"fmt"
	"net/http"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

func TestVisitForecast(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))

	ex, err := vc.GetVisitForecastExample(ctx, connect.NewRequest(&mimirv1.GetVisitForecastExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	// The first 60 customers are enough to learn from, and keep the test
	// quick under the race detector.
	orders, visits := firstCustomers(ex.Msg.GetOrdersCsv(), 60), firstCustomers(ex.Msg.GetVisitsCsv(), 60)

	// Uploads can't keep learning; too little history can't be taught.
	if _, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{OrdersCsv: orders, RepeatSeconds: 7 * 24 * 3600})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("uploads on a schedule: %v", err)
	}
	if _, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{OrdersCsv: []byte("customer_id,when\nA,2026-01-01\n")})); connect.CodeOf(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "order_date") {
		t.Fatalf("orders without the columns: %v", err)
	}
	short, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{Name: "Short", OrdersCsv: []byte("customer_id,order_date,amount\nA,2026-11-01,10\nB,2026-11-20,20\n"), Teach: true}))
	if err != nil {
		t.Fatal(err)
	}
	if f := short.Msg.GetForecast(); f.GetFindings().GetProblem() == "" || f.GetChanceJobId() != "" || f.GetReady() {
		t.Fatalf("a short history: %v", f)
	}
	if _, err := vc.TeachVisitForecast(ctx, connect.NewRequest(&mimirv1.TeachVisitForecastRequest{Id: short.Msg.GetForecast().GetId()})); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("teaching a short history: %v", err)
	}

	made, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{Name: "Jakarta orders", OrdersCsv: orders, VisitsCsv: visits}))
	if err != nil {
		t.Fatal(err)
	}
	fc := made.Msg.GetForecast()
	found := fc.GetFindings()
	if found.GetProblem() != "" || found.GetCustomers() != 60 || found.GetOrderDelayDays() < 1 || found.GetStopped() == 0 || fc.GetChanceJobId() != "" {
		t.Fatalf("findings: %v", fc)
	}

	// It can learn from the last months only; three are too few.
	if _, err := vc.SetVisitForecastHistory(ctx, connect.NewRequest(&mimirv1.SetVisitForecastHistoryRequest{Id: fc.GetId(), HistoryMonths: 3})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("3 months: %v", err)
	}
	recent, err := vc.SetVisitForecastHistory(ctx, connect.NewRequest(&mimirv1.SetVisitForecastHistoryRequest{Id: fc.GetId(), HistoryMonths: 6}))
	if err != nil {
		t.Fatal(err)
	}
	if f := recent.Msg.GetForecast(); f.GetHistoryMonths() != 6 || f.GetFindings().GetDays() > 184 || f.GetFindings().GetOrders() >= found.GetOrders() {
		t.Fatalf("6 months: %d months, %d days, %d of %d orders", f.GetHistoryMonths(), f.GetFindings().GetDays(), f.GetFindings().GetOrders(), found.GetOrders())
	}
	all, err := vc.SetVisitForecastHistory(ctx, connect.NewRequest(&mimirv1.SetVisitForecastHistoryRequest{Id: fc.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	if f := all.Msg.GetForecast(); f.GetHistoryMonths() != 0 || f.GetFindings().GetOrders() != found.GetOrders() {
		t.Fatalf("all of it again: %v", f.GetFindings())
	}

	// Uploaded forecasts take newer files; the old visits stay when none
	// are given.
	if _, err := vc.RenewVisitForecast(ctx, connect.NewRequest(&mimirv1.RenewVisitForecastRequest{Id: fc.GetId()})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("renewing with no orders: %v", err)
	}
	fewer, err := vc.RenewVisitForecast(ctx, connect.NewRequest(&mimirv1.RenewVisitForecastRequest{Id: fc.GetId(), OrdersCsv: firstCustomers(orders, 30)}))
	if err != nil {
		t.Fatal(err)
	}
	if f := fewer.Msg.GetForecast().GetFindings(); f.GetOrders() >= found.GetOrders() || f.GetVisits() != found.GetVisits() {
		t.Fatalf("newer orders: %d orders (was %d), %d visits (was %d)", f.GetOrders(), found.GetOrders(), f.GetVisits(), found.GetVisits())
	}
	back, err := vc.RenewVisitForecast(ctx, connect.NewRequest(&mimirv1.RenewVisitForecastRequest{Id: fc.GetId(), OrdersCsv: orders, VisitsCsv: visits}))
	if err != nil {
		t.Fatal(err)
	}
	if f := back.Msg.GetForecast().GetFindings(); f.GetOrders() != found.GetOrders() {
		t.Fatalf("orders again: %d of %d", f.GetOrders(), found.GetOrders())
	}

	// A plan can't rank by a forecast that isn't taught.
	cex, err := vc.GetVisitPlanExample(ctx, connect.NewRequest(&mimirv1.GetVisitPlanExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	set := &mimirv1.VisitPlanSettings{ForecastId: fc.GetId(), CustomersCsv: cex.Msg.GetCustomersCsv(), SalespeopleCsv: cex.Msg.GetSalespeopleCsv(), Days: 3}
	if _, err := vc.SimulateVisitPlan(ctx, connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: set})); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("an untaught forecast: %v", err)
	}

	taught, err := vc.TeachVisitForecast(ctx, connect.NewRequest(&mimirv1.TeachVisitForecastRequest{Id: fc.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	if f := taught.Msg.GetForecast(); f.GetChanceJobId() == "" || f.GetAmountJobId() == "" || f.GetFindings().GetExamples() == 0 || f.GetTeaches() != 1 {
		t.Fatalf("taught: %v", f)
	}
	// Its two tables of examples are listed as made for the forecast.
	lds, err := own.datasets.ListDatasets(ctx, connect.NewRequest(&mimirv1.ListDatasetsRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	madeFor := 0
	for _, d := range lds.Msg.GetDatasets() {
		if d.GetMadeFor() == "forecast" {
			madeFor++
		}
	}
	if madeFor != 2 {
		t.Fatalf("%d datasets made for the forecast, want 2", madeFor)
	}
	if _, err := vc.TeachVisitForecast(ctx, connect.NewRequest(&mimirv1.TeachVisitForecastRequest{Id: fc.GetId()})); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("teaching twice at once: %v", err)
	}
	runner.Tick(ctx)
	runner.Tick(ctx)
	got, err := vc.GetVisitForecast(ctx, connect.NewRequest(&mimirv1.GetVisitForecastRequest{Id: fc.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	fc = got.Msg.GetForecast()
	if !fc.GetReady() || fc.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || fc.GetChanceScore() <= fc.GetChanceBaseline() || fc.GetAmountMae() <= 0 {
		t.Fatalf("after teaching: %v", fc)
	}

	t.Logf("chance right %.3f (baseline %.3f), amount off by %.0f, %d examples", fc.GetChanceScore(), fc.GetChanceBaseline(), fc.GetAmountMae(), fc.GetFindings().GetExamples())
	res, err := vc.SimulateVisitPlan(ctx, connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: set}))
	if err != nil {
		t.Fatal(err)
	}
	if res.Msg.GetPlan().GetVisits() == 0 || res.Msg.GetPlan().GetFailed() != 0 {
		t.Fatalf("plan: %v", res.Msg.GetPlan())
	}
	// Its proof: the latest weeks it never learned from.
	pr, err := vc.GetVisitForecastProof(ctx, connect.NewRequest(&mimirv1.GetVisitForecastProofRequest{Id: fc.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	proof := pr.Msg.GetProof()
	if proof.GetProblem() != "" || len(proof.GetGain()) != 10 || proof.GetAuc() <= 0.6 || len(proof.GetCalibration()) == 0 || len(proof.GetSizes()) != 3 || len(proof.GetLeans()) == 0 || len(proof.GetTeachings()) != 1 {
		t.Fatalf("proof: %v", proof)
	}
	top := proof.GetGain()[1]
	t.Logf("proof on %d rows from %s: AUC %.2f; top 20%% reach %.0f%% of orders, %.0f%% of sales; most overdue %.0f%%", proof.GetRows(), proof.GetFrom(), proof.GetAuc(), top.GetOrders()*100, top.GetSales()*100, top.GetOverdue()*100)
	if top.GetOrders() <= 0.2 {
		t.Fatalf("the top fifth reach only %.2f of orders", top.GetOrders())
	}
	again, err := vc.GetVisitForecastProof(ctx, connect.NewRequest(&mimirv1.GetVisitForecastProofRequest{Id: fc.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	if !proto.Equal(again.Msg.GetProof(), proof) {
		t.Fatal("the proof wasn't kept")
	}

	// Without a days_since_last_visit column, the forecast's own visits
	// leave out customers visited lately.
	lately := proto.Clone(set).(*mimirv1.VisitPlanSettings)
	lately.CustomersCsv, lately.SkipVisitedDays = dropColumn(t, set.GetCustomersCsv(), "days_since_last_visit"), 14
	skipped, err := vc.SimulateVisitPlan(ctx, connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: lately}))
	if err != nil {
		t.Fatal(err)
	}
	if skipped.Msg.GetPlan().GetLeftOut() == 0 {
		t.Fatalf("none left out by the forecast's visits: %v", skipped.Msg.GetPlan())
	}
	// The forecast's amount model answers money, so it is picked through
	// the forecast, never alone as days until the next order.
	alone := proto.Clone(set).(*mimirv1.VisitPlanSettings)
	alone.ForecastId, alone.ModelId = "", fc.GetAmountModelId()
	if _, err := vc.SimulateVisitPlan(ctx, connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: alone})); connect.CodeOf(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "Jakarta orders") {
		t.Fatalf("the amount model alone: %v", err)
	}
	reasons, suggested, early := 0, 0, 0
	for _, sp := range res.Msg.GetSalespeople() {
		if sp.GetMonthlyTarget() <= 0 {
			t.Fatalf("no target: %v", sp.GetSalesperson())
		}
		for _, d := range sp.GetDays() {
			for _, v := range d.GetVisits() {
				c := v.GetCustomer()
				if len(c.GetSuggestProducts()) > 0 {
					suggested++
				}
				// Visited the day before their likely order, or sooner
				// when the plan is full.
				if c.GetLikelyDay() > 1 && !c.GetMustVisit() && d.GetDay() >= c.GetLikelyDay() {
					early++
				}
				if c.GetOrderValue() <= 0 || c.GetExpectedSales() <= 0 || c.GetChance() <= 0 || c.GetChance() > 1 {
					t.Fatalf("visit: %v", c)
				}
				if c.GetReason() != "" {
					reasons++
				}
			}
		}
	}
	first := res.Msg.GetSalespeople()[0].GetDays()[0].GetVisits()
	for _, v := range first[:min(3, len(first))] {
		t.Logf("%s: %.2f × %.0f — %s", v.GetCustomer().GetId(), v.GetCustomer().GetChance(), v.GetCustomer().GetOrderValue(), v.GetCustomer().GetReason())
	}
	if suggested == 0 {
		t.Fatal("no visit suggests a product")
	}
	if early > int(res.Msg.GetPlan().GetVisits())/10 {
		t.Fatalf("%d of %d visits are on or after the likely order day", early, res.Msg.GetPlan().GetVisits())
	}
	if reasons != int(res.Msg.GetPlan().GetVisits()) {
		t.Fatalf("%d of %d visits have a reason", reasons, res.Msg.GetPlan().GetVisits())
	}

	// An order forecast answers a solution's question about each customer
	// on any list with their id.
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	custs := &mimirv1.SolutionRows{Csv: cex.Msg.GetCustomersCsv()}
	fchk, err := sc.CheckSolution(ctx, connect.NewRequest(&mimirv1.CheckSolutionRequest{Rows: custs, ForecastIds: []string{fc.GetId()}}))
	if f := fchk.Msg.GetFits(); err != nil || len(f) != 1 || f[0].GetKind() != "forecast" || !f[0].GetFits() || !slices.Equal(f[0].GetFound(), []string{"customer_id"}) {
		t.Fatalf("forecast fit %v %v", fchk, err)
	}
	fq := &mimirv1.SolutionSteps{
		Questions: []*mimirv1.SolutionQuestion{{ForecastId: fc.GetId(), Label: "Sales"}},
		Result:    &mimirv1.SolutionResult{Shape: "ranked", By: "Sales", Top: 5, Keep: []string{"customer_id"}},
	}
	ftry, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: custs, Steps: fq}))
	if err != nil {
		t.Fatal(err)
	}
	cols := ftry.Msg.GetColumns()
	at := slices.Index(cols, "Sales")
	if at < 0 || !slices.Contains(cols, "Sales chance") || !slices.Contains(cols, "Sales amount") || !slices.Contains(cols, "Sales why") || len(ftry.Msg.GetResult()) != 5 {
		t.Fatalf("forecast question %v %v", cols, ftry.Msg.GetResult())
	}
	answered := 0
	for _, r := range ftry.Msg.GetRows() {
		if v, err := strconv.ParseFloat(r.GetValues()[at], 64); err == nil && v >= 0 {
			answered++
		}
	}
	if answered == 0 {
		t.Fatalf("no customer answered: %v", ftry.Msg.GetRows())
	}

	// Saved, the solution ranks a visit plan's customers by its answer.
	fsol, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Order forecast", Rows: custs, Steps: fq}))
	if err != nil {
		t.Fatal(err)
	}
	bySol := proto.Clone(set).(*mimirv1.VisitPlanSettings)
	bySol.ForecastId, bySol.SolutionId, bySol.SolutionColumn = "", fsol.Msg.GetSolution().GetId(), "Sales"
	sres, err := vc.SimulateVisitPlan(ctx, connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: bySol}))
	if err != nil {
		t.Fatal(err)
	}
	if p := sres.Msg.GetPlan(); p.GetVisits() == 0 || p.GetSolutionName() != "Order forecast" || p.GetSolutionColumn() != "Sales" {
		t.Fatalf("plan by a solution: %v", p)
	}
	bySol.ModelId = fc.GetChanceModelId()
	if _, err := vc.SimulateVisitPlan(ctx, connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: bySol})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("a model and a solution: %v", err)
	}

	// Offer too can compare each customer with the same kind of customer
	// nearby, and says so in its reason parts.
	near := proto.Clone(set).(*mimirv1.VisitPlanSettings)
	near.OfferScope, near.OfferKm, near.OfferSameKind = "near", 30, true
	nr, err := vc.SimulateVisitPlan(ctx, connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: near}))
	if err != nil {
		t.Fatal(err)
	}
	if p := nr.Msg.GetPlan(); p.GetOfferScope() != "near" || p.GetOfferKm() != 30 || !p.GetOfferSameKind() {
		t.Fatalf("near plan settings: %v", p)
	}
	offered, kinds := 0, 0
	for _, sp := range nr.Msg.GetSalespeople() {
		for _, d := range sp.GetDays() {
			for _, v := range d.GetVisits() {
				c := v.GetCustomer()
				if c.GetKind() != "" {
					kinds++
				}
				if len(c.GetSuggestions()) > 0 {
					offered++
					if len(c.GetOfferParts()) == 0 {
						t.Fatalf("an offer without a reason: %v", c)
					}
				}
				if len(c.GetReasonParts()) == 0 {
					t.Fatalf("a visit without reason parts: %v", c)
				}
			}
		}
	}
	if offered == 0 || kinds == 0 {
		t.Fatalf("near, same kind: %d offered, %d with a kind", offered, kinds)
	}

	// A saved plan says which forecast ranks it, and its CSV why.
	runVisitPlans(t)
	cp, err := vc.CreateVisitPlan(ctx, connect.NewRequest(&mimirv1.CreateVisitPlanRequest{Name: "By forecast", Settings: set}))
	if err != nil {
		t.Fatal(err)
	}
	plan := waitVisitPlan(t, vc, cp.Msg.GetPlan().GetId())
	if plan.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || plan.GetForecastName() != "Jakarta orders" {
		t.Fatalf("saved plan: %v", plan)
	}
	// Its days are still to come, so it has no results yet; a customer's
	// story reads the forecast's orders.
	rr, err := vc.GetVisitPlanResults(ctx, connect.NewRequest(&mimirv1.GetVisitPlanResultsRequest{PlanId: plan.GetId()}))
	if err != nil || !strings.Contains(rr.Msg.GetResults().GetProblem(), "haven't come yet") {
		t.Fatalf("results: %v %v", rr, err)
	}
	story, err := vc.GetForecastCustomer(ctx, connect.NewRequest(&mimirv1.GetForecastCustomerRequest{ForecastId: fc.GetId(), CustomerId: "C-0001"}))
	if err != nil {
		t.Fatal(err)
	}
	if st := story.Msg.GetCustomer(); !st.GetFound() || len(st.GetOrders()) == 0 || st.GetReason() == "" {
		t.Fatalf("story: %v", st)
	}
	req, _ := http.NewRequest(http.MethodGet, srv.URL+"/api/visit-plans/"+plan.GetId()+"/visits.csv", nil)
	req.Header.Set("Cookie", own.jar.cookie)
	resp, err := srv.Client().Do(req)
	if err != nil {
		t.Fatal(err)
	}
	rows, err := csv.NewReader(resp.Body).ReadAll()
	resp.Body.Close()
	if err != nil {
		t.Fatal(err)
	}
	if h := strings.Join(rows[0], ","); !strings.HasSuffix(h, "order_value,expected_sales,reason,trend_pct,likely_day,suggest_products,suggest_promos,why_offer") || len(rows) < 2 || rows[1][17] == "" {
		t.Fatalf("csv: %v / %v", rows[0], rows[1])
	}

	// Deleting the forecast leaves the plan to say why it can't be made.
	if _, err := vc.DeleteVisitForecast(ctx, connect.NewRequest(&mimirv1.DeleteVisitForecastRequest{Id: fc.GetId()})); err != nil {
		t.Fatal(err)
	}
	if _, err := vc.RunVisitPlan(ctx, connect.NewRequest(&mimirv1.RunVisitPlanRequest{Id: plan.GetId()})); err != nil {
		t.Fatal(err)
	}
	time.Sleep(50 * time.Millisecond)
	plan = waitVisitPlan(t, vc, plan.GetId())
	if plan.GetError() != "The visit forecast was deleted." {
		t.Fatalf("after delete: %v", plan.GetError())
	}
}

// firstCustomers keeps the header and the rows of customers C-0001 to
// C-<n> of an example CSV, whose second column is the customer id.
func firstCustomers(csv []byte, n int) []byte {
	lines := strings.SplitAfter(string(csv), "\n")
	var b strings.Builder
	b.WriteString(lines[0])
	last := fmt.Sprintf("C-%04d", n)
	for _, l := range lines[1:] {
		if f := strings.SplitN(l, ",", 3); len(f) == 3 && f[1] <= last {
			b.WriteString(l)
		}
	}
	return []byte(b.String())
}

// dropColumn returns the table without the column name.
func dropColumn(t *testing.T, table []byte, name string) []byte {
	t.Helper()
	rows, err := csv.NewReader(strings.NewReader(string(table))).ReadAll()
	if err != nil {
		t.Fatal(err)
	}
	at := slices.Index(rows[0], name)
	if at < 0 {
		t.Fatalf("no column %s", name)
	}
	var b strings.Builder
	w := csv.NewWriter(&b)
	for _, r := range rows {
		w.Write(slices.Delete(r, at, at+1))
	}
	w.Flush()
	return []byte(b.String())
}

// A forecast's dataset shows the queries its rows were made from.
func TestForecastDatasetShowsItsQueries(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	ex, err := vc.GetVisitForecastExample(ctx, connect.NewRequest(&mimirv1.GetVisitForecastExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	path := filepath.Join(t.TempDir(), "shop.db")
	csvTable(t, path, "orders", firstCustomers(ex.Msg.GetOrdersCsv(), 60))
	csvTable(t, path, "visits", firstCustomers(ex.Msg.GetVisitsCsv(), 60))
	const oq, vq = "SELECT * FROM orders", "SELECT * FROM visits"
	made, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{Name: "From the shop", Connection: &mimirv1.Connection{Driver: "sqlite", Dsn: path}, OrdersQuery: oq, VisitsQuery: vq, Teach: true}))
	if err != nil {
		t.Fatal(err)
	}
	// The page names the database, never the long query it reads.
	if d := made.Msg.GetForecast().GetSourceDetail(); d == "" || strings.Contains(d, oq) {
		t.Fatalf("source detail = %q, want the connection's name or driver without the query", d)
	}
	ls, err := own.datasets.ListDatasets(ctx, connect.NewRequest(&mimirv1.ListDatasetsRequest{}))
	if err != nil || len(ls.Msg.GetDatasets()) == 0 {
		t.Fatalf("ListDatasets = %v, %v", ls, err)
	}
	for _, d := range ls.Msg.GetDatasets() {
		got, err := own.datasets.GetDataset(ctx, connect.NewRequest(&mimirv1.GetDatasetRequest{Id: d.GetId()}))
		if err != nil {
			t.Fatal(err)
		}
		qs := got.Msg.GetMadeFromQueries()
		if got.Msg.GetDataset().GetOrigin() != "forecast" || got.Msg.GetMadeFromDriver() != "sqlite" || len(qs) != 2 ||
			qs[0].GetWhat() != "orders" || qs[0].GetQuery() != oq || qs[1].GetWhat() != "visits" || qs[1].GetQuery() != vq {
			t.Fatalf("dataset %q: origin %q, driver %q, queries %v", d.GetName(), got.Msg.GetDataset().GetOrigin(), got.Msg.GetMadeFromDriver(), qs)
		}
	}
}

// csvTable loads csv, all text, into a new table of the SQLite file path.
func csvTable(t *testing.T, path, name string, csv []byte) {
	t.Helper()
	db, err := sql.Open("sqlite", path)
	if err != nil {
		t.Fatal(err)
	}
	defer db.Close()
	lines := strings.Split(strings.TrimSpace(string(csv)), "\n")
	cols := strings.Split(lines[0], ",")
	if _, err := db.Exec(fmt.Sprintf("CREATE TABLE %s (%s TEXT)", name, strings.Join(cols, " TEXT, "))); err != nil {
		t.Fatal(err)
	}
	marks := strings.TrimSuffix(strings.Repeat("?, ", len(cols)), ", ")
	for _, l := range lines[1:] {
		vals := strings.Split(l, ",")
		args := make([]any, len(vals))
		for i, v := range vals {
			args[i] = v
		}
		if _, err := db.Exec(fmt.Sprintf("INSERT INTO %s VALUES (%s)", name, marks), args...); err != nil {
			t.Fatal(err)
		}
	}
}
