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

// VisitForecast learns from a sales team's orders and visits which
// customers will likely order in the coming days, and how much, so visit
// plans can rank by it. Orders and visits come from uploads (files kept
// beside the database) or queries on a database the team connected
// (Driver, DSN, OrdersQuery and VisitsQuery). Teaching makes two training
// runs: ChanceJobID (will they order within N days) and AmountJobID (how
// much, when they do); the models in use change only once both succeed.
type VisitForecast struct {
	Record
	Named
	TeamOwned
	Driver string
	DSN    string
	// ConnectionID is the saved connection DSN came from, or "" when it
	// was typed in. Changing that connection rewrites DSN here.
	ConnectionID string
	OrdersQuery  string
	VisitsQuery  string
	// PromosQuery reads an optional promo list from the same database;
	// an uploaded promo list is kept as a file instead.
	PromosQuery string
	// DaysOffQuery reads an optional days-off list from the same
	// database; an uploaded one is kept as a file instead.
	DaysOffQuery string
	// Findings are what the history showed when it was last read, as
	// forecast.Findings.
	Findings      storm.JSON
	ChanceJobID   string
	AmountJobID   string
	ChanceModelID string
	AmountModelID string
	// Error is why the last teaching couldn't start; "" when it did.
	Error     string
	CreatedBy string
	TaughtAt  *time.Time
	Teaches   int64
	// RepeatSeconds > 0 teaches it again on fresh rows that often.
	RepeatSeconds int64
	NextRun       *time.Time
	// HistoryMonths learns only from the last that many months of
	// orders and visits; 0 means all of them.
	HistoryMonths int64
	// Proof is how the forecast did on weeks it never learned from, and
	// the scores of each teaching, as JSON; it outlives a new teaching.
	Proof storm.JSON
	// Question is "" for an order forecast, which teaches both models;
	// "chance" or "amount" for one model taught from the order history
	// alone, which a solution asks by customer.
	Question string
	// RecentDays, LongerDays and AverageDays are how far back a model
	// from orders looks at each customer (forecast.Lookback), and
	// AheadDays the coming days a solution asks it about; 0 is the
	// default for each.
	RecentDays, LongerDays, AverageDays, AheadDays int64
	// Spec is set on a model from a history, one taught from any raw
	// records: what it reads and answers, as history.Spec. Its logs
	// are uploads kept as files, or queries on the database.
	Spec storm.JSON
}

func (f *VisitForecast) Schema(t *storm.Table) {
	t.Col(&f.Driver).Default("''").Immutable()
	// Not Immutable: the store seals a plaintext one in place.
	t.Col(&f.DSN).Named("dsn").Default("''")
	t.Col(&f.ConnectionID).Default("''").NoIndex()
	t.Index(&f.ConnectionID)
	// The queries and Spec change when people put a wrong query right.
	t.Col(&f.OrdersQuery).Default("''")
	t.Col(&f.VisitsQuery).Default("''")
	t.Col(&f.PromosQuery).Default("''")
	t.Col(&f.DaysOffQuery).Default("''")
	t.Col(&f.Findings).Default("'{}'")
	t.Col(&f.ChanceJobID).Default("''")
	t.Col(&f.AmountJobID).Default("''")
	t.Col(&f.ChanceModelID).Default("''")
	t.Col(&f.AmountModelID).Default("''")
	t.Col(&f.Error).Default("''")
	t.Col(&f.CreatedBy).Default("''").Immutable()
	t.Col(&f.Teaches).Default("0")
	t.Col(&f.RepeatSeconds).Default("0")
	t.Col(&f.HistoryMonths).Default("0")
	t.Col(&f.Proof).Default("'{}'")
	t.Col(&f.Question).Default("''").Immutable()
	t.Col(&f.RecentDays).Default("0").Immutable()
	t.Col(&f.LongerDays).Default("0").Immutable()
	t.Col(&f.AverageDays).Default("0").Immutable()
	t.Col(&f.AheadDays).Default("0").Immutable()
	t.Col(&f.Spec).Default("'{}'")
	// A team's forecasts, newest first; also the team key's index.
	t.Col(&f.Team).NoIndex()
	t.Index(&f.Team, storm.Desc(&f.CreateTime), storm.Desc(&f.ID))
	// Forecasts due to be taught again. Partial: most don't repeat.
	t.Index(&f.NextRun, &f.ID).Where(storm.RawSQL(`repeat_seconds > 0`))
	t.Check(storm.RawSQL(`teaches >= 0 AND repeat_seconds >= 0`))
	t.Check(storm.RawSQL(`history_months >= 0`))
	t.Check(storm.RawSQL(`question IN ('', 'chance', 'amount')`))
	t.Check(storm.RawSQL(`recent_days >= 0 AND longer_days >= 0 AND average_days >= 0 AND ahead_days >= 0`))
}
