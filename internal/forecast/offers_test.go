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
	"fmt"
	"maps"
	"slices"
	"strings"
	"testing"
)

// offerOrders: ten warungs in Bandung buy rice and oil, six of them sugar
// too, and W0 only rice; ten cafés in Jakarta buy coffee, milk and rice.
// W1 to W5 ordered during a promo for warungs in March.
func offerOrders() (string, map[string]Place) {
	var b strings.Builder
	b.WriteString("customer_id,order_id,order_date,product,amount,customer_category\n")
	places := map[string]Place{}
	line := func(id, kind, date string, n int, products ...string) {
		for _, p := range products {
			fmt.Fprintf(&b, "%s,%s-%d,%s,%s,10,%s\n", id, id, n, date, p, kind)
		}
	}
	for i := range 10 {
		w := fmt.Sprintf("W%d", i)
		places[w] = Place{Lat: -6.9 + float64(i)*0.01, Lon: 107.6, Located: true, Branch: "Bandung"}
		ps := []string{"Rice"}
		if i > 0 {
			ps = append(ps, "Oil")
		}
		if i > 0 && i <= 6 {
			ps = append(ps, "Sugar")
		}
		line(w, "warung", "2026-01-10", 1, ps...)
		line(w, "warung", "2026-02-10", 2, ps...)
		if i >= 1 && i <= 5 {
			line(w, "warung", "2026-03-05", 3, "Rice")
		}
		c := fmt.Sprintf("C%d", i)
		places[c] = Place{Lat: -6.2, Lon: 106.8 + float64(i)*0.01, Located: true, Branch: "Jakarta"}
		line(c, "cafe", "2026-01-12", 1, "Coffee", "Milk", "Rice")
		line(c, "cafe", "2026-02-12", 2, "Coffee", "Milk", "Rice")
	}
	return b.String(), places
}

func TestOffers(t *testing.T) {
	orders, places := offerOrders()
	h, err := Read([]byte(orders), nil)
	if err != nil {
		t.Fatal(err)
	}
	if h.KindColumn != "customer_category" || h.Kinds != 2 || h.Customers["W0"].Kind != "warung" {
		t.Fatalf("kinds: column %q, %d, W0 %q", h.KindColumn, h.Kinds, h.Customers["W0"].Kind)
	}
	today := day("2026-03-30")
	for _, tc := range []struct {
		name     string
		scope    Scope
		id       string
		products []string
		widened  bool
		who      string
	}{
		{"same kind within 30 km", Scope{Mode: ScopeNear, Km: 30, SameKind: true}, "W0", []string{"Oil", "Sugar"}, false, "who.kind_near"},
		{"within 30 km", Scope{Mode: ScopeNear, Km: 30}, "W0", []string{"Oil", "Sugar"}, false, "who.near"},
		{"their own branch", Scope{Mode: ScopeBranch}, "W0", []string{"Oil", "Sugar"}, false, "who.branch"},
		{"another branch", Scope{Mode: ScopeBranch, Branch: "jakarta"}, "W0", []string{"Coffee", "Milk"}, false, "who.branch"},
		{"same kind in a branch without them widens", Scope{Mode: ScopeBranch, Branch: "Jakarta", SameKind: true}, "W0", []string{"Oil", "Sugar"}, true, "who.kind"},
		{"same kind, everyone", Scope{SameKind: true}, "C0", nil, false, ""},
	} {
		t.Run(tc.name, func(t *testing.T) {
			o := h.Offers(tc.scope, places, today, 7).For(tc.id)
			if !slices.Equal(o.Products, tc.products) || o.Widened != tc.widened {
				t.Fatalf("products %v, widened %v; parts %s", o.Products, o.Widened, Word("en", o.Parts))
			}
			if tc.who != "" && (len(o.Parts) == 0 || o.Parts[0].Parts["who"].Code != tc.who) {
				t.Fatalf("who = %+v", o.Parts)
			}
			for _, it := range o.Items {
				if it.Buyers < MinBuyers || it.Peers < MinPeers {
					t.Fatalf("item %+v", it)
				}
			}
		})
	}
	// Far from everyone, the circle widens to everyone of their kind.
	far := maps.Clone(places)
	far["W0"] = Place{Lat: 3.6, Lon: 98.7, Located: true}
	o := h.Offers(Scope{Mode: ScopeNear, Km: 30, SameKind: true}, far, today, 7).For("W0")
	if !o.Widened || !slices.Equal(o.Products, []string{"Oil", "Sugar"}) {
		t.Fatalf("far: %v, widened %v", o.Products, o.Widened)
	}
	if got := Word("en", o.Parts); !strings.Contains(got, "Too few warung customers within 30 km to compare with") {
		t.Fatalf("far reason = %q", got)
	}
	// Everyone, without kinds: what goes together with theirs.
	o = h.Offers(Scope{}, places, today, 7).For("W0")
	if o.Widened || len(o.Parts) == 0 || o.Parts[0].Code != "offer.together" {
		t.Fatalf("everyone = %+v", o)
	}
}

func TestOfferPromos(t *testing.T) {
	orders, places := offerOrders()
	h, err := Read([]byte(orders), nil)
	if err != nil {
		t.Fatal(err)
	}
	ps, err := ReadPromos([]byte("promo,start_date,end_date,customer_category\n" +
		"Deal,2026-03-01,2026-03-10,warung\nDeal,2026-04-01,2026-04-10,warung\nCafe week,2026-04-01,2026-04-07,cafe\n"))
	if err != nil {
		t.Fatal(err)
	}
	h.SetPromos(ps)
	o := h.Offers(Scope{Mode: ScopeNear, Km: 30, SameKind: true}, places, day("2026-03-30"), 7).For("W0")
	if !slices.Equal(o.Promos, []string{"Deal"}) {
		t.Fatalf("promos %v; %s", o.Promos, Word("en", o.Parts))
	}
	if got := Word("en", o.Parts); !strings.Contains(got, "5 of 9 warung customers within 30 km joined Deal; this one hasn't.") {
		t.Fatalf("reason = %q", got)
	}
	// W1 joined it, so isn't offered it again.
	if o := h.Offers(Scope{Mode: ScopeNear, Km: 30, SameKind: true}, places, day("2026-03-30"), 7).For("W1"); len(o.Promos) != 0 {
		t.Fatalf("W1 promos = %v", o.Promos)
	}
	// Nothing runs in the plan's days, so nothing is offered.
	if o := h.Offers(Scope{SameKind: true}, places, day("2026-05-01"), 7).For("W0"); len(o.Promos) != 0 {
		t.Fatalf("May promos = %v", o.Promos)
	}
}

func TestReadPromosAndFeatures(t *testing.T) {
	if _, err := ReadPromos([]byte("name,start\nA,2026-01-01\n")); err == nil {
		t.Fatal("promos without an end read")
	}
	if _, err := ReadPromos([]byte("promo,start_date,end_date\nA,2026-02-01,2026-01-01\n")); err == nil {
		t.Fatal("a promo that ends before it starts read")
	}
	orders := "customer_id,order_date,amount\n" +
		"A,2025-10-01,100\nA,2025-11-01,100\nA,2026-01-05,300\nA,2026-02-01,100\n"
	h, err := Read([]byte(orders), nil)
	if err != nil {
		t.Fatal(err)
	}
	ps, err := ReadPromos([]byte("promo,start_date,end_date\nNew year,2026-01-01,2026-01-10\nMid,2026-01-20,2026-01-25\nSpring,2026-03-03,2026-03-12\n"))
	if err != nil {
		t.Fatal(err)
	}
	h.SetPromos(ps)
	c := h.Customers["A"]
	f := h.withPromos(c, day("2026-03-01"), 7, c.At(day("2026-03-01")))
	if !slices.Equal(f.Columns(), append(slices.Clone(FeatureColumns), PromoColumns...)) || len(f.Values()) != len(f.Columns()) {
		t.Fatalf("columns %v", f.Columns())
	}
	// Spring covers days 3 to 7 of the window; A joined 1 of 2 past promos
	// and ordered 300 in them against 100 outside.
	if f.PromoDays != 5 || f.Joined != 0.5 || f.PromoRatio != 3 || f.NextPromo != "Spring" {
		t.Fatalf("promo features: days %v, joined %v, ratio %v, next %q", f.PromoDays, f.Joined, f.PromoRatio, f.NextPromo)
	}
	h.SetPromos(nil)
	if g := h.withPromos(c, day("2026-03-01"), 7, c.At(day("2026-03-01"))); len(g.Columns()) != len(FeatureColumns) {
		t.Fatalf("without a promo list: %v", g.Columns())
	}
}

func TestKindsIgnored(t *testing.T) {
	var b strings.Builder
	b.WriteString("customer_id,order_date,amount,customer_type\n")
	for i := range 30 {
		fmt.Fprintf(&b, "C%d,2026-01-01,10,name %d\n", i, i)
	}
	h, err := Read([]byte(b.String()), nil)
	if err != nil {
		t.Fatal(err)
	}
	if !h.KindIgnored || h.Kinds != 0 || h.Customers["C1"].Kind != "" {
		t.Fatalf("ignored %v, kinds %d", h.KindIgnored, h.Kinds)
	}
}
