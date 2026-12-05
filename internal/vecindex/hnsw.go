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

// Package vecindex finds the vectors nearest a question's without
// comparing it with every one: a hierarchical navigable small world graph
// (HNSW, Malkov and Yashunin), over embeddings kept in a byte per number.
//
// Each vector is linked to a few of its nearest on each of a few layers,
// the upper layers holding fewer vectors and longer links; a search walks
// down from the top, greedily nearer, then searches the bottom layer
// widely. It finds nearly all the true nearest (the tests hold it to 95
// in 100) in time that grows with the logarithm of the number of vectors.
package vecindex

import (
	"cmp"
	"container/heap"
	"context"
	"math"
	"math/rand/v2"
	"slices"
)

// Settings of the graph, as the paper names them.
const (
	m              = 16  // links of a vector on the upper layers; twice as many on the bottom one
	efConstruction = 100 // how widely a vector's links are searched for
)

// Graph is an HNSW graph over vectors compared by cosine similarity.
// Build it once; Search may then be called from many goroutines.
type Graph struct {
	// seen marks the vectors a search has looked at, by the number of
	// the search, while the graph is built.
	seen  []uint32
	epoch uint32
	vecs  [][]int8
	norms []float32
	links [][][]int32 // links[i][layer]
	entry int32
	top   int
}

// similarity is the cosine of vectors a and b.
func (g *Graph) similarity(a, b int32) float32 {
	return dot(g.vecs[a], g.vecs[b]) / (g.norms[a] * g.norms[b])
}

func dot(a, b []int8) float32 {
	var s int32
	for i, x := range a {
		s += int32(x) * int32(b[i])
	}
	return float32(s)
}

// Build makes the graph of vecs, each a vector of the same length with
// its Euclidean norm in norms; a vector of norm 0 is never found. It stops
// early, returning nil, when ctx ends.
func Build(ctx context.Context, vecs [][]int8, norms []float32) *Graph {
	g := &Graph{vecs: vecs, norms: norms, links: make([][][]int32, len(vecs)), entry: -1, seen: make([]uint32, len(vecs))}
	r := rand.New(rand.NewPCG(1, 2)) // the same graph for the same vectors
	ml := 1 / math.Log(m)
	for i := range vecs {
		if i%256 == 0 && ctx.Err() != nil {
			return nil
		}
		if norms[i] == 0 {
			continue
		}
		level := int(-math.Log(1-r.Float64()) * ml)
		g.insert(int32(i), min(level, 16))
	}
	g.seen = nil // searches after the build keep their own
	return g
}

func (g *Graph) maxLinks(layer int) int {
	if layer == 0 {
		return 2 * m
	}
	return m
}

func (g *Graph) insert(q int32, level int) {
	g.links[q] = make([][]int32, level+1)
	if g.entry < 0 {
		g.entry, g.top = q, level
		return
	}
	near := g.vecSim(q)
	ep := g.entry
	for l := g.top; l > level; l-- {
		ep = g.greedy(near, ep, l)
	}
	for l := min(level, g.top); l >= 0; l-- {
		found := g.searchLayer(near, []int32{ep}, efConstruction, l)
		picked := g.pick(found, g.maxLinks(l))
		g.links[q][l] = picked
		for _, n := range picked {
			g.links[n][l] = append(g.links[n][l], q)
			// Past half again the most, the links are picked again down
			// to the most: picking at every new link would cost most of
			// the build.
			if len(g.links[n][l]) > g.maxLinks(l)*3/2 {
				cands := make([]scored, len(g.links[n][l]))
				for i, o := range g.links[n][l] {
					cands[i] = scored{o, g.similarity(n, o)}
				}
				g.links[n][l] = g.pick(cands, g.maxLinks(l))
			}
		}
		ep = found[0].id
	}
	if level > g.top {
		g.entry, g.top = q, level
	}
}

// pick keeps up to n of cands as links, best first, preferring those not
// nearer to an already picked one than to the vector itself (the paper's
// heuristic), which keeps links spread across clusters.
func (g *Graph) pick(cands []scored, n int) []int32 {
	slices.SortFunc(cands, func(a, b scored) int { return cmp.Compare(b.sim, a.sim) })
	out := make([]int32, 0, n)
	for _, c := range cands {
		if len(out) == n {
			break
		}
		ok := true
		for _, o := range out {
			if g.similarity(c.id, o) > c.sim {
				ok = false
				break
			}
		}
		if ok {
			out = append(out, c.id)
		}
	}
	// Fill up with the nearest left out, so no vector is left with too
	// few links.
	for _, c := range cands {
		if len(out) == n {
			break
		}
		if !slices.Contains(out, c.id) {
			out = append(out, c.id)
		}
	}
	return out
}

// vecSim returns how alike a stored vector is to vector q.
func (g *Graph) vecSim(q int32) func(int32) float32 {
	return func(i int32) float32 { return g.similarity(q, i) }
}

func (g *Graph) greedy(sim func(int32) float32, ep int32, layer int) int32 {
	best := sim(ep)
	for changed := true; changed; {
		changed = false
		for _, n := range g.links[ep][layer] {
			if s := sim(n); s > best {
				best, ep, changed = s, n, true
			}
		}
	}
	return ep
}

type scored struct {
	id  int32
	sim float32
}

// nearer and farther are heaps of candidates, nearest and farthest first.
type nearer []scored

func (h nearer) Len() int           { return len(h) }
func (h nearer) Less(i, j int) bool { return h[i].sim > h[j].sim }
func (h nearer) Swap(i, j int)      { h[i], h[j] = h[j], h[i] }
func (h *nearer) Push(x any)        { *h = append(*h, x.(scored)) }
func (h *nearer) Pop() any          { old := *h; x := old[len(old)-1]; *h = old[:len(old)-1]; return x }

type farther []scored

func (h farther) Len() int           { return len(h) }
func (h farther) Less(i, j int) bool { return h[i].sim < h[j].sim }
func (h farther) Swap(i, j int)      { h[i], h[j] = h[j], h[i] }
func (h *farther) Push(x any)        { *h = append(*h, x.(scored)) }
func (h *farther) Pop() any          { old := *h; x := old[len(old)-1]; *h = old[:len(old)-1]; return x }

// searchLayer returns the ef vectors of layer nearest by sim found from
// the entry points, nearest first.
func (g *Graph) searchLayer(sim func(int32) float32, eps []int32, ef, layer int) []scored {
	var seen visited
	if g.seen != nil {
		g.epoch++
		seen = epochs{g.seen, g.epoch}
	} else {
		seen = sparse{}
	}
	var cand nearer
	var found farther
	for _, e := range eps {
		seen.mark(e)
		s := scored{e, sim(e)}
		heap.Push(&cand, s)
		heap.Push(&found, s)
	}
	for cand.Len() > 0 {
		c := heap.Pop(&cand).(scored)
		if found.Len() >= ef && c.sim < found[0].sim {
			break
		}
		for _, n := range g.links[c.id][layer] {
			if seen.marked(n) {
				continue
			}
			seen.mark(n)
			s := scored{n, sim(n)}
			if found.Len() < ef || s.sim > found[0].sim {
				heap.Push(&cand, s)
				heap.Push(&found, s)
				if found.Len() > ef {
					heap.Pop(&found)
				}
			}
		}
	}
	out := make([]scored, found.Len())
	for i := len(out) - 1; i >= 0; i-- {
		out[i] = heap.Pop(&found).(scored)
	}
	return out
}

// visited is the set of vectors a search has looked at.
type visited interface {
	mark(int32)
	marked(int32) bool
}

// epochs marks a vector with the number of the search, so the build's
// many searches share one array without clearing it.
type epochs struct {
	at    []uint32
	epoch uint32
}

func (e epochs) mark(i int32)        { e.at[i] = e.epoch }
func (e epochs) marked(i int32) bool { return e.at[i] == e.epoch }

// sparse is a set for searches running side by side.
type sparse map[int32]struct{}

func (s sparse) mark(i int32) { s[i] = struct{}{} }
func (s sparse) marked(i int32) bool {
	_, ok := s[i]
	return ok
}

// Hit is a vector found, by its place in the vectors the graph was built
// of, and its cosine similarity to the question.
type Hit struct {
	Index      int
	Similarity float32
}

// Search returns up to k of the vectors nearest q, best first, looking
// at ef candidates on the bottom layer (at least k): more finds the true
// nearest more often, and takes longer.
func (g *Graph) Search(q []float32, k, ef int) []Hit {
	if g == nil || g.entry < 0 || len(q) != len(g.vecs[g.entry]) {
		return nil
	}
	sim := func(i int32) float32 {
		var s float32
		for k, x := range g.vecs[i] {
			s += float32(x) * q[k]
		}
		return s / g.norms[i]
	}
	ep := g.entry
	for l := g.top; l > 0; l-- {
		ep = g.greedy(sim, ep, l)
	}
	found := g.searchLayer(sim, []int32{ep}, max(ef, k), 0)
	out := make([]Hit, 0, min(k, len(found)))
	for _, f := range found[:min(k, len(found))] {
		out = append(out, Hit{Index: int(f.id), Similarity: f.sim})
	}
	return out
}

// Len returns the number of vectors the graph links.
func (g *Graph) Len() int {
	n := 0
	for _, l := range g.links {
		if l != nil {
			n++
		}
	}
	return n
}
