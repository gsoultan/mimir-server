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
	"math"
	"slices"
	"strconv"
	"strings"
)

// Offer too: the products, and promos, a customer doesn't buy yet that
// customers like them do. A plan picks whom to compare with (Scope):
// everyone, the customers within some kilometres, or a branch, and
// whether only customers of the same kind count. With too few to compare
// with, the circle widens and the reason says so.

// Scope modes: everyone (""), customers within Km of each customer, or a
// branch.
const (
	ScopeNear   = "near"
	ScopeBranch = "branch"
)

// Offer limits: a circle needs MinPeers customers who buy named products,
// and an item MinBuyers of them and MinShare of the circle to be offered.
const (
	MinPeers  = 5
	MinBuyers = 3
	MinShare  = 0.3
	// MaxKm is the widest circle a plan can ask for.
	MaxKm = 200
	// MaxOfferPromos is how many promos one customer is offered.
	MaxOfferPromos = 1
)

// Scope says whom Offer too compares a customer with.
type Scope struct {
	Mode string
	Km   float64
	// Branch, with ScopeBranch, compares everyone with this branch; ""
	// compares each customer with their own.
	Branch string
	// SameKind counts only customers of the same kind.
	SameKind bool
}

// Place is what a plan's customer list says of a customer: where they
// are, and their kind and branch when it says.
type Place struct {
	Lat, Lon     float64
	Located      bool
	Kind, Branch string
}

// Suggestion is one item offered: a product or a promo, and how many of
// how many customers compared with buy it (0 for the "bought together"
// rule, which doesn't count a circle).
type Suggestion struct {
	Item   string `json:"item"`
	Promo  bool   `json:"promo,omitempty"`
	Buyers int    `json:"buyers,omitempty"`
	Peers  int    `json:"peers,omitempty"`
}

// Offer is what a customer is offered, and why, as reason parts.
type Offer struct {
	Products []string
	Promos   []string
	Items    []Suggestion
	Parts    []ReasonPart
	// Widened says the circle asked for had too few to compare with.
	Widened bool
}

// Offers works out Offer too for the customers of a plan.
type Offers struct {
	h      *History
	scope  Scope
	places map[string]Place
	today  int
	days   int
	bought map[string]map[string]bool // customer → products
	joined map[string]map[string]bool // customer → promos joined
	active []string                   // customers with an order in the year before today, sorted
	promos []string                   // promos that can be offered now
	grid   map[[2]int][]string
	cell   float64
	cache  map[string]circleCounts
}

type circleCounts struct {
	peers, withProducts int
	products, promos    map[string]int
}

// Offers readies Offer too for a plan made on day today for days days.
func (h *History) Offers(scope Scope, places map[string]Place, today, days int) *Offers {
	if scope.Km <= 0 {
		scope.Km = 5
	}
	scope.Km = min(scope.Km, MaxKm)
	o := &Offers{h: h, scope: scope, places: places, today: today, days: max(days, 1), joined: map[string]map[string]bool{}, cache: map[string]circleCounts{}}
	if h.Products > 0 {
		o.bought = h.together().bought
	}
	ids := make([]string, 0, len(h.Customers))
	for id, c := range h.Customers {
		if len(c.Orders) == 0 || today-c.Orders[len(c.Orders)-1].Day > 365 {
			continue
		}
		ids = append(ids, id)
	}
	slices.Sort(ids)
	o.active = ids
	o.findPromos()
	if scope.Mode == ScopeNear {
		o.cell = scope.Km / 111
		o.grid = map[[2]int][]string{}
		for _, id := range ids {
			if p, ok := places[id]; ok && p.Located {
				k := o.cellOf(p.Lat, p.Lon)
				o.grid[k] = append(o.grid[k], id)
			}
		}
	}
	return o
}

// findPromos lists the promos that can be offered, and who joined each:
// with a promo list, those running in the plan's days; else those the
// orders name in the last 30 days.
func (o *Offers) findPromos() {
	h := o.h
	if !h.Promoted() && h.PromoColumn == "" {
		return
	}
	names := map[string]bool{}
	if h.Promoted() {
		for _, p := range h.PromoList {
			if p.Start < o.today+o.days && p.End >= o.today {
				names[p.Name] = true
			}
		}
	} else {
		for _, id := range o.active {
			for _, ord := range h.Customers[id].Orders {
				if ord.Day >= o.today-30 && ord.Day < o.today+1 {
					for _, p := range ord.Promos {
						names[p] = true
					}
				}
			}
		}
	}
	for n := range names {
		o.promos = append(o.promos, n)
	}
	slices.Sort(o.promos)
	if len(o.promos) == 0 {
		return
	}
	for _, id := range o.active {
		c := h.Customers[id]
		for _, n := range o.promos {
			if o.joinedPromo(c, n) {
				if o.joined[id] == nil {
					o.joined[id] = map[string]bool{}
				}
				o.joined[id][n] = true
			}
		}
	}
}

// joinedPromo says whether c joined promo name, by its orders: one naming
// it, or, without a promo column, one while a promo of that name open to
// them ran.
func (o *Offers) joinedPromo(c *Customer, name string) bool {
	h := o.h
	if h.PromoColumn != "" {
		for _, ord := range c.Orders {
			if slices.Contains(ord.Promos, name) {
				return true
			}
		}
		return false
	}
	for _, p := range h.PromoList {
		if p.Name == name && p.opensTo(c) && h.joined(c, p) {
			return true
		}
	}
	return false
}

func (o *Offers) cellOf(lat, lon float64) [2]int {
	return [2]int{int(math.Floor(lat / o.cell)), int(math.Floor(lon / o.cell))}
}

func (o *Offers) kindOf(id string) string {
	if c := o.h.Customers[id]; c != nil && c.Kind != "" {
		return c.Kind
	}
	return o.places[id].Kind
}

func (o *Offers) branchOf(id string) string {
	if b := o.places[id].Branch; b != "" {
		return b
	}
	if c := o.h.Customers[id]; c != nil {
		return c.Branch
	}
	return ""
}

// circle is one way of picking whom to compare with.
type circle struct {
	mode, branch, kind string
}

// who words a circle for a reason.
func (o *Offers) who(c circle) ReasonPart {
	km := strconv.FormatFloat(o.scope.Km, 'f', -1, 64)
	switch {
	case c.kind != "" && c.mode == ScopeNear:
		return Part("who.kind_near", "group", c.kind, "km", km)
	case c.kind != "" && c.mode == ScopeBranch:
		return Part("who.kind_branch", "group", c.kind, "branch", c.branch)
	case c.kind != "":
		return Part("who.kind", "group", c.kind)
	case c.mode == ScopeNear:
		return Part("who.near", "km", km)
	case c.mode == ScopeBranch:
		return Part("who.branch", "branch", c.branch)
	}
	return Part("who.all")
}

// peers are the customers in circle c of customer id, without them.
func (o *Offers) peers(id string, c circle) []string {
	var from []string
	switch c.mode {
	case ScopeNear:
		p := o.places[id]
		latCells := 1
		lonCells := int(math.Ceil(1 / math.Max(math.Cos(p.Lat*math.Pi/180), 0.05)))
		k := o.cellOf(p.Lat, p.Lon)
		for i := -latCells; i <= latCells; i++ {
			for j := -lonCells; j <= lonCells; j++ {
				for _, q := range o.grid[[2]int{k[0] + i, k[1] + j}] {
					pq := o.places[q]
					if km(p.Lat, p.Lon, pq.Lat, pq.Lon) <= o.scope.Km {
						from = append(from, q)
					}
				}
			}
		}
	default:
		from = o.active
	}
	out := make([]string, 0, len(from))
	for _, q := range from {
		if q == id {
			continue
		}
		if c.mode == ScopeBranch && !strings.EqualFold(o.branchOf(q), c.branch) {
			continue
		}
		if c.kind != "" && !strings.EqualFold(o.kindOf(q), c.kind) {
			continue
		}
		out = append(out, q)
	}
	return out
}

// counts counts who in circle c of id buys each product and joined each
// promo. Circles that are the same for every customer are kept.
func (o *Offers) counts(id string, c circle) circleCounts {
	key := ""
	if c.mode != ScopeNear {
		key = c.mode + "\x00" + strings.ToLower(c.branch) + "\x00" + strings.ToLower(c.kind)
		if n, ok := o.cache[key]; ok {
			// The cached circle counts id too when id is in it.
			return o.without(n, id, c)
		}
	}
	out := circleCounts{products: map[string]int{}, promos: map[string]int{}}
	if c.mode == ScopeNear {
		for _, q := range o.peers(id, c) {
			o.add(&out, q, 1)
		}
		return out
	}
	for _, q := range o.peers("", c) {
		o.add(&out, q, 1)
	}
	o.cache[key] = out
	return o.without(out, id, c)
}

func (o *Offers) add(n *circleCounts, q string, by int) {
	n.peers += by
	if ps := o.bought[q]; len(ps) > 0 {
		n.withProducts += by
		for p := range ps {
			n.products[p] += by
		}
	}
	for p := range o.joined[q] {
		n.promos[p] += by
	}
}

// without is n less customer id, when id belongs to circle c.
func (o *Offers) without(n circleCounts, id string, c circle) circleCounts {
	_, in := slices.BinarySearch(o.active, id)
	if !in || (c.mode == ScopeBranch && !strings.EqualFold(o.branchOf(id), c.branch)) || (c.kind != "" && !strings.EqualFold(o.kindOf(id), c.kind)) {
		return n
	}
	out := circleCounts{peers: n.peers, withProducts: n.withProducts, products: make(map[string]int, len(n.products)), promos: make(map[string]int, len(n.promos))}
	for k, v := range n.products {
		out.products[k] = v
	}
	for k, v := range n.promos {
		out.promos[k] = v
	}
	o.add(&out, id, -1)
	return out
}

// For works out what customer id is offered.
func (o *Offers) For(id string) Offer {
	h := o.h
	kind := ""
	if o.scope.SameKind {
		kind = o.kindOf(id)
	}
	requested := circle{mode: o.scope.Mode, kind: kind}
	if requested.mode == ScopeBranch {
		requested.branch = o.scope.Branch
		if requested.branch == "" {
			requested.branch = o.branchOf(id)
		}
		if requested.branch == "" {
			requested.mode = "" // no branch known: compare with everyone
		}
	}
	// A customer with no place, or no branch, can't be compared with the
	// customers near them or in their branch.
	asked := requested
	if (asked.mode == ScopeNear && !o.places[id].Located) || (asked.mode == ScopeBranch && asked.branch == "") {
		asked.mode, asked.branch = "", ""
	}
	tries := []circle{asked}
	if asked.mode != "" {
		tries = append(tries, circle{kind: kind})
	}
	if kind != "" {
		tries = append(tries, circle{})
	}
	var use circle
	var n circleCounts
	widened := false
	for i, c := range tries {
		use, n = c, o.counts(id, c)
		if n.withProducts >= MinPeers || (len(o.promos) > 0 && n.peers >= MinPeers) || i == len(tries)-1 {
			widened = use != requested && requested.mode != ""
			if requested.mode == "" && i > 0 {
				widened = true
			}
			break
		}
	}
	// Asked to compare with everyone, the products come from what goes
	// together with theirs; within a circle, from what most of it buys.
	var out Offer
	mine := o.bought[id]
	if h.Products > 0 {
		if use.mode == "" && use.kind == "" {
			out.Products = h.Suggest(id)
			if len(out.Products) > 0 {
				items := make([]ReasonPart, 0, len(out.Products))
				for _, p := range out.Products {
					out.Items = append(out.Items, Suggestion{Item: p})
					items = append(items, Part("offer.together_item", "product", p))
				}
				out.Parts = append(out.Parts, ReasonPart{Code: "offer.together", Items: items})
			}
		} else if n.withProducts >= MinPeers {
			type scored struct {
				p      string
				buyers int
				score  float64
			}
			t := h.together()
			var all []scored
			for p, b := range n.products {
				if mine[p] || b < MinBuyers {
					continue
				}
				share := float64(b) / float64(n.withProducts)
				if share < MinShare {
					continue
				}
				fit := 0.0
				for q := range mine {
					if b := t.both(p, q); b > 0 {
						fit += float64(b) / float64(t.alone[q])
					}
				}
				if len(mine) > 0 {
					fit /= float64(len(mine))
				}
				all = append(all, scored{p, b, share + fit/100})
			}
			slices.SortFunc(all, func(a, b scored) int {
				return cmp.Or(cmp.Compare(b.score, a.score), cmp.Compare(a.p, b.p))
			})
			items := []ReasonPart{}
			for _, s := range all[:min(len(all), MaxSuggestions)] {
				out.Products = append(out.Products, s.p)
				out.Items = append(out.Items, Suggestion{Item: s.p, Buyers: s.buyers, Peers: n.withProducts})
				items = append(items, Part("offer.item", "product", s.p, "n", strconv.Itoa(s.buyers), "total", strconv.Itoa(n.withProducts)))
			}
			if len(items) > 0 {
				out.Parts = append(out.Parts, ReasonPart{Code: "offer.most", Items: items}.With("who", o.who(use)))
			}
		}
	}
	if len(o.promos) > 0 && n.peers >= MinPeers {
		me := h.Customers[id]
		if me == nil {
			me = &Customer{ID: id}
		}
		probe := *me
		if probe.Kind == "" {
			probe.Kind = o.places[id].Kind
		}
		if b := o.branchOf(id); b != "" {
			probe.Branch = b
		}
		type scored struct {
			p      string
			buyers int
		}
		var all []scored
		for _, p := range o.promos {
			if o.joined[id][p] || !o.openTo(&probe, p) {
				continue
			}
			b := n.promos[p]
			if b < MinBuyers || float64(b)/float64(n.peers) < MinShare {
				continue
			}
			all = append(all, scored{p, b})
		}
		slices.SortFunc(all, func(a, b scored) int { return cmp.Or(cmp.Compare(b.buyers, a.buyers), cmp.Compare(a.p, b.p)) })
		for _, s := range all[:min(len(all), MaxOfferPromos)] {
			out.Promos = append(out.Promos, s.p)
			out.Items = append(out.Items, Suggestion{Item: s.p, Promo: true, Buyers: s.buyers, Peers: n.peers})
			out.Parts = append(out.Parts, Part("offer.promo", "promo", s.p, "n", strconv.Itoa(s.buyers), "total", strconv.Itoa(n.peers)).With("who", o.who(use)))
		}
	}
	if widened && len(out.Items) > 0 {
		out.Widened = true
		out.Parts = append(out.Parts, Part("offer.widened").With("who", o.who(requested)))
	}
	return out
}

// openTo says whether promo name is open to c: with a promo list, one of
// its runs in the plan's days is.
func (o *Offers) openTo(c *Customer, name string) bool {
	if !o.h.Promoted() {
		return true
	}
	for _, p := range o.h.PromoList {
		if p.Name == name && p.Start < o.today+o.days && p.End >= o.today && p.opensTo(c) {
			return true
		}
	}
	return false
}

// km is the great-circle distance between two places, in kilometres.
func km(lat1, lon1, lat2, lon2 float64) float64 {
	const r = 6371.0
	rad := math.Pi / 180
	dlat, dlon := (lat2-lat1)*rad, (lon2-lon1)*rad
	a := math.Sin(dlat/2)*math.Sin(dlat/2) + math.Cos(lat1*rad)*math.Cos(lat2*rad)*math.Sin(dlon/2)*math.Sin(dlon/2)
	return 2 * r * math.Asin(math.Min(1, math.Sqrt(a)))
}
