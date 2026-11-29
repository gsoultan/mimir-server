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
	"math"
	"math/rand/v2"
	"slices"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// TestSeveralNumbers teaches a flat's price and rent at once, checks the
// columns are kept with the run and both come back from one question,
// and that columns it can't answer are refused in plain words.
func TestSeveralNumbers(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	r := rand.New(rand.NewPCG(9, 9))
	var b strings.Builder
	b.WriteString("size_m2,area,rooms,price,rent\n")
	for range 600 {
		size := 30 + 120*r.Float64()
		area := []string{"centre", "edge"}[r.IntN(2)]
		k := 1.0
		if area == "centre" {
			k = 1.5
		}
		fmt.Fprintf(&b, "%.0f,%s,%d,%.0f,%.0f\n", size, area, 1+int(size/35), k*2000*size+r.NormFloat64()*5000, k*8*size+r.NormFloat64()*20)
	}
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Flats", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(b.String()), Target: "price"}))
	if err != nil {
		t.Fatal(err)
	}
	d := ds.Msg.GetDataset()
	if !slices.Contains(d.GetArchitectures(), "several-numbers") {
		t.Fatalf("not offered: %v", d.GetArchitectures())
	}
	job := func(arch string, also []string) (*mimirv1.Job, error) {
		res, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Flats", Architecture: arch, DatasetId: d.GetId(), Settings: &mimirv1.TrainingSettings{Also: also}}))
		if err != nil {
			return nil, err
		}
		return res.Msg.GetJob(), nil
	}
	for _, bad := range []struct {
		arch string
		also []string
		says string
	}{
		{"number-boost", []string{"rent"}, "answers one column"},
		{"several-numbers", []string{"price"}, "already the answer"},
		{"several-numbers", []string{"area"}, "isn't a number"},
		{"several-numbers", []string{"deposit"}, "no column called"},
		{"several-numbers", []string{"rent", "rent"}, "twice"},
		{"several-numbers", slices.Repeat([]string{"rent"}, 9), "at most 8"},
	} {
		if _, err := job(bad.arch, bad.also); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), bad.says) {
			t.Errorf("%s %v: %v", bad.arch, bad.also, err)
		}
	}
	j, err := job("several-numbers", []string{"rent"})
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	res, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: j.GetId()}))
	if res.Msg.GetJob().GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
		t.Fatalf("job = %v", res.Msg.GetJob())
	}
	if got := res.Msg.GetJob().GetSettings().GetAlso(); !slices.Equal(got, []string{"rent"}) {
		t.Fatalf("saved also = %v", got)
	}
	p, err := own.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: res.Msg.GetJob().GetModelId(), Fields: map[string]string{"size_m2": "100", "area": "centre", "rooms": "3"}}))
	if err != nil {
		t.Fatal(err)
	}
	vs := p.Msg.GetValues()
	if len(vs) != 2 || vs[0].GetLabel() != "price" || vs[1].GetLabel() != "rent" || p.Msg.GetValue() != vs[0].GetValue() {
		t.Fatalf("answers = %v", p.Msg)
	}
	if math.Abs(vs[0].GetValue()-300000)/300000 > 0.1 || math.Abs(vs[1].GetValue()-1200)/1200 > 0.1 {
		t.Errorf("price %v, rent %v; want about 300000 and 1200", vs[0].GetValue(), vs[1].GetValue())
	}
}
