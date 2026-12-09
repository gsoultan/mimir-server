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

package visit

import (
	"errors"
	"fmt"
	"math/rand/v2"
	"slices"
	"testing"
)

func TestPlan(t *testing.T) {
	r := rand.New(rand.NewPCG(1, 2))
	var stops []Stop
	for i := range 60 {
		stops = append(stops, Stop{
			ID: fmt.Sprintf("c-%d", i), Lat: -6.2 + 0.05*r.NormFloat64(), Lon: 106.8 + 0.05*r.NormFloat64(),
			Priority: float64(60 - i), Minutes: 30,
		})
	}
	// One shop only opens in the afternoon.
	stops[5].Open, stops[5].Close = 14*60, 15*60
	req := Request{
		Stops:       stops,
		Salespeople: []Salesperson{{ID: "ana", Lat: -6.2, Lon: 106.8}, {ID: "budi", Lat: -6.21, Lon: 106.82, MaxVisits: 6}},
		Days:        2,
	}
	plan, err := Make(req)
	if err != nil {
		t.Fatal(err)
	}
	seen := map[string]bool{}
	for _, rt := range plan.Routes {
		if rt.End > 17*60 {
			t.Errorf("%s day %d ends at minute %d", rt.Salesperson, rt.Day, rt.End)
		}
		if rt.Salesperson == "budi" && len(rt.Visits) > 6 {
			t.Errorf("budi makes %d visits", len(rt.Visits))
		}
		last := 0
		for _, v := range rt.Visits {
			if seen[v.Stop] {
				t.Errorf("%s visited twice", v.Stop)
			}
			seen[v.Stop] = true
			if v.Arrive < last || v.Leave < v.Arrive+30 {
				t.Errorf("visit %+v after minute %d", v, last)
			}
			last = v.Leave
			if v.Stop == "c-5" && (v.Leave-30 < 14*60 || v.Leave-30 > 15*60) {
				t.Errorf("c-5 visited at %d, outside its opening", v.Leave-30)
			}
		}
	}
	if len(seen)+len(plan.Unplanned) != len(stops) {
		t.Fatalf("%d planned and %d not, of %d", len(seen), len(plan.Unplanned), len(stops))
	}
	// The most valuable stops are planned, and on the first day.
	for _, id := range []string{"c-0", "c-1", "c-2"} {
		if slices.Contains(plan.Unplanned, id) {
			t.Errorf("%s isn't planned", id)
		}
	}
	for _, rt := range plan.Routes {
		for _, v := range rt.Visits {
			if (v.Stop == "c-0" || v.Stop == "c-1") && rt.Day != 1 {
				t.Errorf("%s is on day %d", v.Stop, rt.Day)
			}
		}
	}
	t.Logf("%d routes, %.1f km, %d not planned, priority %.0f of %.0f", len(plan.Routes), plan.Km, len(plan.Unplanned), plan.Planned, plan.TotalPriority)
}

func TestPlanLeavesOutTheLeastValuable(t *testing.T) {
	// Eight hours fit about eight 45-minute visits nearby.
	var stops []Stop
	for i := range 20 {
		stops = append(stops, Stop{ID: fmt.Sprintf("s-%02d", i), Lat: -6.2 + 0.001*float64(i), Lon: 106.8, Priority: float64(20 - i), Minutes: 45})
	}
	plan, err := Make(Request{Stops: stops, Salespeople: []Salesperson{{ID: "a", Lat: -6.2, Lon: 106.8}}})
	if err != nil {
		t.Fatal(err)
	}
	if len(plan.Unplanned) == 0 || plan.Unplanned[0] < "s-08" {
		t.Errorf("left out %v", plan.Unplanned)
	}
}

func TestPlanRefuses(t *testing.T) {
	ok := Salesperson{ID: "a", Lat: 1, Lon: 1}
	for _, req := range []Request{
		{},
		{Stops: []Stop{{ID: "x", Lat: 1, Lon: 1}}},
		{Stops: []Stop{{ID: "x", Lat: 91, Lon: 1}}, Salespeople: []Salesperson{ok}},
		{Stops: []Stop{{ID: "x", Lat: 1, Lon: 1}, {ID: "x", Lat: 1, Lon: 1}}, Salespeople: []Salesperson{ok}},
		{Stops: []Stop{{ID: "x", Lat: 1, Lon: 1, Salesperson: "nobody"}}, Salespeople: []Salesperson{ok}},
		{Stops: []Stop{{ID: "x", Lat: 1, Lon: 1}}, Salespeople: []Salesperson{ok}, Days: 40},
	} {
		if _, err := Make(req); !errors.Is(err, ErrBad) {
			t.Errorf("%+v: %v", req, err)
		}
	}
}

func TestPlanKeepsAStopsDay(t *testing.T) {
	var stops []Stop
	for i := range 12 {
		stops = append(stops, Stop{ID: fmt.Sprintf("c-%d", i), Lat: -6.2 + 0.01*float64(i%4), Lon: 106.8 + 0.01*float64(i/4), Priority: float64(12 - i)})
	}
	stops[0].Day, stops[1].Day = 3, 2
	stops[2].Day = 9 // past the plan: any day, the earliest
	plan, err := Make(Request{Stops: stops, Salespeople: []Salesperson{{ID: "ana", Lat: -6.2, Lon: 106.8}}, Days: 3})
	if err != nil {
		t.Fatal(err)
	}
	want := map[string]int{"c-0": 3, "c-1": 2, "c-2": 1}
	for _, rt := range plan.Routes {
		for _, v := range rt.Visits {
			if d, ok := want[v.Stop]; ok && rt.Day != d {
				t.Errorf("%s is on day %d, not %d", v.Stop, rt.Day, d)
			}
			delete(want, v.Stop)
		}
	}
	if len(want) > 0 {
		t.Errorf("not planned: %v", want)
	}
}

// A salesperson's days off get no route, and their must-visit stops move
// to the days they work.
func TestPlanSkipsDaysOff(t *testing.T) {
	var stops []Stop
	for i := range 6 {
		stops = append(stops, Stop{ID: fmt.Sprintf("c-%d", i), Lat: -6.2 + 0.01*float64(i), Lon: 106.8, Salesperson: "ana", Must: i < 3, Day: 1})
	}
	plan, err := Make(Request{Stops: stops, Salespeople: []Salesperson{{ID: "ana", Lat: -6.2, Lon: 106.8, Off: []int{1, 2}}}, Days: 3})
	if err != nil {
		t.Fatal(err)
	}
	if len(plan.Unplanned) != 0 {
		t.Fatalf("left out %v", plan.Unplanned)
	}
	for _, rt := range plan.Routes {
		if rt.Day != 3 {
			t.Fatalf("a route on day %d, a day off", rt.Day)
		}
	}
	// Off every day, nothing is planned.
	plan, err = Make(Request{Stops: stops, Salespeople: []Salesperson{{ID: "ana", Lat: -6.2, Lon: 106.8, Off: []int{1}}}, Days: 1})
	if err != nil || len(plan.Routes) != 0 || len(plan.Unplanned) != len(stops) {
		t.Fatalf("off the only day: %+v, %v", plan, err)
	}
}

func TestPlanKindsAndSalespeople(t *testing.T) {
	var stops []Stop
	for i := range 12 {
		s := Stop{ID: fmt.Sprintf("s-%d", i), Lat: -6.9 + 0.005*float64(i), Lon: 107.6, Priority: float64(20 - i), Minutes: 20}
		if i%2 == 0 {
			s.Kind = "prospect"
		}
		if i < 4 {
			s.Salespeople = []string{"citra"}
		}
		stops = append(stops, s)
	}
	plan, err := Make(Request{
		Stops:       stops,
		Salespeople: []Salesperson{{ID: "ayu", Lat: -6.9, Lon: 107.6}, {ID: "citra", Lat: -6.9, Lon: 107.61}},
		Days:        2,
		KindMax:     map[string]int{"prospect": 1},
	})
	if err != nil {
		t.Fatal(err)
	}
	kind := map[string]string{}
	for _, s := range stops {
		kind[s.ID] = s.Kind
	}
	for _, r := range plan.Routes {
		n := 0
		for _, v := range r.Visits {
			if kind[v.Stop] == "prospect" {
				n++
			}
			if i := slices.IndexFunc(stops, func(s Stop) bool { return s.ID == v.Stop }); i < 4 && r.Salesperson != "citra" {
				t.Errorf("%s went to %s, only citra may visit it", v.Stop, r.Salesperson)
			}
		}
		if n > 1 {
			t.Errorf("%s day %d has %d prospects, at most 1", r.Salesperson, r.Day, n)
		}
	}
	if len(plan.Unplanned) == 0 {
		t.Error("with 1 prospect a route and 4 routes, some of the 6 prospects should be left out")
	}
	if _, err := Make(Request{Stops: []Stop{{ID: "x", Salespeople: []string{"nobody"}}}, Salespeople: []Salesperson{{ID: "a"}}}); err == nil {
		t.Error("a stop for someone who isn't in the request should be refused")
	}
}
