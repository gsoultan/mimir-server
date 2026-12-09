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

// Solution is one a person built: it reads rows from an upload (kept as a
// file in the data folder) or a table dataset (DatasetID, a plain-text
// reference, so deleting the dataset only makes the next run fail), asks
// each row its questions, each answered by one model, works out its
// combined answers, and writes the result as a CSV file. Steps holds the
// questions and combined answers as jsonb; the models are named inside
// it, not by a foreign key, so deleting a model never deletes a solution
// and the next run says which model is gone.
type Solution struct {
	Record
	Named
	TeamOwned
	// About is what each row is, in the person's words: "a machine".
	About     string
	DatasetID string
	Steps     storm.JSON
	Status    JobStatus
	Error     string
	Rows      int64
	Done      int64
	Failed    int64
	// Columns are the result file's header.
	Columns     []string
	ResultBytes int64
	CreatedBy   string
	StartTime   *time.Time
	EndTime     *time.Time
	Runs        int64
}

func (s *Solution) Schema(t *storm.Table) {
	t.Col(&s.About).Default("''")
	t.Col(&s.DatasetID).Default("''")
	t.Col(&s.Steps).Default("'{}'").ConvertFrom(storm.JSONText)
	t.Col(&s.Error).Default("''")
	t.Col(&s.Rows).Default("0")
	t.Col(&s.Done).Default("0")
	t.Col(&s.Failed).Default("0")
	t.Col(&s.Columns).Default("'{}'")
	t.Col(&s.ResultBytes).Default("0")
	t.Col(&s.CreatedBy).Default("''").Immutable()
	t.Col(&s.Runs).Default("0")
	// A team's solutions, newest first; also the team key's index.
	t.Col(&s.Team).NoIndex()
	t.Index(&s.Team, storm.Desc(&s.CreateTime), storm.Desc(&s.ID))
	// The queue: the oldest queued solution runs first; also finds what a
	// restart left running.
	t.Index(&s.Status, &s.CreateTime, &s.ID)
	t.Check(storm.RawSQL(between("status", JobQueued, JobCancelled)))
	t.Check(storm.RawSQL(`rows >= 0 AND done >= 0 AND failed >= 0`))
}
