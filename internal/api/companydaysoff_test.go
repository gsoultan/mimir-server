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
	"slices"
	"testing"

	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/store"
)

// The company's days off reach every person of a plan: a holiday for
// everyone, and a person's leave by their name or by the value they take
// rows with. A plan can leave them out.
func TestPlanCompanyDaysOff(t *testing.T) {
	day := func(s string) int {
		d, ok := forecast.ParseDay(s)
		if !ok {
			t.Fatalf("bad day %s", s)
		}
		return d
	}
	ds := []forecast.DayOff{
		{Start: day("2027-01-05"), End: day("2027-01-05")},
		{Start: day("2027-01-06"), End: day("2027-01-07"), Salesperson: "s-01"},
		{Start: day("2027-01-08"), End: day("2027-01-08"), Salesperson: "Budi"},
		{Start: day("2027-01-08"), End: day("2027-01-08"), Salesperson: "Someone else"},
	}
	lists := map[string]extraList{listKey(companyDaysOffName): companyDaysOffList(ds)}
	people := func() []store.SolutionPerson {
		return []store.SolutionPerson{{Name: "Andi", Match: "S-01"}, {Name: "Budi", Match: "S-02"}}
	}
	got, warnings, err := withDaysOff(store.SolutionResult{Shape: store.ShapePlan}, lists, people())
	if err != nil {
		t.Fatal(err)
	}
	if len(warnings) != 0 {
		t.Fatalf("warnings %v: someone not in this plan is no news", warnings)
	}
	if want := []string{"2027-01-05", "2027-01-06", "2027-01-07"}; !slices.Equal(got[0].Off, want) {
		t.Fatalf("Andi is off %v, want %v", got[0].Off, want)
	}
	if want := []string{"2027-01-05", "2027-01-08"}; !slices.Equal(got[1].Off, want) {
		t.Fatalf("Budi is off %v, want %v", got[1].Off, want)
	}
	got, _, err = withDaysOff(store.SolutionResult{Shape: store.ShapePlan, IgnoreCompanyDaysOff: true}, lists, people())
	if err != nil {
		t.Fatal(err)
	}
	if len(got[0].Off)+len(got[1].Off) != 0 {
		t.Fatalf("the plan leaves the company's days off out, but %+v", got)
	}
}
