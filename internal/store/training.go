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
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"time"

	"github.com/gsoultan/storm/v2"
	"github.com/gsoultan/storm/v2/runtime"

	"github.com/gsoultan/mimir-server/internal/cleanup"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store/db/dataset"
	"github.com/gsoultan/mimir-server/internal/store/db/trainingjob"
	"github.com/gsoultan/mimir-server/internal/store/tables"
)

// DatasetKind says where a dataset's examples come from. It is the
// column's own type, declared with the schema.
type DatasetKind = tables.DatasetKind

const (
	DatasetTable      = tables.DatasetTable      // a CSV someone uploaded
	DatasetMNIST      = tables.DatasetMNIST      // the built-in handwritten digits
	DatasetPhotos     = tables.DatasetPhotos     // a ZIP of photos, one folder per answer
	DatasetPhotoTable = tables.DatasetPhotoTable // a ZIP of a data.csv and the photos it names
	DatasetText       = tables.DatasetText       // writing a language model learns from
	DatasetSounds     = tables.DatasetSounds     // a ZIP of WAV sounds, one folder per answer
	DatasetBoxes      = tables.DatasetBoxes      // a ZIP of photos and the boxes around the things in them
)

// Dataset is a set of examples models learn from.
type Dataset struct {
	ID         string
	Name       string
	Kind       DatasetKind
	Rows       int64
	Features   []string
	Labels     []string
	InputShape []int
	Target     string
	SizeBytes  int64
	Created    time.Time
	// Driver, DSN and Query are set when the rows come from a database.
	// For S3-compatible storage, Driver is "s3", DSN the bucket connection
	// and Query the path in the bucket. DSN is a secret and never leaves
	// the server.
	Driver string
	DSN    string
	// ConnectionID is the saved connection Driver and DSN came from;
	// "" when they were typed in.
	ConnectionID string
	Query        string
	Refreshed    time.Time // when the query last ran; zero for uploads
	TeamID       string
	// Columns are the input columns and their kinds, as first found;
	// empty when every column is a number.
	Columns []schema.Column
	// NumberTarget says every answer is a number.
	NumberTarget bool
	// Skipped counts rows left out: no answer, or a missing photo.
	Skipped int64
	// MadeFrom is the dataset these rows were made up like, by id; "" for
	// real rows.
	MadeFrom string
	// VersionOf is the dataset these rows are an earlier read of: the
	// rows a training run learned from, kept when that dataset was read
	// again. "" for a dataset of its own.
	VersionOf string
	// ForecastID is the model from a history whose examples the dataset
	// holds, so they can be built again; "" for everything else.
	ForecastID string
	// Sample says how the rows were picked when a query gave more than a
	// model learns from at once; nil when every row was kept.
	Sample *DatasetSample
	// Fixes are the fixes people picked for the rows, in order. They are
	// made again each time the rows are read anew; the rows as they came
	// are kept beside them (see ReadRawDataset), so a fix can be taken
	// back.
	Fixes []cleanup.Fix
}

// DatasetSample says which rows of a big query a dataset keeps.
type DatasetSample struct {
	// Method is how they were picked: "random", "stratified" (at random
	// within each answer), "whole" (every row of ids picked at random) or
	// "recent" (every id, its most recent rows).
	Method string `json:"method"`
	// Seen counts the rows the query gave, Kept those kept.
	Seen int64 `json:"seen"`
	Kept int64 `json:"kept"`
	// Groups estimates the different ids (Who) and GroupsKept those kept,
	// for "whole"; From is the earliest day kept, for "recent".
	Groups     int64  `json:"groups,omitempty"`
	GroupsKept int64  `json:"groups_kept,omitempty"`
	Who        string `json:"who,omitempty"`
	Answer     string `json:"answer,omitempty"`
	From       string `json:"from,omitempty"`
	// Capped says the query gave more rows than are even read.
	Capped bool `json:"capped,omitempty"`
}

// sampleDoc keeps a dataset's sample in its jsonb column; nil is {}.
func sampleDoc(s *DatasetSample) runtime.JSON {
	if s == nil {
		return runtime.JSON("{}")
	}
	b, _ := json.Marshal(s) // plain fields only, so it can't fail
	return b
}

// sampleOf reads a dataset's sample back; {} is nil.
func sampleOf(j runtime.JSON) *DatasetSample {
	var s DatasetSample
	if err := j.Unmarshal(&s); err != nil || s.Method == "" {
		return nil
	}
	return &s
}

// FromHistory reports whether the dataset's rows are the examples of a
// model from a history. Unless it is a version, they can be built again
// from it.
func (d Dataset) FromHistory() bool { return d.ForecastID != "" }

// FromQuery reports whether the dataset's rows come from a database or
// from storage, so they can be fetched again.
func (d Dataset) FromQuery() bool { return d.Driver != "" }

// JobStatus is where a training job is in its life. It is the column's
// own type, declared with the schema.
type JobStatus = tables.JobStatus

const (
	JobQueued    = tables.JobQueued
	JobRunning   = tables.JobRunning
	JobSucceeded = tables.JobSucceeded
	JobFailed    = tables.JobFailed
	JobCancelled = tables.JobCancelled
)

// Settings are a job's training knobs.
type Settings struct {
	// Budget, when above 0, is the memory in bytes a run here may use: a
	// table that needs more is narrowed to the rows that fit. It is set as
	// the run starts here, and never kept.
	Budget       int64
	Epochs       int
	BatchSize    int
	LearningRate float64
	HoldOut      float64
	// Layers is a designed table model's shape, as arch.FormatLayers
	// writes it; "" is the usual shape.
	Layers string
	// Balance makes up extra rows of each rare answer of a table, between
	// real rows with that answer (SMOTE), until each answer has as many
	// rows to learn from as the most common one. The rows kept aside for
	// scoring stay real.
	Balance bool
	// LearnAll teaches the model once more after it is scored, on every
	// row, the ones kept aside for scoring too, so the model it makes
	// learned from all of them. Its scores are still the ones on the rows
	// kept aside, from before.
	LearnAll bool
	// Rules keep a boosted-tree model's answer going one way as a number
	// column rises, as arch.FormatRules writes them; "" is none.
	Rules string
	// Also names more number columns a model learns to answer beside the
	// dataset's answer column, one per line; "" is none.
	Also string
	// Groups, from 2 to 8, is how many groups a grouping makes, in place
	// of the number that fits best; 0 picks the best.
	Groups int
	// Workers, from 1 to 16, is how many workers the run is split
	// between, in place of the server's setting (Runner.GroupWorkers); 0
	// follows the setting. 2 or more splits it even on a table smaller
	// than splitting usually waits for.
	Workers int
	// DaysOff are the days nobody works, such as holidays, past and
	// coming, that a forecast over time learns around; nil is none.
	DaysOff []DayOff
	// Study teaches the run's model again on parts of its examples
	// instead of making a model (see training.study); set for a study
	// run, one whose StudyOf names the run it studies.
	Study bool
}

// Epoch is how one pass over the examples went.
type Epoch struct {
	Epoch    int     `json:"epoch"`
	Loss     float64 `json:"loss"`
	Accuracy float64 `json:"accuracy"`
	ValLoss  float64 `json:"val_loss"`
	Millis   int64   `json:"millis"`
	// MAE is how far a number model's answers are off on average.
	MAE float64 `json:"mae,omitempty"`
}

// Job is one training run.
type Job struct {
	ID            string
	Name          string
	Description   string
	Architecture  string
	DatasetID     string
	Settings      Settings
	Status        JobStatus
	Error         string
	Epoch         int
	Step          int
	StepsPerEpoch int
	History       []Epoch
	ModelID       string
	Worker        string // the worker that ran it, or "" for this server
	// RepeatSeconds > 0 means the job keeps learning: when NextRun comes,
	// a new pass fetches the examples again and continues from the model.
	RepeatSeconds int64
	NextRun       time.Time
	ParentID      string // the first job of the chain, for later passes
	BaseModelID   string // the model a pass continued from
	// StartFrom is a model a new job starts from: it keeps what that model
	// learned and learns its own answers on top, as a new model.
	StartFrom string
	// Fresh makes a pass that continues a model (BaseModelID) learn from
	// scratch, for when the examples it learned from were wrong.
	Fresh bool
	// ForecastID is the order forecast or model from orders that started
	// the run; "" for any other run.
	ForecastID string
	// StudyOf, when set, makes the job a study of that run: it teaches
	// the run's model again on parts of its examples and makes no model.
	StudyOf   string
	Note      string // what a pass did with its result
	CreatedBy string
	Created   time.Time
	Started   time.Time // zero until it runs
	Ended     time.Time // zero until it's done
	TeamID    string
	RunOn     string // the worker asked to train it; "" for any
	// MinNewRows > 0 makes a keep-learning pass wait until the source has
	// at least that many rows more than TrainedRows, the rows this pass
	// started with. CheckTime and CheckNote say when it last looked
	// without starting a pass, and what it found.
	MinNewRows  int64
	TrainedRows int64
	CheckTime   time.Time
	CheckNote   string
	// Report is how the finished run's model did on the examples kept
	// aside; nil until it has one.
	Report *Report
}

// ErrDatasetInUse means a dataset still has training jobs.
var ErrDatasetInUse = errors.New("store: dataset has training jobs")

// Dir is the server's data folder.
func (s *Store) Dir() string { return filepath.Dir(s.weights) }

// DatasetDir is where dataset files live.
func (s *Store) DatasetDir() string { return filepath.Join(filepath.Dir(s.weights), "datasets") }

// DatasetPath is where a table dataset's CSV lives.
func (s *Store) DatasetPath(id string) string { return filepath.Join(s.DatasetDir(), id+".csv") }

// rawPath is where a table dataset's rows are kept as they came, before
// its fixes, while it has any.
func (s *Store) rawPath(id string) string {
	return filepath.Join(s.DatasetDir(), id+".before-fixes.csv")
}

// archivePath is where a photo dataset's ZIP lives.
func (s *Store) archivePath(id string) string { return filepath.Join(s.DatasetDir(), id+".zip") }

func (s *Store) datasetFile(d Dataset) string {
	if d.Kind.Archive() {
		return s.archivePath(d.ID)
	}
	return s.DatasetPath(d.ID)
}

// ReadDataset returns a dataset's file: a table's CSV or a photo ZIP.
func (s *Store) ReadDataset(id string) ([]byte, error) {
	b, err := os.ReadFile(s.DatasetPath(id))
	if errors.Is(err, fs.ErrNotExist) {
		b, err = os.ReadFile(s.archivePath(id))
	}
	if errors.Is(err, fs.ErrNotExist) {
		return nil, ErrNotFound
	}
	return b, err
}

// ReadRawDataset returns a table dataset's rows as they came, before its
// fixes: the same as its file when it has none.
func (s *Store) ReadRawDataset(d Dataset) ([]byte, error) {
	if len(d.Fixes) > 0 {
		b, err := os.ReadFile(s.rawPath(d.ID))
		if err == nil || !errors.Is(err, fs.ErrNotExist) {
			return b, err
		}
	}
	return s.DatasetFile(d)
}

// KeepRawDataset keeps raw as the rows of table dataset d before its
// fixes, or lets them go when d has no fixes. Call it before the fixed
// rows are stored.
func (s *Store) KeepRawDataset(d Dataset, raw []byte) error {
	if len(d.Fixes) == 0 {
		if err := os.Remove(s.rawPath(d.ID)); err != nil && !errors.Is(err, fs.ErrNotExist) {
			return err
		}
		return nil
	}
	if err := os.MkdirAll(s.DatasetDir(), 0o750); err != nil {
		return err
	}
	if err := writeFileAtomic(s.rawPath(d.ID), raw); err != nil {
		return fmt.Errorf("store: keep rows before fixes: %w", err)
	}
	return nil
}

// FixDataset stores table dataset d's fixes, its rows as they came (raw)
// and as the fixes leave them (csv).
func (s *Store) FixDataset(ctx context.Context, d Dataset, raw, csv []byte) (Dataset, error) {
	if err := s.KeepRawDataset(d, raw); err != nil {
		return Dataset{}, err
	}
	return s.RenewDataset(ctx, d, csv)
}

// JobDir is where a job keeps its checkpoint.
func (s *Store) JobDir(id string) string {
	return filepath.Join(filepath.Dir(s.weights), "training", id)
}

func (s *Store) fromDataset(r dataset.Row) (Dataset, error) {
	dsn, err := s.openSecret(r.Dsn, datasetContext(r.ID))
	if err != nil {
		return Dataset{}, err
	}
	return Dataset{
		ID:           r.ID,
		Name:         r.Name,
		Kind:         DatasetKind(r.Kind),
		Rows:         r.Rows,
		Features:     fromStrs(r.Features),
		Labels:       fromStrs(r.Labels),
		InputShape:   fromInt64s(r.InputShape),
		Target:       r.Target,
		SizeBytes:    r.SizeBytes,
		Created:      r.CreateTime.UTC(),
		Driver:       r.Driver,
		DSN:          dsn,
		ConnectionID: r.ConnectionID,
		Query:        r.SourceQuery,
		Refreshed:    timeOf(r.RefreshTime),
		TeamID:       r.TeamID.V,
		Columns:      fromDoc[schema.Column](r.Columns),
		NumberTarget: r.NumberTarget,
		Skipped:      r.Skipped,
		MadeFrom:     r.MadeFrom,
		VersionOf:    r.VersionOf,
		ForecastID:   r.ForecastID,
		Sample:       sampleOf(r.Sample),
		Fixes:        fromDoc[cleanup.Fix](r.Fixes),
	}, nil
}

// CreateDataset stores a dataset row and, for a table, its CSV.
func (s *Store) CreateDataset(ctx context.Context, d Dataset, csv []byte) (Dataset, error) {
	id, err := newID()
	if err != nil {
		return Dataset{}, err
	}
	d.ID, d.Created = id, now()
	if d.TeamID == "" {
		d.TeamID = DefaultTeam
	}
	if csv != nil {
		if err := os.MkdirAll(s.DatasetDir(), 0o750); err != nil {
			return Dataset{}, err
		}
		if err := writeFileAtomic(s.datasetFile(d), csv); err != nil {
			return Dataset{}, fmt.Errorf("store: write dataset: %w", err)
		}
		d.SizeBytes = int64(len(csv))
	}
	n := dataset.Create()
	if d.FromQuery() || d.FromHistory() {
		if d.Refreshed.IsZero() {
			d.Refreshed = d.Created
		}
		n.SetRefreshTime(d.Refreshed)
	}
	n.SetID(d.ID)
	n.SetName(d.Name)
	n.SetKind(int32(d.Kind))
	n.SetRows(d.Rows)
	n.SetFeatures(strs(d.Features))
	n.SetLabels(strs(d.Labels))
	n.SetInputShape(int64s(d.InputShape))
	n.SetTarget(d.Target)
	n.SetSizeBytes(d.SizeBytes)
	n.SetCreateTime(d.Created)
	n.SetDriver(d.Driver)
	dsn, err := s.box.Seal(d.DSN, datasetContext(d.ID))
	if err != nil {
		return Dataset{}, err
	}
	n.SetDsn(dsn)
	n.SetConnectionID(d.ConnectionID)
	n.SetSourceQuery(d.Query)
	n.SetTeamID(d.TeamID)
	n.SetColumns(doc(d.Columns))
	n.SetNumberTarget(d.NumberTarget)
	n.SetSkipped(d.Skipped)
	n.SetMadeFrom(d.MadeFrom)
	n.SetVersionOf(d.VersionOf)
	n.SetForecastID(d.ForecastID)
	n.SetSample(sampleDoc(d.Sample))
	n.SetFixes(doc(d.Fixes))
	if _, err := n.Insert(ctx, s.ex); err != nil {
		os.Remove(s.datasetFile(d))
		return Dataset{}, fmt.Errorf("store: insert dataset: %w", err)
	}
	return d, nil
}

// RefreshDataset replaces a query dataset's rows with a fresh fetch.
func (s *Store) RefreshDataset(ctx context.Context, d Dataset, csv []byte) (Dataset, error) {
	if err := writeFileAtomic(s.DatasetPath(d.ID), csv); err != nil {
		return Dataset{}, fmt.Errorf("store: write dataset: %w", err)
	}
	d.SizeBytes, d.Refreshed = int64(len(csv)), now()
	m := dataset.MutateKey(d.ID)
	m.SetTarget(d.Target)
	m.SetRows(d.Rows)
	m.SetFeatures(strs(d.Features))
	m.SetLabels(strs(d.Labels))
	m.SetInputShape(int64s(d.InputShape))
	m.SetSizeBytes(d.SizeBytes)
	m.SetRefreshTime(d.Refreshed)
	m.SetColumns(doc(d.Columns))
	m.SetNumberTarget(d.NumberTarget)
	m.SetSkipped(d.Skipped)
	m.SetSample(sampleDoc(d.Sample))
	m.SetFixes(doc(d.Fixes))
	if err := m.Update(ctx, s.ex); err != nil && !errors.Is(err, runtime.ErrNoRow) {
		return Dataset{}, fmt.Errorf("store: refresh dataset: %w", err)
	}
	return d, nil
}

// NewDatasetVersion keeps the rows d holds now as a dataset of their own,
// a version of d, for a training run to learn from: d can then be read
// again without changing what the run learned from. The version shares
// d's file until d is read again, so it takes no room of its own until
// then.
func (s *Store) NewDatasetVersion(ctx context.Context, d Dataset) (Dataset, error) {
	if d.Kind.Archive() {
		return Dataset{}, fmt.Errorf("store: dataset version: %s holds photos", d.ID)
	}
	id, err := newID()
	if err != nil {
		return Dataset{}, err
	}
	v := d
	v.ID, v.Created, v.VersionOf = id, now(), d.ID
	read := d.Refreshed
	if read.IsZero() {
		read = d.Created
	}
	v.Name = trimDatasetName(fmt.Sprintf("%s, %s", d.Name, read.UTC().Format("2 Jan 2006 15:04")))
	if err := linkOrCopy(s.DatasetPath(d.ID), s.DatasetPath(v.ID)); err != nil {
		return Dataset{}, fmt.Errorf("store: dataset version: %w", err)
	}
	n := dataset.Create()
	n.SetID(v.ID)
	n.SetName(v.Name)
	n.SetKind(int32(v.Kind))
	n.SetRows(v.Rows)
	n.SetFeatures(strs(v.Features))
	n.SetLabels(strs(v.Labels))
	n.SetInputShape(int64s(v.InputShape))
	n.SetTarget(v.Target)
	n.SetSizeBytes(v.SizeBytes)
	n.SetCreateTime(v.Created)
	if !v.Refreshed.IsZero() {
		n.SetRefreshTime(v.Refreshed)
	}
	n.SetTeamID(v.TeamID)
	n.SetColumns(doc(v.Columns))
	n.SetNumberTarget(v.NumberTarget)
	n.SetSkipped(v.Skipped)
	n.SetVersionOf(v.VersionOf)
	n.SetForecastID(v.ForecastID)
	n.SetSample(sampleDoc(v.Sample))
	n.SetFixes(doc(v.Fixes))
	// A version keeps no connection: it is never read again.
	v.Driver, v.DSN, v.ConnectionID, v.Query = "", "", "", ""
	if _, err := n.Insert(ctx, s.ex); err != nil {
		os.Remove(s.DatasetPath(v.ID))
		return Dataset{}, fmt.Errorf("store: insert dataset version: %w", err)
	}
	return v, nil
}

// trimDatasetName keeps a name within what the name column takes.
func trimDatasetName(s string) string {
	r := []rune(s)
	if len(r) > 100 {
		return string(r[:99]) + "…"
	}
	return s
}

// DatasetVersions returns the versions of a dataset, newest first.
func (s *Store) DatasetVersions(ctx context.Context, id string) ([]Dataset, error) {
	rows, err := dataset.New().
		Where(dataset.VersionOf.Eq(id)).
		Order(dataset.CreateTime.Desc(), dataset.ID.Desc()).
		Limit(1000).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: dataset versions: %w", err)
	}
	out := make([]Dataset, 0, len(rows))
	for _, r := range rows {
		d, err := s.fromDataset(r)
		if err != nil {
			return nil, err
		}
		out = append(out, d)
	}
	return out, nil
}

// SetDatasetVersionOf makes a dataset a version of another.
func (s *Store) SetDatasetVersionOf(ctx context.Context, id, of string) error {
	m := dataset.MutateKey(id)
	m.SetVersionOf(of)
	if err := m.Update(ctx, s.ex); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return ErrNotFound
		}
		return fmt.Errorf("store: set dataset version: %w", err)
	}
	return nil
}

// HistoryDataset returns the dataset that holds the examples of a model
// from a history, if it has one.
func (s *Store) HistoryDataset(ctx context.Context, forecastID string) (Dataset, bool, error) {
	r, ok, err := dataset.New().
		Where(dataset.ForecastID.Eq(forecastID), dataset.VersionOf.Eq("")).
		Order(dataset.CreateTime.Desc(), dataset.ID.Desc()).
		One(ctx, s.ex)
	if err != nil || !ok {
		return Dataset{}, false, err
	}
	d, err := s.fromDataset(r)
	return d, err == nil, err
}

// PruneDatasetVersions deletes the versions of a dataset that no training
// run learns from any more, and says how many went.
func (s *Store) PruneDatasetVersions(ctx context.Context, id string) (int, error) {
	vs, err := s.DatasetVersions(ctx, id)
	if err != nil {
		return 0, err
	}
	n := 0
	for _, v := range vs {
		switch err := s.DeleteDataset(ctx, v.ID); {
		case err == nil:
			n++
		case errors.Is(err, ErrDatasetInUse), errors.Is(err, ErrNotFound):
		default:
			return n, err
		}
	}
	return n, nil
}

// UpdateDatasetColumns changes how a dataset's columns are read: its
// answer column, column kinds and what follows from them.
func (s *Store) UpdateDatasetColumns(ctx context.Context, d Dataset) (Dataset, error) {
	m := dataset.MutateKey(d.ID)
	m.SetTarget(d.Target)
	m.SetRows(d.Rows)
	m.SetFeatures(strs(d.Features))
	m.SetLabels(strs(d.Labels))
	m.SetInputShape(int64s(d.InputShape))
	m.SetColumns(doc(d.Columns))
	m.SetNumberTarget(d.NumberTarget)
	m.SetSkipped(d.Skipped)
	if err := m.Update(ctx, s.ex); err != nil && !errors.Is(err, runtime.ErrNoRow) {
		return Dataset{}, fmt.Errorf("store: update dataset columns: %w", err)
	}
	return d, nil
}

// GetDataset returns one dataset.
func (s *Store) GetDataset(ctx context.Context, id string) (Dataset, error) {
	r, ok, err := dataset.New().Where(dataset.ID.Eq(id)).One(ctx, s.ex)
	if err != nil {
		return Dataset{}, err
	}
	if !ok {
		return Dataset{}, ErrNotFound
	}
	return s.fromDataset(r)
}

// ListDatasets returns a team's datasets, newest first.
func (s *Store) ListDatasets(ctx context.Context, teamID string) ([]Dataset, error) {
	rows, err := dataset.New().
		Where(dataset.TeamID.Eq(teamID)).
		Order(dataset.CreateTime.Desc(), dataset.ID.Desc()).
		Limit(1000).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: list datasets: %w", err)
	}
	out := make([]Dataset, 0, len(rows))
	for _, r := range rows {
		d, err := s.fromDataset(r)
		if err != nil {
			return nil, err
		}
		out = append(out, d)
	}
	return out, nil
}

// DeleteDataset removes a dataset and its file. It refuses while jobs
// still point at it.
func (s *Store) DeleteDataset(ctx context.Context, id string) error {
	used, err := trainingjob.New().Where(trainingjob.DatasetID.Eq(id)).Exists(ctx, s.ex)
	if err != nil {
		return err
	}
	if used {
		return ErrDatasetInUse
	}
	if err := dataset.Delete(ctx, s.ex, id); err != nil {
		switch {
		case errors.Is(err, runtime.ErrNoRow):
			return ErrNotFound
		case errors.Is(err, runtime.ErrForeignKeyViolation):
			return ErrDatasetInUse // a job arrived since the check
		}
		return fmt.Errorf("store: delete dataset: %w", err)
	}
	for _, p := range []string{s.DatasetPath(id), s.archivePath(id), s.rawPath(id)} {
		if err := os.Remove(p); err != nil && !errors.Is(err, fs.ErrNotExist) {
			return err
		}
	}
	return nil
}

func fromJob(r trainingjob.Row) Job {
	return Job{
		ID:           r.ID,
		Name:         r.Name,
		Description:  r.Description,
		Architecture: r.Architecture,
		DatasetID:    r.DatasetID,
		Settings: Settings{
			Epochs:       int(r.Epochs),
			BatchSize:    int(r.BatchSize),
			LearningRate: r.LearningRate,
			HoldOut:      r.HoldOut,
			Layers:       r.Layers,
			Balance:      r.Balance,
			LearnAll:     r.LearnAll,
			Rules:        r.Rules,
			Also:         r.Also,
			Groups:       int(r.Groups),
			Workers:      int(r.Workers),
			DaysOff:      readDaysOff(r.DaysOff),
			Study:        r.StudyOf != "",
		},
		Status:        JobStatus(r.Status),
		Error:         r.Error,
		Epoch:         int(r.Epoch),
		Step:          int(r.Step),
		StepsPerEpoch: int(r.StepsPerEpoch),
		History:       fromDoc[Epoch](r.History),
		ModelID:       r.ModelID,
		Worker:        r.Worker,
		RepeatSeconds: r.RepeatSeconds,
		NextRun:       timeOf(r.NextRun),
		ParentID:      r.ParentID,
		BaseModelID:   r.BaseModelID,
		StartFrom:     r.StartFrom,
		Fresh:         r.Fresh,
		ForecastID:    r.ForecastID,
		StudyOf:       r.StudyOf,
		Note:          r.Note,
		CreatedBy:     r.CreatedBy,
		Created:       r.CreateTime.UTC(),
		Started:       timeOf(r.StartTime),
		Ended:         timeOf(r.EndTime),
		TeamID:        r.TeamID.V,
		RunOn:         r.RunOn,
		MinNewRows:    r.MinNewRows,
		TrainedRows:   r.TrainedRows,
		CheckTime:     timeOf(r.CheckTime),
		CheckNote:     r.CheckNote,
		Report:        reportOf(r.Report),
	}
}

// CreateJob queues a job.
func (s *Store) CreateJob(ctx context.Context, j Job) (Job, error) {
	id, err := newID()
	if err != nil {
		return Job{}, err
	}
	j.ID, j.Status, j.Created = id, JobQueued, now()
	if j.TeamID == "" {
		j.TeamID = DefaultTeam
	}
	n := trainingjob.Create()
	if j.RepeatSeconds > 0 {
		j.NextRun = j.Created.Add(time.Duration(j.RepeatSeconds) * time.Second)
		n.SetNextRun(j.NextRun)
	}
	n.SetID(j.ID)
	n.SetName(j.Name)
	n.SetDescription(j.Description)
	n.SetArchitecture(j.Architecture)
	n.SetDatasetID(j.DatasetID)
	n.SetEpochs(int64(j.Settings.Epochs))
	n.SetBatchSize(int64(j.Settings.BatchSize))
	n.SetLearningRate(j.Settings.LearningRate)
	n.SetHoldOut(j.Settings.HoldOut)
	n.SetLayers(j.Settings.Layers)
	n.SetBalance(j.Settings.Balance)
	n.SetLearnAll(j.Settings.LearnAll)
	n.SetRules(j.Settings.Rules)
	n.SetAlso(j.Settings.Also)
	n.SetGroups(int64(j.Settings.Groups))
	n.SetWorkers(int64(j.Settings.Workers))
	n.SetDaysOff(daysOffJSON(j.Settings.DaysOff))
	n.SetStudyOf(j.StudyOf)
	n.SetStatus(int32(j.Status))
	n.SetCreatedBy(j.CreatedBy)
	n.SetCreateTime(j.Created)
	n.SetRepeatSeconds(j.RepeatSeconds)
	n.SetParentID(j.ParentID)
	n.SetBaseModelID(j.BaseModelID)
	n.SetStartFrom(j.StartFrom)
	n.SetFresh(j.Fresh)
	n.SetForecastID(j.ForecastID)
	n.SetTeamID(j.TeamID)
	n.SetRunOn(j.RunOn)
	n.SetMinNewRows(j.MinNewRows)
	n.SetTrainedRows(j.TrainedRows)
	n.SetNote(j.Note)
	if _, err := n.Insert(ctx, s.ex); err != nil {
		return Job{}, fmt.Errorf("store: insert job: %w", err)
	}
	return j, nil
}

// LatestStudy returns the newest study of job id (see Job.StudyOf);
// ErrNotFound when it has none.
func (s *Store) LatestStudy(ctx context.Context, id string) (Job, error) {
	r, ok, err := trainingjob.New().
		Where(trainingjob.StudyOf.Eq(id)).
		Order(trainingjob.CreateTime.Desc(), trainingjob.ID.Desc()).
		One(ctx, s.ex)
	if err != nil {
		return Job{}, fmt.Errorf("store: latest study: %w", err)
	}
	if !ok {
		return Job{}, ErrNotFound
	}
	return fromJob(r), nil
}

// GetJob returns one job.
func (s *Store) GetJob(ctx context.Context, id string) (Job, error) {
	r, ok, err := trainingjob.New().Where(trainingjob.ID.Eq(id)).One(ctx, s.ex)
	if err != nil {
		return Job{}, err
	}
	if !ok {
		return Job{}, ErrNotFound
	}
	return fromJob(r), nil
}

// ListJobs returns a team's jobs, newest first, without studies.
func (s *Store) ListJobs(ctx context.Context, teamID string) ([]Job, error) {
	rows, err := trainingjob.New().
		Where(trainingjob.TeamID.Eq(teamID), trainingjob.StudyOf.Eq("")).
		Order(trainingjob.CreateTime.Desc(), trainingjob.ID.Desc()).
		Limit(1000).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: list jobs: %w", err)
	}
	return jobs(rows), nil
}

func jobs(rows []trainingjob.Row) []Job {
	out := make([]Job, 0, len(rows))
	for _, r := range rows {
		out = append(out, fromJob(r))
	}
	return out
}

// QueuedJobs returns the jobs waiting in the queue, oldest first, up to
// limit.
func (s *Store) QueuedJobs(ctx context.Context, limit int) ([]Job, error) {
	rows, err := trainingjob.New().
		Where(trainingjob.Status.Eq(int32(JobQueued))).
		Order(trainingjob.CreateTime.Asc(), trainingjob.ID.Asc()).
		Limit(int64(limit)).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: queued jobs: %w", err)
	}
	return jobs(rows), nil
}

// ClaimJob takes the oldest queued job not in skip and marks it running.
// It returns ErrNotFound when there is none.
func (s *Store) ClaimJob(ctx context.Context, skip ...string) (Job, error) {
	var j Job
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		// SKIP LOCKED: two claimers take two different jobs, and neither
		// waits for the other.
		r, ok, err := trainingjob.New().
			Where(trainingjob.Status.Eq(int32(JobQueued))).
			WhereIf(len(skip) > 0, trainingjob.ID.NotIn(skip...)).
			Order(trainingjob.CreateTime.Asc(), trainingjob.ID.Asc()).
			ForUpdateSkipLocked().
			One(ctx, ex)
		if err != nil {
			return err
		}
		if !ok {
			return ErrNotFound
		}
		t := now()
		m := trainingjob.Mutate(r)
		m.SetStatus(int32(JobRunning))
		m.SetStartTime(t)
		m.SetEndTimeNull()
		m.SetError("")
		if err := m.Update(ctx, ex); err != nil {
			return err
		}
		j = fromJob(r)
		j.Status, j.Started, j.Ended, j.Error = JobRunning, t, time.Time{}, ""
		return nil
	})
	if err != nil {
		return Job{}, err
	}
	return j, nil
}

// updateJob applies m to a job. A job that is gone is not an error: the
// runner writes progress for jobs a person may have just deleted.
func (s *Store) updateJob(ctx context.Context, m trainingjob.Mut) error {
	if err := m.Update(ctx, s.ex); err != nil && !errors.Is(err, runtime.ErrNoRow) {
		return err
	}
	return nil
}

// SetJobStatus moves a job to a final state, or back to the queue.
func (s *Store) SetJobStatus(ctx context.Context, id string, status JobStatus, errText, modelID string) error {
	m := trainingjob.MutateKey(id)
	m.SetStatus(int32(status))
	m.SetError(errText)
	if modelID != "" {
		m.SetModelID(modelID)
	}
	if status.Done() {
		m.SetEndTime(now())
	} else {
		m.SetEndTimeNull()
	}
	return s.updateJob(ctx, m)
}

// SetJobNote records what a pass did with its result.
func (s *Store) SetJobNote(ctx context.Context, id, note string) error {
	m := trainingjob.MutateKey(id)
	m.SetNote(note)
	return s.updateJob(ctx, m)
}

// SetRepeat changes how often a job keeps learning, and how many new
// rows a pass waits for; 0 seconds stops it. The next pass is one
// interval from now.
func (s *Store) SetRepeat(ctx context.Context, id string, seconds, minNewRows int64) error {
	m := trainingjob.MutateKey(id)
	m.SetRepeatSeconds(seconds)
	m.SetMinNewRows(minNewRows)
	if seconds > 0 {
		m.SetNextRun(now().Add(time.Duration(seconds) * time.Second))
	} else {
		m.SetNextRunNull()
	}
	return s.updateJob(ctx, m)
}

// SetTrainedRows records how many rows a job's pass started with, for a
// job from before rows were counted.
func (s *Store) SetTrainedRows(ctx context.Context, id string, rows int64) error {
	m := trainingjob.MutateKey(id)
	m.SetTrainedRows(rows)
	return s.updateJob(ctx, m)
}

// ClaimDueJobs returns up to limit finished jobs whose next keep-learning
// pass is due at at, and moves each one's next run to at+lease, so other
// servers, and later looks from this one, leave it alone while its pass
// is prepared. A pass that never gets queued is due again after the lease.
func (s *Store) ClaimDueJobs(ctx context.Context, at time.Time, lease time.Duration, limit int64) ([]Job, error) {
	var out []Job
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		// SKIP LOCKED: two servers claim different jobs and neither waits.
		rows, err := trainingjob.New().
			Where(
				trainingjob.RepeatSeconds.Gt(0),
				trainingjob.NextRun.IsNotNull(),
				trainingjob.NextRun.Lte(at),
				trainingjob.Status.Gte(int32(JobSucceeded)),
			).
			Order(trainingjob.NextRun.Asc(), trainingjob.ID.Asc()).
			Limit(limit).
			ForUpdateSkipLocked().
			All(ctx, ex, nil)
		if err != nil {
			return err
		}
		until := at.Add(lease)
		for _, r := range rows {
			m := trainingjob.Mutate(r)
			m.SetNextRun(until)
			if err := m.Update(ctx, ex); err != nil {
				return err
			}
		}
		out = jobs(rows)
		return nil
	})
	if err != nil {
		return nil, fmt.Errorf("store: claim due jobs: %w", err)
	}
	return out, nil
}

// SetJobCheck records that a keep-learning job looked at its source
// without starting a pass, what it found, and when to look next.
func (s *Store) SetJobCheck(ctx context.Context, id, note string, next time.Time) error {
	m := trainingjob.MutateKey(id)
	m.SetCheckTime(now())
	m.SetCheckNote(note)
	m.SetNextRun(next)
	return s.updateJob(ctx, m)
}

// HandOver moves a job's schedule to its next pass: the old job stops
// repeating and the new one is queued with the interval. It returns the
// new job.
func (s *Store) HandOver(ctx context.Context, old Job, next Job) (Job, error) {
	j, err := s.CreateJob(ctx, next)
	if err != nil {
		return Job{}, err
	}
	m := trainingjob.MutateKey(old.ID)
	m.SetRepeatSeconds(0)
	m.SetNextRunNull()
	return j, s.updateJob(ctx, m)
}

// SetJobWorker records who is running a job.
func (s *Store) SetJobWorker(ctx context.Context, id, workerName string) error {
	m := trainingjob.MutateKey(id)
	m.SetWorker(workerName)
	return s.updateJob(ctx, m)
}

// RequeueJob puts a cancelled or failed job back in the queue.
func (s *Store) RequeueJob(ctx context.Context, id string) (bool, error) {
	requeued := false
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		r, ok, err := trainingjob.New().
			Where(trainingjob.ID.Eq(id), trainingjob.Status.In(int32(JobFailed), int32(JobCancelled))).
			ForUpdate().
			One(ctx, ex)
		if err != nil || !ok {
			return err
		}
		m := trainingjob.Mutate(r)
		m.SetStatus(int32(JobQueued))
		m.SetError("")
		m.SetEndTimeNull()
		if err := m.Update(ctx, ex); err != nil {
			return err
		}
		requeued = true
		return nil
	})
	return requeued && err == nil, err
}

// JobProgress records where a running job is.
func (s *Store) JobProgress(ctx context.Context, id string, epoch, step, stepsPerEpoch int, history []Epoch) error {
	m := trainingjob.MutateKey(id)
	m.SetEpoch(int64(epoch))
	m.SetStep(int64(step))
	m.SetStepsPerEpoch(int64(stepsPerEpoch))
	m.SetHistory(doc(history))
	return s.updateJob(ctx, m)
}

// JobStatusOf returns just a job's status, for a runner polling for cancel.
func (s *Store) JobStatusOf(ctx context.Context, id string) (JobStatus, error) {
	r, ok, err := trainingjob.New().Where(trainingjob.ID.Eq(id)).One(ctx, s.ex)
	if err != nil {
		return 0, err
	}
	if !ok {
		return 0, ErrNotFound
	}
	return JobStatus(r.Status), nil
}

// DeleteJob removes a job and its checkpoint. A running job can't go.
func (s *Store) DeleteJob(ctx context.Context, id string) error {
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		// Locked, so the runner can't claim it between the check and the
		// delete.
		_, ok, err := trainingjob.New().
			Where(trainingjob.ID.Eq(id), trainingjob.Status.NotEq(int32(JobRunning))).
			ForUpdate().
			One(ctx, ex)
		if err != nil {
			return fmt.Errorf("store: delete job: %w", err)
		}
		if !ok {
			return ErrNotFound
		}
		if err := trainingjob.Delete(ctx, ex, id); err != nil {
			if errors.Is(err, runtime.ErrNoRow) {
				return ErrNotFound
			}
			return fmt.Errorf("store: delete job: %w", err)
		}
		// Its studies go with it; one running finishes unseen.
		if _, err := trainingjob.New().Where(trainingjob.StudyOf.Eq(id), trainingjob.Status.NotEq(int32(JobRunning))).DeleteAll(ctx, ex); err != nil {
			return fmt.Errorf("store: delete job's studies: %w", err)
		}
		return nil
	})
	if err != nil {
		return err
	}
	return os.RemoveAll(s.JobDir(id))
}

// ResetRunningJobs puts jobs a previous process left running back in the
// queue, for a server that restarted mid-training.
func (s *Store) ResetRunningJobs(ctx context.Context) error {
	var m trainingjob.Mut
	m.SetStatus(int32(JobQueued))
	_, err := trainingjob.New().Where(trainingjob.Status.Eq(int32(JobRunning))).UpdateAll(ctx, s.ex, m)
	return err
}
