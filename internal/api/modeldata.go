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
	"strings"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/conns"
	"github.com/gsoultan/mimir-server/internal/store"
)

// ListModelData lists the database tables the caller's models were taught
// from, newest first and one entry for each query, so a new model can
// start from the same rows. Only queries on a saved database connection
// are listed: typed-in connections and uploads can't be read again
// without being brought again. People who can't query a database get an
// empty list.
func (s *Service) ListModelData(ctx context.Context, _ *connect.Request[mimirv1.ListModelDataRequest]) (*connect.Response[mimirv1.ListModelDataResponse], error) {
	p, _ := auth.From(ctx)
	res := &mimirv1.ListModelDataResponse{}
	if !p.Can(auth.DatabaseQuery) {
		return connect.NewResponse(res), nil
	}
	team := p.Team()
	models, err := s.store.List(ctx, team)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	cs, err := s.store.ListConnections(ctx, team)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	saved := map[string]store.Connection{}
	for _, c := range cs {
		if conns.Database(c.Kind) {
			saved[c.ID] = c
		}
	}
	if len(saved) == 0 {
		return connect.NewResponse(res), nil
	}
	jobs, err := s.store.ListJobs(ctx, team)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	datasetOf := map[string]string{} // job id → dataset id
	for _, j := range jobs {
		datasetOf[j.ID] = j.DatasetID
	}
	ds, err := s.store.ListDatasets(ctx, team)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	datasets := map[string]store.Dataset{}
	for _, d := range ds {
		datasets[d.ID] = d
	}
	fcs, err := s.store.ListVisitForecasts(ctx, team)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	// A model a forecast or a history teaches reads the forecast's raw
	// records, not the examples made from them.
	forecastOf := map[string]store.VisitForecast{}
	for _, fc := range fcs {
		for _, id := range []string{fc.ChanceModelID, fc.AmountModelID} {
			if id != "" {
				forecastOf[id] = fc
			}
		}
	}

	seen := map[string]bool{}
	for _, m := range models { // newest first
		if !p.Access.Allows(m.ID) {
			continue
		}
		var d *mimirv1.ModelData
		if fc, ok := forecastOf[m.ID]; ok {
			d = forecastData(fc)
		} else if ds, ok := datasets[datasetOf[m.JobID]]; ok && m.JobID != "" {
			d = datasetData(ds)
		}
		if d == nil {
			continue
		}
		c, ok := saved[d.ConnectionId]
		if !ok || strings.TrimSpace(d.Query) == "" {
			continue
		}
		key := d.ConnectionId + "\x00" + strings.TrimSpace(d.Query)
		if seen[key] {
			continue
		}
		seen[key] = true
		d.ModelId, d.ModelName = m.ID, m.Name
		d.ConnectionName, d.ConnectionKind = c.Name, c.Kind
		d.CreateTime = timestamppb.New(m.Created)
		res.Data = append(res.Data, d)
	}
	return connect.NewResponse(res), nil
}

// datasetData is where a table dataset's rows came from, or nil when they
// weren't read from a saved database connection.
func datasetData(d store.Dataset) *mimirv1.ModelData {
	if d.Kind != store.DatasetTable || d.ConnectionID == "" || d.Query == "" {
		return nil
	}
	return &mimirv1.ModelData{ConnectionId: d.ConnectionID, Query: d.Query, Answer: d.Target}
}

// forecastData is where a forecast's or a history's main records came
// from, or nil when they were uploaded.
func forecastData(fc store.VisitForecast) *mimirv1.ModelData {
	if fc.Upload() || fc.ConnectionID == "" {
		return nil
	}
	if fc.FromHistory() {
		spec := specOf(fc)
		if len(spec.Logs) == 0 {
			return nil
		}
		l := spec.Logs[0]
		return &mimirv1.ModelData{ConnectionId: fc.ConnectionID, Query: l.Query, Who: l.Who, Also: l.Also, When: l.When}
	}
	return &mimirv1.ModelData{ConnectionId: fc.ConnectionID, Query: fc.OrdersQuery}
}
