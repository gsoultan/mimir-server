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
	"math/rand/v2"
	"slices"
	"testing"
	"time"

	"github.com/gsoultan/mimir-server/internal/store"
)

func TestQuantizeKeepsAngles(t *testing.T) {
	a := []float32{0.5, -0.25, 0.1, 0.8}
	b := []float32{0.4, -0.3, 0.0, 0.9}
	cos := func(x, y []float32) float64 {
		var d, nx, ny float64
		for i := range x {
			d += float64(x[i] * y[i])
			nx += float64(x[i] * x[i])
			ny += float64(y[i] * y[i])
		}
		return d / math.Sqrt(nx*ny)
	}
	q := quantize(a)
	if len(q) != 4+len(a) {
		t.Fatalf("%d bytes", len(q))
	}
	back := make([]float32, len(a))
	for i, c := range q[4:] {
		back[i] = float32(int8(c))
	}
	if d := math.Abs(cos(a, b) - cos(back, b)); d > 0.01 {
		t.Errorf("cosine moved by %v", d)
	}
	if z := quantize([]float32{0, 0}); len(z) != 6 {
		t.Errorf("zeros: %v", z)
	}
}

func TestSearchWords(t *testing.T) {
	if got := searchWords("What is the refund policy for damaged items? Refund!"); !slices.Equal(got, []string{"refund", "policy", "damaged", "items"}) {
		t.Errorf("searchWords = %v", got)
	}
	if got := searchWords("apa itu yang"); len(got) != 0 {
		t.Errorf("stop words searched: %v", got)
	}
}

func TestRankByWords(t *testing.T) {
	ps := []store.Passage{
		{ID: "a", Text: "Damaged items are refunded in full."},
		{ID: "b", Text: "Items ship on weekdays. Items, items, items."},
		{ID: "c", Text: "Nothing here."},
	}
	got := top(rankByWords(ps, []string{"damaged", "item", "refund"}), 3)
	if got[0].id != "a" || got[2].id != "c" || got[2].score != 0 {
		t.Errorf("ranked %v", got)
	}
}

// TestIndexGraph checks that a large collection's graph is built over the
// embeddings of the length most passages have, and finds the passages
// comparing every one would.
func TestIndexGraph(t *testing.T) {
	r := rand.New(rand.NewPCG(5, 6))
	ix := &index{}
	vec := func(d int) []float32 {
		v := make([]float32, d)
		for i := range v {
			v[i] = float32(r.NormFloat64())
		}
		return v
	}
	for i := range graphFrom + 500 {
		d := 48
		if i%100 == 0 {
			d = 16 // left by a model the collection used before
		}
		b := quantize(vec(d))
		p := indexed{Passage: store.Passage{ID: fmt.Sprint("p", i)}, vec: make([]int8, d)}
		var sum float64
		for k, x := range b[4:] {
			p.vec[k] = int8(x)
			sum += float64(p.vec[k]) * float64(p.vec[k])
		}
		p.norm = float32(math.Sqrt(sum))
		ix.passages = append(ix.passages, p)
	}
	ix.buildGraph()
	defer ix.stop()
	deadline := time.Now().Add(time.Minute)
	for ix.graph.Load() == nil {
		if time.Now().After(deadline) {
			t.Fatal("no graph after a minute")
		}
		time.Sleep(10 * time.Millisecond)
	}
	if n := ix.graph.Load().Len(); n != len(ix.inGraph) || n != graphFrom+500-25 {
		t.Fatalf("a graph of %d, of %d passages", n, len(ix.inGraph))
	}
	q := vec(48)
	var all []scored
	for _, p := range ix.passages {
		if len(p.vec) != 48 {
			continue
		}
		var d float32
		for k, x := range p.vec {
			d += float32(x) * q[k]
		}
		all = append(all, scored{p.ID, float64(d / p.norm)})
	}
	want := top(all, 10)
	got := ix.graph.Load().Search(q, 10, graphSearch)
	found := 0
	for _, h := range got {
		id := ix.passages[ix.inGraph[h.Index]].ID
		if slices.ContainsFunc(want, func(s scored) bool { return s.id == id }) {
			found++
		}
	}
	if found < 9 {
		t.Errorf("the graph found %d of the 10 nearest", found)
	}
}
