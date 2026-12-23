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

package store

import (
	"context"
	"errors"
	"testing"
)

func TestDatasetUsesAndDeleteWithRuns(t *testing.T) {
	ctx := context.Background()
	s := open(t)
	tm, err := s.CreateTeam(ctx, "Sales")
	if err != nil {
		t.Fatal(err)
	}
	table := func(name string) Dataset {
		d, err := s.CreateDataset(ctx, Dataset{Name: name, Kind: DatasetTable, Rows: 1, Features: []string{"a"}, TeamID: tm.ID}, []byte("a,b\n1,2\n"))
		if err != nil {
			t.Fatal(err)
		}
		return d
	}
	run := func(d Dataset, name, desc, base string, status JobStatus) Job {
		j, err := s.CreateJob(ctx, Job{Name: name, Description: desc, Architecture: "table-mlp", DatasetID: d.ID, TeamID: tm.ID, BaseModelID: base})
		if err != nil {
			t.Fatal(err)
		}
		if status != JobQueued {
			if err := s.SetJobStatus(ctx, j.ID, status, "", ""); err != nil {
				t.Fatal(err)
			}
		}
		return j
	}

	mine, fc, copied, idle := table("customers"), table("Shop: chance of an order"), table("Churn examples"), table("unused")
	run(mine, "first", "", "", JobSucceeded)
	run(fc, "Shop: chance of an order", ForecastTaught+"Shop.", "", JobSucceeded)
	run(copied, "again", "", "some-model", JobSucceeded)
	if _, _, err := s.CreateSolution(ctx, Solution{Name: "Call list", DatasetID: mine.ID, TeamID: tm.ID}, nil); err != nil {
		t.Fatal(err)
	}

	usage, err := s.DatasetUses(ctx, tm.ID, "")
	if err != nil {
		t.Fatal(err)
	}
	if got := mine.Origin(usage); got != OriginUpload {
		t.Errorf("own table origin = %q", got)
	}
	if got := fc.Origin(usage); got != OriginForecast {
		t.Errorf("forecast table origin = %q", got)
	}
	if got := copied.Origin(usage); got != OriginModelCopy {
		t.Errorf("model copy origin = %q", got)
	}
	kinds := map[string][]string{}
	for _, u := range usage.Uses {
		kinds[u.DatasetID] = append(kinds[u.DatasetID], u.Kind)
	}
	if got := kinds[mine.ID]; len(got) != 2 || got[0] != "training_run" || got[1] != "solution" {
		t.Errorf("uses of own table = %v", got)
	}
	if got := kinds[idle.ID]; len(got) != 0 {
		t.Errorf("uses of unused table = %v", got)
	}
	one, err := s.DatasetUses(ctx, tm.ID, fc.ID)
	if err != nil || len(one.Uses) != 1 || one.Uses[0].DatasetID != fc.ID {
		t.Fatalf("uses of one = %+v, %v", one.Uses, err)
	}

	// A waiting run keeps its dataset, and nothing is deleted.
	busy := table("busy")
	run(busy, "done", "", "", JobSucceeded)
	run(busy, "waiting", "", "", JobQueued)
	if _, err := s.DeleteDatasetAndRuns(ctx, busy.ID); !errors.Is(err, ErrDatasetInUse) {
		t.Fatalf("delete with a waiting run: %v", err)
	}
	if jobs, _ := s.JobsUsingDataset(ctx, busy.ID); len(jobs) != 2 {
		t.Fatalf("runs left after a refused delete = %d", len(jobs))
	}

	n, err := s.DeleteDatasetAndRuns(ctx, mine.ID)
	if err != nil || n != 1 {
		t.Fatalf("DeleteDatasetAndRuns = %d, %v", n, err)
	}
	if _, err := s.GetDataset(ctx, mine.ID); !errors.Is(err, ErrNotFound) {
		t.Fatalf("dataset still there: %v", err)
	}
	if n, err := s.DeleteDatasetAndRuns(ctx, idle.ID); err != nil || n != 0 {
		t.Fatalf("delete unused = %d, %v", n, err)
	}
}

// TestDatasetSampleAndLearnAll keeps how a dataset's rows were picked
// from its query, through a refresh and into a version, and a run's
// LearnAll setting.
func TestDatasetSampleAndLearnAll(t *testing.T) {
	ctx := context.Background()
	s := open(t)
	sm := &DatasetSample{Method: "stratified", Seen: 3_000_000, Kept: 1_000_000, Answer: "approved"}
	d, err := s.CreateDataset(ctx, Dataset{Name: "loans", Kind: DatasetTable, Rows: 1, Features: []string{"a"}, Driver: "sqlite", Query: "SELECT 1", Sample: sm}, []byte("a,b\n1,2\n"))
	if err != nil {
		t.Fatal(err)
	}
	got, err := s.GetDataset(ctx, d.ID)
	if err != nil || got.Sample == nil || *got.Sample != *sm {
		t.Fatalf("sample %+v, err %v", got.Sample, err)
	}
	v, err := s.NewDatasetVersion(ctx, got)
	if err != nil {
		t.Fatal(err)
	}
	if gv, err := s.GetDataset(ctx, v.ID); err != nil || gv.Sample == nil || gv.Sample.Seen != sm.Seen {
		t.Fatalf("version sample %+v, err %v", gv.Sample, err)
	}
	got.Sample = nil
	if _, err := s.RefreshDataset(ctx, got, []byte("a,b\n1,2\n")); err != nil {
		t.Fatal(err)
	}
	if again, err := s.GetDataset(ctx, d.ID); err != nil || again.Sample != nil {
		t.Fatalf("after a refresh that kept every row: sample %+v, err %v", again.Sample, err)
	}
	j, err := s.CreateJob(ctx, Job{Name: "run", Architecture: "table-boost", DatasetID: d.ID, Settings: Settings{HoldOut: 0.2, LearnAll: true}})
	if err != nil {
		t.Fatal(err)
	}
	if gj, err := s.GetJob(ctx, j.ID); err != nil || !gj.Settings.LearnAll {
		t.Fatalf("settings %+v, err %v", gj.Settings, err)
	}
}
