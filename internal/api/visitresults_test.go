// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial

package api

import (
	"testing"
	"time"

	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/store"
)

func TestPlanResults(t *testing.T) {
	orders := []byte("customer_id,order_date,amount\n" +
		"A,2026-01-01,10\nA,2026-03-02,100\n" + // A planned 03-01, ordered the next day
		"B,2026-01-01,10\n" + // B planned 03-02, didn't order
		"C,2026-01-01,10\nC,2026-03-03,50\n" + // C left out, ordered anyway
		"D,2026-01-01,10\nD,2026-03-02,5\n" + // D no one's, ordered
		"E,2026-01-01,10\nE,2026-03-20,10\n") // E no one's; orders reach 03-20
	h, err := forecast.Read(orders, nil)
	if err != nil {
		t.Fatal(err)
	}
	stop := func(id string, p float64) store.PlanVisit {
		return store.PlanVisit{PlanStop: store.PlanStop{CustomerID: id, Name: "Shop " + id, Priority: p}}
	}
	people := []store.SalespersonPlan{{SalespersonID: "S1", Name: "Sam", Detail: store.SalespersonDetail{
		Days: []store.PlanDay{{Day: 1, Date: "2026-03-01", Visits: []store.PlanVisit{stop("A", 0.8)}}, {Day: 2, Date: "2026-03-02", Visits: []store.PlanVisit{stop("B", 0.4)}}},
		Left: []store.PlanStop{{CustomerID: "C", Name: "Shop C", Priority: 0.3}},
	}}}
	today := forecast.Day(mustDate(t, "2026-03-25"))
	r := planResults(h, people, 1, today, false)
	if r.GetProblem() != "" || r.GetPlanned() != 2 || r.GetOrdered() != 1 || r.GetSales() != 100 || r.GetExpected() != 1.2 || r.GetDays() != 2 {
		t.Fatalf("results: %v", r)
	}
	sp := r.GetSalespeople()[0]
	if len(sp.GetMissed()) != 1 || sp.GetMissed()[0].GetId() != "C" || sp.GetMissed()[0].GetDate() != "2026-03-03" {
		t.Fatalf("missed: %v", sp.GetMissed())
	}
	if r.GetVisited() != 2 || r.GetVisitedOrdered() != 1 || r.GetOthers() != 3 || r.GetOthersOrdered() != 2 {
		t.Fatalf("against others: %v", r)
	}
	// Before the days come, no results.
	if r := planResults(h, people, 1, forecast.Day(mustDate(t, "2026-02-20")), false); r.GetProblem() == "" {
		t.Fatal("results before the plan's days")
	}
}

func mustDate(t *testing.T, s string) time.Time {
	t.Helper()
	d, err := time.Parse(time.DateOnly, s)
	if err != nil {
		t.Fatal(err)
	}
	return d
}
