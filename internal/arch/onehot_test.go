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

package arch

import (
	"context"
	"math"
	"testing"

	"github.com/gsoultan/mimir/neighbors"
	"github.com/gsoultan/mimir/tabular"
)

// TestKeepOneHot checks that nearest neighbours leaves a 0-or-1 feature
// unscaled and keeps standardizing the rest, so a rare category's 1 is
// one unit from its 0, not seven deviations.
func TestKeepOneHot(t *testing.T) {
	d := tabular.Data{Features: 2}
	for i := range 100 {
		rare := float32(0)
		if i%50 == 0 {
			rare = 1 // 2% of rows
		}
		d.X = append(d.X, float32(i*10), rare)
		d.Y = append(d.Y, float32(i%2))
	}
	m, err := neighbors.Fit(context.Background(), d, tabular.Classification, neighbors.K(3))
	if err != nil {
		t.Fatal(err)
	}
	numStd := m.Std[0]
	keepOneHot(m)
	if m.Std[1] != 1 {
		t.Fatalf("the one-hot feature is scaled by %v, want 1", m.Std[1])
	}
	if m.Std[0] != numStd {
		t.Fatalf("the number feature's scale changed from %v to %v", numStd, m.Std[0])
	}
	for i := range 100 {
		got := m.X[i*2+1] + m.Mean[1]
		if want := d.X[i*2+1]; math.Abs(float64(got-want)) > 1e-6 {
			t.Fatalf("row %d: one-hot value %v, want %v", i, got, want)
		}
	}
}
