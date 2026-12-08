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
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/proto"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// Days off are optional: a forecast can take a days-off list to learn
// from, and a plan can keep holidays clear for everyone and leave clear
// for one salesperson.
func TestVisitDaysOff(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	runVisitPlans(t)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))

	ex, err := vc.GetVisitForecastExample(ctx, connect.NewRequest(&mimirv1.GetVisitForecastExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	if len(ex.Msg.GetDaysOffCsv()) == 0 || ex.Msg.GetDaysOffName() == "" {
		t.Fatal("the example has no days off")
	}
	orders, visits := firstCustomers(ex.Msg.GetOrdersCsv(), 60), firstCustomers(ex.Msg.GetVisitsCsv(), 60)

	if _, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{OrdersCsv: orders, DaysOffCsv: []byte("name\nLebaran\n")})); connect.CodeOf(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "date") {
		t.Fatalf("days off without dates: %v", err)
	}
	if _, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{OrdersCsv: orders, DaysOffQuery: "SELECT 1"})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("a days off query without a database: %v", err)
	}
	made, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{Name: "With days off", OrdersCsv: orders, VisitsCsv: visits, DaysOffCsv: ex.Msg.GetDaysOffCsv()}))
	if err != nil {
		t.Fatal(err)
	}
	fc := made.Msg.GetForecast()
	f := fc.GetFindings()
	if !fc.GetDaysOff() || f.GetDaysOff() != 7 || f.GetDaysOffSoon() != 1 || len(f.GetDaysOffSoonDates()) != 1 {
		t.Fatalf("days off found: %v", fc)
	}
	// Without days off, it reads none.
	plain, err := vc.CreateVisitForecast(ctx, connect.NewRequest(&mimirv1.CreateVisitForecastRequest{Name: "Without", OrdersCsv: orders}))
	if err != nil {
		t.Fatal(err)
	}
	if plain.Msg.GetForecast().GetDaysOff() || plain.Msg.GetForecast().GetFindings().GetDaysOff() != 0 {
		t.Fatalf("a forecast without days off: %v", plain.Msg.GetForecast())
	}
	// A new days-off list alone replaces the old one.
	renewed, err := vc.RenewVisitForecast(ctx, connect.NewRequest(&mimirv1.RenewVisitForecastRequest{Id: plain.Msg.GetForecast().GetId(), DaysOffCsv: ex.Msg.GetDaysOffCsv()}))
	if err != nil {
		t.Fatal(err)
	}
	if g := renewed.Msg.GetForecast(); !g.GetDaysOff() || g.GetFindings().GetDaysOff() != 7 || g.GetFindings().GetOrders() != plain.Msg.GetForecast().GetFindings().GetOrders() {
		t.Fatalf("days off added: %v", g)
	}

	if _, err := vc.TeachVisitForecast(ctx, connect.NewRequest(&mimirv1.TeachVisitForecastRequest{Id: fc.GetId()})); err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	runner.Tick(ctx)

	cex, err := vc.GetVisitPlanExample(ctx, connect.NewRequest(&mimirv1.GetVisitPlanExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	// From three days on, a week: S-01 is on leave on days 2 and 3, and
	// the last day is a holiday for everyone.
	start := time.Now().UTC().AddDate(0, 0, 3).Format(time.DateOnly)
	set := &mimirv1.VisitPlanSettings{ForecastId: fc.GetId(), CustomersCsv: cex.Msg.GetCustomersCsv(), SalespeopleCsv: cex.Msg.GetSalespeopleCsv(), Days: 7, StartDate: start, DaysOffFrom: "forecast"}
	res, err := vc.SimulateVisitPlan(ctx, connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: set}))
	if err != nil {
		t.Fatal(err)
	}
	p := res.Msg.GetPlan()
	if p.GetWorkDays() != 6 || p.GetDaysOffFrom() != "forecast" || len(p.GetDaysOff()) != 2 || p.GetVisits() == 0 {
		t.Fatalf("plan: %d work days, %v", p.GetWorkDays(), p.GetDaysOff())
	}
	holiday := time.Now().UTC().AddDate(0, 0, 9).Format(time.DateOnly)
	for _, sp := range res.Msg.GetSalespeople() {
		id := sp.GetSalesperson().GetId()
		for _, d := range sp.GetDays() {
			if d.GetDate() == holiday {
				t.Fatalf("%s works on the holiday", id)
			}
			if id == "S-01" && (d.GetDay() == 2 || d.GetDay() == 3) {
				t.Fatalf("S-01 works on leave, day %d", d.GetDay())
			}
		}
		switch want := map[bool]int32{true: 4, false: 6}[id == "S-01"]; {
		case sp.GetSalesperson().GetWorkDays() != want:
			t.Fatalf("%s works %d days, want %d", id, sp.GetSalesperson().GetWorkDays(), want)
		case id == "S-01" && len(sp.GetSalesperson().GetDaysOff()) != 1:
			t.Fatalf("S-01's leave: %v", sp.GetSalesperson().GetDaysOff())
		}
	}

	// A plan without a forecast can take days off from a file; the
	// forecast's days off need a forecast.
	byFile := proto.Clone(set).(*mimirv1.VisitPlanSettings)
	byFile.ForecastId, byFile.DaysOffFrom = "", "forecast"
	if _, err := vc.SimulateVisitPlan(ctx, connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: byFile})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("the forecast's days off without one: %v", err)
	}
	byFile.DaysOffFrom, byFile.DaysOffCsv = "upload", []byte("date,name\n"+start+",Company day\n")
	fr, err := vc.SimulateVisitPlan(ctx, connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: byFile}))
	if err != nil {
		t.Fatal(err)
	}
	if fr.Msg.GetPlan().GetWorkDays() != 6 || fr.Msg.GetPlan().GetDaysOffFrom() != "upload" {
		t.Fatalf("days off from a file: %v", fr.Msg.GetPlan())
	}
	// Every day off can't be planned.
	byFile.Days, byFile.DaysOffCsv = 1, []byte("date\n"+start+"\n")
	if _, err := vc.SimulateVisitPlan(ctx, connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: byFile})); connect.CodeOf(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "day off") {
		t.Fatalf("all days off: %v", err)
	}

	// A saved plan keeps where its days off come from.
	cr, err := vc.CreateVisitPlan(ctx, connect.NewRequest(&mimirv1.CreateVisitPlanRequest{Name: "Days off", Settings: set}))
	if err != nil {
		t.Fatal(err)
	}
	if cr.Msg.GetPlan().GetDaysOffFrom() != "forecast" {
		t.Fatalf("saved: %v", cr.Msg.GetPlan())
	}
	// Its salespeople list shows each one's working days and leave.
	waitVisitPlan(t, vc, cr.Msg.GetPlan().GetId())
	list, err := vc.ListPlanSalespeople(ctx, connect.NewRequest(&mimirv1.ListPlanSalespeopleRequest{PlanId: cr.Msg.GetPlan().GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	for _, sp := range list.Msg.GetSalespeople() {
		want := 6
		if sp.GetId() == "S-01" {
			want = 4
		}
		if int(sp.GetWorkDays()) != want || (sp.GetId() == "S-01") != (len(sp.GetDaysOff()) == 1) {
			t.Fatalf("listed %s: %d work days, %v", sp.GetId(), sp.GetWorkDays(), sp.GetDaysOff())
		}
	}
}
