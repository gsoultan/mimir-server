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

// Connection is a saved way to reach a database, storage or a web API,
// set up once and picked wherever data is read. Settings holds the fields
// people can see again (host, port, database, user, bucket, address, how
// an API signs in) as jsonb; Secret holds the password, secret access key
// or API key, sealed like Dataset.DSN, and is never sent to clients.
//
// Datasets, scorings, visit plans and forecasts that read through a
// connection name it in their ConnectionID; editing the connection
// rewrites their DSN, so a changed password reaches them all.
type Connection struct {
	Record
	Named
	TeamOwned
	// Kind is "postgres", "mysql", "sqlite", "s3", "r2", "other" (any
	// S3-compatible storage) or "webapi".
	Kind     string
	Settings storm.JSON
	Secret   string
	// The last test: when, whether it worked and what it said.
	CheckTime    *time.Time
	CheckOK      bool
	CheckMessage string
	CreatedBy    string
}

func (c *Connection) Schema(t *storm.Table) {
	t.Col(&c.Kind).Immutable()
	t.Col(&c.Settings).Default("'{}'").ConvertFrom(storm.JSONText)
	// Not Immutable: editing a connection replaces its sealed secret.
	t.Col(&c.Secret).Default("''")
	t.Col(&c.CheckOK).Default("false")
	t.Col(&c.CheckMessage).Default("''")
	t.Col(&c.CreatedBy).Default("''")
	// A team's connections go with it. Names are unique in a team, so a
	// picker never shows two alike; that index is also the team key's.
	t.Col(&c.Team).OnDelete(storm.Cascade).NoIndex()
	t.Unique(&c.Team, &c.Name)
	t.Check(storm.RawSQL(`kind IN ('postgres', 'mysql', 'sqlite', 's3', 'r2', 'other', 'webapi')`))
	t.Check(storm.RawSQL(`length(check_message) <= 1000`))
}
