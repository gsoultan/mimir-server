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

// KnownAnswer is an answer a business already knows for some of a table
// model's questions ("customer 1042 is always VIP"). The server checks a
// model's known answers before asking it: a question whose fields hold
// every one of Match's values gets the known answer, and the model is not
// asked. Hits counts how often that happened.
type KnownAnswer struct {
	Record
	Model Model
	// Match is the fields to match (map[string]string) as jsonb: column
	// name to value, compared without case or surrounding spaces.
	Match storm.JSON
	// Label is the answer of a model that picks one; a number model's
	// is Value.
	Label string
	Value float64
	// Note says why, for the people who look after the model.
	Note        string
	Hits        int64
	LastHitTime *time.Time
	CreatedBy   string
}

func (k *KnownAnswer) Schema(t *storm.Table) {
	// A model's known answers, oldest first; also the model key's index.
	t.Col(&k.Model).OnDelete(storm.Cascade).NoIndex()
	t.Index(&k.Model, &k.CreateTime, &k.ID)
	t.Col(&k.Match).Default("'{}'")
	t.Col(&k.Label).Default("''")
	t.Col(&k.Value).Default("0")
	t.Col(&k.Note).Default("''")
	t.Col(&k.Hits).Default("0")
	t.Col(&k.CreatedBy).Default("''")
	t.Check(storm.RawSQL(`length(label) <= 200`))
	t.Check(storm.RawSQL(`length(note) <= 500`))
	t.Check(storm.RawSQL(`hits >= 0`))
}
