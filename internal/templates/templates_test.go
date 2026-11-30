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

package templates

import (
	"bytes"
	"context"
	"slices"
	"testing"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

func TestCatalog(t *testing.T) {
	cats, tpls := All()
	if len(tpls) != 100 || len(cats) != 8 {
		t.Fatalf("%d templates in %d categories", len(tpls), len(cats))
	}
	seen := map[string]bool{}
	for _, tp := range tpls {
		if seen[tp.ID] {
			t.Errorf("%s twice", tp.ID)
		}
		seen[tp.ID] = true
		if !slices.ContainsFunc(cats, func(c Category) bool { return c.ID == tp.Category }) {
			t.Errorf("%s: no category %q", tp.ID, tp.Category)
		}
		if _, ok := arch.Lookup(tp.Architecture()); !ok {
			t.Errorf("%s: no architecture %q", tp.ID, tp.Architecture())
		}
		switch tp.Data {
		case Photos:
			if len(tp.Folders) < 2 {
				t.Errorf("%s: %d folders", tp.ID, len(tp.Folders))
			}
		default:
			if len(tp.Columns) < 2 || tp.Query() == "" {
				t.Errorf("%s: %d columns, query %q", tp.ID, len(tp.Columns), tp.Query())
			}
			for _, c := range tp.Columns {
				if !c.Kind.Valid() {
					t.Errorf("%s: column %s kind %q", tp.ID, c.Name, c.Kind)
				}
			}
		}
	}
	if _, ok := Get("machine-failure"); !ok {
		t.Fatal("Get")
	}
}

func TestMatch(t *testing.T) {
	tp, _ := Get("machine-failure")
	m := tp.Match([]string{"Machine Type", "AIR_TEMP_C", "speed", "fails_within_7_days"}, map[string]string{"speed_rpm": "speed"})
	if m["machine_type"] != "Machine Type" || m["air_temp_c"] != "AIR_TEMP_C" || m["speed_rpm"] != "speed" || m["torque_nm"] != "" {
		t.Fatalf("%v", m)
	}
	if h := tp.Hints(m); h["Machine Type"] != schema.Category || h["speed"] != schema.Number {
		t.Fatalf("hints %v", h)
	}
}

// examples reads a template's example the way an upload is read and
// returns the dataset row it makes and its check verdict.
func examples(t *testing.T, tp Template) (store.Dataset, []byte, string) {
	t.Helper()
	_, _, b, err := Example(tp)
	if err != nil {
		t.Fatal(err)
	}
	switch tp.Data {
	case Photos:
		arc, err := training.OpenArchive(b)
		if err != nil {
			t.Fatal(err)
		}
		folders, loose := arc.Folders()
		labels, err := training.PhotoLabels(folders)
		if err != nil {
			t.Fatal(err)
		}
		c := CheckPhotos(&tp, folders, loose)
		return store.Dataset{Kind: store.DatasetPhotos, Labels: labels, InputShape: []int{3, schema.PhotoSize, schema.PhotoSize}}, b, c.Verdict
	case PhotoTable:
		arc, err := training.OpenArchive(b)
		if err != nil {
			t.Fatal(err)
		}
		name, csv, err := arc.Table()
		if err != nil {
			t.Fatal(err)
		}
		match := tp.Match(training.Sample(csv, 0)[0], nil)
		tab, err := training.ParseTable(bytes.NewReader(csv), match[tp.Answer().Name], tp.Hints(match))
		if err != nil {
			t.Fatal(err)
		}
		for _, cell := range tab.Photos {
			if arc.Find(name, cell) == "" {
				t.Fatalf("%s: photo %s missing", tp.ID, cell)
			}
		}
		d := store.Dataset{Kind: store.DatasetPhotoTable}
		tab.Describe(&d)
		return d, b, CheckTable(&tp, tab, match, nil).Verdict
	}
	match := tp.Match(training.Sample(b, 0)[0], nil)
	tab, err := training.ParseTable(bytes.NewReader(b), match[tp.Answer().Name], tp.Hints(match))
	if err != nil {
		t.Fatal(err)
	}
	for _, c := range tp.Inputs() {
		i := slices.IndexFunc(tab.Columns, func(x schema.Column) bool { return x.Name == c.Name })
		if i < 0 || tab.Columns[i].Kind != c.Kind {
			t.Errorf("%s: column %s read as %v", tp.ID, c.Name, tab.Columns)
		}
	}
	d := store.Dataset{Kind: store.DatasetTable}
	tab.Describe(&d)
	return d, b, CheckTable(&tp, tab, match, nil).Verdict
}

func TestExamples(t *testing.T) {
	_, tpls := All()
	for _, tp := range tpls {
		t.Run(tp.ID, func(t *testing.T) {
			d, _, verdict := examples(t, tp)
			if verdict == "bad" {
				t.Errorf("verdict %s", verdict)
			}
			if !slices.Contains(training.Architectures(d), tp.Architecture()) {
				t.Errorf("%s isn't offered: %v", tp.Architecture(), training.Architectures(d))
			}
		})
	}
}

// TestTeach teaches one template of each model type from its example and
// checks it learned more than guessing would.
func TestTeach(t *testing.T) {
	if testing.Short() {
		t.Skip("trains models")
	}
	for _, c := range []struct {
		id    string
		epoch int
		want  float64
		// mae, when set, is the most typical error allowed, for a model
		// whose accuracy isn't measured.
		mae float64
	}{
		{id: "account-churn", epoch: 6, want: 0.85},
		{id: "review-mood", epoch: 4, want: 0.8},
		// Its examples have ten columns that each matter a little, so a
		// share of the spread stays unexplained.
		{id: "energy-use", epoch: 12, want: 0.4},
		{id: "surface-defect", epoch: 4, want: 0.8},
		{id: "warranty-claim", epoch: 4, want: 0.8},
		{id: "visit-plan", epoch: 6, want: 0.8},
		// Guessing the average for every order is off by about 12 days.
		{id: "reorder-days", epoch: 12, mae: 8},
		// The share of held-out next orders among its top 10.
		{id: "product-recommend", epoch: 1, want: 0.5},
		// The share of held-out last lines among the first line's top 10.
		{id: "products-bought-together", epoch: 1, want: 0.7},
		{id: "nearby-products", epoch: 1, want: 0.8},
		// How often it orders two customers' next orders right.
		{id: "reorder-within", epoch: 1, want: 0.55},
		// Guessing the usual success rate for every step is off by about
		// 0.46.
		{id: "lead-next-step", epoch: 1, mae: 0.42},
		// Scored by what following it would bring a subscriber, below.
		{id: "subscriber-next-step", epoch: 1},
		// How often a best customer scores above another row.
		{id: "lookalike-leads", epoch: 1, want: 0.7},
		// How well each product line's chance ranks the rows with it.
		{id: "product-lines-next-quarter", epoch: 1, want: 0.75},
		// How well the chance of closing ranks won deals above lost ones.
		{id: "discount-to-close", epoch: 1, want: 0.7},
		// The share of held-out orders inside their range, aiming at 0.8.
		{id: "order-range", epoch: 1, want: 0.72},
		{id: "duplicate-accounts", epoch: 1},
		// Its examples sort 1 ticket in 10; guessing the commonest
		// topic is right about a third of the time.
		{id: "tickets-from-a-few", epoch: 1, want: 0.55},
		// How well it ranks those the coupon helps above the rest.
		{id: "coupon-who-to-send", epoch: 1, want: 0.53},
		// Right step about half the time, and within one step.
		{id: "review-stars", epoch: 1, want: 0.4, mae: 0.8},
		// The share of cost, CO2 and days it got within a tenth; the
		// examples' noise keeps it under a half. Guessing the usual cost
		// for every shipment is off by about 1200.
		{id: "shipment-cost-and-time", epoch: 1, want: 0.25, mae: 700},
		// How close its order of a held-out search comes to the best.
		{id: "search-results-order", epoch: 1, want: 0.8},
		// Exact matches, or rightly none, of three details.
		{id: "order-details-from-messages", epoch: 1, want: 0.9},
	} {
		t.Run(c.id, func(t *testing.T) {
			tp, ok := Get(c.id)
			if !ok {
				t.Fatalf("no template %s", c.id)
			}
			d, b, _ := examples(t, tp)
			a, _ := arch.Lookup(tp.Architecture())
			res, err := training.Fit(context.Background(), training.Task{
				Arch:     a,
				Source:   training.Source{Kind: d.Kind, CSV: b, Target: d.Target, Columns: d.Columns},
				Settings: store.Settings{Epochs: c.epoch, BatchSize: 32, LearningRate: 0.003, HoldOut: 0.2, Also: arch.FormatAlso(tp.Also)},
			}, nil)
			if err != nil {
				t.Fatal(err)
			}
			last := res.History[len(res.History)-1]
			t.Logf("%s: accuracy %.3f, typical error %.3f", a.Name, last.Accuracy, last.MAE)
			if last.Accuracy < c.want {
				t.Errorf("accuracy %.3f, want at least %.2f", last.Accuracy, c.want)
			}
			if c.mae > 0 && last.MAE > c.mae {
				t.Errorf("typical error %.3f, want at most %.2f", last.MAE, c.mae)
			}
			if r := res.Report; a.Name == "plan-ahead" && (r == nil || r.PlanLow <= r.PlanLogged) {
				t.Errorf("following it doesn't clearly beat what was done: %+v", r)
			} else if a.Name == "plan-ahead" {
				t.Logf("a subscriber brought %.1f as done; following it, %.1f (%.1f to %.1f)", r.PlanLogged, r.PlanValue, r.PlanLow, r.PlanHigh)
			}
		})
	}
}
