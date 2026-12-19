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

package api

import (
	"fmt"
	"math"
	"testing"
	"time"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// run is a finished run of arch on place over 1,000 examples, 10 passes of
// ms each, ended at minute t.
func run(place, arch string, ms int64, t int) store.Job {
	h := make([]store.Epoch, 10)
	for i := range h {
		h[i] = store.Epoch{Epoch: i + 1, Millis: ms}
	}
	return store.Job{Status: store.JobSucceeded, Worker: place, Architecture: arch, DatasetID: "d", History: h, Ended: time.Unix(int64(t)*60, 0)}
}

func TestGuessPace(t *testing.T) {
	rows := map[string]int64{"d": 1000}
	jobs := []store.Job{
		run("", "table-mlp", 1000, 1), // 1 ms per example and pass here
		run("", "table-mlp", 3000, 2),
		run("", "boosted", 2000, 3),
		run("gpu", "boosted", 200, 4), // the GPU is ten times quicker
		{Status: store.JobFailed, Architecture: "table-mlp", DatasetID: "d"},
		{Status: store.JobSucceeded, Architecture: "table-mlp", DatasetID: "d", StudyOf: "x", History: []store.Epoch{{Millis: 99999}}},
	}
	tab := tableOf(paces(jobs, rows))
	ms, runs, rough, ok := tab.guess("", "table-mlp")
	if !ok || rough || runs != 2 || ms != 2 {
		t.Errorf("here: %v ms over %d runs (rough %v, ok %v); want 2 ms over 2", ms, runs, rough, ok)
	}
	ms, runs, rough, ok = tab.guess("gpu", "table-mlp")
	if !ok || !rough || runs != 2 || math.Abs(ms-0.2) > 1e-9 {
		t.Errorf("gpu: %v ms over %d runs (rough %v, ok %v); want 0.2 ms scaled from here", ms, runs, rough, ok)
	}
	if _, _, _, ok := tab.guess("", "language"); ok {
		t.Error("a guess for a type that never ran")
	}
	if _, _, _, ok := tab.guess("other", "table-mlp"); ok {
		t.Error("a guess for a place with nothing to compare")
	}
}

func TestGPUPrice(t *testing.T) {
	if p, label := gpuPrice("modal", "L4"); p != 0.80 || label == "" {
		t.Errorf("modal L4: %v %q", p, label)
	}
	if p, _ := gpuPrice("nowhere", "L4"); p != 0 {
		t.Errorf("unknown provider priced %v", p)
	}
}

func TestSplitGuesses(t *testing.T) {
	a, ok := arch.Lookup("number-boost")
	if !ok {
		t.Fatal("no number-boost")
	}
	rows := map[string]int64{"d": 1000}
	jobs := []store.Job{
		run("fast", "number-boost", 1000, 1), // 1 ms per example and pass
		run("slow", "number-boost", 2000, 2), // 2 ms
		run("Rented GPU", "number-boost", 500, 3),
	}
	tab := tableOf(paces(jobs, rows))
	got := splitGuesses(tab, a, 1_000_000, []string{"fast", "slow"}, "Rented GPU", 1.0)
	byKey := map[string]*mimirv1.SplitEstimate{}
	for _, e := range got {
		byKey[fmt.Sprint(e.Where, e.Workers)] = e
	}
	w2 := byKey["worker2"]
	// Two workers wait on the slow one, so they are slower than the fast
	// one alone: 2,000 s sped up 1.89 times against 1,000 s.
	if w2 == nil || w2.AloneSeconds != 1000 || w2.Seconds != int64(math.Ceil(2000/training.SplitSpeedup(a, 2))) || w2.Rough || w2.Connected != 2 {
		t.Errorf("2 workers: %+v", w2)
	}
	if w4 := byKey["worker4"]; w4 == nil || !w4.Rough {
		t.Errorf("4 workers with 2 connected should be rough: %+v", w4)
	}
	c4 := byKey["cloud4"]
	if c4 == nil || c4.AloneSeconds != 500 || c4.Seconds >= 500 || c4.CostUsd <= c4.AloneCostUsd {
		t.Errorf("4 rented machines: %+v", c4)
	}
	if byKey["cloud17"] != nil || byKey["worker17"] != nil {
		t.Error("more than 16 machines")
	}
	if got := training.SplitSpeedup(a, 4); math.Abs(got-3.39) > 0.01 {
		t.Errorf("speed-up on 4 = %v, want about 3.39 as measured", got)
	}
	plain, _ := arch.Lookup("table-mlp")
	if training.SplitSpeedup(plain, 1) != 1 {
		t.Error("one worker should not speed up")
	}
}

// TestSplitMeasured checks an earlier split run sets how well a type
// splits: two workers that ran no faster than the slower of them alone
// show splitting as no quicker.
func TestSplitMeasured(t *testing.T) {
	a, _ := arch.Lookup("number-boost")
	rows := map[string]int64{"d": 1000}
	jobs := []store.Job{
		run("a", "number-boost", 1000, 1),
		run("b", "number-boost", 1000, 2),
		run("a, b", "number-boost", 1000, 3), // as slow split as alone
	}
	tab := tableOf(paces(jobs, rows))
	if p, ok := tab.splitShare(a); !ok || p != 0 {
		t.Fatalf("share %v (measured %v), want 0 measured", p, ok)
	}
	for _, e := range splitGuesses(tab, a, 1_000_000, []string{"a", "b"}, "", 0) {
		if e.Seconds < e.AloneSeconds || !e.Measured {
			t.Fatalf("%d workers: %+v; want no quicker, measured", e.Workers, e)
		}
	}
	// Twice as fast on two: all of it divided.
	jobs = []store.Job{
		run("a", "number-boost", 1000, 1),
		run("b", "number-boost", 1000, 2),
		run("a, b", "number-boost", 500, 3),
	}
	tab = tableOf(paces(jobs, rows))
	if p, _ := tab.splitShare(a); math.Abs(p-1) > 1e-9 {
		t.Fatalf("share %v, want 1", p)
	}
	if _, _, _, ok := tab.guess("c", "number-boost"); ok {
		t.Fatal("a split run's pace stood in for a worker")
	}
}

// TestByHardware checks a worker that hasn't run a type is guessed from
// another machine's runs, scaled by cores and chip.
func TestByHardware(t *testing.T) {
	rows := map[string]int64{"d": 1000}
	tab := tableOf(paces([]store.Job{run("big", "number-boost", 1000, 1)}, rows)) // 1 ms
	ms := map[string]machine{"big": {cpus: 8, chip: "amd64"}}
	got, runs, ok := tab.byHardware(ms, machine{cpus: 2, chip: "amd64"}, "number-boost")
	if !ok || runs != 1 || math.Abs(got-2) > 1e-9 { // a quarter of the cores: twice as slow
		t.Fatalf("2 amd64 cores: %v ms (%d runs, %v), want 2", got, runs, ok)
	}
	got, _, _ = tab.byHardware(ms, machine{cpus: 2, chip: "arm64"}, "number-boost")
	if math.Abs(got-2*armSlower) > 1e-9 {
		t.Fatalf("2 arm64 cores: %v ms, want %v", got, 2*armSlower)
	}
	if _, _, ok := tab.byHardware(ms, machine{}, "number-boost"); ok {
		t.Fatal("a guess for a machine of unknown cores")
	}
	if _, _, ok := tab.byHardware(map[string]machine{}, machine{cpus: 2}, "number-boost"); ok {
		t.Fatal("a guess with no machine to scale from")
	}
	for in, want := range map[string]string{"linux/arm64": "arm64", "linux/amd64, cuda:0 (T4)": "amd64", "": ""} {
		if got := chipOf(in); got != want {
			t.Errorf("chipOf(%q) = %q, want %q", in, got, want)
		}
	}
}

// Too many rows for one worker's memory fit on the fewest workers that
// each hold their share of them.
func TestSplitToFit(t *testing.T) {
	a, ok := arch.Lookup("number-boost")
	if !ok {
		t.Skip("no number-boost")
	}
	const rows, width = 4_000_000, 20
	need := training.NeedMemory(a, rows, width)
	have := training.NeedMemory(a, (rows+2)/3, width)
	if need <= have {
		t.Fatalf("need %d fits in %d", need, have)
	}
	if k := splitToFit(a, rows, width, have); k != 3 {
		t.Errorf("split to fit on %d workers, want 3", k)
	}
	if k := splitToFit(a, rows, width, 1); k != 0 {
		t.Errorf("split to fit in 1 byte on %d workers, want 0", k)
	}
}
