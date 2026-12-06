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

package exam

import (
	"context"
	"errors"
	"testing"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
)

func TestTake(t *testing.T) {
	a, ok := arch.Lookup("table-mlp")
	if !ok {
		t.Fatal("no table-mlp")
	}
	m := store.Model{
		Columns:    []schema.Column{{Name: "width", Kind: schema.Number}},
		Features:   []string{"width"},
		InputShape: []int{1},
		Labels:     []string{"apple", "pear"},
	}
	if why := Supported(m, a); why != "" {
		t.Fatalf("Supported = %q", why)
	}
	if why := Supported(store.Model{}, a); why == "" {
		t.Fatal("a model with no columns is supported")
	}
	qs := []store.TestQuestion{
		{ID: "1", Fields: map[string]string{"width": "1"}, Label: "apple"},
		{ID: "2", Fields: map[string]string{"width": "-1"}, Label: "apple"},
		{ID: "3", Fields: map[string]string{"width": "0"}, Label: "pear"},
	}
	// Apple for a positive width; the third question can't be answered.
	run := func(_ context.Context, in []float32) (runtime.Result, error) {
		switch {
		case in[0] == 0:
			return runtime.Result{}, errors.New("broken")
		case in[0] > 0:
			return runtime.Result{Output: []float32{2, 0}, Probability: []float32{0.9, 0.1}}, nil
		}
		return runtime.Result{Output: []float32{0, 2}, Probability: []float32{0.1, 0.9}}, nil
	}
	m.Features = nil // encode the raw column
	s := Take(context.Background(), a, m, runtime.Cutoff{}, qs, run)
	if s.Total != 3 || s.Right != 1 || len(s.Results) != 3 {
		t.Fatalf("Take = %+v", s)
	}
	if r := s.Results; !r[0].Right || r[0].Label != "apple" || r[1].Right || r[1].Label != "pear" || r[2].Right || r[2].Err == "" {
		t.Fatalf("results %+v", r)
	}
	if !(Score{Right: 1}).Fewer(Score{Right: 2}) || (Score{Right: 2}).Fewer(Score{Right: 2}) {
		t.Fatal("Fewer")
	}
}
