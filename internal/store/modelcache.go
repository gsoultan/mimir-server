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

package store

import (
	"context"
	"slices"
	"sync"
	"time"
)

// modelCacheTTL is how long a model's row is trusted for answering
// questions without reading it again. Every prediction reads its model's
// row; that read was most of a prediction's time on the server. A change
// made on this server, such as a new live version or deleting the model,
// takes effect at once; one made on another server of a cluster within
// modelCacheTTL, as for API keys.
const modelCacheTTL = 2 * time.Second

// maxCachedModels bounds the cache; past it, it starts again empty.
const maxCachedModels = 10_000

// modelCache keeps the model rows read for predictions in the last
// modelCacheTTL, by id. Only models that were found are kept, so made-up
// ids can't fill it.
type modelCache struct {
	mu  sync.Mutex
	gen uint64 // moves on every change to a model's row
	m   map[string]cachedModel
}

type cachedModel struct {
	gen uint64
	at  time.Time
	m   Model
}

func (c *modelCache) get(id string) (gen uint64, m Model, ok bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	e, found := c.m[id]
	if !found || e.gen != c.gen || time.Since(e.at) >= modelCacheTTL {
		return c.gen, Model{}, false
	}
	return c.gen, e.m.clone(), true
}

// put keeps m, read at generation gen: if any model changed since, it may
// already be stale and isn't kept.
func (c *modelCache) put(gen uint64, m Model) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if gen != c.gen {
		return
	}
	if c.m == nil || len(c.m) >= maxCachedModels {
		c.m = map[string]cachedModel{}
	}
	c.m[m.ID] = cachedModel{gen: gen, at: time.Now(), m: m.clone()}
}

// forget drops every kept model, after a change to one. Writers call it
// once their change is committed, so a reader can't keep the row from
// before it.
func (c *modelCache) forget() {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.gen++
	clear(c.m)
}

// clone copies m with its own slices, so a caller changing what it got
// can't change what others get.
func (m Model) clone() Model {
	m.InputShape = slices.Clone(m.InputShape)
	m.Labels = slices.Clone(m.Labels)
	m.Features = slices.Clone(m.Features)
	if m.Columns != nil {
		m.Columns = slices.Clone(m.Columns)
		for i := range m.Columns {
			m.Columns[i].Values = slices.Clone(m.Columns[i].Values)
		}
	}
	return m
}

// GetForAnswer is Get for answering questions: it may return the row as
// it was up to modelCacheTTL ago when another server of a cluster changed
// it. Changes made here are seen at once. Don't use it to read a model
// before changing it.
func (s *Store) GetForAnswer(ctx context.Context, id string) (Model, error) {
	gen, m, ok := s.models.get(id)
	if ok {
		return m, nil
	}
	m, err := s.Get(ctx, id)
	if err != nil {
		return m, err
	}
	s.models.put(gen, m)
	return m, nil
}
