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
	"testing"
)

func TestUserTemplates(t *testing.T) {
	s := open(t)
	ctx := context.Background()
	a, err := s.CreateUserTemplate(ctx, UserTemplate{Name: "Late delivery", Body: []byte(`{"kind":"yes_no"}`), CreatedBy: "u1"})
	if err != nil {
		t.Fatal(err)
	}
	if _, err := s.CreateUserTemplate(ctx, UserTemplate{Name: "Late delivery", Body: []byte(`{}`), CreatedBy: "u2"}); !errors.Is(err, ErrTemplateTaken) {
		t.Fatalf("same name: %v, want ErrTemplateTaken", err)
	}
	if _, err := s.CreateUserTemplate(ctx, UserTemplate{Name: "Mine only", Body: []byte(`{}`), Private: true, CreatedBy: "u2"}); err != nil {
		t.Fatal(err)
	}
	// u1 sees the shared one; u2 sees it and their private one.
	if l, err := s.ListUserTemplates(ctx, DefaultTeam, "u1"); err != nil || len(l) != 1 || l[0].Name != "Late delivery" {
		t.Fatalf("u1 list = %+v, %v", l, err)
	}
	if l, _ := s.ListUserTemplates(ctx, DefaultTeam, "u2"); len(l) != 2 {
		t.Fatalf("u2 list = %d, want 2", len(l))
	}
	a.Name, a.Body, a.Private = "Late deliveries", []byte(`{"kind":"group"}`), true
	got, err := s.UpdateUserTemplate(ctx, a)
	if err != nil || got.Name != "Late deliveries" || !got.Private || string(got.Body) != `{"kind": "group"}` && string(got.Body) != `{"kind":"group"}` || got.CreatedBy != "u1" || got.TeamID != DefaultTeam {
		t.Fatalf("update = %+v, %v", got, err)
	}
	if l, _ := s.ListUserTemplates(ctx, DefaultTeam, "u3"); len(l) != 0 {
		t.Fatalf("u3 sees %d private templates", len(l))
	}
	if err := s.DeleteUserTemplate(ctx, a.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := s.GetUserTemplate(ctx, a.ID); !errors.Is(err, ErrNotFound) {
		t.Fatalf("after delete: %v", err)
	}
	if err := s.DeleteUserTemplate(ctx, a.ID); !errors.Is(err, ErrNotFound) {
		t.Fatalf("delete twice: %v", err)
	}
}
