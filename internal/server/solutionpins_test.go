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
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

func TestSolutionPins(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	vc := mimirv1connect.NewVisitServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	pin := func(kind, ref string) ([]*mimirv1.SolutionPin, error) {
		r, err := sc.PinSolution(ctx, connect.NewRequest(&mimirv1.PinSolutionRequest{Pin: &mimirv1.SolutionPin{Kind: kind, Ref: ref}}))
		if err != nil {
			return nil, err
		}
		return r.Msg.GetPins(), nil
	}
	list := func() []*mimirv1.SolutionPin {
		t.Helper()
		r, err := sc.ListSolutionPins(ctx, connect.NewRequest(&mimirv1.ListSolutionPinsRequest{}))
		if err != nil {
			t.Fatal(err)
		}
		return r.Msg.GetPins()
	}
	names := func(pins []*mimirv1.SolutionPin) string {
		s := ""
		for _, p := range pins {
			s += p.GetKind() + ":" + p.GetRef() + " "
		}
		return s
	}

	if got := list(); len(got) != 0 {
		t.Fatalf("pins before any: %v", got)
	}
	// Ask your data needs no id; one given is dropped.
	if got, err := pin("ask", "whatever"); err != nil || len(got) != 1 || got[0].GetRef() != "" {
		t.Fatalf("pin ask: %v %v", got, err)
	}
	// A plan that isn't there, or a kind that isn't one, is refused.
	if _, err := pin("visits", "01900000-0000-7000-8000-00000000abcd"); connect.CodeOf(err) != connect.CodeNotFound {
		t.Fatalf("missing plan: %v", err)
	}
	if _, err := pin("models", ""); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Fatalf("bad kind: %v", err)
	}

	ex, err := vc.GetVisitPlanExample(ctx, connect.NewRequest(&mimirv1.GetVisitPlanExampleRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	set := &mimirv1.VisitPlanSettings{CustomersCsv: ex.Msg.GetCustomersCsv(), SalespeopleCsv: ex.Msg.GetSalespeopleCsv(), Days: 5}
	var plans []string
	for i := range 5 {
		cr, err := vc.CreateVisitPlan(ctx, connect.NewRequest(&mimirv1.CreateVisitPlanRequest{Name: fmt.Sprintf("Plan %d", i), Settings: set}))
		if err != nil {
			t.Fatal(err)
		}
		plans = append(plans, cr.Msg.GetPlan().GetId())
	}
	for _, id := range plans[:4] {
		if _, err := pin("visits", id); err != nil {
			t.Fatal(err)
		}
	}
	// Pinning again changes nothing.
	if got, err := pin("visits", plans[0]); err != nil || len(got) != 5 {
		t.Fatalf("pin twice: %v %v", names(got), err)
	}
	// Five is the most.
	if _, err := pin("visits", plans[4]); connect.CodeOf(err) != connect.CodeFailedPrecondition {
		t.Fatalf("a sixth pin: %v", err)
	}
	got := list()
	if len(got) != 5 || got[0].GetKind() != "ask" || got[1].GetRef() != plans[0] || got[4].GetRef() != plans[3] {
		t.Fatalf("order: %s", names(got))
	}

	// A deleted plan leaves the list, and its place frees up.
	if _, err := vc.DeleteVisitPlan(ctx, connect.NewRequest(&mimirv1.DeleteVisitPlanRequest{Id: plans[1]})); err != nil {
		t.Fatal(err)
	}
	if got := list(); len(got) != 4 {
		t.Fatalf("after delete: %s", names(got))
	}
	if got, err := pin("visits", plans[4]); err != nil || len(got) != 5 || got[4].GetRef() != plans[4] {
		t.Fatalf("pin after delete: %s %v", names(got), err)
	}

	// Unpin.
	r, err := sc.UnpinSolution(ctx, connect.NewRequest(&mimirv1.UnpinSolutionRequest{Pin: &mimirv1.SolutionPin{Kind: "ask"}}))
	if err != nil || len(r.Msg.GetPins()) != 4 || r.Msg.GetPins()[0].GetRef() != plans[0] {
		t.Fatalf("unpin: %v %v", r, err)
	}
}
