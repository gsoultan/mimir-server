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

package store

import (
	"context"
	"errors"
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/conns"
)

func TestConnections(t *testing.T) {
	s := open(t)
	ctx := context.Background()
	set := conns.Settings{Host: "db.example.com", Port: 5432, Database: "shop", User: "reader", SSL: "require"}
	c, err := s.CreateConnection(ctx, Connection{Name: "Shop", Kind: "postgres", Settings: set, Secret: "pw1", CreatedBy: "Gembit"})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := s.CreateConnection(ctx, Connection{Name: "Shop", Kind: "mysql", Settings: set, Secret: "x"}); !errors.Is(err, ErrConnectionTaken) {
		t.Fatalf("same name: %v, want ErrConnectionTaken", err)
	}
	got, err := s.GetConnection(ctx, c.ID)
	if err != nil || got.Secret != "pw1" || got.Settings.Host != "db.example.com" || got.TeamID != DefaultTeam {
		t.Fatalf("get = %+v, %v", got, err)
	}
	if list, _ := s.ListConnections(ctx, DefaultTeam); len(list) != 1 {
		t.Fatalf("list = %d", len(list))
	}

	// A dataset reads through it; a new password reaches the dataset.
	driver, dsn := c.Source()
	if dsn != "postgres://reader:pw1@db.example.com:5432/shop?sslmode=require" {
		t.Fatalf("dsn = %s", dsn)
	}
	d, err := s.CreateDataset(ctx, Dataset{Name: "harvest", Kind: DatasetTable, Rows: 1, Driver: driver, DSN: dsn, ConnectionID: c.ID, Query: "SELECT 1, 2"}, []byte("a,b\n1,2\n"))
	if err != nil {
		t.Fatal(err)
	}
	got.Secret = "pw2"
	if _, err := s.UpdateConnection(ctx, got); err != nil {
		t.Fatal(err)
	}
	if d, _ = s.GetDataset(ctx, d.ID); !strings.Contains(d.DSN, ":pw2@") || d.ConnectionID != c.ID {
		t.Fatalf("dataset after the password changed: %q %q", d.DSN, d.ConnectionID)
	}
	uses, err := s.ConnectionUses(ctx, c.ID)
	if err != nil || len(uses) != 1 || uses[0].Kind != "dataset" || uses[0].Name != "harvest" {
		t.Fatalf("uses = %+v, %v", uses, err)
	}
	if err := s.DeleteConnection(ctx, c.ID); !errors.Is(err, ErrConnectionInUse) {
		t.Fatalf("delete in use: %v", err)
	}
	if err := s.SetConnectionCheck(ctx, c.ID, false, "couldn't sign in", now()); err != nil {
		t.Fatal(err)
	}
	if got, _ = s.GetConnection(ctx, c.ID); got.CheckOK || got.CheckMessage != "couldn't sign in" || got.CheckTime.IsZero() {
		t.Fatalf("check = %+v", got)
	}
	if err := s.DeleteDataset(ctx, d.ID); err != nil {
		t.Fatal(err)
	}
	if err := s.DeleteConnection(ctx, c.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := s.GetConnection(ctx, c.ID); !errors.Is(err, ErrNotFound) {
		t.Fatalf("after delete: %v", err)
	}
}

func TestAdoptConnections(t *testing.T) {
	s := open(t)
	ctx := context.Background()
	dsn := "postgres://reader:pw@db.example.com:5432/shop"
	var ids []string
	for _, name := range []string{"one", "two"} {
		d, err := s.CreateDataset(ctx, Dataset{Name: name, Kind: DatasetTable, Rows: 1, Driver: "postgres", DSN: dsn, Query: "SELECT 1, 2"}, []byte("a,b\n1,2\n"))
		if err != nil {
			t.Fatal(err)
		}
		ids = append(ids, d.ID)
	}
	// A connection already named like the one to be made.
	if _, err := s.CreateConnection(ctx, Connection{Name: "shop on db.example.com", Kind: "sqlite", Settings: conns.Settings{Path: "/x.db"}}); err != nil {
		t.Fatal(err)
	}
	n, err := s.adoptConnections(ctx)
	if err != nil || n != 1 {
		t.Fatalf("adopted %d, %v; want 1", n, err)
	}
	one, _ := s.GetDataset(ctx, ids[0])
	two, _ := s.GetDataset(ctx, ids[1])
	if one.ConnectionID == "" || one.ConnectionID != two.ConnectionID {
		t.Fatalf("connections: %q %q", one.ConnectionID, two.ConnectionID)
	}
	c, err := s.GetConnection(ctx, one.ConnectionID)
	if err != nil || c.Name != "shop on db.example.com (2)" || c.Secret != "pw" || c.Settings.User != "reader" {
		t.Fatalf("made %+v, %v", c, err)
	}
	if _, d := c.Source(); d != dsn+"?sslmode=prefer" {
		t.Errorf("source = %s", d)
	}
	if n, err := s.adoptConnections(ctx); err != nil || n != 0 {
		t.Fatalf("second pass made %d, %v", n, err)
	}
}
