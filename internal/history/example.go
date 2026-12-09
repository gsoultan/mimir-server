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

package history

import (
	"bytes"
	"encoding/csv"
	"fmt"
	"math"
	"math/rand/v2"
	"strconv"

	"github.com/gsoultan/mimir-server/internal/forecast"
)

// ExampleCompanies is how many companies Example makes.
const ExampleCompanies = 150

// Example makes up two years of invoices up to the day before today, the
// sales visits to the same companies, and a list of the companies with
// their category and branch. Each company is invoiced every week to
// every two months; some more as time goes on, some less, and some stop
// for good. A visit often comes a few days before an invoice. A few
// invoices are cancelled. The same today gives the same rows.
func Example(today int) (invoices, visits, companies []byte) {
	r := rand.New(rand.NewPCG(uint64(today/7), 41))
	var ib, vb, cb bytes.Buffer
	iw, vw, cw := csv.NewWriter(&ib), csv.NewWriter(&vb), csv.NewWriter(&cb)
	iw.Write([]string{"invoice_no", "date", "company_id", "total_amount", "status"})
	vw.Write([]string{"visit_id", "company_id", "visit_date", "outcome"})
	cw.Write([]string{"company_id", "name", "category", "branch"})
	kinds := []string{"minimarket", "warung", "wholesaler", "cafe", "hotel"}
	branches := []string{"Jakarta", "Bandung", "Bekasi", "Surabaya"}
	first := today - 730
	ni, nv := 0, 0
	for n := 1; n <= ExampleCompanies; n++ {
		id := fmt.Sprintf("CO-%04d", n)
		kind := kinds[r.IntN(len(kinds))]
		cw.Write([]string{id, fmt.Sprintf("Company %d", n), kind, branches[r.IntN(len(branches))]})
		gap := 7 + r.Float64()*50
		size := (300 + r.Float64()*4000) * 1000
		if kind == "wholesaler" {
			size *= 3
		}
		way := r.IntN(10)
		stop := today
		if way <= 1 { // stops somewhere in the last eighteen months
			stop = today - 20 - r.IntN(520)
		}
		day := first + r.IntN(int(gap)+30)
		for day < today {
			at := float64(day-first) / 730
			g, s := gap, size
			switch {
			case way <= 3: // growing
				g, s = gap*(1.3-0.6*at), size*(0.8+0.5*at)
			case way <= 5: // falling
				g, s = gap*(0.7+1.2*at), size*(1.2-0.5*at)
			}
			if r.IntN(3) > 0 {
				if v := day - r.IntN(5); v >= first {
					nv++
					vw.Write([]string{fmt.Sprintf("V-%06d", nv), id, forecast.Date(v), "ordered"})
				}
			}
			if day < stop {
				ni++
				status := "paid"
				switch {
				case r.IntN(25) == 0:
					status = "cancelled"
				case today-day < 30 && r.IntN(2) == 0:
					status = "open"
				}
				amount := math.Max(50000, math.Round(s*(1+0.3*r.NormFloat64())/1000)*1000)
				iw.Write([]string{fmt.Sprintf("INV-%06d", ni), forecast.Date(day), id, strconv.FormatFloat(amount, 'f', 0, 64), status})
			} else if r.IntN(4) == 0 {
				nv++
				vw.Write([]string{fmt.Sprintf("V-%06d", nv), id, forecast.Date(day), "no_order"})
			}
			day += max(2, int(math.Round(g*(0.7+0.6*r.Float64()))))
		}
	}
	iw.Flush()
	vw.Flush()
	cw.Flush()
	return ib.Bytes(), vb.Bytes(), cb.Bytes()
}

// ExampleSpec is the spec that fits Example: will a company be invoiced
// in the next 30 days, from its invoices, visits and details.
func ExampleSpec() Spec {
	return Spec{
		Logs: []Log{{Name: "invoices", Who: "company_id", When: "date"}, {Name: "visits", Who: "company_id", When: "visit_date"}},
		Measures: []Measure{
			{Log: 0, Agg: Count, Where: &Cond{Column: "status", Value: "cancelled", Not: true}, Name: "invoices"},
			{Log: 0, Agg: Sum, Column: "total_amount", Where: &Cond{Column: "status", Value: "cancelled", Not: true}, Name: "total_amount"},
			{Log: 1, Agg: Count},
		},
		Details:  &Details{Who: "company_id", Columns: []string{"category", "branch"}},
		Question: Question{Kind: YesNo, Log: 0, Where: &Cond{Column: "status", Value: "cancelled", Not: true}, Ahead: 30, Name: "invoice_next_30d"},
	}
}
