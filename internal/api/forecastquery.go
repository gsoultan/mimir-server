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
	"context"
	"encoding/json"
	"errors"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/history"
	"github.com/gsoultan/mimir-server/internal/store"
)

// The tables a forecast reads by a query, as ForecastQuery names them.
const (
	tableOrders  = "orders"
	tableVisits  = "visits"
	tablePromos  = "promos"
	tableDaysOff = "days_off"
	tableLog     = "log"
	tableDetails = "details"
)

// forecastQueries are the queries fc reads its tables by.
func forecastQueries(fc store.VisitForecast) []*mimirv1.ForecastQuery {
	if fc.Upload() {
		return nil
	}
	var out []*mimirv1.ForecastQuery
	if fc.FromHistory() {
		spec := specOf(fc)
		for i, l := range spec.Logs {
			if l.Query != "" {
				out = append(out, &mimirv1.ForecastQuery{Table: tableLog, Log: int32(i), Name: l.Name, Query: l.Query, Columns: historyColumns(spec, i)})
			}
		}
		if d := spec.Details; d != nil && d.Query != "" {
			out = append(out, &mimirv1.ForecastQuery{Table: tableDetails, Query: d.Query, Columns: historyColumns(spec, -1)})
		}
		return out
	}
	for _, q := range []*mimirv1.ForecastQuery{
		{Table: tableOrders, Query: fc.OrdersQuery, Columns: []string{"customer_id", "order_date", "amount"}},
		{Table: tableVisits, Query: fc.VisitsQuery, Columns: []string{"customer_id", "visit_date"}},
		{Table: tablePromos, Query: fc.PromosQuery, Columns: []string{"promo", "start_date", "end_date"}},
		{Table: tableDaysOff, Query: fc.DaysOffQuery, Columns: []string{"date"}},
	} {
		if q.Query != "" {
			out = append(out, q)
		}
	}
	return out
}

// historyColumns are the columns spec reads from log i, or from the
// details table when i is -1.
func historyColumns(spec history.Spec, i int) []string {
	var out []string
	add := func(names ...string) {
		for _, n := range names {
			if n != "" && !slices.Contains(out, n) {
				out = append(out, n)
			}
		}
	}
	for k := range spec.Who() {
		add(spec.WhoAt(i, k))
	}
	if i < 0 {
		add(spec.Details.Columns...)
		return out
	}
	cond := func(c *history.Cond) {
		if c != nil {
			add(c.Column)
		}
	}
	add(spec.Logs[i].When)
	for _, m := range spec.Measures {
		if m.Log == i {
			add(m.Column, m.From)
			cond(m.Where)
		}
	}
	for _, k := range spec.Keep {
		if k.Log == i {
			add(k.Column)
		}
	}
	if q := spec.Question; q.Log == i {
		add(q.Column)
		cond(q.Where)
	}
	return out
}

// withQuery is fc reading a table by query q instead; false when it
// doesn't read that table by a query.
func withQuery(fc store.VisitForecast, table string, log int, q string) (store.VisitForecast, bool) {
	if fc.Upload() {
		return fc, false
	}
	if fc.FromHistory() {
		spec := specOf(fc)
		switch {
		case table == tableLog && log >= 0 && log < len(spec.Logs) && spec.Logs[log].Query != "":
			spec.Logs[log].Query = q
			if log == 0 {
				fc.OrdersQuery = q // kept beside the spec, as when it was made
			}
		case table == tableDetails && spec.Details != nil && spec.Details.Query != "":
			spec.Details.Query = q
		default:
			return fc, false
		}
		fc.Spec, _ = json.Marshal(spec)
		return fc, true
	}
	at := map[string]*string{tableOrders: &fc.OrdersQuery, tableVisits: &fc.VisitsQuery, tablePromos: &fc.PromosQuery, tableDaysOff: &fc.DaysOffQuery}[table]
	if at == nil || *at == "" {
		return fc, false
	}
	*at = q
	return fc, true
}

// SetVisitForecastQuery puts right a query a forecast or a model from a
// history was taught by. The rows are read by the new query before
// anything is kept, so one that fails or gives too little changes nothing.
func (s *Service) SetVisitForecastQuery(ctx context.Context, req *connect.Request[mimirv1.SetVisitForecastQueryRequest]) (*connect.Response[mimirv1.SetVisitForecastQueryResponse], error) {
	p, _ := auth.From(ctx)
	msg := req.Msg
	if !p.Can(auth.ModelsWrite) {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("Only people who may change models can change this."))
	}
	fc, err := s.getVisitForecast(ctx, msg.GetId())
	if err != nil {
		return nil, err
	}
	q := strings.TrimSpace(msg.GetQuery())
	if q == "" {
		return nil, invalid("Give the new query.")
	}
	next, ok := withQuery(fc, msg.GetTable(), int(msg.GetLog()), q)
	if !ok {
		return nil, invalid("It doesn't read that table by a query, so there is no query to change.")
	}
	if st := s.forecastStatus(ctx, fc); st == store.JobQueued || st == store.JobRunning {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("It is being taught now; wait for that to finish."))
	}
	if msg.GetTeach() {
		if err := s.checkTrainingLimit(ctx, p); err != nil {
			if connect.CodeOf(err) == connect.CodeResourceExhausted {
				return nil, err
			}
			return nil, s.internal(ctx, err)
		}
	}
	var (
		found   []byte
		problem string
		teach   func() (store.VisitForecast, error)
	)
	if next.FromHistory() {
		h, f, why := s.modelHistory(ctx, next)
		if why != "" {
			return nil, invalid("%s", why)
		}
		found, _ = json.Marshal(f)
		if problem = f.Problem; problem == "" {
			if _, err := h.Examples(forecast.Day(time.Now())); err != nil {
				problem = capital(strings.TrimPrefix(err.Error(), "history: ")) + "."
			}
		}
		teach = func() (store.VisitForecast, error) { return s.teachHistory(ctx, next, h, p.Actor()) }
	} else {
		h, why := s.forecastHistory(ctx, next)
		if why != "" {
			return nil, invalid("%s", why)
		}
		f := forecastFindings{Findings: h.Find(forecast.Day(time.Now()))}
		found, _ = json.Marshal(f)
		if problem = f.Problem; problem == "" {
			if _, err := h.Examples(forecast.Day(time.Now()), f.OrderDelay); err != nil {
				problem = capital(err.Error()) + "."
			}
		}
		teach = func() (store.VisitForecast, error) { return s.teachForecast(ctx, next, h, p.Actor()) }
	}
	if problem != "" {
		return nil, invalid("Nothing was changed, because the new query's rows can't be learned from. %s", problem)
	}
	if err := s.store.SetVisitForecastQueries(ctx, next, found); err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "visit_forecast.query", fc.Name, "reads the "+strings.ReplaceAll(msg.GetTable(), "_", " ")+" by a new query")
	if msg.GetTeach() {
		if next, err = teach(); err != nil {
			return nil, err
		}
	} else if next, err = s.store.GetVisitForecast(ctx, fc.ID); err != nil {
		return nil, s.internal(ctx, err)
	}
	return connect.NewResponse(&mimirv1.SetVisitForecastQueryResponse{Forecast: s.visitForecastProto(ctx, next)}), nil
}
