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

package conns

import (
	"errors"
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/dbsource"
)

// A database read through workers keeps its workers, in order and once
// each, and its source names them and the database the workers open.
func TestVia(t *testing.T) {
	s, err := Clean("postgres", Settings{Host: "db.internal", Database: "shop", User: "ro", Via: []string{" w1 ", "w2", "w1", ""}}, "pw")
	if err != nil || strings.Join(s.Via, ",") != "w1,w2" {
		t.Fatalf("Clean = %v, %v", s.Via, err)
	}
	driver, dsn := Source("postgres", s, "pw")
	if driver != dbsource.Remote {
		t.Fatalf("driver = %q", driver)
	}
	r, err := dbsource.ParseRemote(dsn)
	if err != nil || r.Driver != "postgres" || !strings.Contains(r.DSN, "ro:pw@db.internal:5432/shop") || strings.Join(r.Workers, ",") != "w1,w2" {
		t.Fatalf("ParseRemote = %+v, %v", r, err)
	}
	if d := dbsource.Dialect(driver, dsn); d != "postgres" {
		t.Fatalf("Dialect = %q", d)
	}
	kind, back, secret, err := FromSource(driver, dsn)
	if err != nil || kind != "postgres" || secret != "pw" || strings.Join(back.Via, ",") != "w1,w2" || back.Host != "db.internal" {
		t.Fatalf("FromSource = %q %+v %q %v", kind, back, secret, err)
	}
	// A connection string kept whole keeps its workers too.
	raw, err := Clean("mysql", Settings{Raw: true, Via: []string{"w1"}}, "u:p@tcp(db:3306)/shop")
	if err != nil || len(raw.Via) != 1 {
		t.Fatalf("raw: %v, %v", raw, err)
	}
	if d, _ := Source("mysql", raw, "u:p@tcp(db:3306)/shop"); d != dbsource.Remote {
		t.Fatalf("raw driver = %q", d)
	}

	for _, kind := range []string{"sqlite", "s3", "webapi"} {
		if _, err := Clean(kind, Settings{Path: "/x.db", Bucket: "b", AccessKeyID: "k", Address: "https://x", Via: []string{"w1"}}, "s"); !errors.Is(err, ErrBad) {
			t.Errorf("%s through a worker: %v", kind, err)
		}
	}
	many := make([]string, MaxVia+1)
	for i := range many {
		many[i] = string(rune('a' + i))
	}
	if _, err := Clean("postgres", Settings{Host: "h", Database: "d", User: "u", Via: many}, "p"); !errors.Is(err, ErrBad) {
		t.Errorf("too many workers: %v", err)
	}
	// Without workers nothing changes.
	if d, _ := Source("postgres", Settings{Host: "h", Port: 5432, Database: "d", User: "u"}, "p"); d != "postgres" {
		t.Fatalf("direct driver = %q", d)
	}
}

// With no reader set, a read through workers says so rather than fail
// oddly, and a broken source is a bad query.
func TestRemoteWithoutReader(t *testing.T) {
	_, dsn := Source("postgres", Settings{Host: "h", Port: 5432, Database: "d", User: "u", Via: []string{"w1"}}, "p")
	if _, err := dbsource.Fetch(t.Context(), dbsource.Remote, dsn, "SELECT 1, 2", 0, nil); !errors.Is(err, dbsource.ErrNoReader) {
		t.Fatalf("err = %v", err)
	}
	if _, err := dbsource.Fetch(t.Context(), dbsource.Remote, "{", "SELECT 1, 2", 0, nil); !errors.Is(err, dbsource.ErrBadQuery) {
		t.Fatalf("err = %v", err)
	}
	if _, _, err := dbsource.Serve(t.Context(), "rows", dbsource.Remote, dsn, "SELECT 1, 2", nil, nil, nil); !errors.Is(err, dbsource.ErrBadQuery) {
		t.Fatalf("a worker passing a read on: %v", err)
	}
}
