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

package tables

import (
	"time"

	"github.com/gsoultan/storm/v2"
)

// TrainingJob is one training run. History is the []store.Epoch so far, as
// jsonb.
type TrainingJob struct {
	Record
	Named
	TeamOwned
	Description   string
	Architecture  string
	Dataset       Dataset
	Epochs        int64
	BatchSize     int64
	LearningRate  float64
	HoldOut       float64
	Status        JobStatus
	Error         string
	Epoch         int64
	Step          int64
	StepsPerEpoch int64
	History       storm.JSON
	ModelID       string
	Worker        string // the worker that ran it, by name; "" for this server
	CreatedBy     string
	StartTime     *time.Time
	EndTime       *time.Time
	RepeatSeconds int64
	NextRun       *time.Time
	ParentID      string
	BaseModelID   string
	// StartFrom is the model a new run starts from, keeping what it
	// learned and learning new answers on top; "" starts from scratch.
	StartFrom string
	// Fresh makes a pass that continues a model learn from scratch
	// instead of from what the model learned, for when its old examples
	// were wrong. It still becomes a version of the same model.
	Fresh bool
	Note  string
	RunOn string // the worker asked to run it, by id; "" for any
	// Layers is the design of a table model someone shaped themselves, as
	// arch.FormatLayers writes it; "" is the usual shape.
	Layers string
	// Balance makes up extra rows of rare answers to learn from, between
	// real ones, as SMOTE does; the rows kept aside for scoring stay real.
	Balance bool
	// LearnAll teaches the model once more after it is scored, on every
	// row, the ones kept aside for scoring too.
	LearnAll bool
	// Rules keep a boosted-tree model's answer going one way as a number
	// column rises, as arch.FormatRules writes them; "" is none.
	Rules string
	// Also names more number columns a model learns to answer beside the
	// dataset's answer column, one per line; "" is none.
	Also string
	// Groups, from 2 to 8, is how many groups a grouping makes; 0 picks
	// the number that fits best.
	Groups int
	// Workers, from 1 to 16, is how many workers this run is split
	// between, in place of the server's setting; 0 follows the setting.
	Workers int
	// DaysOff are the days nobody works a forecast over time learns
	// around, as jsonb: [{date, end_date, name}]; [] is none.
	DaysOff storm.JSON
	// MinNewRows > 0 makes a keep-learning pass wait until its source has
	// that many more rows than TrainedRows, the rows the last pass had.
	MinNewRows  int64
	TrainedRows int64
	// CheckTime and CheckNote say when the source was last looked at for
	// new rows without starting a pass, and what was found.
	CheckTime *time.Time
	CheckNote string
	// Report is the store.Report a finished run's model got on the
	// examples kept aside, as jsonb; {} until it has one.
	Report storm.JSON
	// StudyOf, when set, makes this a study of that run: it teaches the
	// run's model again on parts of its examples and makes no model.
	// Studies aren't listed among the runs.
	StudyOf string
	// ForecastID is the order forecast or model from orders that started
	// this run, so its runs list under it; "" for any other run.
	ForecastID string
}

// Aggregates: how many runs wait for each worker.
func (j *TrainingJob) Aggregates(a *storm.Aggregates) {
	perRunOn := a.Named("PerRunOn")
	perRunOn.By(&j.RunOn)
	perRunOn.Count("N")
}

func (j *TrainingJob) Schema(t *storm.Table) {
	t.Col(&j.Dataset).OnDelete(storm.Restrict).Immutable() // indexed, for the restrict and the in-use check
	t.Col(&j.Description).Default("''")
	t.Col(&j.Architecture).Immutable()
	t.Col(&j.Error).Default("''")
	t.Col(&j.Epoch).Default("0")
	t.Col(&j.Step).Default("0")
	t.Col(&j.StepsPerEpoch).Default("0")
	t.Col(&j.History).Default("'[]'").ConvertFrom(storm.JSONText)
	t.Col(&j.ModelID).Default("''")
	t.Col(&j.Worker).Default("''")
	t.Col(&j.CreatedBy).Default("''").Immutable()
	t.Col(&j.RepeatSeconds).Default("0")
	t.Col(&j.ParentID).Default("''").Immutable()
	t.Col(&j.BaseModelID).Default("''").Immutable()
	t.Col(&j.StartFrom).Default("''").Immutable()
	t.Col(&j.Fresh).Default("false").Immutable()
	t.Col(&j.Note).Default("''")
	t.Col(&j.RunOn).Default("''")
	t.Col(&j.Layers).Default("''").Immutable()
	t.Col(&j.Balance).Default("false").Immutable()
	t.Col(&j.LearnAll).Default("false").Immutable()
	t.Col(&j.Rules).Default("''").Immutable()
	t.Col(&j.Also).Default("''").Immutable()
	t.Col(&j.Groups).Default("0").Immutable()
	t.Check(storm.RawSQL(`groups = 0 OR groups BETWEEN 2 AND 8`))
	t.Col(&j.Workers).Default("0").Immutable()
	t.Check(storm.RawSQL(`workers BETWEEN 0 AND 16`))
	t.Col(&j.DaysOff).Default("'[]'").Immutable()
	t.Col(&j.MinNewRows).Default("0")
	t.Col(&j.TrainedRows).Default("0")
	t.Col(&j.CheckNote).Default("''")
	t.Col(&j.Report).Default("'{}'")
	t.Col(&j.StudyOf).Default("''").Immutable().NoIndex()
	t.Col(&j.ForecastID).Default("''").Immutable().NoIndex()
	// A run's studies, newest first. Partial: most runs are not studies.
	t.Index(&j.StudyOf, storm.Desc(&j.CreateTime), storm.Desc(&j.ID)).Where(storm.RawSQL(`study_of <> ''`))
	// A team's runs, newest first; also the team key's index.
	t.Col(&j.Team).NoIndex()
	t.Index(&j.Team, storm.Desc(&j.CreateTime), storm.Desc(&j.ID))
	// The queue: the oldest queued run is claimed first. It also counts
	// queued and running runs and finds what a restart left running.
	t.Index(&j.Status, &j.CreateTime, &j.ID)
	// Keep-learning runs that are due. Partial: most runs never repeat.
	t.Index(&j.NextRun, &j.ID).Where(storm.RawSQL(`repeat_seconds > 0`))
	// A worker's runs: waiting for it (and unplacing them when it goes), or
	// run by it.
	t.Index(&j.RunOn)
	t.Index(&j.Worker)
	t.Check(storm.RawSQL(between("status", JobQueued, JobCancelled)))
	t.Check(storm.RawSQL(`length(layers) <= 200`))
	t.Check(storm.RawSQL(`length(rules) <= 4000`))
	t.Check(storm.RawSQL(`length(also) <= 4000`))
	t.Check(storm.RawSQL(`min_new_rows >= 0`))
}
