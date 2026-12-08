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
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

func simulate(vc mimirv1connect.VisitServiceClient, set *mimirv1.VisitPlanSettings) (*mimirv1.SimulateVisitPlanResponse, error) {
	res, err := vc.SimulateVisitPlan(context.Background(), connect.NewRequest(&mimirv1.SimulateVisitPlanRequest{Settings: set}))
	if err != nil {
		return nil, err
	}
	return res.Msg, nil
}

// The example customers and salespeople make a plan as they are, from the
// files or with the salespeople typed in.
func TestVisitPlanExample(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))

	ex, err := vc.GetVisitPlanExample(ctx, connect.NewRequest(&mimirv1.GetVisitPlanExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	e := ex.Msg
	if !strings.HasPrefix(string(e.GetSalespeopleCsv()), "id,name,area,start_latitude,start_longitude") || len(e.GetSalespeople()) != 4 {
		t.Fatalf("salespeople %q %v", e.GetSalespeopleCsv(), e.GetSalespeople())
	}
	if !strings.Contains(strings.SplitN(string(e.GetCustomersCsv()), "\n", 2)[0], "salesperson_id") || e.GetCustomersName() == "" || e.GetSalespeopleName() == "" {
		t.Fatalf("customers %q", e.GetCustomersName())
	}
	for name, set := range map[string]*mimirv1.VisitPlanSettings{
		"files":    {CustomersCsv: e.GetCustomersCsv(), SalespeopleCsv: e.GetSalespeopleCsv(), Days: 5, SkipWeekdays: []int32{0}},
		"typed in": {CustomersCsv: e.GetCustomersCsv(), Salespeople: e.GetSalespeople(), Days: 5, SkipWeekdays: []int32{0}},
	} {
		res, err := simulate(vc, set)
		if err != nil {
			t.Fatalf("%s: %v", name, err)
		}
		p := res.GetPlan()
		if p.GetSalespeople() != 4 || p.GetCustomers() != 180 || p.GetVisits() < 60 || p.GetUnassigned() != 0 || p.GetUnplaced() != 0 || len(p.GetWarnings()) != 0 {
			t.Fatalf("%s: plan %v", name, p)
		}
		for _, sp := range res.GetSalespeople() {
			if sp.GetSalesperson().GetVisits() == 0 {
				t.Fatalf("%s: %s has no visits", name, sp.GetSalesperson().GetId())
			}
		}
	}

	// The same ask gives the same rows.
	again, err := vc.GetVisitPlanExample(ctx, connect.NewRequest(&mimirv1.GetVisitPlanExampleRequest{}))
	if err != nil || string(again.Msg.GetCustomersCsv()) != string(e.GetCustomersCsv()) {
		t.Fatalf("the example changed: %v", err)
	}
	if _, err := vc.GetVisitPlanExample(ctx, connect.NewRequest(&mimirv1.GetVisitPlanExampleRequest{ModelId: "nope"})); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("missing model: %v", err)
	}
}

// With a model, the example customers have the columns it reads, so the
// plan can ask it.
func TestVisitPlanExampleWithModel(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))

	r := rand.New(rand.NewPCG(5, 6))
	var b strings.Builder
	b.WriteString("recency,frequency,days_since_last_visit,orders\n")
	for i := range 200 {
		c, ans := 1.0, "yes"
		if i%2 == 1 {
			c, ans = -1.0, "no"
		}
		fmt.Fprintf(&b, "%.3f,%.3f,%d,%s\n", c+r.NormFloat64()*0.3, c+r.NormFloat64()*0.3, r.IntN(40), ans)
	}
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Orders", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(b.String())}))
	if err != nil {
		t.Fatal(err)
	}
	j, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Who orders", Architecture: "table-mlp", DatasetId: ds.Msg.GetDataset().GetId(), Settings: &mimirv1.TrainingSettings{Epochs: 4, LearningRate: 0.01}}))
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	job, err := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: j.Msg.GetJob().GetId()}))
	if err != nil || job.Msg.GetJob().GetModelId() == "" {
		t.Fatalf("job %v, %v", job, err)
	}
	modelID := job.Msg.GetJob().GetModelId()

	ex, err := vc.GetVisitPlanExample(ctx, connect.NewRequest(&mimirv1.GetVisitPlanExampleRequest{ModelId: modelID}))
	if err != nil {
		t.Fatal(err)
	}
	header := strings.Split(strings.SplitN(string(ex.Msg.GetCustomersCsv()), "\n", 2)[0], ",")
	if strings.Count(strings.Join(header, ","), "days_since_last_visit") != 1 || !strings.Contains(strings.Join(header, ","), "recency,frequency") {
		t.Fatalf("header %v", header)
	}
	if !strings.HasPrefix(ex.Msg.GetCustomersName(), "example-for-who-orders") {
		t.Fatalf("name %q", ex.Msg.GetCustomersName())
	}
	res, err := simulate(vc, &mimirv1.VisitPlanSettings{ModelId: modelID, CustomersCsv: ex.Msg.GetCustomersCsv(), SalespeopleCsv: ex.Msg.GetSalespeopleCsv(), Days: 2})
	if err != nil {
		t.Fatal(err)
	}
	if p := res.GetPlan(); p.GetVisits() == 0 || p.GetFailed() != 0 || p.GetModelName() == "" {
		t.Fatalf("plan %v", p)
	}
}

// Wrong files and ids that don't line up are refused with a reason that
// says what to fix.
func TestVisitPlanMistakes(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	ex, err := vc.GetVisitPlanExample(ctx, connect.NewRequest(&mimirv1.GetVisitPlanExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	customers, people := ex.Msg.GetCustomersCsv(), ex.Msg.GetSalespeopleCsv()

	for name, c := range map[string]struct {
		set  *mimirv1.VisitPlanSettings
		says string
	}{
		"files swapped":            {&mimirv1.VisitPlanSettings{CustomersCsv: people, SalespeopleCsv: customers, Days: 1}, "looks like the customers file"},
		"salespeople as customers": {&mimirv1.VisitPlanSettings{CustomersCsv: people, SalespeopleCsv: people, Days: 1}, "looks like the salespeople file"},
		"no start place":           {&mimirv1.VisitPlanSettings{CustomersCsv: customers, SalespeopleCsv: []byte("id,name,start_latitude,start_longitude\nS-01,Andi,,\nS-02,Budi,-6.2,106.8\n"), Days: 1}, `Salesperson "S-01" has no start place`},
		"no start columns":         {&mimirv1.VisitPlanSettings{CustomersCsv: customers, SalespeopleCsv: []byte("id,name,city\nS-01,Andi,Jakarta\n"), Days: 1}, "no start_latitude, start_longitude columns"},
		"typed at 0,0":             {&mimirv1.VisitPlanSettings{CustomersCsv: customers, Salespeople: []*mimirv1.Salesperson{{Id: "S-01"}, {Id: "S-02"}}, Days: 1}, "2 salespeople (S-01, S-02) have no start place"},
		"day ends first":           {&mimirv1.VisitPlanSettings{CustomersCsv: customers, SalespeopleCsv: []byte("id,start_latitude,start_longitude,day_start_minute,day_end_minute\nS-01,-6.2,106.8,17:00,08:00\n"), Days: 1}, "ends before it starts"},
		"offer scope":              {&mimirv1.VisitPlanSettings{CustomersCsv: customers, SalespeopleCsv: people, Days: 1, OfferScope: "city"}, "Compare Offer too with"},
		"offer too far":            {&mimirv1.VisitPlanSettings{CustomersCsv: customers, SalespeopleCsv: people, Days: 1, OfferScope: "near", OfferKm: 500}, "1 to 200 km"},
		"ids don't match":          {&mimirv1.VisitPlanSettings{CustomersCsv: customers, SalespeopleCsv: []byte("id,start_latitude,start_longitude\nA1,-6.2,106.8\nA2,-6.3,106.8\n"), Days: 1}, `The customers have "S-01"`},
	} {
		_, err := simulate(vc, c.set)
		if connect.CodeOf(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), c.says) {
			t.Errorf("%s: %v, want %q", name, err, c.says)
		}
	}

	// Some customers whose salesperson isn't on the list are left out, and
	// the warning names their ids.
	res, err := simulate(vc, &mimirv1.VisitPlanSettings{CustomersCsv: customers, SalespeopleCsv: []byte("id,start_latitude,start_longitude\nS-01,-6.138,106.865\nS-02,-6.26,106.81\n"), Days: 1})
	if err != nil {
		t.Fatal(err)
	}
	p := res.GetPlan()
	if p.GetUnassigned() != 90 || len(p.GetWarnings()) != 1 || !strings.Contains(p.GetWarnings()[0], `"S-03"`) {
		t.Fatalf("plan %v", p)
	}
}
