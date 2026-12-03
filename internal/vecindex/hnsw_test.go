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


package vecindex

import (
	"context"
	"math"
	"math/rand/v2"
	"slices"
	"testing"
	"time"
)

// randomVectors makes n vectors of d numbers in clusters, as embeddings
// of passages on a few subjects are, kept a byte per number.
func randomVectors(r *rand.Rand, n, d int) ([][]int8, []float32) {
	centres := make([][]float64, 20)
	for i := range centres {
		centres[i] = make([]float64, d)
		for k := range centres[i] {
			centres[i][k] = r.NormFloat64()
		}
	}
	vecs, norms := make([][]int8, n), make([]float32, n)
	for i := range vecs {
		c := centres[r.IntN(len(centres))]
		v := make([]int8, d)
		var s float64
		for k := range v {
			x := max(-127, min(127, math.Round(30*(c[k]+0.8*r.NormFloat64()))))
			v[k] = int8(x)
			s += x * x
		}
		vecs[i], norms[i] = v, float32(math.Sqrt(s))
	}
	return vecs, norms
}

// exact returns the k nearest by comparing q with every vector.
func exact(vecs [][]int8, norms []float32, q []float32, k int) []int {
	idx := make([]int, len(vecs))
	sims := make([]float32, len(vecs))
	for i, v := range vecs {
		idx[i] = i
		for j, x := range v {
			sims[i] += float32(x) * q[j]
		}
		sims[i] /= norms[i]
	}
	slices.SortFunc(idx, func(a, b int) int {
		if sims[a] > sims[b] {
			return -1
		} else if sims[a] < sims[b] {
			return 1
		}
		return 0
	})
	return idx[:k]
}

// TestRecall checks that a search finds at least 95 in 100 of the true
// nearest, best first.
func TestRecall(t *testing.T) {
	r := rand.New(rand.NewPCG(3, 4))
	vecs, norms := randomVectors(r, 5000, 64)
	start := time.Now()
	g := Build(context.Background(), vecs, norms)
	t.Logf("built %d in %v", g.Len(), time.Since(start))
	if g.Len() != len(vecs) {
		t.Fatalf("linked %d of %d", g.Len(), len(vecs))
	}
	const k, queries = 40, 100
	hit := 0
	for range queries {
		src := vecs[r.IntN(len(vecs))]
		q := make([]float32, len(src))
		for i, x := range src {
			q[i] = float32(x) + float32(r.NormFloat64()*10)
		}
		got := g.Search(q, k, 2*k)
		if len(got) != k {
			t.Fatalf("%d hits", len(got))
		}
		for i := 1; i < len(got); i++ {
			if got[i].Similarity > got[i-1].Similarity {
				t.Fatal("hits out of order")
			}
		}
		want := exact(vecs, norms, q, k)
		for _, h := range got {
			if slices.Contains(want, h.Index) {
				hit++
			}
		}
	}
	recall := float64(hit) / (k * queries)
	t.Logf("recall %.3f", recall)
	if recall < 0.95 {
		t.Errorf("recall %.3f, want at least 0.95", recall)
	}
}

// TestEdges checks an empty graph, vectors of norm 0, a question of the
// wrong length, and a build that stops.
func TestEdges(t *testing.T) {
	var none *Graph
	if none.Search([]float32{1}, 3, 3) != nil {
		t.Error("a nil graph found something")
	}
	vecs := [][]int8{{0, 0}, {1, 0}, {0, 1}}
	g := Build(context.Background(), vecs, []float32{0, 1, 1})
	got := g.Search([]float32{1, 0.1}, 5, 5)
	if len(got) != 2 || got[0].Index != 1 {
		t.Errorf("found %v", got)
	}
	if g.Search([]float32{1, 2, 3}, 5, 5) != nil {
		t.Error("a question of another length found something")
	}
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if Build(ctx, vecs, []float32{0, 1, 1}) != nil {
		t.Error("a stopped build returned a graph")
	}
}
