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

package api

import (
	"io"
	"slices"
	"testing"

	"github.com/gsoultan/mimir-server/internal/store"
)

// rowsOf reads rows one at a time, as a run gives them to a shape.
func rowsOf(rows [][]string) rowSource {
	i := 0
	return func() ([]string, error) {
		if i >= len(rows) {
			return nil, io.EOF
		}
		i++
		return rows[i-1], nil
	}
}

func readAll(t *testing.T, next rowSource) [][]string {
	t.Helper()
	var out [][]string
	for {
		row, err := next()
		if err == io.EOF {
			return out
		}
		if err != nil {
			t.Fatal(err)
		}
		out = append(out, row)
	}
}

// A plan can take its people from the rows: one person for each
// salesperson_id, named by the rows' name column, each with only their
// own customers.
func TestPlanPeopleFromRows(t *testing.T) {
	header := []string{"customer_id", "salesperson_id", "salesperson_name", "latitude", "longitude", "score"}
	rows := [][]string{
		{"C1", "S-01", "Andi", "-6.10", "106.80", "5"},
		{"C2", "S-02", "Budi", "-6.20", "106.90", "9"},
		{"C3", "S-01", "Andi", "-6.12", "106.82", "7"},
		{"C4", "", "", "-6.15", "106.85", "8"},
		{"C5", "S-02", "Budi", "-6.22", "106.92", "1"},
	}
	plan := solutionPlan{header: header, columns: header}
	r := store.SolutionResult{
		Shape: store.ShapePlan, PeopleFromRows: true, MatchColumn: "salesperson_id", PeopleName: "salesperson_name",
		By: "score", Days: 2, PerDay: 1, Weekdays: []int{0, 1, 2, 3, 4, 5, 6}, Start: "2027-01-04",
	}
	for _, route := range []bool{false, true} {
		r.Route = route
		if route {
			r.Lat, r.Lon = "latitude", "longitude"
		}
		sh, err := newShape(r, plan, nil)
		if err != nil {
			t.Fatalf("route %v: %v", route, err)
		}
		out, err := sh.apply(rowsOf(rows))
		if err != nil {
			t.Fatalf("route %v: %v", route, err)
		}
		id := slices.Index(out.header, "customer_id")
		got := map[string][]string{}
		for _, row := range readAll(t, out.rows) {
			got[row[0]] = append(got[row[0]], row[id])
		}
		if len(sh.people) != 2 || sh.people[0].Name != "Andi" || sh.people[1].Name != "Budi" {
			t.Fatalf("route %v: people %+v", route, sh.people)
		}
		if len(got["Andi"]) != 2 || len(got["Budi"]) != 2 {
			t.Fatalf("route %v: plan %v, want 2 customers each and C4, whose is nobody's, left out", route, got)
		}
		for _, c := range got["Andi"] {
			if c != "C1" && c != "C3" {
				t.Fatalf("route %v: Andi got %s, another's customer", route, c)
			}
		}
		if route && (sh.people[0].Lat > -6.10 || sh.people[0].Lat < -6.12) {
			t.Fatalf("Andi starts at %v, not among their customers", sh.people[0].Lat)
		}
	}
}

// Without a name column, people are named by their value; without the
// column that says whose a row is, the plan says to pick it.
func TestPlanPeopleFromRowsNeedsColumn(t *testing.T) {
	header := []string{"customer_id", "salesperson_id"}
	plan := solutionPlan{header: header, columns: header}
	r := store.SolutionResult{Shape: store.ShapeAssign, PeopleFromRows: true}
	if _, err := newShape(r, plan, nil); err == nil {
		t.Fatal("no column to take people from, and no error")
	}
	r.MatchColumn = "salesperson_id"
	sh, err := newShape(r, plan, nil)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := sh.apply(rowsOf([][]string{{"C1", "S-01"}, {"C2", "S-02"}})); err != nil {
		t.Fatal(err)
	}
	if len(sh.people) != 2 || sh.people[0].Name != "S-01" {
		t.Fatalf("people %+v", sh.people)
	}
	if _, err := sh.apply(rowsOf([][]string{{"C1", ""}})); err == nil {
		t.Fatal("no row says whose it is, and no error")
	}
}

// A start place in the rows, such as one joined from a list of
// salespeople, comes before the middle of their rows.
func TestPlanPeopleFromRowsStartPlace(t *testing.T) {
	header := []string{"customer_id", "salesperson_id", "latitude", "longitude", "home_lat", "home_lon"}
	rows := [][]string{
		{"C1", "S-01", "-6.10", "106.80", "", ""},
		{"C2", "S-01", "-6.12", "106.82", "-6.30", "106.70"},
	}
	plan := solutionPlan{header: header, columns: header}
	r := store.SolutionResult{
		Shape: store.ShapePlan, PeopleFromRows: true, MatchColumn: "salesperson_id", PeopleLat: "home_lat", PeopleLon: "home_lon",
		Route: true, Lat: "latitude", Lon: "longitude", Days: 1, Weekdays: []int{0, 1, 2, 3, 4, 5, 6}, Start: "2027-01-04",
	}
	sh, err := newShape(r, plan, nil)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := sh.apply(rowsOf(rows)); err != nil {
		t.Fatal(err)
	}
	if p := sh.people[0]; p.Lat != -6.30 || p.Lon != 106.70 {
		t.Fatalf("S-01 starts at %v, %v; want their home", p.Lat, p.Lon)
	}
}

// Typed people without a place to start begin their day in the middle of
// the rows they take.
func TestPlanStartsInTheMiddle(t *testing.T) {
	header := []string{"customer_id", "area", "latitude", "longitude"}
	rows := [][]string{{"C1", "north", "-6.10", "106.80"}, {"C2", "north", "-6.20", "106.90"}, {"C3", "south", "-6.50", "106.70"}}
	plan := solutionPlan{header: header, columns: header}
	r := store.SolutionResult{
		Shape: store.ShapePlan, People: []store.SolutionPerson{{Name: "Andi", Match: "north"}, {Name: "Budi", Match: "south"}}, MatchColumn: "area",
		Route: true, Lat: "latitude", Lon: "longitude", Days: 1, Weekdays: []int{0, 1, 2, 3, 4, 5, 6}, Start: "2027-01-04",
	}
	sh, err := newShape(r, plan, nil)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := sh.apply(rowsOf(rows)); err != nil {
		t.Fatal(err)
	}
	if p := sh.people[0]; p.Lat > -6.14 || p.Lat < -6.16 {
		t.Fatalf("Andi starts at %v, not between their customers", p.Lat)
	}
}
