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
	"encoding/json"
	"testing"

	"github.com/gsoultan/mimir-server/internal/store"
)

func TestBuildFieldsPlan(t *testing.T) {
	st := store.SolutionSteps{
		Questions: []store.SolutionQuestion{{Label: "Next Order"}},
		Result:    store.SolutionResult{Shape: store.ShapePlan, PeopleFromRows: true, MatchColumn: "sales_person_id", PeopleName: "sales_person_name", Main: "Next Order"},
	}
	header := []string{"Person", "Day", "Stop", "sales_person_id", "sales_person_name", "customer_id", "Rank", "Next Order", "Next Order amount", "Next Order why", "Will order"}
	sample := [][]string{
		{"AMIRUDIN", "2026-12-22", "1", "76b1", "AMIRUDIN", "4bad", "1", "77.56", "96170512", "0 orders in the last 30 days.", "yes"},
		{"AMIRUDIN", "2026-12-22", "2", "76b1", "AMIRUDIN", "9c1e", "2", "41.3", "12850000", "2 orders in the last 30 days.", "no"},
	}
	fs := buildFields(st, header, sample, nil, st.Result.Main)
	by := map[string]fieldSetting{}
	for _, f := range fs {
		by[f.Column] = f
	}
	want := map[string][3]string{ // key, type, from
		"Person": {"person", typeText, fromResult}, "Day": {"day", typeDate, fromResult}, "Stop": {"stop", typeInteger, fromResult},
		"sales_person_id": {"sales_person_id", typeText, fromList}, "customer_id": {"customer_id", typeText, fromList},
		"Next Order": {"next_order", typeNumber, fromQuestion}, "Next Order amount": {"next_order_amount", typeInteger, fromQuestion},
		"Next Order why": {"next_order_why", typeText, fromQuestion}, "Rank": {"rank", typeInteger, fromResult},
	}
	for col, w := range want {
		if f := by[col]; f.Key != w[0] || f.Type != w[1] || f.From != w[2] || !f.On {
			t.Errorf("%s = %+v, want %v", col, f, w)
		}
	}
	if s := by["Person"].Suggestion; s == nil || s.Kind != "repeats" || s.Column != "sales_person_name" {
		t.Errorf("Person suggestion %+v", s)
	}
	if s := by["sales_person_name"].Suggestion; s != nil {
		t.Errorf("sales_person_name suggests %+v", s)
	}
	if !by["Next Order"].Main {
		t.Error("Next Order isn't the main answer")
	}
	// Turned off, Person's suggestion is settled; the rows don't carry it.
	fs = buildFields(st, header, sample, []store.SolutionAPIField{{Column: "Person", Off: true}}, st.Result.Main)
	if fs[0].On || fs[0].Suggestion != nil {
		t.Errorf("Person after turning it off %+v", fs[0])
	}
	b, _ := json.Marshal(apiRow(apiFields(fs), sample[0]))
	if got := string(b); got != `{"day":"2026-12-22","stop":1,"sales_person_id":"76b1","sales_person_name":"AMIRUDIN","customer_id":"4bad","rank":1,"next_order":77.56,"next_order_amount":96170512,"next_order_why":"0 orders in the last 30 days.","will_order":"yes"}` {
		t.Errorf("row %s", got)
	}
}

func TestTypedValue(t *testing.T) {
	for _, c := range []struct {
		v, typ string
		want   any
	}{
		{"", typeText, nil}, {"  ", typeInteger, nil}, {"12", typeInteger, "12"}, {"oops", typeNumber, "oops"},
		{"Yes", typeBoolean, true}, {"tidak", typeBoolean, false}, {"0", typeBoolean, false}, {"maybe", typeBoolean, "maybe"},
	} {
		got := typedValue(c.v, c.typ)
		if n, ok := got.(json.Number); ok {
			got = n.String()
		}
		if got != c.want {
			t.Errorf("typedValue(%q, %s) = %v, want %v", c.v, c.typ, got, c.want)
		}
	}
	if k := snakeKey("Next Order likely why"); k != "next_order_likely_why" {
		t.Error(k)
	}
	if k := snakeKey("2nd  Visit %"); k != "f_2nd_visit" {
		t.Error(k)
	}
}
