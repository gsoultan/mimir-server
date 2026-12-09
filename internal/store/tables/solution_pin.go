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

// SolutionPin is a solution a person keeps in the menu: one they built
// (own), a visit plan, a document collection or Ask your data. Ref is the
// solution's, plan's or collection's id as plain text, so deleting the solution leaves a pin that the list
// skips and the next change drops. Position orders a person's pins.
type SolutionPin struct {
	User     User
	Kind     string
	Ref      string
	Position int32
}

func (p *SolutionPin) Schema(t *storm.Table) {
	t.PrimaryKey(&p.User, &p.Kind, &p.Ref)
	t.Col(&p.User).OnDelete(storm.Cascade).NoIndex() // the key's first column
	t.Col(&p.Ref).Default("''")
	t.Check(storm.RawSQL(`kind IN ('own', 'forecast', 'visits', 'documents', 'ask')`))
}
