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

// Collection is a team's set of documents to answer questions from. Its
// passages' embeddings are made by EmbeddingModel, so deleting that model
// deletes the collection; LanguageModelID, which writes the answers, is a
// plain-text reference that can be changed, and asking fails while it
// names a deleted model. RerankModelID, also plain text, is a re-ranker
// that orders the passages found, or empty.
type Collection struct {
	Record
	Named
	TeamOwned
	EmbeddingModel  Model
	LanguageModelID string
	RerankModelID   string
	Instructions    string
	CreatedBy       string
	// Kind is "documents", searched and asked, or "photos", searched by
	// words with a photo search model as its EmbeddingModel.
	Kind string
	// SpeechModelID writes down the recordings added to a documents
	// collection; "" when it takes none.
	SpeechModelID string
}

func (c *Collection) Schema(t *storm.Table) {
	t.Col(&c.EmbeddingModel).OnDelete(storm.Cascade).Immutable() // indexed, for the cascade
	t.Col(&c.LanguageModelID).Default("''")
	t.Col(&c.RerankModelID).Default("''")
	t.Col(&c.Instructions).Default("''")
	t.Col(&c.CreatedBy).Default("''").Immutable()
	t.Col(&c.Kind).Default("'documents'").Immutable()
	t.Col(&c.SpeechModelID).Default("''")
	t.Check(storm.RawSQL(`kind IN ('documents', 'photos')`))
	// A team's collections, by name; also the team key's index.
	t.Col(&c.Team).NoIndex()
	t.Index(&c.Team, &c.Name, &c.ID)
}
