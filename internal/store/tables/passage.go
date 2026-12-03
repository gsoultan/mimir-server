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
	"github.com/gsoultan/storm/v2"
)

// Passage is a piece of a document, a few paragraphs long: its text, kept
// searchable by words (Search, which PostgreSQL maintains), and its
// embedding (Vector: a float32 scale, then one signed byte per number).
// CollectionID repeats the document's collection so a search reads one
// index.
type Passage struct {
	Record
	Document   Document
	Collection Collection
	Number     int32
	Text       string
	Vector     []byte
	// StartSeconds and EndSeconds are when a recording's passage is said,
	// from the recording's start; both 0 for other files.
	StartSeconds float64
	EndSeconds   float64
	// Search is last: a zero-size field anywhere else shares its address
	// with the next one, and Schema tells columns apart by address.
	Search storm.TSVector
}

func (p *Passage) Schema(t *storm.Table) {
	t.Col(&p.Document).OnDelete(storm.Cascade).Immutable()   // indexed, for the cascade
	t.Col(&p.Collection).OnDelete(storm.Cascade).Immutable() // indexed, for the cascade and the vectors' load
	t.Col(&p.Number).Immutable()
	t.Col(&p.Text).Immutable()
	t.Col(&p.Vector).Immutable()
	t.Col(&p.StartSeconds).Default("0").Immutable()
	t.Col(&p.EndSeconds).Default("0").Immutable()
	// English, as PostgreSQL reads a search by default: a query's words
	// are cut to their stems by the same rules as the passage's.
	t.Col(&p.Search).Generated(storm.RawSQL(`to_tsvector('english', text)`))
	t.Index(&p.Search).Using("gin")
	t.Check(storm.RawSQL(`number >= 1`))
	t.Check(storm.RawSQL(`start_seconds >= 0 AND end_seconds >= start_seconds`))
}
