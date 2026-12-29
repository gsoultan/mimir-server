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
	"encoding/json"
	"path/filepath"
	"slices"
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"
	"github.com/xuri/excelize/v2"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// shops is a list of places to visit around Jakarta, with what a fruit
// model reads, a region, a debt and whether the shop must be seen.
const shops = "shop,width,height,region,lat,lon,debt,must,kind,minutes\n" +
	"S1,1.1,0.9,north,-6.13,106.82,0,yes,customer,30\n" +
	"S2,-1.2,-0.8,north,-6.14,106.83,2000000000,,customer,20\n" +
	"S3,1.4,1.2,north,-6.15,106.80,0,,lead,45\n" +
	"S4,-0.9,-1.1,south,-6.30,106.85,0,,lead,30\n" +
	"S5,0.8,1.0,south,-6.31,106.84,5000,,customer,30\n" +
	"S6,-1.5,-1.4,south,-6.29,106.86,0,,lead,30\n" +
	"S7,1.0,1.1,north,-6.12,106.81,0,,lead,30\n" +
	"S8,-1.0,-1.2,south,-6.32,106.83,0,,customer,30\n"

// planTry runs steps with one fruit question on shops.
func planTry(t *testing.T, sc mimirv1connect.SolutionServiceClient, modelID string, lists []*mimirv1.SolutionList, combines []*mimirv1.SolutionCombine, r *mimirv1.SolutionResult) (*mimirv1.TrySolutionResponse, error) {
	t.Helper()
	steps := &mimirv1.SolutionSteps{
		Lists:     lists,
		Questions: []*mimirv1.SolutionQuestion{{ModelId: modelID, Label: "Fruit"}},
		Combines:  combines,
		Result:    r,
	}
	res, err := sc.TrySolution(context.Background(), connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: &mimirv1.SolutionRows{Csv: []byte(shops)}, Steps: steps}))
	if err != nil {
		return nil, err
	}
	return res.Msg, nil
}

func colOf(cols []string, name string) int { return slices.Index(cols, name) }

func column(m *mimirv1.TrySolutionResponse, name string) []string {
	i := colOf(m.GetResultColumns(), name)
	var out []string
	for _, r := range m.GetResult() {
		out = append(out, r.GetValues()[i])
	}
	return out
}

func planNotes(t *testing.T, m *mimirv1.TrySolutionResponse) map[string]any {
	t.Helper()
	var n map[string]any
	if err := json.Unmarshal([]byte(m.GetNotes()), &n); err != nil {
		t.Fatalf("notes %q: %v", m.GetNotes(), err)
	}
	return n
}

// TestPlanVisitsFromScratch builds a visit plan as an ordinary solution:
// people and days off come from lists, and the plan routes each day.
func TestPlanVisitsFromScratch(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	modelID, _ := trainFruit(t, own)
	runSolutions(t)

	// People from a CSV, days off from an Excel file.
	people := &mimirv1.SolutionList{Name: "People", Rows: &mimirv1.SolutionRows{Csv: []byte("name,area,lat,lon,start,end\nAna,north,-6.17,106.82,08:00,17:00\nBudi,south,-6.28,106.84,08:00,17:00\n")}}
	x := excelize.NewFile()
	x.SetSheetRow("Sheet1", "A1", &[]any{"person", "date"})
	x.SetSheetRow("Sheet1", "A2", &[]any{"Budi", "2026-03-03"})
	buf, err := x.WriteToBuffer()
	if err != nil {
		t.Fatal(err)
	}
	daysOff := &mimirv1.SolutionList{Name: "Days off", Rows: &mimirv1.SolutionRows{Csv: buf.Bytes()}}
	lists := []*mimirv1.SolutionList{people, daysOff}

	// 1. A routed plan: two days from a Monday, three stops a day, the
	// must-see shop first, arrival times and km on each row.
	route := &mimirv1.SolutionResult{
		Shape: "plan", PeopleList: "People", PeopleMatch: "area", MatchColumn: "region",
		DaysOffList: "Days off", Start: "2026-03-02", Days: 2, PerDay: 3,
		Route: true, Lat: "lat", Lon: "lon", MinutesColumn: "minutes", Must: "must",
		Keep: []string{"shop"},
	}
	m, err := planTry(t, sc, modelID, lists, nil, route)
	if err != nil {
		t.Fatal(err)
	}
	if !slices.Equal(m.GetResultColumns()[:7], []string{"Person", "Day", "Stop", "Arrive", "Leave", "Km", "shop"}) {
		t.Fatalf("route columns %v", m.GetResultColumns())
	}
	persons, days, shopsGot := column(m, "Person"), column(m, "Day"), column(m, "shop")
	for i := range persons {
		if persons[i] == "Budi" && days[i] == "2026-03-03" {
			t.Fatalf("Budi works on his day off: %v", m.GetResult())
		}
		north := slices.Contains([]string{"S1", "S2", "S3", "S7"}, shopsGot[i])
		if (persons[i] == "Ana") != north {
			t.Fatalf("%s took %s from the other region", persons[i], shopsGot[i])
		}
	}
	if !slices.Contains(shopsGot, "S1") {
		t.Fatalf("the must-see shop is missing: %v", shopsGot)
	}
	arrive := column(m, "Arrive")
	for i := 1; i < len(arrive); i++ {
		if persons[i] == persons[i-1] && days[i] == days[i-1] && arrive[i] <= arrive[i-1] {
			t.Fatalf("arrivals out of order %v", arrive)
		}
	}
	n := planNotes(t, m)
	if n["km"].(float64) <= 0 || len(n["routes"].([]any)) == 0 {
		t.Fatalf("route notes %v", n)
	}

	// 2. Debt over 1B lowers a shop's priority: with three places a day,
	// it is the north shop left out (the four south ones are no one's).
	debt := []*mimirv1.SolutionCombine{{Name: "Priority", Rules: []*mimirv1.SolutionRule{{Label: "0", Column: "debt", Op: "over", Value: "1000000000"}}, Otherwise: "1"}}
	lower := &mimirv1.SolutionResult{Shape: "plan", People: []*mimirv1.SolutionPerson{{Name: "Ana", Match: "north"}}, MatchColumn: "region", By: "Priority",
		Start: "2026-03-02", Days: 1, PerDay: 3, Keep: []string{"shop"}}
	m, err = planTry(t, sc, modelID, nil, debt, lower)
	if err != nil {
		t.Fatal(err)
	}
	if got := column(m, "shop"); slices.Contains(got, "S2") || len(got) != 3 || !strings.Contains(m.GetNotes(), `"left_out":5`) {
		t.Fatalf("the shop in debt is planned: %v %s", got, m.GetNotes())
	}

	// 3. At most one lead a day for each person, and Ana's area named as
	// two values.
	capped := &mimirv1.SolutionResult{Shape: "plan", People: []*mimirv1.SolutionPerson{{Name: "Ana", Match: "north, south"}}, MatchColumn: "region",
		Start: "2026-03-02", Days: 3, PerDay: 3, CapColumn: "kind", CapValue: "lead", CapPerDay: 1, Keep: []string{"shop", "kind"}}
	m, err = planTry(t, sc, modelID, nil, nil, capped)
	if err != nil {
		t.Fatal(err)
	}
	leads := map[string]int{}
	kinds, days := column(m, "kind"), column(m, "Day")
	for i, k := range kinds {
		if k == "lead" {
			leads[days[i]]++
		}
	}
	for d, c := range leads {
		if c > 1 {
			t.Fatalf("%d leads on %s", c, d)
		}
	}
	// Four leads fit three days at one a day: one waits.
	if len(leads) != 3 || len(m.GetResult()) != 7 || !strings.Contains(m.GetNotes(), `"left_out":1`) {
		t.Fatalf("cap plan %v", m.GetResult())
	}

	// A days-off name that is no one is a warning, not a failure.
	bad := []*mimirv1.SolutionList{people, {Name: "Days off", Rows: &mimirv1.SolutionRows{Csv: []byte("person,date\nZed,2026-03-02\n")}}}
	m, err = planTry(t, sc, modelID, bad, nil, &mimirv1.SolutionResult{Shape: "plan", PeopleList: "People", DaysOffList: "Days off", Start: "2026-03-02", Days: 1, PerDay: 2})
	if err != nil {
		t.Fatal(err)
	}
	if !strings.Contains(m.GetNotes(), "Zed") {
		t.Fatalf("no warning about Zed: %s", m.GetNotes())
	}
	// A person with no place of their own starts in the middle of their rows.
	if _, err = planTry(t, sc, modelID, nil, nil, &mimirv1.SolutionResult{Shape: "plan", People: []*mimirv1.SolutionPerson{{Name: "Ana"}}, Start: "2026-03-02", Days: 1, PerDay: 2, Route: true, Lat: "lat", Lon: "lon"}); err != nil {
		t.Fatalf("no place: %v", err)
	}
	// A list the plan names must be there.
	if _, err = planTry(t, sc, modelID, nil, nil, &mimirv1.SolutionResult{Shape: "plan", PeopleList: "Staff", Days: 1, PerDay: 2}); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("missing list: %v", err)
	}

	// 4. Saved, the lists' files are kept and the plan runs again.
	route.DaysOffList = ""
	steps := &mimirv1.SolutionSteps{Lists: []*mimirv1.SolutionList{people}, Questions: []*mimirv1.SolutionQuestion{{ModelId: modelID, Label: "Fruit"}}, Result: route}
	cr, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Visits", About: "a shop", Rows: &mimirv1.SolutionRows{Csv: []byte(shops)}, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	id := cr.Msg.GetSolution().GetId()
	got := waitSolution(t, sc, id).GetSolution()
	if got.GetLatest().GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
		t.Fatalf("visits run %v", got.GetLatest())
	}
	if l := got.GetSteps().GetLists(); len(l) != 1 || l[0].GetName() != "People" || l[0].GetRowsCount() != 2 || !slices.Contains(l[0].GetColumns(), "area") {
		t.Fatalf("lists %v", l)
	}
	// Saving again with the list sent empty keeps its file.
	steps.Lists = []*mimirv1.SolutionList{{Name: "People"}}
	if _, err := sc.UpdateSolution(ctx, connect.NewRequest(&mimirv1.UpdateSolutionRequest{Id: id, Name: "Visits", About: "a shop", Steps: steps})); err != nil {
		t.Fatal(err)
	}
}

// TestSolutionListSources reads a solution's people from a table, a
// query and another solution's result.
func TestSolutionListSources(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	modelID, _ := trainFruit(t, own)
	runSolutions(t)
	plan := &mimirv1.SolutionResult{Shape: "plan", PeopleList: "People", PeopleMatch: "area", MatchColumn: "region", Start: "2026-03-02", Days: 2, PerDay: 3, Keep: []string{"shop"}}
	check := func(what string, l *mimirv1.SolutionList) {
		t.Helper()
		m, err := planTry(t, sc, modelID, []*mimirv1.SolutionList{l}, nil, plan)
		if err != nil {
			t.Fatalf("%s: %v", what, err)
		}
		if got := column(m, "Person"); !slices.Contains(got, "Ana") || !slices.Contains(got, "Budi") {
			t.Fatalf("%s: %v", what, got)
		}
	}
	// Ten more people work in the east, where no shop is.
	csvPeople := "name,area\nAna,north\nBudi,south\n"
	for _, n := range []string{"C", "D", "E", "F", "G", "H", "I", "J", "K", "L"} {
		csvPeople += n + ",east\n"
	}

	// A table already here.
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Staff", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(csvPeople)}))
	if err != nil {
		t.Fatal(err)
	}
	check("table", &mimirv1.SolutionList{Name: "People", Rows: &mimirv1.SolutionRows{DatasetId: ds.Msg.GetDataset().GetId()}})

	// A query, read again each time the solution runs.
	path := filepath.Join(t.TempDir(), "staff.db")
	db, err := sql.Open("sqlite", path)
	if err != nil {
		t.Fatal(err)
	}
	for _, q := range []string{"CREATE TABLE staff (name TEXT, area TEXT)", "INSERT INTO staff VALUES ('Ana','north'),('Budi','south')"} {
		if _, err := db.Exec(q); err != nil {
			t.Fatal(err)
		}
	}
	db.Close()
	conn, err := own.conns.CreateConnection(ctx, connect.NewRequest(&mimirv1.CreateConnectionRequest{Name: "HR", Kind: "sqlite", Settings: &mimirv1.ConnectionSettings{Path: path}}))
	if err != nil {
		t.Fatal(err)
	}
	check("query", &mimirv1.SolutionList{Name: "People", Rows: &mimirv1.SolutionRows{Connection: &mimirv1.Connection{ConnectionId: conn.Msg.GetConnection().GetId()}, Query: "SELECT name, area FROM staff"}})

	// Another solution's latest result.
	src, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Staff list", About: "a person",
		Rows:  &mimirv1.SolutionRows{Csv: []byte("name,area,width,height\nAna,north,1,1\nBudi,south,-1,-1\n")},
		Steps: &mimirv1.SolutionSteps{Questions: []*mimirv1.SolutionQuestion{{ModelId: modelID, Label: "Fruit"}}}}))
	if err != nil {
		t.Fatal(err)
	}
	srcID := src.Msg.GetSolution().GetId()
	waitSolution(t, sc, srcID)
	check("solution", &mimirv1.SolutionList{Name: "People", Rows: &mimirv1.SolutionRows{SolutionId: srcID}})

	// A list must say where its rows come from.
	if _, err := planTry(t, sc, modelID, []*mimirv1.SolutionList{{Name: "People"}}, nil, plan); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("no rows: %v", err)
	}
}

// TestSolutionRunsAfter runs one solution each time another finishes, and
// refuses a loop.
func TestSolutionRunsAfter(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	modelID, _ := trainFruit(t, own)
	runSolutions(t)
	q := []*mimirv1.SolutionQuestion{{ModelId: modelID, Label: "Fruit"}}
	rows := &mimirv1.SolutionRows{Csv: []byte(shops)}
	a, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Leads", About: "a shop", Rows: rows, Steps: &mimirv1.SolutionSteps{Questions: q}}))
	if err != nil {
		t.Fatal(err)
	}
	aID := a.Msg.GetSolution().GetId()
	waitSolution(t, sc, aID)
	// B reads its people from A's result and runs after A, every day too.
	bSteps := &mimirv1.SolutionSteps{Questions: q,
		Lists:    []*mimirv1.SolutionList{{Name: "People", Rows: &mimirv1.SolutionRows{SolutionId: aID}}},
		Schedule: &mimirv1.SolutionSchedule{After: aID, Every: "day", At: "06:00", TimeZone: "Asia/Jakarta"},
		Result:   &mimirv1.SolutionResult{Shape: "plan", PeopleList: "People", PeopleName: "shop", Start: "2026-03-02", Days: 1, PerDay: 2}}
	b, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Plan", About: "a shop", Rows: rows, Steps: bSteps}))
	if err != nil {
		t.Fatal(err)
	}
	bID := b.Msg.GetSolution().GetId()
	got := waitSolution(t, sc, bID).GetSolution()
	if s := got.GetSteps().GetSchedule(); s.GetAfter() != aID || s.GetEvery() != "day" {
		t.Fatalf("schedule %v", s)
	}
	runs := func() int {
		r, err := sc.ListSolutionRuns(ctx, connect.NewRequest(&mimirv1.ListSolutionRunsRequest{Id: bID}))
		if err != nil {
			t.Fatal(err)
		}
		return len(r.Msg.GetRuns())
	}
	before := runs()
	if _, err := sc.RunSolution(ctx, connect.NewRequest(&mimirv1.RunSolutionRequest{Id: aID})); err != nil {
		t.Fatal(err)
	}
	waitSolution(t, sc, aID)
	for i := 0; i < 500 && runs() == before; i++ {
		time.Sleep(20 * time.Millisecond)
	}
	if runs() != before+1 {
		t.Fatalf("B didn't run after A: %d runs", runs())
	}
	if got := waitSolution(t, sc, bID).GetSolution().GetLatest(); got.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
		t.Fatalf("B's run %v", got)
	}

	// A after B would run them after each other forever.
	aSteps := &mimirv1.SolutionSteps{Questions: q, Schedule: &mimirv1.SolutionSchedule{After: bID}}
	if _, err := sc.UpdateSolution(ctx, connect.NewRequest(&mimirv1.UpdateSolutionRequest{Id: aID, Name: "Leads", About: "a shop", Steps: aSteps})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("loop: %v", err)
	}
	if _, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: &mimirv1.SolutionSteps{Questions: q, Schedule: &mimirv1.SolutionSchedule{Every: "fortnight"}}})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("every fortnight: %v", err)
	}
	if _, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: rows, Steps: &mimirv1.SolutionSteps{Questions: q, Schedule: &mimirv1.SolutionSchedule{Every: "quarter", Month: 4}}})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("month 4 of a quarter: %v", err)
	}
}

// TestSolutionAddsRows puts leads from another solution under a list of
// customers, marks each with its kind, and plans them together.
func TestSolutionAddsRows(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	modelID, _ := trainFruit(t, own)
	runSolutions(t)
	q := []*mimirv1.SolutionQuestion{{ModelId: modelID, Label: "Fruit"}}
	// The leads come out of another solution, with a column of their own.
	leads, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Leads", About: "a lead",
		Rows:  &mimirv1.SolutionRows{Csv: []byte("shop,width,height,region,source\nL1,1,1,north,expo\nL2,-1,-1,north,web\nL3,1,1,north,web\n")},
		Steps: &mimirv1.SolutionSteps{Questions: q}}))
	if err != nil {
		t.Fatal(err)
	}
	leadsID := leads.Msg.GetSolution().GetId()
	waitSolution(t, sc, leadsID)
	customers := []byte("shop,width,height,region\nC1,1,1,north\nC2,-1,-1,north\n")
	steps := &mimirv1.SolutionSteps{Questions: q, MainKind: "customer",
		Lists:  []*mimirv1.SolutionList{{Name: "Leads", Rows: &mimirv1.SolutionRows{SolutionId: leadsID}}},
		Adds:   []*mimirv1.SolutionAdd{{List: "Leads", Kind: "lead"}},
		Result: &mimirv1.SolutionResult{Shape: "plan", People: []*mimirv1.SolutionPerson{{Name: "Ana"}}, Start: "2026-03-02", Days: 2, PerDay: 3, CapColumn: "Kind", CapValue: "lead", CapPerDay: 1, Keep: []string{"shop", "Kind", "source"}}}
	res, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: &mimirv1.SolutionRows{Csv: customers}, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	m := res.Msg
	if !slices.Contains(m.GetColumns(), "Kind") || !slices.Contains(m.GetColumns(), "source") || len(m.GetRows()) != 5 {
		t.Fatalf("rows %v %d", m.GetColumns(), len(m.GetRows()))
	}
	kinds, days := column(m, "Kind"), column(m, "Day")
	leadsADay := map[string]int{}
	for i, k := range kinds {
		if k == "lead" {
			leadsADay[days[i]]++
		}
	}
	if len(m.GetResult()) != 4 || leadsADay["2026-03-02"] != 1 || leadsADay["2026-03-03"] != 1 || slices.Index(kinds, "customer") < 0 {
		t.Fatalf("plan %v", m.GetResult())
	}
	// Rows from a list the steps don't have are refused.
	steps.Adds = []*mimirv1.SolutionAdd{{List: "Prospects"}}
	if _, err := sc.TrySolution(ctx, connect.NewRequest(&mimirv1.TrySolutionRequest{Rows: &mimirv1.SolutionRows{Csv: customers}, Steps: steps})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("unknown list: %v", err)
	}
}
