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
	"reflect"
	"strings"
	"testing"
)

func TestRoundTrip(t *testing.T) {
	cases := []struct{ kind, dsn string }{
		{"postgres", "postgres://reader:p%40ss@db.example.com:5433/shop?sslmode=require"},
		{"mysql", "reader:pass@tcp(db.example.com:3307)/shop"},
		{"sqlite", "/data/shop.db"},
	}
	for _, c := range cases {
		s, secret, err := Parse(c.kind, c.dsn)
		if err != nil || s.Raw {
			t.Fatalf("Parse(%s) = %+v, %v", c.kind, s, err)
		}
		s, err = Clean(c.kind, s, secret)
		if err != nil {
			t.Fatalf("Clean(%s): %v", c.kind, err)
		}
		_, dsn := Source(c.kind, s, secret)
		back, secret2, err := Parse(c.kind, dsn)
		if err != nil || !reflect.DeepEqual(back, s) || secret2 != secret {
			t.Fatalf("%s: %s read back as %+v %q, %v; want %+v %q", c.kind, dsn, back, secret2, err, s, secret)
		}
	}
}

func TestParseKeepsWhatFieldsCantHold(t *testing.T) {
	for _, dsn := range []string{
		"host=db user=reader dbname=shop",
		"postgres://reader@a,b/shop",
		"postgres://reader@db/shop?application_name=x",
	} {
		s, secret, err := Parse("postgres", dsn)
		if err != nil || !s.Raw || secret != dsn {
			t.Fatalf("Parse(%q) = %+v %q, %v", dsn, s, secret, err)
		}
		if _, got := Source("postgres", s, secret); got != dsn {
			t.Fatalf("raw source %q", got)
		}
	}
}

func TestClean(t *testing.T) {
	s, err := Clean("postgres", Settings{Host: " db ", Database: "shop", User: "reader"}, "pw")
	if err != nil || s.Port != 5432 || s.SSL != "prefer" || s.Host != "db" {
		t.Fatalf("defaults: %+v, %v", s, err)
	}
	for _, bad := range []Settings{{}, {Host: "db"}, {Host: "db", Database: "x"}, {Host: "u@db", Database: "x", User: "u"}, {Host: "db", Port: 70000, Database: "x", User: "u"}} {
		if _, err := Clean("postgres", bad, ""); err == nil {
			t.Fatalf("Clean(%+v) passed", bad)
		}
	}
	if _, err := Clean("webapi", Settings{Address: "ftp://x"}, ""); err == nil {
		t.Fatal("non-http address passed")
	}
	if s, err := Clean("webapi", Settings{Address: "https://api.example.com/v1", Auth: "bearer", Username: "dropped"}, "tok"); err != nil || s.Username != "" || s.Auth != "bearer" {
		t.Fatalf("webapi: %+v, %v", s, err)
	}
	if _, err := Clean("nope", Settings{}, ""); err == nil {
		t.Fatal("unknown kind passed")
	}
}

func TestFromSourceAndName(t *testing.T) {
	kind, s, secret, err := FromSource("postgres", "postgres://reader:pw@db.example.com:5432/shop")
	if err != nil || kind != "postgres" || secret != "pw" || Name(kind, s) != "shop on db.example.com" {
		t.Fatalf("FromSource = %s %+v %q, %v", kind, s, secret, err)
	}
	if !strings.Contains(Summary(kind, s), "db.example.com:5432") {
		t.Fatalf("summary %q", Summary(kind, s))
	}
}
