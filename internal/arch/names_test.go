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
	"slices"
	"testing"

	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir/cluster"
)

func TestGroupNames(t *testing.T) {
	cols := []schema.Column{
		{Name: "region", Kind: schema.Category, Values: []string{"north", "south"}},
		{Name: "spend", Kind: schema.Number},
		{Name: "age", Kind: schema.Number},
	}
	// Features: region=north, region=south, spend, age.
	means := func(centers ...float32) *cluster.Means {
		return &cluster.Means{Features: 4, Centers: centers}
	}
	cases := []struct {
		name    string
		centers []float32
		want    []string
	}{
		{"apart at once", []float32{
			1.2, -1.2, 0.3, 0,
			-1.2, 1.2, 0, 0.1,
		}, []string{"Group 1: region north", "Group 2: region south"}},
		{"same top, told apart by the next", []float32{
			1.0, -1.0, 0.8, 0,
			1.1, -1.1, -0.9, 0,
			-1.5, 1.5, 0, 0,
		}, []string{"Group 1: region north, high spend", "Group 2: region north, low spend", "Group 3: region south"}},
		{"nothing sets it apart", []float32{
			0.1, -0.1, 0, 0,
			0.1, 0, 0.2, 0,
		}, []string{"Group 1", "Group 2"}},
		{"the same centers keep the same words", []float32{
			1.0, -1.0, 0, 0,
			1.0, -1.0, 0, 0,
		}, []string{"Group 1: region north", "Group 2: region north"}},
	}
	for _, c := range cases {
		got := groupNames(means(c.centers...), cols)
		if !slices.Equal(got, c.want) {
			t.Errorf("%s: got %q, want %q", c.name, got, c.want)
		}
	}
}
