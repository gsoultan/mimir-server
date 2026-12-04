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
	"fmt"
	"math/rand/v2"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// TestCheckGroups splits a model's score by a column: it learns the
// north's answers, while the south's are a coin toss, so the south is
// called out as much worse.
func TestCheckGroups(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	c := owner(t, srv)

	r := rand.New(rand.NewPCG(7, 8))
	var b strings.Builder
	b.WriteString("x,age,region,churn\n")
	for i := range 600 {
		x := r.NormFloat64()
		region := "north"
		answer := "no"
		if x > 0 {
			answer = "yes"
		}
		if i%3 == 0 {
			region = "south"
			if r.IntN(2) == 0 {
				answer = "yes"
			} else {
				answer = "no"
			}
		}
		fmt.Fprintf(&b, "%.3f,%d,%s,%s\n", x, 18+r.IntN(60), region, answer)
	}
	ds, err := c.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Regions", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(b.String())}))
	if err != nil {
		t.Fatal(err)
	}
	j, err := c.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Regions", Architecture: "table-mlp", DatasetId: ds.Msg.GetDataset().GetId(), Settings: &mimirv1.TrainingSettings{Epochs: 20, LearningRate: 0.01}}))
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	job, err := c.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: j.Msg.GetJob().GetId()}))
	if err != nil || job.Msg.GetJob().GetModelId() == "" {
		t.Fatalf("job %v, %v", job, err)
	}
	id := job.Msg.GetJob().GetModelId()

	res, err := c.models.CheckGroups(ctx, connect.NewRequest(&mimirv1.CheckGroupsRequest{ModelId: id}))
	if err != nil {
		t.Fatal(err)
	}
	g := res.Msg
	if g.GetColumn() != "region" || len(g.GetColumns()) != 3 || g.GetNumber() || g.GetBanded() {
		t.Fatalf("picked %q of %v (number %v, banded %v)", g.GetColumn(), g.GetColumns(), g.GetNumber(), g.GetBanded())
	}
	// A fifth of the rows is kept aside; copies of learned rows aren't.
	if g.GetRows() < 100 || g.GetRows() > 120 {
		t.Errorf("scored %d rows, want about 120", g.GetRows())
	}
	if len(g.GetGroups()) != 2 {
		t.Fatalf("groups %v", g.GetGroups())
	}
	byName := map[string]*mimirv1.GroupScore{}
	n := int32(0)
	for _, gr := range g.GetGroups() {
		byName[gr.GetName()] = gr
		n += gr.GetRows()
		if gr.GetRightLow() > gr.GetRight() || gr.GetRightHigh() < gr.GetRight() {
			t.Errorf("group %q: %v outside its range", gr.GetName(), gr.GetRight())
		}
	}
	if n != g.GetRows() {
		t.Errorf("groups hold %d rows of %d", n, g.GetRows())
	}
	if north, south := byName["north"], byName["south"]; north == nil || south == nil || north.GetWorse() || !south.GetWorse() || south.GetRight() >= north.GetRight() {
		t.Fatalf("north %v, south %v", north, south)
	}

	ages, err := c.models.CheckGroups(ctx, connect.NewRequest(&mimirv1.CheckGroupsRequest{ModelId: id, Column: "age"}))
	if err != nil {
		t.Fatal(err)
	}
	if a := ages.Msg; !a.GetBanded() || len(a.GetGroups()) != 4 || !a.GetGroups()[0].GetLowOpen() || !a.GetGroups()[3].GetHighOpen() || a.GetGroups()[1].GetLow() != a.GetGroups()[0].GetHigh() {
		t.Fatalf("age bands %v", a.GetGroups())
	}
	if _, err := c.models.CheckGroups(ctx, connect.NewRequest(&mimirv1.CheckGroupsRequest{ModelId: id, Column: "churn"})); code(err) != connect.CodeInvalidArgument {
		t.Errorf("splitting by the answer column: %v", err)
	}
	digits := createModel(t, c, "Digits", "mnist-mlp")
	if _, err := c.models.CheckGroups(ctx, connect.NewRequest(&mimirv1.CheckGroupsRequest{ModelId: digits.GetId()})); code(err) != connect.CodeInvalidArgument {
		t.Errorf("splitting a photo model: %v", err)
	}
}
