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
	"math"
	"testing"
	"time"

	"github.com/gsoultan/mimir-server/internal/store"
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
