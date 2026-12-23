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

// Dataset is a set of examples. DSN is a secret and never sent to clients.
type Dataset struct {
	Record
	Named
	TeamOwned
	Kind       DatasetKind
	Rows       int64
	Features   []string
	Labels     []string
	InputShape []int64
	Target     string
	SizeBytes  int64
	Driver     string
	DSN        string
	// ConnectionID is the saved connection DSN came from, or "" when it
	// was typed in. Changing that connection rewrites DSN here.
	ConnectionID string
	SourceQuery  string // column source_query since 0001; renaming it would drop and re-add the column
	RefreshTime  *time.Time
	// Columns is the []schema.Column the rows were read with, as jsonb.
	Columns      storm.JSON
	NumberTarget bool
	Skipped      int64
	// MadeFrom is the dataset whose rows these were made up like, by id;
	// "" for real rows. The id stays when that dataset is deleted.
	MadeFrom string
	// VersionOf is the dataset these rows are an earlier read of, by id:
	// the rows one training run learned from, kept when that dataset is
	// read again. "" for a dataset of its own. The id stays when that
	// dataset is deleted.
	VersionOf string
	// ForecastID is the model from a history (a visit_forecasts row) whose
	// examples this dataset holds, so it can be built again from that
	// history; "" for everything else.
	ForecastID string
	// Sample is how the rows were picked when a query gave more than a
	// model learns from at once, as jsonb (store.DatasetSample); {} when
	// every row was kept.
	Sample storm.JSON
	// Fixes are the []cleanup.Fix people picked for the rows, as jsonb,
	// made again each time the rows are read anew.
	Fixes storm.JSON
}

// Aggregates: how many datasets each team has.
func (d *Dataset) Aggregates(a *storm.Aggregates) {
	perTeam := a.Named("PerTeam")
	perTeam.By(&d.Team)
	perTeam.Count("N")
}

func (d *Dataset) Schema(t *storm.Table) {
	t.Col(&d.Kind).Immutable()
	t.Col(&d.Features).Default("'{}'").ConvertFrom(storm.JSONText)
	t.Col(&d.Labels).Default("'{}'").ConvertFrom(storm.JSONText)
	t.Col(&d.InputShape).Default("'{}'").ConvertFrom(storm.JSONText)
	t.Col(&d.Target).Default("''")
	t.Col(&d.SizeBytes).Default("0")
	t.Col(&d.Driver).Default("''").Immutable()
	// Not Immutable, as Webhook.Secret is not: the store seals a
	// plaintext one in place.
	t.Col(&d.DSN).Named("dsn").Default("''")
	t.Col(&d.ConnectionID).Default("''").NoIndex()
	t.Index(&d.ConnectionID)
	t.Col(&d.SourceQuery).Default("''").Immutable()
	t.Col(&d.Columns).Default("'[]'").ConvertFrom(storm.JSONText)
	t.Col(&d.NumberTarget).Default("false")
	t.Col(&d.Skipped).Default("0")
	t.Col(&d.MadeFrom).Default("''").Immutable().NoIndex()
	t.Col(&d.VersionOf).Default("''").NoIndex()
	t.Index(&d.VersionOf)
	t.Col(&d.ForecastID).Default("''").NoIndex()
	t.Index(&d.ForecastID)
	t.Col(&d.Sample).Default("'{}'")
	t.Col(&d.Fixes).Default("'[]'")
	// A team's datasets, newest first; also the team key's index.
	t.Col(&d.Team).NoIndex()
	t.Index(&d.Team, storm.Desc(&d.CreateTime), storm.Desc(&d.ID))
	t.Check(storm.RawSQL(between("kind", DatasetTable, DatasetBoxes)))
}
