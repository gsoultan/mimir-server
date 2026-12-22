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

package api

import (
	"slices"
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/history"
	"github.com/gsoultan/mimir-server/internal/sample"
)

func TestIDsIn(t *testing.T) {
	who := []string{"customer_id", "product"}
	for _, c := range []struct {
		matches map[string]string
		list    []string
		want    []int
		missing string
	}{
		{nil, []string{"product", "name", "customer_id"}, []int{2, 0}, ""},
		{map[string]string{"product": "item"}, []string{"customer_id", "item"}, []int{0, 1}, ""},
		{nil, []string{"Customer ID", "product name"}, []int{0, 1}, ""},
		{nil, []string{"customer_id", "name"}, nil, "product"},
		// One column can't be guessed for two.
		{nil, []string{"customer_id product"}, nil, "product"},
	} {
		got, missing := idsIn(who, c.matches, c.list)
		if !slices.Equal(got, c.want) || missing != c.missing {
			t.Errorf("%v: %v, missing %q; want %v, %q", c.list, got, missing, c.want, c.missing)
		}
	}
}

func TestLastPerSeveralIDs(t *testing.T) {
	rows := []byte("customer,product,n\nA,tea,1\nA,milk,2\nA,tea,3\nB,tea,4\n,tea,5\nB,,6\nB,,7\n")
	next, n, err := lastPerID(rows, []int{0, 1})
	if err != nil {
		t.Fatal(err)
	}
	got, err := collect(next)
	if err != nil {
		t.Fatal(err)
	}
	var ns []string
	for _, r := range got {
		ns = append(ns, r[2])
	}
	if s := strings.Join(ns, " "); s != "2 3 4 5 6 7" || n != 6 {
		t.Errorf("kept %q of %d", s, n)
	}
}

// TestSampledBy samples every table of a history by the same column, and
// a table without it by none.
func TestSampledBy(t *testing.T) {
	spec := history.Spec{
		Logs: []history.Log{
			{Who: "customer", Also: []string{"product"}, When: "day", Query: "orders"},
			{Who: "", Also: []string{"item"}, When: "day", Query: "prices"},
		},
	}
	var by []string
	read := func(_ int, _ string, p sample.Plan) (dbsource.Result, sample.Report, error) {
		by = append(by, p.Who)
		return dbsource.Result{}, sample.Report{}, nil
	}
	if _, _, err := sampleHistory(spec, read); err != nil || !slices.Equal(by, []string{"product", "item"}) {
		t.Errorf("sampled by %v, %v", by, err)
	}
	by, spec.Details = nil, &history.Details{Who: "id", Query: "customers"}
	if _, _, err := sampleHistory(spec, read); err != nil || !slices.Equal(by, []string{"customer", "", "id"}) {
		t.Errorf("sampled by %v, %v", by, err)
	}
}
