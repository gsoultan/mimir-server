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
	"bytes"
	"encoding/csv"
	"fmt"
	"math"
	"math/rand/v2"
	"slices"
	"strconv"
)

// ExampleCustomers is how many customers Example makes: the same ids as
// the visit plan example's customers, C-0001 on.
const ExampleCustomers = 180

// exampleKinds are the kinds of the example's customers, and the
// products each kind buys: a customer buys some of their kind's.
var exampleKinds = []struct {
	name     string
	products []string
}{
	{"minimarket", []string{"Instant noodles", "Bath soap", "Shampoo sachets", "Toothpaste", "Sugar 1 kg", "Biscuits"}},
	{"warung", []string{"Instant noodles", "Coffee sachets", "Soy sauce", "Chili sauce", "Sugar 1 kg", "Tea bags"}},
	{"wholesaler", []string{"Rice 5 kg", "Cooking oil 2 L", "Sugar 1 kg", "Flour 1 kg", "Detergent", "Instant noodles"}},
	{"cafe", []string{"Coffee sachets", "Tea bags", "Sweetened milk", "Biscuits", "Sugar 1 kg", "Flour 1 kg"}},
}

// examplePromos are the example's promos, by days from today: five past
// ones and one starting in three days. Kind "" is open to everyone.
var examplePromos = []struct {
	name, product, kind string
	from, to            int
}{
	{"New Year Promo", "", "", -320, -300},
	{"Noodle Week", "Instant noodles", "", -240, -226},
	{"Mid-year Promo", "", "", -170, -150},
	{"Coffee Days", "Coffee sachets", "cafe", -90, -76},
	{"Payday Promo", "", "", -40, -26},
	{"Year-end Promo", "", "", 3, 16},
}

// Example makes up a year of orders and visits up to the day before
// today, for the visit plan example's customers, and a promo list. Each
// customer orders every week to every six weeks; some order more as time
// goes on, some less, and some stop; some order twice as often in the
// same four weeks each year. A visit often brings an order the same day
// or a day or two later. Each customer is a minimarket, warung,
// wholesaler or cafe, and buys some of what their kind buys: one to three
// products an order, a row each. Some join most promos, some few; a promo
// order is bigger and names its promo. The same today gives the same rows.
func Example(today int) (orders, visits, promos []byte) {
	r := rand.New(rand.NewPCG(uint64(today/7), 23))
	var ob, vb, pb bytes.Buffer
	ow, vw, pw := csv.NewWriter(&ob), csv.NewWriter(&vb), csv.NewWriter(&pb)
	ow.Write([]string{"order_id", "customer_id", "salesperson_id", "order_date", "product", "amount", "customer_category", "promo"})
	vw.Write([]string{"visit_id", "customer_id", "salesperson_id", "visit_date", "purpose", "outcome"})
	pw.Write([]string{"promo", "start_date", "end_date", "product", "customer_category"})
	for _, p := range examplePromos {
		pw.Write([]string{p.name, Date(today + p.from), Date(today + p.to), p.product, p.kind})
	}
	promoOn := func(day int, kind string) string {
		for _, p := range examplePromos {
			if day >= today+p.from && day <= today+p.to && (p.kind == "" || p.kind == kind) {
				return p.name
			}
		}
		return ""
	}
	first := today - 365
	no, nv := 0, 0
	for n := 1; n <= ExampleCustomers; n++ {
		id := fmt.Sprintf("C-%04d", n)
		sp := fmt.Sprintf("S-%02d", (n-1)/45+1)
		gap := 7 + r.Float64()*35
		size := (150 + r.Float64()*850) * 1000
		// How their orders move: steady, growing, falling, or stopping
		// somewhere in the last four months.
		kind := r.IntN(10)
		stop := today
		if kind == 0 {
			stop = today - 30 - r.IntN(90)
		}
		// One in six has a busy season: the four weeks starting a week
		// from now, a year ago.
		seasonal := r.IntN(6) == 0
		peak := today - 365 + 7
		kd := exampleKinds[r.IntN(len(exampleKinds))]
		shelf := slices.Clone(kd.products)
		r.Shuffle(len(shelf), func(i, j int) { shelf[i], shelf[j] = shelf[j], shelf[i] })
		mine := shelf[:2+r.IntN(3)]
		joins := r.Float64() // how often they join a promo
		day := first + r.IntN(int(gap)+1)
		for day < today {
			at := float64(day-first) / 365
			g, s := gap, size
			switch {
			case kind <= 2: // growing
				g, s = gap*(1.3-0.6*at), size*(0.8+0.5*at)
			case kind <= 4: // falling
				g, s = gap*(0.8+0.9*at), size*(1.2-0.5*at)
			}
			if seasonal && day >= peak && day < peak+28 {
				g = math.Min(g, 6) / 2
			}
			promo := promoOn(day, kd.name)
			if promo != "" && r.Float64() < joins {
				g, s = g*0.7, s*1.4
			} else {
				promo = ""
			}
			visited := r.IntN(3) > 0
			delay := 0
			if visited {
				delay = []int{0, 0, 0, 1, 1, 2, 3}[r.IntN(7)]
				if v := day - delay; v >= first {
					nv++
					vw.Write([]string{fmt.Sprintf("V-%06d", nv), id, sp, Date(v), "order", map[bool]string{true: "ordered", false: "no_order"}[delay == 0]})
				}
			}
			if day < stop {
				no++
				amount := math.Max(50000, math.Round(s*(1+0.25*r.NormFloat64())/1000)*1000)
				// One to three products; now and then one another kind buys.
				lines := slices.Clone(mine)
				r.Shuffle(len(lines), func(i, j int) { lines[i], lines[j] = lines[j], lines[i] })
				lines = lines[:1+r.IntN(min(3, len(lines)))]
				if r.IntN(8) == 0 {
					other := exampleKinds[r.IntN(len(exampleKinds))].products
					if p := other[r.IntN(len(other))]; !slices.Contains(lines, p) {
						lines = append(lines, p)
					}
				}
				left := amount
				for i, p := range lines {
					part := math.Round(amount/float64(len(lines))/1000) * 1000
					if i == len(lines)-1 {
						part = left
					}
					left -= part
					ow.Write([]string{fmt.Sprintf("O-%06d", no), id, sp, Date(day), p, strconv.FormatFloat(part, 'f', 0, 64), kd.name, promo})
				}
			}
			// A visit that doesn't sell, now and then.
			if r.IntN(4) == 0 {
				if v := day + 1 + r.IntN(max(1, int(g)-1)); v < today {
					nv++
					vw.Write([]string{fmt.Sprintf("V-%06d", nv), id, sp, Date(v), "check", "no_order"})
				}
			}
			day += max(2, int(math.Round(g*(0.75+0.5*r.Float64()))))
		}
	}
	ow.Flush()
	vw.Flush()
	pw.Flush()
	return ob.Bytes(), vb.Bytes(), pb.Bytes()
}
