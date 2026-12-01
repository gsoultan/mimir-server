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

package forecast

import (
	"cmp"
	"slices"
	"sync"
)

// MaxSuggestions is how many products Suggest offers a customer.
const MaxSuggestions = 3

// together counts, for the products the orders name, how many customers
// bought each one and each pair.
type together struct {
	once   sync.Once
	bought map[string]map[string]bool // customer → products
	alone  map[string]int             // product → customers
	pair   map[[2]string]int          // product pair, in order → customers
}

func (h *History) together() *together {
	h.mu.Lock()
	if h.pairs == nil {
		h.pairs = &together{}
	}
	t := h.pairs
	h.mu.Unlock()
	t.once.Do(func() {
		t.bought, t.alone, t.pair = map[string]map[string]bool{}, map[string]int{}, map[[2]string]int{}
		for id, c := range h.Customers {
			set := map[string]bool{}
			for _, o := range c.Orders {
				for _, p := range o.Products {
					set[p] = true
				}
			}
			if len(set) == 0 {
				continue
			}
			t.bought[id] = set
			ps := make([]string, 0, len(set))
			for p := range set {
				ps = append(ps, p)
				t.alone[p]++
			}
			slices.Sort(ps)
			for i, a := range ps {
				for _, b := range ps[i+1:] {
					t.pair[[2]string{a, b}]++
				}
			}
		}
	})
	return t
}

func (t *together) both(a, b string) int {
	if a > b {
		a, b = b, a
	}
	return t.pair[[2]string{a, b}]
}

// Suggest names up to MaxSuggestions products customer id hasn't bought
// that customers who buy what they buy often buy too: for each product,
// the share of the buyers of each of theirs who also buy it, added up.
// A product needs at least two such customers. It is nil when the orders
// name no products, or the customer has bought none.
func (h *History) Suggest(id string) []string {
	if h.Products == 0 {
		return nil
	}
	t := h.together()
	mine := t.bought[id]
	if len(mine) == 0 {
		return nil
	}
	type scored struct {
		product string
		score   float64
	}
	var all []scored
	for p := range t.alone {
		if mine[p] {
			continue
		}
		score, n := 0.0, 0
		for q := range mine {
			if b := t.both(p, q); b > 0 {
				score += float64(b) / float64(t.alone[q])
				n = max(n, b)
			}
		}
		if n >= 2 {
			all = append(all, scored{p, score / float64(len(mine))})
		}
	}
	slices.SortFunc(all, func(a, b scored) int {
		return cmp.Or(cmp.Compare(b.score, a.score), cmp.Compare(a.product, b.product))
	})
	var out []string
	for _, s := range all[:min(len(all), MaxSuggestions)] {
		if s.score < 0.25 {
			break // too few of the like customers buy it
		}
		out = append(out, s.product)
	}
	return out
}
