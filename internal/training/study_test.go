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

package training

import (
	"context"
	"errors"
	"testing"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
)

func studyOf(t *testing.T, name, target, csv string, s store.Settings) (Result, error) {
	t.Helper()
	a, ok := arch.Lookup(name)
	if !ok {
		t.Fatalf("no model type %q", name)
	}
	drop := map[string]string{"label": "orders", "orders": "label"}[target]
	src := Source{Kind: store.DatasetTable, CSV: dropColumn([]byte(csv), drop), Target: target}
	s.Study = true
	var last int
	res, err := Fit(context.Background(), Task{Arch: a, Source: src, Settings: s}, func(_, step, steps int, _ []store.Epoch) {
		if steps != 1000 || step < 0 || step > 1000 {
			t.Errorf("progress %d of %d, want 0 to 1000 of 1000", step, steps)
		}
		last = step
	})
	if err == nil && last != 1000 {
		t.Errorf("progress ended at %d, want 1000", last)
	}
	return res, err
}

func TestStudyLearner(t *testing.T) {
	res, err := studyOf(t, "table-forest", "label", regionTable(600, 3), store.Settings{Epochs: 1, HoldOut: 0.2})
	if err != nil {
		t.Fatal(err)
	}
	if len(res.Weights) != 0 {
		t.Error("a study made a model")
	}
	r := res.Report
	if r == nil || r.Kind != "study" || r.Study == nil {
		t.Fatalf("report %+v", r)
	}
	s := r.Study
	if len(s.Curve) != 5 {
		t.Fatalf("curve has %d points, want 5: %+v", len(s.Curve), s.Curve)
	}
	if s.Curve[0].Rows != 48 || s.Curve[4].Rows != 480 {
		t.Errorf("curve learned from %d to %d rows, want 48 to 480", s.Curve[0].Rows, s.Curve[4].Rows)
	}
	for _, p := range s.Curve {
		if p.Test <= 0 || p.Test > 1 || p.Learned <= 0 || p.Learned > 1 {
			t.Errorf("point %+v out of range", p)
		}
	}
	// The answer follows the region exactly: with all the rows it should
	// be nearly always right.
	if s.Curve[4].Test < 0.9 {
		t.Errorf("all the rows scored %.2f", s.Curve[4].Test)
	}
	if len(s.Splits) != StudyFolds {
		t.Errorf("%d splits, want %d", len(s.Splits), StudyFolds)
	}
	if len(s.Passes) != 0 || s.Ran != 0 {
		t.Error("a learner has no passes to study")
	}
	if s.Fits != StudyFits(arch.Architecture{Learner: &arch.Learner{}}) {
		t.Errorf("fits %d", s.Fits)
	}
	// 120 kept aside, less any exact copies of rows it learned from.
	if r.Examples < 100 || r.Examples > 120 {
		t.Errorf("scored on %d, want about 120", r.Examples)
	}
}

func TestStudyNetwork(t *testing.T) {
	res, err := studyOf(t, "number-mlp", "orders", regionTable(300, 4), store.Settings{Epochs: 3, BatchSize: 32, LearningRate: 0.01, HoldOut: 0.2})
	if err != nil {
		t.Fatal(err)
	}
	s := res.Report.Study
	if s.Ran != 3 || len(s.Passes) != 6 {
		t.Fatalf("ran %d, %d passes, want 3 and 6", s.Ran, len(s.Passes))
	}
	for i, p := range s.Passes {
		if p.Pass != i+1 {
			t.Errorf("pass %d numbered %d", i+1, p.Pass)
		}
	}
	if s.Fits != 11 {
		t.Errorf("taught %d times, want 11", s.Fits)
	}
}

func TestStudyEdges(t *testing.T) {
	// Nothing kept aside: a fifth is kept aside for the curve.
	res, err := studyOf(t, "table-linear", "label", regionTable(200, 5), store.Settings{Epochs: 1})
	if err != nil {
		t.Fatal(err)
	}
	if res.Report.Examples != 40 || res.Report.Study.Curve[len(res.Report.Study.Curve)-1].Rows != 160 {
		t.Errorf("kept %d aside, learned from %d", res.Report.Examples, res.Report.Study.Curve[len(res.Report.Study.Curve)-1].Rows)
	}
	// Few rows: the parts under MinRows are left off the curve.
	res, err = studyOf(t, "table-linear", "label", regionTable(40, 6), store.Settings{Epochs: 1, HoldOut: 0.2})
	if err != nil {
		t.Fatal(err)
	}
	for _, p := range res.Report.Study.Curve {
		if p.Rows < MinRows {
			t.Errorf("learned from only %d rows", p.Rows)
		}
	}
	// Too few to study at all.
	if _, err := studyOf(t, "table-linear", "label", regionTable(20, 7), store.Settings{Epochs: 1, HoldOut: 0.2}); !errors.Is(err, ErrBadTable) {
		t.Errorf("20 rows: %v", err)
	}
	// Balanced runs are studied on the real rows alone, and say so.
	res, err = studyOf(t, "table-linear", "label", regionTable(200, 8), store.Settings{Epochs: 1, HoldOut: 0.2, Balance: true})
	if err != nil {
		t.Fatal(err)
	}
	if !res.Report.Study.Unbalanced {
		t.Error("a balanced run's study doesn't say it was studied without made-up rows")
	}
	// Kinds that can't be studied.
	for _, name := range []string{"find-groups", "forecast"} {
		if _, err := studyOf(t, name, "label", regionTable(100, 9), store.Settings{Epochs: 1}); !errors.Is(err, ErrNoStudy) {
			t.Errorf("%s: %v", name, err)
		}
	}
}

func TestStudyable(t *testing.T) {
	for _, c := range []struct {
		name string
		kind store.DatasetKind
		want bool
	}{
		{"table-forest", store.DatasetTable, true},
		{"table-mlp", store.DatasetTable, true},
		{"photo-cnn", store.DatasetPhotos, true},
		{"mnist-cnn", store.DatasetMNIST, false},
		{"find-groups", store.DatasetTable, false},
		{"find-things", store.DatasetPhotos, false},
	} {
		a, _ := arch.Lookup(c.name)
		if got := Studyable(a, c.kind); got != c.want {
			t.Errorf("%s on %v: %v, want %v", c.name, c.kind, got, c.want)
		}
	}
}
