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
	"maps"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// TestFindFlips finds the smallest changes that turn an apple into a
// pear, and checks that each one really does.
func TestFindFlips(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	c := owner(t, srv)
	fruit, _ := trainFruit(t, c)

	m, err := c.models.GetModel(ctx, connect.NewRequest(&mimirv1.GetModelRequest{Id: fruit}))
	if err != nil {
		t.Fatal(err)
	}
	for _, col := range m.Msg.GetModel().GetColumns() {
		if col.GetMin() >= col.GetMax() || col.GetFill() < col.GetMin() || col.GetFill() > col.GetMax() {
			t.Errorf("column %v: its range should hold its average", col)
		}
	}

	row := map[string]string{"width": "1.2", "height": "0.9"}
	res, err := c.predict.FindFlips(ctx, connect.NewRequest(&mimirv1.FindFlipsRequest{ModelId: fruit, Fields: row}))
	if err != nil {
		t.Fatal(err)
	}
	x := res.Msg
	if x.GetLabel() != "apple" || x.GetChance() < 0.5 || len(x.GetFlips()) == 0 {
		t.Fatalf("flips %v", x)
	}
	for _, f := range x.GetFlips() {
		if f.GetLabel() != "pear" || len(f.GetChanges()) == 0 {
			t.Errorf("flip %v should give a pear", f)
		}
		changed := maps.Clone(row)
		for _, ch := range f.GetChanges() {
			if ch.GetFrom() != row[ch.GetColumn()] || ch.GetTo() == ch.GetFrom() {
				t.Errorf("change %v", ch)
			}
			changed[ch.GetColumn()] = ch.GetTo()
		}
		p, err := c.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: fruit, Fields: changed, TopK: 1}))
		if err != nil {
			t.Fatal(err)
		}
		if got := p.Msg.GetGuesses()[0].GetLabel(); got != "pear" {
			t.Errorf("after %v the model says %s", f.GetChanges(), got)
		}
	}

	digits := createModel(t, c, "Digits", "mnist-mlp")
	if _, err := c.predict.FindFlips(ctx, connect.NewRequest(&mimirv1.FindFlipsRequest{ModelId: digits.GetId()})); code(err) != connect.CodeInvalidArgument {
		t.Errorf("flips of a photo model: %v", err)
	}
}
