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

package server_test

import (
	"context"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// TestEstimateJob guesses a run's time only once a run of its type has
// finished, and scales it by the examples and passes.
func TestEstimateJob(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	c := owner(t, srv)
	ds, err := c.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Fruit", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(blobs(200))}))
	if err != nil {
		t.Fatal(err)
	}
	ask := func(epochs int32) *mimirv1.EstimateJobResponse {
		t.Helper()
		res, err := c.training.EstimateJob(ctx, connect.NewRequest(&mimirv1.EstimateJobRequest{Architecture: "table-mlp", DatasetId: ds.Msg.GetDataset().GetId(), Epochs: epochs}))
		if err != nil {
			t.Fatal(err)
		}
		return res.Msg
	}
	if e := ask(6); len(e.GetEstimates()) != 0 || e.GetRows() != 200 {
		t.Fatalf("before any run: %v", e)
	}
	// 200 rows fit any server: the plan says how much, and keeps them all.
	if m := ask(6).GetMemory(); m.GetNeed() <= 0 || m.GetHave() < m.GetNeed() || m.GetKeep() != 0 || len(m.GetFitAll()) != 0 {
		t.Fatalf("memory plan for 200 rows: %v", m)
	}
	trainFruit(t, c)
	six, twelve := ask(6), ask(12)
	if len(six.GetEstimates()) != 1 || six.GetEstimates()[0].GetWhere() != "here" || six.GetEstimates()[0].GetRuns() != 1 || six.GetEstimates()[0].GetRough() {
		t.Fatalf("after a run: %v", six)
	}
	if a, b := six.GetEstimates()[0].GetSeconds(), twelve.GetEstimates()[0].GetSeconds(); b < a || b > 2*a+1 {
		t.Errorf("12 passes guessed %ds against %ds for 6", b, a)
	}
	if _, err := c.training.EstimateJob(ctx, connect.NewRequest(&mimirv1.EstimateJobRequest{Architecture: "table-mlp", DatasetId: "nope"})); code(err) != connect.CodeNotFound {
		t.Errorf("unknown dataset: %v", err)
	}
}
