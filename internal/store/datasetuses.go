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

package store

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"strings"

	"github.com/gsoultan/storm/v2"
	"github.com/gsoultan/storm/v2/runtime"

	"github.com/gsoultan/mimir-server/internal/store/db/benchmark"
	"github.com/gsoultan/mimir-server/internal/store/db/dataset"
	"github.com/gsoultan/mimir-server/internal/store/db/model"
	"github.com/gsoultan/mimir-server/internal/store/db/scoring"
	"github.com/gsoultan/mimir-server/internal/store/db/solution"
	"github.com/gsoultan/mimir-server/internal/store/db/trainingjob"
	"github.com/gsoultan/mimir-server/internal/store/db/visitforecast"
	"github.com/gsoultan/mimir-server/internal/store/db/visitplan"
)

// ForecastTaught starts the description of each training run an order
// forecast starts; the forecast's name and a full stop follow.
const ForecastTaught = "Taught by the visit forecast "

// Where a dataset came from, as DatasetUsage.Origin says. The last two
// are tables mimir made itself rather than ones people brought.
const (
	OriginUpload    = "upload"
	OriginQuery     = "query"
	OriginStorage   = "storage"
	OriginMadeUp    = "made_up"
	OriginBuiltIn   = "built_in"
	OriginForecast  = "forecast"
	OriginModelCopy = "model_copy"
	// OriginHistory is the examples of a model from a history, which can
	// be built again from it: a dataset people pick like their own.
	OriginHistory = "history"
)

// DatasetUse is something that reads a dataset. Kind is "training_run",
// "model", "solution", "scoring", "visit_plan", "visit_forecast" or
// "benchmark". Busy marks a run that is waiting or running, and an order
// forecast's latest teaching: deleting a dataset never takes those.
type DatasetUse struct {
	DatasetID string
	Kind      string
	ID        string
	Name      string
	Busy      bool
}

// DatasetUsage is what reads a team's datasets, and where each came from.
type DatasetUsage struct {
	Uses []DatasetUse
	// Origin is each dataset's origin, by id, for those its uses decide:
	// OriginForecast and OriginModelCopy. The rest follow from the
	// dataset itself (see Dataset.Origin).
	Origin map[string]string
}

// Origin says where a dataset came from, given what its uses say.
func (d Dataset) Origin(u DatasetUsage) string {
	if d.FromHistory() {
		return OriginHistory
	}
	if o := u.Origin[d.ID]; o != "" {
		return o
	}
	switch {
	case d.MadeFrom != "":
		return OriginMadeUp
	case d.Driver == "s3":
		return OriginStorage
	case d.Driver != "":
		return OriginQuery
	case d.Kind == DatasetMNIST:
		return OriginBuiltIn
	}
	return OriginUpload
}

// DatasetUses returns what reads a team's datasets: training runs and the
// models they made, solutions, scorings, visit plans, order forecasts and
// benchmarks. A datasetID narrows it to that one dataset.
func (s *Store) DatasetUses(ctx context.Context, teamID, datasetID string) (DatasetUsage, error) {
	out := DatasetUsage{Origin: map[string]string{}}
	add := func(u DatasetUse) {
		if datasetID == "" || u.DatasetID == datasetID {
			out.Uses = append(out.Uses, u)
		}
	}

	runs, err := trainingjob.New().
		Where(trainingjob.TeamID.Eq(teamID)).
		WhereIf(datasetID != "", trainingjob.DatasetID.Eq(datasetID)).
		Order(trainingjob.CreateTime.Desc(), trainingjob.ID.Desc()).
		Limit(10000).
		All(ctx, s.ex, nil)
	if err != nil {
		return out, fmt.Errorf("store: dataset uses: runs: %w", err)
	}
	forecasts, err := visitforecast.New().Where(visitforecast.TeamID.Eq(teamID)).Limit(1000).All(ctx, s.ex, nil)
	if err != nil {
		return out, fmt.Errorf("store: dataset uses: forecasts: %w", err)
	}
	latest := map[string]bool{} // the runs of each forecast's latest teaching
	byName := map[string]visitforecast.Row{}
	for _, f := range forecasts {
		latest[f.ChanceJobID], latest[f.AmountJobID] = true, true
		byName[f.Name] = f
	}
	models, err := model.New().Where(model.TeamID.Eq(teamID)).Limit(10000).All(ctx, s.ex, nil)
	if err != nil {
		return out, fmt.Errorf("store: dataset uses: models: %w", err)
	}
	modelName := map[string]string{}
	for _, m := range models {
		modelName[m.ID] = m.Name
	}

	// A dataset whose every run continues a model is that model's own
	// copy of examples another model or run shared.
	firstRun := map[string]bool{}
	hasRun := map[string]bool{}
	seenModel := map[[2]string]bool{}
	seenForecast := map[[2]string]bool{}
	for _, r := range runs {
		d := r.DatasetID
		hasRun[d] = true
		if r.BaseModelID == "" {
			firstRun[d] = true
		}
		busy := JobStatus(r.Status) == JobQueued || JobStatus(r.Status) == JobRunning || latest[r.ID]
		// A study's runs go with the run they study, so only that one is
		// listed; a busy one still holds the dataset.
		if r.StudyOf == "" {
			add(DatasetUse{DatasetID: d, Kind: "training_run", ID: r.ID, Name: r.Name, Busy: busy})
		}
		if name, ok := modelName[r.ModelID]; ok && !seenModel[[2]string{d, r.ModelID}] {
			seenModel[[2]string{d, r.ModelID}] = true
			add(DatasetUse{DatasetID: d, Kind: "model", ID: r.ModelID, Name: name})
		}
		if rest, ok := strings.CutPrefix(r.Description, ForecastTaught); ok {
			out.Origin[d] = OriginForecast
			if f, ok := byName[strings.TrimSuffix(rest, ".")]; ok && !seenForecast[[2]string{d, f.ID}] {
				seenForecast[[2]string{d, f.ID}] = true
				add(DatasetUse{DatasetID: d, Kind: "visit_forecast", ID: f.ID, Name: f.Name, Busy: latest[r.ID]})
			}
		}
	}
	for d := range hasRun {
		if !firstRun[d] && out.Origin[d] == "" {
			out.Origin[d] = OriginModelCopy
		}
	}

	sols, err := solution.New().
		Where(solution.TeamID.Eq(teamID), solution.DatasetID.NotEq("")).
		WhereIf(datasetID != "", solution.DatasetID.Eq(datasetID)).
		Limit(1000).All(ctx, s.ex, nil)
	if err != nil {
		return out, fmt.Errorf("store: dataset uses: solutions: %w", err)
	}
	for _, r := range sols {
		add(DatasetUse{DatasetID: r.DatasetID, Kind: "solution", ID: r.ID, Name: r.Name})
	}
	scs, err := scoring.New().
		Where(scoring.TeamID.Eq(teamID), scoring.DatasetID.NotEq("")).
		WhereIf(datasetID != "", scoring.DatasetID.Eq(datasetID)).
		Limit(1000).All(ctx, s.ex, nil)
	if err != nil {
		return out, fmt.Errorf("store: dataset uses: scorings: %w", err)
	}
	for _, r := range scs {
		add(DatasetUse{DatasetID: r.DatasetID, Kind: "scoring", ID: r.ID, Name: r.Name})
	}
	vps, err := visitplan.New().
		Where(visitplan.TeamID.Eq(teamID), visitplan.DatasetID.NotEq("")).
		WhereIf(datasetID != "", visitplan.DatasetID.Eq(datasetID)).
		Limit(1000).All(ctx, s.ex, nil)
	if err != nil {
		return out, fmt.Errorf("store: dataset uses: visit plans: %w", err)
	}
	for _, r := range vps {
		add(DatasetUse{DatasetID: r.DatasetID, Kind: "visit_plan", ID: r.ID, Name: r.Name})
	}
	bms, err := benchmark.New().
		Where(benchmark.TeamID.Eq(teamID), benchmark.DatasetID.NotEq("")).
		WhereIf(datasetID != "", benchmark.DatasetID.Eq(datasetID)).
		Limit(1000).All(ctx, s.ex, nil)
	if err != nil {
		return out, fmt.Errorf("store: dataset uses: benchmarks: %w", err)
	}
	for _, r := range bms {
		add(DatasetUse{DatasetID: r.DatasetID, Kind: "benchmark", ID: r.ID, Name: r.Name})
	}
	return out, nil
}

// DeleteDatasetAndRuns deletes the training runs that learned from a
// dataset, then the dataset; the models they made stay. Runs that are
// waiting or running, or that an order forecast's latest teaching
// started, are kept, and so is the dataset then: it returns
// ErrDatasetInUse. All of it happens at once or not at all.
func (s *Store) DeleteDatasetAndRuns(ctx context.Context, id string) (runs int, err error) {
	var dirs []string
	err = storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		rows, err := trainingjob.New().Where(trainingjob.DatasetID.Eq(id)).ForUpdate().Limit(10000).All(ctx, ex, nil)
		if err != nil {
			return err
		}
		ids := make([]string, 0, len(rows))
		for _, r := range rows {
			if st := JobStatus(r.Status); st == JobQueued || st == JobRunning {
				return ErrDatasetInUse
			}
			ids = append(ids, r.ID)
		}
		if len(ids) > 0 {
			busy, err := visitforecast.New().Where(visitforecast.ChanceJobID.In(ids...)).Exists(ctx, ex)
			if err == nil && !busy {
				busy, err = visitforecast.New().Where(visitforecast.AmountJobID.In(ids...)).Exists(ctx, ex)
			}
			if err != nil {
				return err
			}
			if busy {
				return ErrDatasetInUse
			}
		}
		for _, r := range rows {
			if r.StudyOf == "" {
				runs++
			}
			if err := trainingjob.Delete(ctx, ex, r.ID); err != nil && !errors.Is(err, runtime.ErrNoRow) {
				return err
			}
			dirs = append(dirs, s.JobDir(r.ID))
		}
		if err := dataset.Delete(ctx, ex, id); err != nil {
			if errors.Is(err, runtime.ErrNoRow) {
				return ErrNotFound
			}
			if errors.Is(err, runtime.ErrForeignKeyViolation) {
				return ErrDatasetInUse // a run arrived since
			}
			return err
		}
		return nil
	})
	if errors.Is(err, ErrDatasetInUse) || errors.Is(err, ErrNotFound) {
		return 0, err
	}
	if err != nil {
		return 0, fmt.Errorf("store: delete dataset and runs: %w", err)
	}
	for _, d := range dirs {
		os.RemoveAll(d)
	}
	for _, p := range []string{s.DatasetPath(id), s.archivePath(id)} {
		if err := os.Remove(p); err != nil && !errors.Is(err, fs.ErrNotExist) {
			return runs, err
		}
	}
	return runs, nil
}
