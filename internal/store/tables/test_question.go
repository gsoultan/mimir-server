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

import "github.com/gsoultan/storm/v2"

// TestQuestion is a question its people saved for a table model with the
// answer they expect. Every new version answers them all before it may go
// live: a version keep-learning makes that gets fewer of them right than
// the version answering now is kept aside, not put live or tried.
type TestQuestion struct {
	Record
	Model Model
	// Fields is the question by column name (map[string]string) as jsonb.
	Fields storm.JSON
	// Label is the expected answer of a model that picks one; a number
	// model's is Value, right when within 10% of it.
	Label     string
	Value     float64
	Note      string
	CreatedBy string
}

func (q *TestQuestion) Schema(t *storm.Table) {
	// A model's test questions, oldest first; also the model key's index.
	t.Col(&q.Model).OnDelete(storm.Cascade).NoIndex()
	t.Index(&q.Model, &q.CreateTime, &q.ID)
	t.Col(&q.Fields).Default("'{}'")
	t.Col(&q.Label).Default("''")
	t.Col(&q.Value).Default("0")
	t.Col(&q.Note).Default("''")
	t.Col(&q.CreatedBy).Default("''")
	t.Check(storm.RawSQL(`length(label) <= 200`))
	t.Check(storm.RawSQL(`length(note) <= 500`))
}
