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

// TestMapRows draws customers on a map and checks the run's report
// carries the map, and a new customer gets a place on it.
func TestMapRows(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	r := rand.New(rand.NewPCG(3, 3))
	var b strings.Builder
	b.WriteString("spend,visits,age,plan\n")
	for i := range 300 {
		spend, visits, plan := 20+r.NormFloat64()*5, 2+r.NormFloat64(), "basic"
		if i%3 == 0 {
			spend, visits, plan = 180+r.NormFloat64()*10, 9+r.NormFloat64(), "pro"
		}
		fmt.Fprintf(&b, "%.1f,%.1f,%d,%s\n", spend, visits, 20+r.IntN(50), plan)
	}
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Customers", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(b.String()), Target: "plan"}))
	if err != nil {
		t.Fatal(err)
	}
	j, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Map", Architecture: "map-rows", DatasetId: ds.Msg.GetDataset().GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	res, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: j.Msg.GetJob().GetId()}))
	job := res.Msg.GetJob()
	if job.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
		t.Fatalf("job = %v", job)
	}
	rep := job.GetReport()
	if rep.GetKind() != "map" || len(rep.GetSpots()) != 300 || rep.GetTag() != "plan" || rep.GetShown() < 0.5 || len(rep.GetAcross()) == 0 || len(rep.GetUp()) == 0 {
		t.Fatalf("report = %v", rep)
	}
	p, err := own.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: job.GetModelId(), Fields: map[string]string{"spend": "150", "visits": "8", "age": "30", "plan": "pro"}}))
	if err != nil || len(p.Msg.GetValues()) != 2 || p.Msg.GetValues()[0].GetLabel() != "across" {
		t.Fatalf("Predict = %v, %v", p, err)
	}
}
