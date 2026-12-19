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
	"bytes"
	"context"
	"math/rand/v2"
	"sync"
	"testing"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
)

// TestGather checks every member gets every blob back whole: empty, an
// odd length, and long enough to take several rounds.
func TestGather(t *testing.T) {
	r := rand.New(rand.NewPCG(3, 4))
	blobs := [][]byte{nil, make([]byte, 7), make([]byte, 2*gatherChunk*2+3), make([]byte, 1000)}
	for _, b := range blobs {
		for i := range b {
			b[i] = byte(r.Uint32())
		}
	}
	size := len(blobs)
	groups := newLocalGroup(size)
	got := make([][][]byte, size)
	errs := make([]error, size)
	var wg sync.WaitGroup
	for i := range size {
		wg.Go(func() { got[i], errs[i] = gather(context.Background(), groups[i], blobs[i]) })
	}
	wg.Wait()
	for i := range size {
		if errs[i] != nil {
			t.Fatalf("member %d: %v", i, errs[i])
		}
		for m := range size {
			if !bytes.Equal(got[i][m], blobs[m]) {
				t.Fatalf("member %d got member %d's %d bytes as %d different ones", i, m, len(blobs[m]), len(got[i][m]))
			}
		}
	}
}

// TestGroupLearn learns tree and straight-line models in parts on three
// members and checks member 0 hands back one model of all of them, which
// learns about as well as one worker learning every row.
func TestGroupLearn(t *testing.T) {
	csv := largeTable(9000)
	for _, name := range []string{"table-forest", "table-boost", "table-linear"} {
		t.Run(name, func(t *testing.T) {
			a, ok := arch.Lookup(name)
			if !ok {
				t.Fatalf("no %s", name)
			}
			task := Task{Arch: a, Source: Source{Kind: store.DatasetTable, CSV: csv}, Settings: TableDefaults}
			alone, err := Fit(context.Background(), task, nil)
			if err != nil {
				t.Fatal(err)
			}
			const size = 3
			groups := newLocalGroup(size)
			results := make([]Result, size)
			errs := make([]error, size)
			var wg sync.WaitGroup
			for i := range size {
				wg.Go(func() {
					tk := task
					tk.Group = groups[i]
					results[i], errs[i] = Fit(context.Background(), tk, nil)
				})
			}
			wg.Wait()
			for i, err := range errs {
				if err != nil {
					t.Fatalf("member %d: %v", i, err)
				}
			}
			if r := results[0].Report; r == nil || r.Parts != size || (r.Story != nil && r.Story.Rows < 7000) {
				t.Fatalf("member 0's report: %+v", r)
			}
			if len(results[0].Weights) == 0 || len(results[1].Weights) != 0 {
				t.Fatalf("member 0 handed back %d bytes, member 1 %d", len(results[0].Weights), len(results[1].Weights))
			}
			if a.Learner.Shares && float64(len(results[0].Weights)) > 1.5*float64(len(alone.Weights)) {
				// Grown together, the boosted model is one worker's size,
				// not the trees of all three.
				t.Errorf("the shared model is %d bytes, one worker's %d", len(results[0].Weights), len(alone.Weights))
			}
			got, want := results[0].History[0].Accuracy, alone.History[0].Accuracy
			t.Logf("accuracy: one worker %.3f, %d in parts %.3f", want, size, got)
			if got < want-0.03 {
				t.Errorf("in parts got %.3f right, alone %.3f", got, want)
			}
		})
	}
}

func TestSplits(t *testing.T) {
	forest, _ := arch.Lookup("table-forest")
	svm, _ := arch.Lookup("table-svm")
	mlp, _ := arch.Lookup("table-mlp")
	switch {
	case !Splits(mlp, 10):
		t.Error("a network doesn't split")
	case Splits(forest, GroupRows):
		t.Error("a forest of a smallish table splits")
	case !Splits(forest, 1_000_000):
		t.Error("a forest of a big table doesn't split")
	case Splits(svm, 10*GroupRows):
		t.Error("a support vector machine splits")
	}
}

// A run's own choice of workers wins over the server's: two or more split
// it on any table, one keeps it whole on a big one, and a model that
// can't be split stays on one.
func TestGroupSize(t *testing.T) {
	forest, _ := arch.Lookup("table-forest")
	svm, _ := arch.Lookup("table-svm")
	r := &Runner{GroupWorkers: func() int { return 4 }}
	job := func(w int) store.Job { return store.Job{Settings: store.Settings{Workers: w}} }
	for _, c := range []struct {
		a     arch.Architecture
		w     int
		rows  int
		n     int
		asked bool
	}{
		{forest, 0, 1_000_000, 4, false},
		{forest, 0, 1_000, 1, false},
		{forest, 3, 1_000, 3, true},
		{forest, 1, 1_000_000, 1, false},
		{svm, 5, 1_000_000, 1, false},
	} {
		if n, asked := r.groupSize(job(c.w), c.a, c.rows); n != c.n || asked != c.asked {
			t.Errorf("%s with %d workers asked on %d rows: %d, %v; want %d, %v", c.a.Name, c.w, c.rows, n, asked, c.n, c.asked)
		}
	}
	if n, _ := (&Runner{}).groupSize(job(0), forest, 1_000_000); n != 1 {
		t.Errorf("with no server setting, %d workers", n)
	}
}
