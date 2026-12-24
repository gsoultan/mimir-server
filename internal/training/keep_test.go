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

package training

import (
	"context"
	"fmt"
	"math"
	"strings"
	"testing"

	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/nn/loss"
	"github.com/gsoultan/mimir/train"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
)

// TestNetworkKeepsBestEpoch checks that a network whose later epochs do
// worse on the rows kept aside stops StopAfter epochs after its best,
// hands over the epoch that did best, and its history still shows every
// epoch run.
func TestNetworkKeepsBestEpoch(t *testing.T) {
	// Answers that are coin flips: whatever it learns beyond the first
	// epoch or two is the rows by heart, so the held-out loss climbs.
	var csv strings.Builder
	csv.WriteString("a,b,c,label\n")
	for i := range 800 {
		h := uint32(i)*2654435761 ^ 0x9e3779b9
		fmt.Fprintf(&csv, "%d,%d,%d,%s\n", h%97, (h>>8)%89, (h>>16)%83, []string{"yes", "no"}[(h>>24)&1])
	}
	a, _ := arch.Lookup("table-mlp")
	// One batch holds every row kept aside, so the loss each epoch is
	// scored with is the same sum however those rows are ordered.
	s := store.Settings{Epochs: 30, BatchSize: 100, LearningRate: 0.03, HoldOut: 0.125}
	src := Source{Kind: store.DatasetTable, CSV: []byte(csv.String())}
	res, err := Fit(context.Background(), Task{Arch: a, Source: src, Settings: s}, nil)
	if err != nil {
		t.Fatal(err)
	}
	best := res.History[0]
	for _, e := range res.History[1:] {
		if e.ValLoss <= best.ValLoss {
			best = e
		}
	}
	if n := len(res.History); n >= s.Epochs || n > best.Epoch+StopAfter {
		t.Fatalf("%d epochs run of %d, best %d: want it to stop %d after its best", n, s.Epochs, best.Epoch, StopAfter)
	}
	for i, e := range res.History {
		if e.Epoch != i+1 {
			t.Fatalf("history entry %d is epoch %d, want every epoch run", i, e.Epoch)
		}
	}
	if best.Epoch == s.Epochs {
		t.Fatalf("the last epoch was the best on coin flips; the test learned nothing about keeping the best")
	}
	last := best.ValLoss
	// The model handed over scores the kept epoch's loss on the same rows.
	l, err := Load(context.Background(), src, a, s, 42)
	if err != nil {
		t.Fatal(err)
	}
	spec := arch.Resolve(a, l.Spec)
	spec.Layers = arch.DefaultLayers // as Fit builds an undesigned table model
	model := a.New(spec)
	if err := load(res.Weights, model); err != nil {
		t.Fatal(err)
	}
	nn.Eval(model)
	m, err := train.Evaluate(context.Background(), model, l.Test, loss.Func(loss.CrossEntropy))
	if err != nil {
		t.Fatal(err)
	}
	if math.Abs(m["val_loss"]-last) > 1e-4 {
		t.Fatalf("the model handed over has held-out loss %v, not the kept epoch's %v", m["val_loss"], last)
	}
}
