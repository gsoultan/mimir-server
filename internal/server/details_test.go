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
	"slices"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// TestPullDetails teaches a model to pull an order number and an email
// out of customer messages, and checks a question gets both back with
// where they are, a text without one says so, and bad questions are
// refused in plain words.
func TestPullDetails(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	r := rand.New(rand.NewPCG(11, 13))
	var b strings.Builder
	b.WriteString("message,order_no,email\n")
	for range 300 {
		order := fmt.Sprintf("INV-%05d", r.IntN(100000))
		email := fmt.Sprintf("buyer%d@mail.com", r.IntN(1000))
		text := []string{"My order %s is late, it was due on 4/%d.", "Pesanan %s belum sampai sejak tanggal %d.", "Order #%s came broken, ticket %d."}[r.IntN(3)]
		msg := fmt.Sprintf(text, order, 1+r.IntN(28))
		e := ""
		if r.IntN(4) != 0 {
			msg += " Reply to " + email + " please."
			e = email
		}
		fmt.Fprintf(&b, "%q,%s,%s\n", msg, order, e)
	}
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Messages", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(b.String()), Target: "order_no"}))
	if err != nil {
		t.Fatal(err)
	}
	d := ds.Msg.GetDataset()
	if !slices.Contains(d.GetArchitectures(), "pull-details") {
		t.Fatalf("not offered: %v", d.GetArchitectures())
	}
	res, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Messages", Architecture: "pull-details", DatasetId: d.GetId(), Settings: &mimirv1.TrainingSettings{Also: []string{"email"}}}))
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	got, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: res.Msg.GetJob().GetId()}))
	j := got.Msg.GetJob()
	if j.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
		t.Fatalf("job = %v", j)
	}
	if j.GetAccuracy() < 0.9 {
		t.Errorf("score %v", j.GetAccuracy())
	}
	ask := func(fields map[string]string) (*mimirv1.PredictResponse, error) {
		p, err := own.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: j.GetModelId(), Fields: fields}))
		if err != nil {
			return nil, err
		}
		return p.Msg, nil
	}
	p, err := ask(map[string]string{"message": "Hi, order INV-31337 never came. Reply to sam@mail.com"})
	if err != nil {
		t.Fatal(err)
	}
	ds2 := p.GetDetails()
	if len(ds2) != 2 || ds2[0].GetLabel() != "order_no" || ds2[0].GetText() != "INV-31337" || ds2[0].GetStart() != 10 || ds2[0].GetEnd() != 19 || ds2[1].GetText() != "sam@mail.com" {
		t.Fatalf("details = %v", ds2)
	}
	if p.GetPredictionId() == "" {
		t.Errorf("answer not kept")
	}
	p, err = ask(map[string]string{"message": "Pesanan INV-00007 belum sampai."})
	if err != nil {
		t.Fatal(err)
	}
	if p.GetDetails()[1].GetText() != "" {
		t.Errorf("an email found in a text with none: %v", p.GetDetails())
	}
	for _, bad := range []struct {
		fields map[string]string
		says   string
	}{
		{map[string]string{"note": "hi"}, "in the message field"},
		{map[string]string{"message": "  "}, "in the message field"},
		{map[string]string{"message": strings.Repeat("a", 70<<10)}, "at most 64 KB"},
	} {
		if _, err := ask(bad.fields); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), bad.says) {
			t.Errorf("%.20v: %v", bad.fields, err)
		}
	}
	// A whole file of messages gets a column for each detail.
	runScorings(t)
	sc := mimirv1connect.NewScoringServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	upload := "id,message\n1,\"Order #INV-12345 broke. Reply to ana@mail.com\"\n2,Where is my refund?\n"
	c, err := sc.CreateScoring(ctx, connect.NewRequest(&mimirv1.CreateScoringRequest{ModelId: j.GetModelId(), Csv: []byte(upload)}))
	if err != nil {
		t.Fatal(err)
	}
	done := waitScoring(t, sc, c.Msg.GetScoring().GetId()).GetScoring()
	want := []string{"id", "message", "predicted", "email", "problem"}
	if done.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || !slices.Equal(done.GetColumns(), want) {
		t.Fatalf("scoring %v", done)
	}
	_, rows := download(t, srv, srv.URL+"/api/scorings/"+done.GetId()+"/results", own.jar.cookie)
	if len(rows) != 3 || rows[1][2] != "INV-12345" || rows[1][3] != "ana@mail.com" || rows[2][2] != "" || rows[2][3] != "" {
		t.Fatalf("results %v", rows)
	}
	// The order number column takes text values beside the answer.
	if _, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Messages", Architecture: "several-numbers", DatasetId: d.GetId(), Settings: &mimirv1.TrainingSettings{Also: []string{"email"}}})); code(err) != connect.CodeInvalidArgument {
		t.Errorf("several numbers took a text column: %v", err)
	}
}
