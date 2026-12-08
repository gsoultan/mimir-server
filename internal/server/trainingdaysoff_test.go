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
	"strings"
	"testing"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// A forecast over time takes a days-off file, keeps the days off for
// everyone with its run, and is taught with them; other model types
// refuse one.
func TestTrainingDaysOff(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)

	var b strings.Builder
	b.WriteString("date,sales\n")
	start := time.Date(2026, 1, 1, 0, 0, 0, 0, time.UTC)
	for d := range 120 {
		fmt.Fprintf(&b, "%s,%d\n", start.AddDate(0, 0, d).Format(time.DateOnly), 100+d%7)
	}
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Sales", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(b.String()), Target: "sales"}))
	if err != nil {
		t.Fatal(err)
	}
	id := ds.Msg.GetDataset().GetId()
	off := []byte("date,end_date,salesperson_id,name\n2026-02-17,,,Imlek\n2026-03-20,2026-03-21,,Lebaran\n2026-03-02,,S-01,Leave\n")

	if _, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Odd", Architecture: "unusual-days", DatasetId: id, Settings: &mimirv1.TrainingSettings{DaysOffCsv: off}})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("another model type: %v", err)
	}
	if _, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Bad", Architecture: "forecast", DatasetId: id, Settings: &mimirv1.TrainingSettings{DaysOffCsv: []byte("name\nLebaran\n")}})); connect.CodeOf(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "date") {
		t.Fatalf("no date column: %v", err)
	}
	j, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Sales", Architecture: "forecast", DatasetId: id, Settings: &mimirv1.TrainingSettings{DaysOffCsv: off}}))
	if err != nil {
		t.Fatal(err)
	}
	got := j.Msg.GetJob().GetSettings().GetDaysOff()
	if len(got) != 2 || got[0].GetName() != "Imlek" || got[1].GetEndDate() != "2026-03-21" {
		t.Fatalf("days off kept: %v", got)
	}
	runner.Tick(ctx)
	job, err := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: j.Msg.GetJob().GetId()}))
	if err != nil || job.Msg.GetJob().GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || len(job.Msg.GetJob().GetSettings().GetDaysOff()) != 2 {
		t.Fatalf("job %v, %v", job.Msg.GetJob(), err)
	}
}
