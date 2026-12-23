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

// messyTable has a city written several ways, -999 for a missing
// temperature, a copied row and an empty size.
func messyTable() string {
	var b strings.Builder
	b.WriteString("city,temp,size,bought\n")
	cities := []string{"Jakarta", "jakarta", "JAKARTA", "Bandung", "Surabaya", "Jakarta"}
	for i := range 60 {
		temp := fmt.Sprint(20 + i%9)
		if i%10 == 3 {
			temp = "-999"
		}
		size := fmt.Sprint(1 + i%5)
		if i%7 == 0 {
			size = ""
		}
		bought := "yes"
		if i%3 == 0 {
			bought = "no"
		}
		fmt.Fprintf(&b, "%s,%s,%s,%s\n", cities[i%len(cities)], temp, size, bought)
	}
	b.WriteString("Bandung,21,2,yes\nBandung,21,2,yes\n")
	return b.String()
}

func TestFixDataset(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Messy", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(messyTable()), Target: "bought"}))
	if err != nil {
		t.Fatal(err)
	}
	id := ds.Msg.GetDataset().GetId()
	rows := func(m *mimirv1.RowMatch) *mimirv1.ListDatasetRowsResponse {
		t.Helper()
		res, err := own.datasets.ListDatasetRows(ctx, connect.NewRequest(&mimirv1.ListDatasetRowsRequest{Id: id, Limit: 200, Match: m}))
		if err != nil {
			t.Fatal(err)
		}
		return res.Msg
	}
	if n := rows(&mimirv1.RowMatch{Finding: "variants", Column: "city"}).GetTotal(); n != 40 {
		t.Fatalf("rows of a city written several ways: %d", n)
	}
	if n := rows(&mimirv1.RowMatch{Finding: "code", Column: "temp", Values: []string{"-999"}}).GetTotal(); n != 6 {
		t.Fatalf("rows with -999: %d", n)
	}
	if n := rows(&mimirv1.RowMatch{Finding: "duplicates"}).GetTotal(); n < 1 {
		t.Fatalf("copied rows: %d", n)
	}
	if _, err := own.datasets.ListDatasetRows(ctx, connect.NewRequest(&mimirv1.ListDatasetRowsRequest{Id: id, Match: &mimirv1.RowMatch{Finding: "gap", Column: "city"}})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("rows of a gap: %v", err)
	}

	fix := func(fixes ...*mimirv1.DatasetFix) (*mimirv1.Dataset, error) {
		res, err := own.datasets.FixDataset(ctx, connect.NewRequest(&mimirv1.FixDatasetRequest{Id: id, Fixes: fixes}))
		if err != nil {
			return nil, err
		}
		return res.Msg.GetDataset(), nil
	}
	if _, err := fix(&mimirv1.DatasetFix{Kind: "drop", Column: "bought"}); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("dropping the answer: %v", err)
	}
	d, err := fix(
		&mimirv1.DatasetFix{Kind: "spellings", Column: "city"},
		&mimirv1.DatasetFix{Kind: "code", Column: "temp", Values: []string{"-999"}},
		&mimirv1.DatasetFix{Kind: "drop", Column: "size"},
		&mimirv1.DatasetFix{Kind: "duplicates"},
	)
	if err != nil {
		t.Fatal(err)
	}
	if len(d.GetFixes()) != 4 || d.GetFixes()[0].GetChanged() != 20 || d.GetFixes()[1].GetChanged() != 6 || d.GetFixes()[3].GetChanged() < 1 {
		t.Fatalf("fixes %v", d.GetFixes())
	}
	if d.GetRows() >= 62 {
		t.Fatalf("copies weren't left out: %d rows", d.GetRows())
	}
	page := rows(nil)
	if strings.Join(page.GetColumns(), ",") != "city,temp,bought" {
		t.Fatalf("columns %v", page.GetColumns())
	}
	for _, r := range page.GetRows() {
		if v := r.GetValues()[0]; v == "jakarta" || v == "JAKARTA" {
			t.Fatalf("a city is still written another way: %v", r.GetValues())
		}
		if r.GetValues()[1] == "-999" {
			t.Fatalf("-999 is still there: %v", r.GetValues())
		}
	}
	pr, err := own.datasets.ProfileDataset(ctx, connect.NewRequest(&mimirv1.ProfileDatasetRequest{Id: id}))
	if err != nil {
		t.Fatal(err)
	}
	for _, f := range pr.Msg.GetProfile().GetFindings() {
		if f.GetCode() == "variants" || f.GetCode() == "code" || f.GetCode() == "duplicates" {
			t.Fatalf("still found after fixing: %v", f)
		}
	}

	// Taking every fix back gives the rows as they came.
	if d, err = fix(); err != nil {
		t.Fatal(err)
	}
	if len(d.GetFixes()) != 0 || d.GetRows() != 62 {
		t.Fatalf("after undo: %d fixes, %d rows", len(d.GetFixes()), d.GetRows())
	}
	if got := strings.Join(rows(nil).GetColumns(), ","); got != "city,temp,size,bought" {
		t.Fatalf("columns after undo %v", got)
	}
}

func TestStopOnBadData(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	// Half the rows are copies.
	var b strings.Builder
	b.WriteString("x,y\n")
	for i := range 40 {
		fmt.Fprintf(&b, "%d,%d\n", i%20, (i%20)%2)
	}
	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Copies", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE, Csv: []byte(b.String()), Target: "y"}))
	if err != nil {
		t.Fatal(err)
	}
	id := ds.Msg.GetDataset().GetId()
	on := true
	res, err := own.settings.UpdateTraining(ctx, connect.NewRequest(&mimirv1.UpdateTrainingRequest{TrainHere: true, StopOnBadData: &on}))
	if err != nil || !res.Msg.GetTraining().GetStopOnBadData() {
		t.Fatalf("UpdateTraining = %v, %v", res, err)
	}
	_, err = own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Run", Architecture: "table-mlp", DatasetId: id}))
	if code(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "exact copies") {
		t.Fatalf("a run on copied rows: %v", err)
	}
	if _, err := own.datasets.FixDataset(ctx, connect.NewRequest(&mimirv1.FixDatasetRequest{Id: id, Fixes: []*mimirv1.DatasetFix{{Kind: "duplicates"}}})); err != nil {
		t.Fatal(err)
	}
	if _, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Run", Architecture: "table-mlp", DatasetId: id})); err != nil {
		t.Fatalf("a run after the fix: %v", err)
	}
	// Leaving the setting out of a later update keeps it.
	res, err = own.settings.UpdateTraining(ctx, connect.NewRequest(&mimirv1.UpdateTrainingRequest{TrainHere: true}))
	if err != nil || !res.Msg.GetTraining().GetStopOnBadData() {
		t.Fatalf("UpdateTraining without it = %v, %v", res, err)
	}
}
