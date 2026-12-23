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
	"hash/fnv"
	"math"
	"slices"
	"sort"
	"strconv"
)

// Findings are what the history shows, before anything is taught.
type Findings struct {
	From, To  string // first and last dates seen
	Days      int
	Customers int
	Orders    int
	Visits    int
	Skipped   int
	// OrderDelay is how many days after a visit its order usually shows
	// up in the orders (the 90th percentile), 0 when on the same day.
	// Teaching leaves out the last OrderDelay days, whose orders may not
	// be in yet.
	OrderDelay int
	// SameDay is the share of orders that follow a visit and are on the
	// visit's day.
	SameDay float64
	// MedianGap is the median of customers' average days between orders.
	MedianGap float64
	// Growing, Dropping and Stopped count customers by how their orders
	// moved over the last 90 days against the 90 before.
	Growing, Dropping, Stopped int
	// Visited is the share of orders with a visit in the week before.
	Visited float64
	// Products is how many different products the orders name; Seasonal
	// how many customers had a busy season in the coming four weeks a
	// year ago.
	Products, Seasonal int
	// Kinds is how many kinds of customer the orders' KindColumn names;
	// KindIgnored says it named too many to be kinds.
	Kinds       int    `json:",omitempty"`
	KindColumn  string `json:",omitempty"`
	KindIgnored bool   `json:",omitempty"`
	// PromoNames is how many promos the orders name; Promos how many the
	// promo list has, PromosSoon how many of them run in the next 30
	// days, and PromoLift how much more customers order during promos
	// (1.6 is 60% more; 0 unknown).
	PromoNames int     `json:",omitempty"`
	Promos     int     `json:",omitempty"`
	PromosSoon int     `json:",omitempty"`
	PromoLift  float64 `json:",omitempty"`
	// DaysOff is what the days-off list shows; nil without one.
	DaysOff *DaysOffFound `json:",omitempty"`
	// Sampled says only the newest rows of a query were kept.
	Sampled *Sampled `json:",omitempty"`
	// Problem says why teaching can't start, for people; "" when it can.
	Problem string
}

// Find looks over h as of day today.
func (h *History) Find(today int) Findings {
	f := Findings{From: Date(h.First), To: Date(h.Last), Days: h.Last - h.First + 1, Customers: len(h.Customers), Orders: h.Orders, Visits: h.Visits, Skipped: h.Skipped, Products: h.Products,
		Kinds: h.Kinds, KindColumn: h.KindColumn, KindIgnored: h.KindIgnored, PromoNames: h.PromoNames, Sampled: h.Sampled}
	if h.Promoted() {
		f.Promos, f.PromosSoon, f.PromoLift = h.promoNames(), h.PromosSoon(today, 30), h.PromoLift(today)
	}
	if h.HasDaysOff() {
		d := h.FindDaysOff(today)
		f.DaysOff = &d
	}
	var delays []int
	afterVisit, gaps := 0, []float64{}
	for _, c := range h.Customers {
		vi := 0
		for _, o := range c.Orders {
			// The last visit on or before the order, within a week.
			for vi < len(c.Visits) && c.Visits[vi].Day <= o.Day {
				vi++
			}
			if vi > 0 && o.Day-c.Visits[vi-1].Day <= 7 {
				afterVisit++
				delays = append(delays, o.Day-c.Visits[vi-1].Day)
			}
		}
		at := c.At(today)
		if at.Gap < never {
			gaps = append(gaps, at.Gap)
		}
		if season(at) {
			f.Seasonal++
		}
		switch status(at) {
		case statusGrowing:
			f.Growing++
		case statusDropping:
			f.Dropping++
		case statusStopped:
			f.Stopped++
		}
	}
	if len(delays) > 0 {
		slices.Sort(delays)
		f.OrderDelay = delays[min(len(delays)-1, int(math.Ceil(0.9*float64(len(delays))))-1)]
		same := 0
		for _, d := range delays {
			if d == 0 {
				same++
			}
		}
		f.SameDay = float64(same) / float64(len(delays))
	}
	if h.Orders > 0 {
		f.Visited = float64(afterVisit) / float64(h.Orders)
	}
	if len(gaps) > 0 {
		sort.Float64s(gaps)
		f.MedianGap = math.Round(gaps[len(gaps)/2]*10) / 10
	}
	switch {
	case f.Days < MinHistoryDays:
		f.Problem = fmt.Sprintf("The orders cover %d days; teaching needs at least %d (three months), and a year shows seasons too.", f.Days, MinHistoryDays)
	case f.Customers < 10:
		f.Problem = "There are fewer than 10 customers; teaching needs more to learn from."
	}
	return f
}

// Examples are the tables two models learn from.
type Examples struct {
	// Chance has one row per customer, day and window, with the yes-or-no
	// label buys_in_window. Amount has the rows where they bought, with
	// amount_in_window.
	Chance, Amount []byte
	ChanceRows     int
	AmountRows     int
	// Bought is the share of Chance rows that bought.
	Bought float64
	// Step is how many days apart the snapshots are.
	Step int
}

// MaxExampleRows bounds the rows of the chance table; past it the
// snapshots are spaced further apart.
const MaxExampleRows = 400_000

// Examples makes the teaching tables: every step days (a week, or more
// for large histories) from three months in, each customer seen by then
// is described as on that day, with two windows picked by turn, and
// labelled with whether they ordered within it and how much. Windows
// that end in the last delay days, or after today, are left out, since
// their orders may not be in yet.
func (h *History) Examples(today, delay int) (Examples, error) {
	end := min(h.Last+1, today) - delay // the first day whose orders may be missing
	need := max(MinHistoryDays, h.Look.Days().Longer)
	start := h.First + need
	if end-start < 14 {
		return Examples{}, fmt.Errorf("too little history to learn from: teaching needs more than %d days of orders", need+14+delay)
	}
	ids := make([]string, 0, len(h.Customers))
	for id := range h.Customers {
		ids = append(ids, id)
	}
	slices.Sort(ids)
	step := 7
	for {
		snaps := (end - start + step - 1) / step
		if snaps*len(ids)*2 <= MaxExampleRows || step >= 91 {
			break
		}
		step += 7
	}

	var chance, amount bytes.Buffer
	cw, aw := csv.NewWriter(&chance), csv.NewWriter(&amount)
	cols := modelColumns(h.Promoted(), h.HasDaysOff(), h.Look)
	header := append(append([]string{ColCustomer, ColSnapshot, ColWindow}, cols...), ColBuys)
	cw.Write(header)
	header[len(header)-1] = ColAmount
	aw.Write(header)
	out := Examples{Step: step}
	bought := 0
	row := make([]string, 0, len(header))
	for day := start; day < end; day += step {
		for _, id := range ids {
			c := h.Customers[id]
			if c.start() >= day {
				continue
			}
			f := c.AtWith(day, h.Look)
			for _, n := range pickWindows(id, day) {
				if day+n > end {
					continue
				}
				vals := h.describe(c, day, n, f).Values()
				orders, sum := c.window(day, n)
				row = row[:0]
				row = append(row, id, Date(day), strconv.Itoa(n))
				for _, v := range vals {
					row = append(row, num(v))
				}
				label := "no"
				if orders > 0 {
					label = "yes"
					bought++
				}
				cw.Write(append(row, label))
				out.ChanceRows++
				if orders > 0 {
					aw.Write(append(row, num(sum)))
					out.AmountRows++
				}
			}
		}
	}
	cw.Flush()
	aw.Flush()
	if err := cw.Error(); err != nil {
		return Examples{}, err
	}
	if err := aw.Error(); err != nil {
		return Examples{}, err
	}
	switch {
	case out.ChanceRows < 200:
		return Examples{}, fmt.Errorf("only %d examples could be made; teaching needs more customers or a longer history", out.ChanceRows)
	case bought == 0:
		return Examples{}, fmt.Errorf("no customer ordered in any window; check the orders' dates")
	case bought == out.ChanceRows:
		return Examples{}, fmt.Errorf("every customer ordered in every window, so there is nothing to tell apart")
	}
	out.Chance, out.Amount = chance.Bytes(), amount.Bytes()
	out.Bought = float64(bought) / float64(out.ChanceRows)
	return out, nil
}

// pickWindows picks two of Windows for a customer and day, by turn, so
// every length is seen about as often.
func pickWindows(id string, day int) [2]int {
	hs := fnv.New32a()
	hs.Write([]byte(id))
	i := (int(hs.Sum32()%uint32(len(Windows))) + day/7) % len(Windows)
	j := (i + len(Windows)/2) % len(Windows)
	return [2]int{Windows[i], Windows[j]}
}
