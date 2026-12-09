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
// file in the data folder), a table dataset (DatasetID, a plain-text
// reference, so deleting the dataset only makes the next run fail) or a
// query through a saved database or web API connection (Driver, DSN and
// SourceQuery, as on Scoring, read again on every run; DSN is a secret
// sealed by package store, and ConnectionID the connection it came from,
// whose changes rewrite DSN here), asks
// each row its questions, each answered by a model, another solution or
// an order forecast, works out its combined answers and shapes the
// result: a table, a ranked list, a plan and so on. Steps holds all of
// that as jsonb; what answers each question is named inside it, not by a
// foreign key, so deleting a model never deletes a solution and the next
// run says which model is gone. Its runs are SolutionRuns.
type Solution struct {
	Record
	Named
	TeamOwned
	// About is what each row is, in the person's words: "a machine".
	About     string
	DatasetID string
	Driver    string
	DSN       string
	// ConnectionID is the saved connection DSN came from. Changing that
	// connection rewrites DSN here.
	ConnectionID string
	SourceQuery  string
	Steps        storm.JSON
	CreatedBy    string
}

func (s *Solution) Schema(t *storm.Table) {
	t.Col(&s.About).Default("''")
	t.Col(&s.DatasetID).Default("''")
	t.Col(&s.Driver).Default("''")
	// Not Immutable: the store seals a plaintext DSN bound to the row's
	// id, and a changed connection rewrites it.
	t.Col(&s.DSN).Named("dsn").Default("''")
	t.Col(&s.ConnectionID).Default("''").NoIndex()
	t.Index(&s.ConnectionID)
	t.Col(&s.SourceQuery).Default("''")
	t.Col(&s.Steps).Default("'{}'").ConvertFrom(storm.JSONText)
	t.Col(&s.CreatedBy).Default("''").Immutable()
	// A team's solutions, newest first; also the team key's index.
	t.Col(&s.Team).NoIndex()
	t.Index(&s.Team, storm.Desc(&s.CreateTime), storm.Desc(&s.ID))
}

// SolutionRun is one run of a solution: over its saved rows, or over a
// file an app sent for this run alone (Source "upload", kept in the data
// folder next to its results). Its results are files too: every row with
// its answers, and the shaped result, whose header is Columns.
type SolutionRun struct {
	Record
	Solution Solution
	// Source is "saved" (the solution's own rows) or "upload" (a file
	// sent for this run).
	Source string
	Status JobStatus
	Error  string
	// Rows is how many rows it read; Done how many it has answered so
	// far, Failed how many of those had a question it couldn't answer.
	Rows   int64
	Done   int64
	Failed int64
	// Columns are the result's header; Results how many rows the result
	// has, Keys how many different ids, when the solution names an id
	// column.
	Columns     []string
	Results     int64
	Keys        int64
	ResultBytes int64
	// Notes are what the result's shape found besides its rows, such as
	// each group's averages or how many rows a plan left out, as jsonb.
	Notes     storm.JSON
	CreatedBy string
	StartTime *time.Time
	EndTime   *time.Time
}

func (r *SolutionRun) Schema(t *storm.Table) {
	t.Col(&r.Solution).OnDelete(storm.Cascade).NoIndex()
	t.Col(&r.Source).Default("'saved'")
	t.Col(&r.Error).Default("''")
	t.Col(&r.Rows).Default("0")
	t.Col(&r.Done).Default("0")
	t.Col(&r.Failed).Default("0")
	t.Col(&r.Columns).Default("'{}'")
	t.Col(&r.Results).Default("0")
	t.Col(&r.Keys).Default("0")
	t.Col(&r.ResultBytes).Default("0")
	t.Col(&r.Notes).Default("'{}'").ConvertFrom(storm.JSONText)
	t.Col(&r.CreatedBy).Default("''").Immutable()
	// A solution's runs, newest first; also the solution key's index.
	t.Index(&r.Solution, storm.Desc(&r.CreateTime), storm.Desc(&r.ID))
	// The queue: the oldest queued run goes first; also finds what a
	// restart left running.
	t.Index(&r.Status, &r.CreateTime, &r.ID)
	t.Check(storm.RawSQL(between("status", JobQueued, JobCancelled)))
	t.Check(storm.RawSQL(`source IN ('saved', 'upload')`))
	t.Check(storm.RawSQL(`rows >= 0 AND done >= 0 AND failed >= 0 AND results >= 0 AND keys >= 0`))
}
