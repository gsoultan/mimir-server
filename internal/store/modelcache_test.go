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

// TestGetForAnswerSeesChanges reads a model through the answering cache:
// a change or delete made on this server shows at once, a caller changing
// what it got changes nothing for the next, and a model read from before
// a change is never kept.
func TestGetForAnswerSeesChanges(t *testing.T) {
	ctx := context.Background()
	s := open(t)
	m, err := s.Create(ctx, Model{Name: "digits", Architecture: "mnist-mlp", Labels: []string{"0", "1"}, InputShape: []int{784}}, []byte("w"))
	if err != nil {
		t.Fatal(err)
	}
	got, err := s.GetForAnswer(ctx, m.ID)
	if err != nil || got.Name != "digits" {
		t.Fatalf("GetForAnswer = %+v, %v", got, err)
	}
	got.Labels[0], got.InputShape[0] = "changed", 1
	again, _ := s.GetForAnswer(ctx, m.ID)
	if again.Labels[0] != "0" || again.InputShape[0] != 784 {
		t.Fatalf("a caller's change reached the cache: %+v", again)
	}

	if _, err := s.SetCutoff(ctx, m.ID, Cutoff{Label: "1", Percent: 70}); err != nil {
		t.Fatal(err)
	}
	if got, _ := s.GetForAnswer(ctx, m.ID); got.Cutoff.Percent != 70 {
		t.Fatalf("cutoff after change: %+v", got.Cutoff)
	}
	if _, err := s.Update(ctx, m.ID, "renamed", ""); err != nil {
		t.Fatal(err)
	}
	if got, _ := s.GetForAnswer(ctx, m.ID); got.Name != "renamed" {
		t.Fatalf("name after change: %q", got.Name)
	}

	// A row read before a change, put after it, isn't kept.
	gen, _, _ := s.models.get(m.ID)
	old, _ := s.Get(ctx, m.ID)
	if _, err := s.Update(ctx, m.ID, "newer", ""); err != nil {
		t.Fatal(err)
	}
	s.models.put(gen, old)
	if got, _ := s.GetForAnswer(ctx, m.ID); got.Name != "newer" {
		t.Fatalf("stale row kept: %q", got.Name)
	}

	if err := s.Delete(ctx, m.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := s.GetForAnswer(ctx, m.ID); !errors.Is(err, ErrNotFound) {
		t.Fatalf("after delete: %v", err)
	}
}
