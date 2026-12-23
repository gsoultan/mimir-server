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
	"os"
	"time"

	"github.com/gsoultan/storm/v2"
	"github.com/gsoultan/storm/v2/runtime"

	"github.com/gsoultan/mimir-server/internal/store/db/dataset"
	"github.com/gsoultan/mimir-server/internal/store/db/examplefile"
	"github.com/gsoultan/mimir-server/internal/store/db/model"
	"github.com/gsoultan/mimir-server/internal/store/db/trainingjob"
	"github.com/gsoultan/mimir-server/internal/store/tables"
)

// FileUse says how a newer file's rows join a model's examples. It is the
// column's own type, declared with the schema.
type FileUse = tables.FileUse

const (
	FileAsk     = tables.FileAsk
	FileReplace = tables.FileReplace
	FileAdd     = tables.FileAdd
)

// MaxRenewEvery bounds how far apart newer files may be expected: a year.
const MaxRenewEvery = 366 * 24 * time.Hour

// Renewal is when newer files of a model's examples are expected.
type Renewal struct {
	// Every is how often a newer file comes; 0 expects none.
	Every time.Duration
	// Use is how a file sent without saying uses its rows; FileAsk means
	// replace for a file sent by an app, and asking in the console.
	Use FileUse
	// WarnedFor is the due time the last "file is late" was sent for.
	WarnedFor time.Time
}

// ExampleFile is a newer version of the file a model learned from.
type ExampleFile struct {
	ID         string
	ModelID    string
	DatasetID  string
	JobID      string
	FileName   string
	SHA256     string
	Use        FileUse
	Rows       int64
	AddedRows  int64
	Duplicates int64
	CreatedBy  string
	Created    time.Time
}

func fromExampleFile(r examplefile.Row) ExampleFile {
	return ExampleFile{
		ID: r.ID, ModelID: r.ModelID, DatasetID: r.DatasetID, JobID: r.JobID, FileName: r.FileName,
		SHA256: r.Sha256, Use: FileUse(r.Use), Rows: r.Rows, AddedRows: r.AddedRows,
		Duplicates: r.Duplicates, CreatedBy: r.CreatedBy, Created: r.CreateTime.UTC(),
	}
}

// AddExampleFile records a newer file a model learns from.
func (s *Store) AddExampleFile(ctx context.Context, f ExampleFile) (ExampleFile, error) {
	id, err := newID()
	if err != nil {
		return ExampleFile{}, err
	}
	f.ID, f.Created = id, now()
	n := examplefile.Create()
	n.SetID(f.ID)
	n.SetCreateTime(f.Created)
	n.SetModelID(f.ModelID)
	n.SetDatasetID(f.DatasetID)
	n.SetJobID(f.JobID)
	n.SetFileName(f.FileName)
	n.SetSha256(f.SHA256)
	n.SetUse(int32(f.Use))
	n.SetRows(f.Rows)
	n.SetAddedRows(f.AddedRows)
	n.SetDuplicates(f.Duplicates)
	n.SetCreatedBy(f.CreatedBy)
	if _, err := n.Insert(ctx, s.ex); err != nil {
		if errors.Is(err, runtime.ErrForeignKeyViolation) {
			return ExampleFile{}, ErrNotFound
		}
		return ExampleFile{}, fmt.Errorf("store: add example file: %w", err)
	}
	return f, nil
}

// ExampleFiles returns the newer files a model learned from, newest
// first, up to limit.
func (s *Store) ExampleFiles(ctx context.Context, modelID string, limit int64) ([]ExampleFile, error) {
	rows, err := examplefile.New().
		Where(examplefile.ModelID.Eq(modelID)).
		Order(examplefile.CreateTime.Desc(), examplefile.ID.Desc()).
		Limit(limit).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: example files: %w", err)
	}
	out := make([]ExampleFile, 0, len(rows))
	for _, r := range rows {
		out = append(out, fromExampleFile(r))
	}
	return out, nil
}

// ExampleFileOf returns the newer file job learns from, if it learns from
// one.
func (s *Store) ExampleFileOf(ctx context.Context, modelID, jobID string) (ExampleFile, bool, error) {
	if modelID == "" || jobID == "" {
		return ExampleFile{}, false, nil
	}
	r, ok, err := examplefile.New().
		Where(examplefile.ModelID.Eq(modelID), examplefile.JobID.Eq(jobID)).
		One(ctx, s.ex)
	if err != nil || !ok {
		return ExampleFile{}, false, err
	}
	return fromExampleFile(r), true, nil
}

// SetRenewal sets when newer files of a model's examples are expected
// and how a file sent without saying uses its rows. A new interval starts
// counting afresh, so a late file is reported again only once it is late
// by the new one.
func (s *Store) SetRenewal(ctx context.Context, modelID string, every time.Duration, use FileUse) (Model, error) {
	defer s.models.forget()
	u := model.MutateKey(modelID)
	u.SetRenewEverySeconds(int64(every / time.Second))
	u.SetRenewUse(int32(use))
	u.SetRenewWarnedForNull()
	if err := u.Update(ctx, s.ex); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return Model{}, ErrNotFound
		}
		return Model{}, fmt.Errorf("store: set renewal: %w", err)
	}
	return s.Get(ctx, modelID)
}

// RenewingModels returns the models that expect newer files, in every
// team.
func (s *Store) RenewingModels(ctx context.Context) ([]Model, error) {
	rows, err := model.New().Where(model.RenewEverySeconds.Gt(0)).Order(model.ID.Asc()).Limit(10000).All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: renewing models: %w", err)
	}
	out := make([]Model, 0, len(rows))
	for _, r := range rows {
		out = append(out, fromModel(r))
	}
	return out, nil
}

// ClaimRenewWarning records that a model's file due at due is late,
// reporting false when that was already recorded, here or by another
// server, so each late file is announced once.
func (s *Store) ClaimRenewWarning(ctx context.Context, modelID string, due time.Time) (bool, error) {
	defer s.models.forget()
	claimed := false
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		r, ok, err := model.New().Where(model.ID.Eq(modelID)).ForUpdate().One(ctx, ex)
		if err != nil || !ok {
			return err
		}
		if r.RenewWarnedFor.Valid && !r.RenewWarnedFor.V.Before(due) {
			return nil
		}
		u := model.Mutate(r)
		u.SetRenewWarnedFor(due)
		if err := u.Update(ctx, ex); err != nil {
			return err
		}
		claimed = true
		return nil
	})
	if err != nil {
		return false, fmt.Errorf("store: claim renew warning: %w", err)
	}
	return claimed, nil
}

// JobsUsingDataset returns the jobs that learn or learned from a dataset.
func (s *Store) JobsUsingDataset(ctx context.Context, datasetID string) ([]Job, error) {
	rows, err := trainingjob.New().Where(trainingjob.DatasetID.Eq(datasetID)).Limit(10000).All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: jobs using dataset: %w", err)
	}
	return jobs(rows), nil
}

// PassesOf returns the jobs that continue from a model, newest first.
func (s *Store) PassesOf(ctx context.Context, modelID string) ([]Job, error) {
	rows, err := trainingjob.New().
		Where(trainingjob.BaseModelID.Eq(modelID)).
		Order(trainingjob.CreateTime.Desc(), trainingjob.ID.Desc()).
		Limit(100).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: passes of model: %w", err)
	}
	return jobs(rows), nil
}

// CancelQueued cancels a job that is still waiting in the queue, with a
// note saying why, and reports whether it was: one that has started
// carries on.
func (s *Store) CancelQueued(ctx context.Context, id, note string) (bool, error) {
	cancelled := false
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		r, ok, err := trainingjob.New().
			Where(trainingjob.ID.Eq(id), trainingjob.Status.Eq(int32(JobQueued))).
			ForUpdate().One(ctx, ex)
		if err != nil || !ok {
			return err
		}
		m := trainingjob.Mutate(r)
		m.SetStatus(int32(JobCancelled))
		m.SetNote(note)
		m.SetEndTime(now())
		if err := m.Update(ctx, ex); err != nil {
			return err
		}
		cancelled = true
		return nil
	})
	if err != nil {
		return false, fmt.Errorf("store: cancel queued job: %w", err)
	}
	return cancelled, nil
}

// RenewDataset replaces an uploaded dataset's rows with those of a newer
// file. Unlike RefreshDataset it leaves the refresh time alone: nothing
// was fetched.
func (s *Store) RenewDataset(ctx context.Context, d Dataset, file []byte) (Dataset, error) {
	if err := writeFileAtomic(s.datasetFile(d), file); err != nil {
		return Dataset{}, fmt.Errorf("store: write dataset: %w", err)
	}
	d.SizeBytes = int64(len(file))
	m := dataset.MutateKey(d.ID)
	m.SetRows(d.Rows)
	m.SetFeatures(strs(d.Features))
	m.SetLabels(strs(d.Labels))
	m.SetInputShape(int64s(d.InputShape))
	m.SetSizeBytes(d.SizeBytes)
	m.SetColumns(doc(d.Columns))
	m.SetNumberTarget(d.NumberTarget)
	m.SetSkipped(d.Skipped)
	m.SetFixes(doc(d.Fixes))
	if err := m.Update(ctx, s.ex); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return Dataset{}, ErrNotFound
		}
		return Dataset{}, fmt.Errorf("store: renew dataset: %w", err)
	}
	return d, nil
}

// DatasetFile returns a dataset's stored file: its CSV, or its ZIP of
// photos or sounds.
func (s *Store) DatasetFile(d Dataset) ([]byte, error) {
	b, err := os.ReadFile(s.datasetFile(d))
	if err != nil {
		return nil, fmt.Errorf("store: read dataset: %w", err)
	}
	return b, nil
}
