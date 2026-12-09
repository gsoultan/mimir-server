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

// UserTemplate is a starting point people in a team made themselves,
// listed beside the built-in templates: a question, the columns its data
// needs and tips. Body holds the template as templates.Template keeps it
// (jsonb), without its id, name or category. It never holds rows of
// anyone's data.
type UserTemplate struct {
	Record
	Named
	TeamOwned
	Body storm.JSON
	// Private shows it only to CreatedBy; otherwise the whole team sees
	// it.
	Private bool
	// CreatedBy is the id of the user who made it.
	CreatedBy  string
	UpdateTime time.Time
}

func (u *UserTemplate) Schema(t *storm.Table) {
	t.Col(&u.Body).Default("'{}'")
	t.Col(&u.Private).Default("false")
	t.Col(&u.CreatedBy).Default("''").Immutable()
	// A team's templates go with it. Names are unique in a team, so the
	// list never shows two alike; that index is also the team key's.
	t.Col(&u.Team).OnDelete(storm.Cascade).NoIndex()
	t.Unique(&u.Team, &u.Name)
}
