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
	"testing"

	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
)

func TestAboutVisits(t *testing.T) {
	cols := func(names ...string) []schema.Column {
		var out []schema.Column
		for _, n := range names {
			out = append(out, schema.Column{Name: n})
		}
		return out
	}
	cases := []struct {
		name   string
		m      store.Model
		want   bool
	}{
		{"who to visit next", store.Model{Columns: cols("segment", "visit_window_days", "days_since_last_visit")}, true},
		{"will they buy again", store.Model{Columns: cols("days_since_last_order", "orders_last_year")}, false},
		{"chance within days", store.Model{Columns: cols("industry", "within_days")}, true},
		{"days until next order", store.Model{Columns: cols("segment", "avg_days_between_orders", "days_since_last_visit")}, true},
		{"plain numbers", store.Model{Features: []string{"Days_Since_Last_Visit", "x"}}, true},
		{"insurance premium", store.Model{Columns: cols("age", "bmi", "smoker", "region")}, false},
		{"insurance yes or no", store.Model{Columns: cols("age", "bmi", "smoker", "region")}, false},
		{"spend next year", store.Model{Columns: cols("orders_last_12m", "spend_last_12m", "days_since_last_order")}, false},
	}
	for _, c := range cases {
		if got := aboutVisits(c.m); got != c.want {
			t.Errorf("%s: aboutVisits = %v, want %v", c.name, got, c.want)
		}
	}
}
