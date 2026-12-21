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
	"bytes"
	"context"
	"encoding/csv"
	"slices"
	"strconv"
	"strings"
	"testing"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// TestModelFromHistory builds a model from raw invoices, visits and a
// company list, which nobody turned into examples: it checks what mimir
// would build, teaches it, and asks it in a solution by company_id
// alone.
func TestModelFromHistory(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	runSolutions(t)

	ex, err := vc.GetHistoryExample(ctx, connect.NewRequest(&mimirv1.GetHistoryExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	// Fewer companies, so it teaches quickly.
	keep := map[string]bool{}
	for n := 1; n <= 50; n++ {
		keep["CO-"+strconv.Itoa(10000 + n)[1:]] = true
	}
	invoices := onlyRows(t, ex.Msg.GetLogCsvs()[0], "company_id", keep)
	visits := onlyRows(t, ex.Msg.GetLogCsvs()[1], "company_id", keep)
	logs := [][]byte{invoices, visits}
	spec := ex.Msg.GetSpec()

	// The tables' columns, to pick from.
	peek, err := vc.PeekHistory(ctx, connect.NewRequest(&mimirv1.PeekHistoryRequest{Csvs: [][]byte{invoices, ex.Msg.GetDetailsCsv()}}))
	if err != nil {
		t.Fatal(err)
	}
	if tb := peek.Msg.GetTables(); len(tb) != 2 || !slices.Contains(tb[0].GetColumns(), "total_amount") || len(tb[0].GetRows()) != 6 || !slices.Contains(tb[1].GetColumns(), "category") {
		t.Fatalf("peek %v", tb)
	}

	// What mimir would build.
	chk, err := vc.CheckHistory(ctx, connect.NewRequest(&mimirv1.CheckHistoryRequest{Spec: spec, LogCsvs: logs, DetailsCsv: ex.Msg.GetDetailsCsv()}))
	if err != nil {
		t.Fatal(err)
	}
	f := chk.Msg.GetFindings()
	sample := chk.Msg.GetSample()
	if f.GetProblem() != "" || f.GetEntities() != 50 || f.GetExamples() < 1000 || f.GetDates() < 50 || f.GetAnswer() != "invoice_next_30d" ||
		len(sample.GetRows()) < 4 || sample.GetColumns()[0] != "company_id" || !slices.Contains(sample.GetColumns(), "category") {
		t.Fatalf("check: %v\n%v", f, sample.GetColumns())
	}
	// A wrong column is said plainly.
	bad := proto.Clone(spec).(*mimirv1.HistorySpec)
	bad.Logs[0].Who = "customer_id"
	if _, err := vc.CheckHistory(ctx, connect.NewRequest(&mimirv1.CheckHistoryRequest{Spec: bad, LogCsvs: logs, DetailsCsv: ex.Msg.GetDetailsCsv()})); connect.CodeOf(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "no column customer_id") {
		t.Fatalf("a missing column: %v", err)
	}
	// Too little history: what's short, and how to make do.
	short := proto.Clone(spec).(*mimirv1.HistorySpec)
	short.LongerDays, short.Question.AheadDays = 365, 365
	chk, err = vc.CheckHistory(ctx, connect.NewRequest(&mimirv1.CheckHistoryRequest{Spec: short, LogCsvs: logs, DetailsCsv: ex.Msg.GetDetailsCsv()}))
	if err != nil {
		t.Fatal(err)
	}
	if g := chk.Msg.GetFindings(); g.GetProblem() == "" || len(g.GetFixes()) == 0 || g.GetReadyOn() == "" || chk.Msg.GetSample() != nil {
		t.Fatalf("short: %v", g)
	}
	// An upload can't be read again on a schedule.
	if _, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{History: spec, LogCsvs: logs, DetailsCsv: ex.Msg.GetDetailsCsv(), RepeatSeconds: 7 * 24 * 3600})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("an upload on a schedule: %v", err)
	}

	made, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{Name: "Will they buy again?", History: spec, LogCsvs: logs, DetailsCsv: ex.Msg.GetDetailsCsv(), Teach: true}))
	if err != nil {
		t.Fatal(err)
	}
	m := made.Msg.GetForecast()
	if m.GetQuestion() != "chance" || m.GetChanceJobId() == "" || m.GetHistory() == nil || m.GetHistoryFindings().GetExamples() == 0 {
		t.Fatalf("made %v", m)
	}
	runner.Tick(ctx)
	runner.Tick(ctx)
	got, err := vc.GetVisitForecast(ctx, connect.NewRequest(&mimirv1.GetVisitForecastRequest{Id: m.GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	if g := got.Msg.GetForecast(); !g.GetReady() || g.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
		t.Fatalf("after teaching: %v", g)
	}
	mc := mimirv1connect.NewModelServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	model, err := mc.GetModel(ctx, connect.NewRequest(&mimirv1.GetModelRequest{Id: got.Msg.GetForecast().GetChanceModelId()}))
	if err != nil {
		t.Fatal(err)
	}
	if feats := model.Msg.GetModel().GetFeatures(); !slices.Contains(feats, "invoices_last_30d") || !slices.Contains(feats, "visits_last_90d") {
		t.Fatalf("features %v", feats)
	}
	// Teaching again works the same way; renewing it like orders doesn't.
	if _, err := vc.RenewVisitForecast(ctx, connect.NewRequest(&mimirv1.RenewVisitForecastRequest{Id: m.GetId(), OrdersCsv: invoices})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("renew: %v", err)
	}

	// A list of company ids is all it needs.
	rows := &mimirv1.SolutionRows{Csv: []byte("company_id\nCO-0001\nCO-0002\nnobody\n")}
	fit, err := sc.CheckSolution(ctx, connect.NewRequest(&mimirv1.CheckSolutionRequest{Rows: rows, ForecastIds: []string{m.GetId()}}))
	if err != nil {
		t.Fatal(err)
	}
	if fs := fit.Msg.GetFits(); len(fs) != 1 || !fs[0].GetFits() || fs[0].GetAnswers() != "chance" {
		t.Fatalf("fit %v", fs)
	}
	steps := &mimirv1.SolutionSteps{Questions: []*mimirv1.SolutionQuestion{{ForecastId: m.GetId(), Label: "Buys again"}}}
	try, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	cols := try.Msg.GetColumns()
	at := slices.Index(cols, "Buys again")
	why := slices.Index(cols, "Buys again why")
	if at < 0 || why < 0 {
		t.Fatalf("columns %v", cols)
	}
	for i, r := range try.Msg.GetRows() {
		v := r.GetValues()
		p, err := strconv.ParseFloat(v[at], 64)
		if err != nil || p < 0 || p > 1 || v[why] == "" {
			t.Fatalf("row %d: %v %v", i, cols, v)
		}
	}
	if v := try.Msg.GetRows()[2].GetValues(); !strings.HasPrefix(v[why], "No invoices yet") {
		t.Fatalf("someone never seen: %v", v)
	}

	// Run on the invoices themselves, a company on many rows, each
	// company is ranked and looked up once: its answer is the same on
	// every one of its rows.
	ranked := proto.Clone(steps).(*mimirv1.SolutionSteps)
	ranked.Result = &mimirv1.SolutionResult{Shape: "ranked", Key: "company_id", By: "Buys again", Keep: []string{"company_id", "Buys again"}}
	cr, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Who buys again", Rows: &mimirv1.SolutionRows{Csv: invoices}, Steps: ranked}))
	if err != nil {
		t.Fatal(err)
	}
	sol := waitSolution(t, sc, cr.Msg.GetSolution().GetId())
	if r := sol.GetSolution().GetResult(); sol.GetSolution().GetLatest().GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || r.GetRows() != 50 || r.GetResults() != 50 || r.GetKeys() != 50 {
		t.Fatalf("ranked over invoices: %v", sol)
	}
	lk, err := sc.LookupSolution(ctx, connect.NewRequest(&mimirv1.LookupSolutionRequest{Id: cr.Msg.GetSolution().GetId(), Keys: []string{"CO-0001"}}))
	if err != nil || len(lk.Msg.GetFound()) != 1 || len(lk.Msg.GetFound()[0].GetRows()) != 1 {
		t.Fatalf("one company's rows: %v %v", lk, err)
	}

	// With no id column picked, the one the model asks about by is the
	// id, so the per id API still works.
	noKey := proto.Clone(steps).(*mimirv1.SolutionSteps)
	noKey.Result = &mimirv1.SolutionResult{Shape: "ranked", By: "Buys again"}
	cr, err = sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Who buys again, no id", Rows: &mimirv1.SolutionRows{Csv: invoices}, Steps: noKey}))
	if err != nil {
		t.Fatal(err)
	}
	sol = waitSolution(t, sc, cr.Msg.GetSolution().GetId())
	if r := sol.GetSolution().GetResult(); r.GetKeys() != 50 || r.GetResults() != 50 {
		t.Fatalf("no id column picked: %v", sol)
	}
	st, _, body := fetch(t, srv, "GET", srv.URL+"/api/solutions/"+cr.Msg.GetSolution().GetId()+"/results/CO-0001", own.jar.cookie, "", nil)
	if st != 200 || !strings.Contains(string(body), `"key":"CO-0001"`) || strings.Count(string(body), `"company_id"`) != 1 {
		t.Fatalf("lookup with no id column picked %d %s", st, body)
	}
}

// onlyRows keeps the rows of table b whose column col is in keep.
func onlyRows(t *testing.T, b []byte, col string, keep map[string]bool) []byte {
	t.Helper()
	all, err := csv.NewReader(bytes.NewReader(b)).ReadAll()
	if err != nil {
		t.Fatal(err)
	}
	at := slices.Index(all[0], col)
	var out bytes.Buffer
	w := csv.NewWriter(&out)
	w.Write(all[0])
	for _, r := range all[1:] {
		if keep[r[at]] {
			w.Write(r)
		}
	}
	w.Flush()
	return out.Bytes()
}
