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
	"bytes"
	"context"
	"errors"
	"fmt"
	"strings"
	"time"

	"connectrpc.com/connect"

	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/history"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// A model from a history keeps its examples in one dataset of its own,
// named after it and built again from the history each time it learns,
// or when someone refreshes the dataset. Each run learns from a version
// of that dataset: the rows as they were when the run started, kept
// while a run still needs them. So the dataset can be picked like any
// other, and whatever reads it gets the newest rows.

// historyRows builds the examples of h as of today, as a dataset to save
// and its table. A history that gives no examples is an error for
// people.
func historyRows(h *history.History) (store.Dataset, []byte, error) {
	ex, err := h.Examples(forecast.Day(time.Now()))
	if err != nil {
		return store.Dataset{}, nil, errors.New(capital(strings.TrimPrefix(err.Error(), "history: ")) + ".")
	}
	d, err := describeExamples(ex.Table, h.Spec)
	if err != nil {
		return store.Dataset{}, nil, errors.New(capital(err.Error()) + ".")
	}
	return d, ex.Table, nil
}

// describeExamples reads the examples of a history into a dataset row,
// with the columns the model must not learn from marked as ids.
func describeExamples(table []byte, spec history.Spec) (store.Dataset, error) {
	t, err := training.ParseTable(bytes.NewReader(table), spec.AnswerColumn(), spec.Kinds(), spec.Known()...)
	if err != nil {
		return store.Dataset{}, badTable(err)
	}
	d := store.Dataset{Kind: store.DatasetTable}
	t.Describe(&d)
	return d, nil
}

// saveHistoryRows puts fresh examples (d, read from table) into fc's
// dataset, making it the first time, and returns that dataset.
func (s *Service) saveHistoryRows(ctx context.Context, fc store.VisitForecast, d store.Dataset, table []byte) (store.Dataset, error) {
	lead, ok, err := s.store.HistoryDataset(ctx, fc.ID)
	if err != nil {
		return store.Dataset{}, err
	}
	if ok {
		lead.Rows, lead.Features, lead.Labels, lead.InputShape = d.Rows, d.Features, d.Labels, d.InputShape
		lead.Target, lead.Columns, lead.NumberTarget, lead.Skipped = d.Target, d.Columns, d.NumberTarget, d.Skipped
		return s.store.RefreshDataset(ctx, lead, table)
	}
	d.Name, d.TeamID, d.ForecastID = trimName(fc.Name), fc.TeamID, fc.ID
	if lead, err = s.store.CreateDataset(ctx, d, table); err != nil {
		return store.Dataset{}, err
	}
	if err := s.adoptHistoryCopies(ctx, fc, lead); err != nil {
		s.log.WarnContext(ctx, "history model: earlier datasets", "forecast_id", fc.ID, "error", err)
	}
	return lead, nil
}

// adoptHistoryCopies makes the datasets fc saved before it had a
// dataset of its own, one each time it learned, versions of lead, and
// deletes those no run learns from any more.
func (s *Service) adoptHistoryCopies(ctx context.Context, fc store.VisitForecast, lead store.Dataset) error {
	jobs, err := s.store.ListJobs(ctx, fc.TeamID)
	if err != nil {
		return err
	}
	old := map[string]bool{}
	for _, j := range jobs {
		if j.Description == historyTaught && j.Name == fc.Name {
			old[j.DatasetID] = true
		}
	}
	ds, err := s.store.ListDatasets(ctx, fc.TeamID)
	if err != nil {
		return err
	}
	for _, d := range ds {
		if d.ID == lead.ID || d.VersionOf != "" || d.FromHistory() || d.FromQuery() || d.MadeFrom != "" || d.Kind != store.DatasetTable {
			continue
		}
		if old[d.ID] || savedByHistory(d.Name, fc.Name) {
			if err := s.store.SetDatasetVersionOf(ctx, d.ID, lead.ID); err != nil && !errors.Is(err, store.ErrNotFound) {
				return err
			}
		}
	}
	_, err = s.store.PruneDatasetVersions(ctx, lead.ID)
	return err
}

// savedByHistory reports whether name is what a model from a history
// named model called the examples it saved when it learned, before it
// had a dataset of its own: "<model>, 22 Dec 2026".
func savedByHistory(name, model string) bool {
	date, ok := strings.CutPrefix(name, model+", ")
	if !ok {
		return false
	}
	_, err := time.Parse("2 Jan 2006", date)
	return err == nil
}

// GroupHistoryDatasets gives each model from a history that has none a
// dataset of its own, from the examples it saved last, with the earlier
// ones as its versions. It runs once at start, for servers that taught
// such models before they kept one dataset each.
func (s *Service) GroupHistoryDatasets(ctx context.Context) {
	fcs, err := s.store.HistoryModels(ctx)
	if err != nil {
		if ctx.Err() == nil {
			s.log.ErrorContext(ctx, "history datasets", "error", err)
		}
		return
	}
	for _, fc := range fcs {
		if err := s.groupHistoryDatasets(ctx, fc); err != nil && ctx.Err() == nil {
			s.log.WarnContext(ctx, "history datasets", "forecast_id", fc.ID, "error", err)
		}
	}
}

func (s *Service) groupHistoryDatasets(ctx context.Context, fc store.VisitForecast) error {
	if _, ok, err := s.store.HistoryDataset(ctx, fc.ID); err != nil || ok {
		return err
	}
	// The newest run it taught, and the rows that run learned from.
	jobs, err := s.store.ListJobs(ctx, fc.TeamID)
	if err != nil {
		return err
	}
	var newest store.Dataset
	for _, j := range jobs {
		if j.Description != historyTaught || j.Name != fc.Name {
			continue
		}
		d, err := s.store.GetDataset(ctx, j.DatasetID)
		if errors.Is(err, store.ErrNotFound) {
			continue
		}
		if err != nil {
			return err
		}
		if d.Kind == store.DatasetTable && d.VersionOf == "" && (newest.ID == "" || d.Created.After(newest.Created)) {
			newest = d
		}
	}
	if newest.ID == "" {
		return nil // it never learned; its dataset comes when it does
	}
	b, err := s.store.ReadDataset(newest.ID)
	if err != nil {
		return err
	}
	lead := newest
	lead.ID, lead.Name, lead.ForecastID, lead.Refreshed = "", trimName(fc.Name), fc.ID, newest.Created
	if lead, err = s.store.CreateDataset(ctx, lead, b); err != nil {
		return err
	}
	return s.adoptHistoryCopies(ctx, fc, lead)
}

// refreshHistoryDataset builds a model from a history's dataset again
// from that history, without teaching the model.
func (s *Service) refreshHistoryDataset(ctx context.Context, d store.Dataset) (store.Dataset, error) {
	fc, err := s.store.GetVisitForecast(ctx, d.ForecastID)
	if errors.Is(err, store.ErrNotFound) {
		return store.Dataset{}, connect.NewError(connect.CodeFailedPrecondition, errors.New("The model these rows were built for is gone, so they can't be built again."))
	}
	if err != nil {
		return store.Dataset{}, s.internal(ctx, err)
	}
	h, _, why := s.modelHistory(ctx, fc)
	if why != "" {
		return store.Dataset{}, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
	}
	nd, table, err := historyRows(h)
	if err != nil {
		return store.Dataset{}, connect.NewError(connect.CodeFailedPrecondition, err)
	}
	out, err := s.saveHistoryRows(ctx, fc, nd, table)
	if err != nil {
		return store.Dataset{}, s.internal(ctx, err)
	}
	if out.ID != d.ID {
		return store.Dataset{}, s.internal(ctx, fmt.Errorf("history dataset: %s refreshed %s", d.ID, out.ID))
	}
	return out, nil
}
