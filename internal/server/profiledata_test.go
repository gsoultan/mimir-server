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

package server_test

import (
	"context"
	"database/sql"
	"fmt"
	"path/filepath"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// TestProfileData profiles tables that aren't saved: a log of readings
// reads as a history of each machine, a list of applications as a table
// with its answer, and nothing is kept.
func TestProfileData(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)

	var log strings.Builder
	log.WriteString("machine_id,read_at,temperature_c\n")
	for d := 1; d <= 28; d++ {
		for m := 1; m <= 4; m++ {
			fmt.Fprintf(&log, "M%02d,2026-06-%02d,%d\n", m, d, 60+m+d%5)
		}
	}
	res, err := own.datasets.ProfileData(ctx, connect.NewRequest(&mimirv1.ProfileDataRequest{Csv: []byte(log.String())}))
	if err != nil {
		t.Fatal(err)
	}
	p := res.Msg.GetProfile()
	if p.GetShape() != mimirv1.DataShape_DATA_SHAPE_HISTORY || p.GetWho() != "machine_id" || p.GetWhen() != "read_at" {
		t.Errorf("readings read as shape %v, who %q, when %q; want a history of machine_id by read_at", p.GetShape(), p.GetWho(), p.GetWhen())
	}
	if p.GetRows() != 112 {
		t.Errorf("rows = %d, want 112", p.GetRows())
	}

	var table strings.Builder
	table.WriteString("application_id,income,approved\n")
	for i := 1; i <= 60; i++ {
		ans := "no"
		if i%3 != 0 {
			ans = "yes"
		}
		fmt.Fprintf(&table, "A-%04d,%d,%s\n", i, 3000+i*100, ans)
	}
	res, err = own.datasets.ProfileData(ctx, connect.NewRequest(&mimirv1.ProfileDataRequest{Csv: []byte(table.String()), Answer: "approved"}))
	if err != nil {
		t.Fatal(err)
	}
	if got := res.Msg.GetProfile().GetShape(); got != mimirv1.DataShape_DATA_SHAPE_TABLE {
		t.Errorf("applications read as %v, want a table", got)
	}

	if _, err := own.datasets.ProfileData(ctx, connect.NewRequest(&mimirv1.ProfileDataRequest{})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Errorf("nothing to profile: err = %v, want invalid argument", err)
	}
	list, err := own.datasets.ListDatasets(ctx, connect.NewRequest(&mimirv1.ListDatasetsRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	if n := len(list.Msg.GetDatasets()); n != 0 {
		t.Errorf("profiling kept %d datasets, want none", n)
	}
}

// TestProfileDataBigQuery profiles a query whose rows come to more than
// the upload limit: that limit is for files, so the query is read.
func TestProfileDataBigQuery(t *testing.T) {
	if testing.Short() {
		t.Skip("builds a table bigger than the upload limit")
	}
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)

	path := filepath.Join(t.TempDir(), "notes.db")
	db, err := sql.Open("sqlite", path)
	if err != nil {
		t.Fatal(err)
	}
	const rows = 70_000 // 1,000 characters of note each: about 70 MB as CSV
	for _, q := range []string{
		"CREATE TABLE notes (id INTEGER, note TEXT, done TEXT)",
		fmt.Sprintf("WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x < %d) INSERT INTO notes SELECT x, hex(zeroblob(500)), CASE WHEN x %% 3 = 0 THEN 'no' ELSE 'yes' END FROM n", rows),
	} {
		if _, err := db.Exec(q); err != nil {
			t.Fatal(err)
		}
	}
	db.Close()

	res, err := own.datasets.ProfileData(ctx, connect.NewRequest(&mimirv1.ProfileDataRequest{
		Connection: &mimirv1.Connection{Driver: "sqlite", Dsn: path},
		Query:      "SELECT id, note, done FROM notes",
		Answer:     "done",
	}))
	if err != nil {
		t.Fatalf("a big query was refused: %v", err)
	}
	if got := res.Msg.GetProfile().GetRows(); got != rows {
		t.Errorf("rows = %d, want %d", got, rows)
	}
	// Every row fits, so all are kept, and the profile says how many could be.
	if s := res.Msg.GetProfile().GetSample(); s.GetMethod() != "all" || s.GetSeen() != rows || s.GetKept() != rows || s.GetLimit() < rows || s.GetRowBytes() <= 0 {
		t.Errorf("sample = %v", s)
	}

	big := make([]byte, 64<<20+1)
	if _, err := own.datasets.ProfileData(ctx, connect.NewRequest(&mimirv1.ProfileDataRequest{Csv: big})); connect.CodeOf(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "too big") {
		t.Errorf("a file over the limit: err = %v, want too big", err)
	}
}
