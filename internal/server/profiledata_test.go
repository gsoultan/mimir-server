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

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// TestProfileData profiles tables that aren't saved: a log of readings
// reads as a history of each machine, a list of applications as a table
// with its answer, and nothing is kept.
func TestProfileData(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)

	var log strings.Builder
	log.WriteString("machine_id,read_at,temperature_c\n")
	for d := 1; d <= 28; d++ {
		for m := 1; m <= 4; m++ {
			fmt.Fprintf(&log, "M%02d,2026-06-%02d,%d\n", m, d, 60+m+d%5)
		}
	}
	res, err := own.datasets.ProfileData(ctx, connect.NewRequest(&mimirv1.ProfileDataRequest{Csv: []byte(log.String())}))
	if err != nil {
		t.Fatal(err)
	}
	p := res.Msg.GetProfile()
	if p.GetShape() != mimirv1.DataShape_DATA_SHAPE_HISTORY || p.GetWho() != "machine_id" || p.GetWhen() != "read_at" {
		t.Errorf("readings read as shape %v, who %q, when %q; want a history of machine_id by read_at", p.GetShape(), p.GetWho(), p.GetWhen())
	}
	if p.GetRows() != 112 {
		t.Errorf("rows = %d, want 112", p.GetRows())
	}

	var table strings.Builder
	table.WriteString("application_id,income,approved\n")
	for i := 1; i <= 60; i++ {
		ans := "no"
		if i%3 != 0 {
			ans = "yes"
		}
		fmt.Fprintf(&table, "A-%04d,%d,%s\n", i, 3000+i*100, ans)
	}
	res, err = own.datasets.ProfileData(ctx, connect.NewRequest(&mimirv1.ProfileDataRequest{Csv: []byte(table.String()), Answer: "approved"}))
	if err != nil {
		t.Fatal(err)
	}
	if got := res.Msg.GetProfile().GetShape(); got != mimirv1.DataShape_DATA_SHAPE_TABLE {
		t.Errorf("applications read as %v, want a table", got)
	}

	if _, err := own.datasets.ProfileData(ctx, connect.NewRequest(&mimirv1.ProfileDataRequest{})); connect.CodeOf(err) != connect.CodeInvalidArgument {
		t.Errorf("nothing to profile: err = %v, want invalid argument", err)
	}
	list, err := own.datasets.ListDatasets(ctx, connect.NewRequest(&mimirv1.ListDatasetsRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	if n := len(list.Msg.GetDatasets()); n != 0 {
		t.Errorf("profiling kept %d datasets, want none", n)
	}
}
