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

	"github.com/gsoultan/mimir-server/internal/store"
)

// TestForecastData reads a forecast's main records back: the first log of
// a model from a history with its who and when, the orders of an order
// forecast, and nothing for uploads or typed-in connections.
func TestForecastData(t *testing.T) {
	spec := []byte(`{"logs":[{"name":"orders","who":"customer","when":"day","query":"SELECT * FROM orders"},{"name":"visits","who":"customer","when":"day","query":"SELECT * FROM visits"}],"question":{"kind":"yes_no","log":0,"ahead_days":30}}`)
	d := forecastData(store.VisitForecast{Driver: "postgres", ConnectionID: "c1", Spec: spec})
	if d == nil || d.GetConnectionId() != "c1" || d.GetQuery() != "SELECT * FROM orders" || d.GetWho() != "customer" || d.GetWhen() != "day" {
		t.Errorf("history = %v", d)
	}
	both := []byte(`{"logs":[{"name":"orders","who":"customer","also":["product"],"when":"day","query":"SELECT * FROM orders"}],"question":{"kind":"yes_no","log":0,"ahead_days":30}}`)
	if d := forecastData(store.VisitForecast{Driver: "postgres", ConnectionID: "c1", Spec: both}); d.GetWho() != "customer" || len(d.GetAlso()) != 1 || d.GetAlso()[0] != "product" {
		t.Errorf("history of several columns = %v", d)
	}
	d = forecastData(store.VisitForecast{Driver: "postgres", ConnectionID: "c1", OrdersQuery: "SELECT * FROM o"})
	if d == nil || d.GetQuery() != "SELECT * FROM o" || d.GetWho() != "" {
		t.Errorf("orders = %v", d)
	}
	if d := forecastData(store.VisitForecast{Spec: spec}); d != nil {
		t.Errorf("upload = %v, want none", d)
	}
	if d := forecastData(store.VisitForecast{Driver: "postgres", OrdersQuery: "SELECT 1"}); d != nil {
		t.Errorf("typed-in connection = %v, want none", d)
	}
}
