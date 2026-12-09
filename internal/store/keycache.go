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
	"slices"
	"sync"
	"time"
)

// keyCacheTTL is how long an API key that signed a caller in is trusted
// without reading it again. Every call with a key would otherwise read
// the key, its models and its owner: most of a prediction's time. A
// change made on this server, such as revoking the key or disabling its
// owner, takes effect at once; one made on another server of a cluster
// within keyCacheTTL.
const keyCacheTTL = 2 * time.Second

// maxCachedKeys bounds the cache; past it, it starts again empty.
const maxCachedKeys = 10_000

// keyCache keeps the API keys used in the last keyCacheTTL, by secret
// hash. Only keys that were found are kept, so made-up keys can't fill it.
type keyCache struct {
	mu   sync.Mutex
	gen  uint64 // moves on every change to users, keys or their access
	m    map[string]cachedKey
	last map[string]time.Time // when each key's last use was written, by key id
}

type cachedKey struct {
	gen uint64
	at  time.Time
	k   APIKey
	u   User
}

// get returns the key and owner kept for hash, when fresh, with copies of
// their model lists so a caller can't change what others get. gen is the
// generation to put a key read now under.
func (c *keyCache) get(hash string) (gen uint64, k APIKey, u User, ok bool) {
	c.mu.Lock()
	defer c.mu.Unlock()
	e, found := c.m[hash]
	if !found || e.gen != c.gen || time.Since(e.at) >= keyCacheTTL {
		return c.gen, APIKey{}, User{}, false
	}
	k, u = e.k, e.u
	k.Access.ModelIDs = slices.Clone(k.Access.ModelIDs)
	u.Access.ModelIDs = slices.Clone(u.Access.ModelIDs)
	if t, ok := c.last[k.ID]; ok && t.After(k.LastUsed) {
		k.LastUsed = t
	}
	return c.gen, k, u, true
}

// put keeps k and u for hash, read at generation gen: if anything changed
// since, they are already stale and aren't kept.
func (c *keyCache) put(hash string, gen uint64, k APIKey, u User) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if gen != c.gen {
		return
	}
	if c.m == nil || len(c.m) >= maxCachedKeys {
		c.m = map[string]cachedKey{}
		c.last = map[string]time.Time{}
	}
	k.Access.ModelIDs = slices.Clone(k.Access.ModelIDs)
	u.Access.ModelIDs = slices.Clone(u.Access.ModelIDs)
	c.m[hash] = cachedKey{gen: gen, at: time.Now(), k: k, u: u}
}

// used notes that key id's last use is being written as t, and reports
// whether this caller should write it: only one of the calls that see
// it due does.
func (c *keyCache) used(id string, t time.Time) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	if prev, ok := c.last[id]; ok && t.Sub(prev) < lastUsedEvery {
		return false
	}
	if c.last == nil {
		c.last = map[string]time.Time{}
	}
	c.last[id] = t
	return true
}

// forget drops every kept key, after a change to users, keys or access.
func (c *keyCache) forget() {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.gen++
	clear(c.m)
}
