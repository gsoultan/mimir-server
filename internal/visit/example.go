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

package visit

import (
	"bytes"
	"encoding/csv"
	"fmt"
	"hash/fnv"
	"math"
	"math/rand/v2"
	"slices"
	"strconv"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// ExampleSalesperson is a made-up salesperson of Example.
type ExampleSalesperson struct {
	ID, Name, Area string
	Lat, Lon       float64
	Start, End     int // minutes after midnight
	MaxVisits      int
	Target         float64 // sales target for the month
}

// exampleTeam works around central Jakarta, each from their own part of
// the city.
var exampleTeam = []ExampleSalesperson{
	{ID: "S-01", Name: "Andi", Area: "North", Lat: -6.1380, Lon: 106.8650, Start: 8 * 60, End: 17 * 60, MaxVisits: 8, Target: 32_000_000},
	{ID: "S-02", Name: "Budi", Area: "South", Lat: -6.2615, Lon: 106.8106, Start: 8 * 60, End: 17 * 60, MaxVisits: 8, Target: 40_000_000},
	{ID: "S-03", Name: "Citra", Area: "West", Lat: -6.1680, Lon: 106.7590, Start: 9 * 60, End: 18 * 60, MaxVisits: 7, Target: 28_000_000},
	{ID: "S-04", Name: "Dewi", Area: "East", Lat: -6.2250, Lon: 106.9000, Start: 8 * 60, End: 16 * 60, MaxVisits: 6, Target: 36_000_000},
}

// ExampleCustomersEach is how many made-up customers each salesperson has.
const ExampleCustomersEach = 45

// exampleColumns are the columns every made-up customer has, before the
// model's own.
var exampleColumns = []string{
	"customer_id", "name", "latitude", "longitude", "salesperson_id",
	"visit_minutes", "open_minute", "close_minute", "must_visit",
	"days_since_last_visit", "days_since_last_order", "avg_days_between_orders",
	"orders_last_90d", "order_value", "priority",
}

// askedColumns are model columns the plan fills in itself when it asks
// the model, so the customers don't need them.
var askedColumns = []string{"visit_window_days", "within_days"}

// Example returns made-up customers and salespeople that fit each other:
// every customer's salesperson_id is one of the salespeople, and each
// salesperson's customers sit around where they start. Customers that
// are overdue for an order get a higher priority, so a plan without a
// model still makes sense. extra are the columns a model reads; the
// customers get each one not already there, with made-up values of its
// kind. The same seed gives the same rows.
func Example(seed string, extra []schema.Column) (customers []byte, salespeople []byte, team []ExampleSalesperson, err error) {
	h := fnv.New64a()
	h.Write([]byte(seed))
	r := rand.New(rand.NewPCG(h.Sum64(), 11))

	header := slices.Clone(exampleColumns)
	var more []schema.Column
	for _, c := range extra {
		if c.Kind == schema.Photo || slices.Contains(header, c.Name) || slices.Contains(askedColumns, c.Name) {
			continue
		}
		header = append(header, c.Name)
		more = append(more, c)
	}

	var cb bytes.Buffer
	cw := csv.NewWriter(&cb)
	cw.Write(header)
	n := 0
	for _, sp := range exampleTeam {
		for range ExampleCustomersEach {
			n++
			// About 4 km around where the salesperson starts.
			lat := sp.Lat + 0.035*r.NormFloat64()
			lon := sp.Lon + 0.035*r.NormFloat64()
			every := 7 + r.IntN(35)                              // they order every week to every six weeks
			since := r.IntN(every + 20)                          // days since their last order
			sinceVisit := r.IntN(45)                             // days since anyone visited
			orders := max(1, int(math.Round(90/float64(every)))) // orders in the last 90 days
			value := math.Round((150+r.Float64()*850)*(1+0.3*r.NormFloat64())) * 1000
			value = max(value, 50000)
			// Overdue customers first: how far into their usual gap they are.
			priority := math.Min(1, float64(since)/float64(every))
			priority = math.Round(math.Max(0.02, priority*(0.8+0.2*r.Float64()))*100) / 100
			open, closing := "", ""
			if r.IntN(5) == 0 {
				open, closing = "09:00", "15:00"
				if r.IntN(2) == 0 {
					open, closing = "13:00", "17:00"
				}
			}
			must := "no"
			if r.IntN(25) == 0 {
				must = "yes"
			}
			minutes := []string{"20", "30", "30", "45"}[r.IntN(4)]
			rec := []string{
				fmt.Sprintf("C-%04d", n), fmt.Sprintf("Shop %03d", n),
				strconv.FormatFloat(lat, 'f', 5, 64), strconv.FormatFloat(lon, 'f', 5, 64), sp.ID,
				minutes, open, closing, must,
				strconv.Itoa(sinceVisit), strconv.Itoa(since), strconv.Itoa(every),
				strconv.Itoa(orders), strconv.FormatFloat(value, 'f', 0, 64), strconv.FormatFloat(priority, 'f', 2, 64),
			}
			for _, c := range more {
				rec = append(rec, exampleCell(r, c))
			}
			cw.Write(rec)
		}
	}
	cw.Flush()
	if err := cw.Error(); err != nil {
		return nil, nil, nil, err
	}

	var sb bytes.Buffer
	sw := csv.NewWriter(&sb)
	sw.Write([]string{"id", "name", "area", "start_latitude", "start_longitude", "day_start_minute", "day_end_minute", "max_visits", "monthly_target"})
	for _, sp := range exampleTeam {
		sw.Write([]string{
			sp.ID, sp.Name, sp.Area,
			strconv.FormatFloat(sp.Lat, 'f', 4, 64), strconv.FormatFloat(sp.Lon, 'f', 4, 64),
			clock(sp.Start), clock(sp.End), strconv.Itoa(sp.MaxVisits), strconv.FormatFloat(sp.Target, 'f', 0, 64),
		})
	}
	sw.Flush()
	if err := sw.Error(); err != nil {
		return nil, nil, nil, err
	}
	return cb.Bytes(), sb.Bytes(), slices.Clone(exampleTeam), nil
}

// exampleCell makes up a value for a model's column c.
func exampleCell(r *rand.Rand, c schema.Column) string {
	switch c.Kind {
	case schema.Category:
		if len(c.Values) == 0 {
			return ""
		}
		return c.Values[r.IntN(len(c.Values))]
	case schema.YesNo:
		if r.IntN(3) == 0 {
			return "yes"
		}
		return "no"
	case schema.Number:
		v := c.Fill * (0.4 + 1.2*r.Float64())
		if c.Fill == math.Trunc(c.Fill) {
			return strconv.FormatFloat(math.Round(v), 'f', 0, 64)
		}
		return strconv.FormatFloat(v, 'f', 2, 64)
	}
	return ""
}

func clock(minute int) string { return fmt.Sprintf("%02d:%02d", minute/60, minute%60) }
