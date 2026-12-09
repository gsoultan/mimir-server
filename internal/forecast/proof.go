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
	"fmt"
	"hash/fnv"
	"math"
	"slices"
	"sort"
)

// Proof is checked on the latest weeks a forecast never learned from.
const (
	// ProofWindow is the days after each snapshot whose orders count: a
	// week of visits.
	ProofWindow = 7
	// ProofWeeks is how many weekly snapshots are checked.
	ProofWeeks = 6
	// MaxProofRows keeps a check quick on big customer lists.
	MaxProofRows = 4000
)

// BackRow is one customer on one past day: what was known then, and
// what they ordered in the ProofWindow days after.
type BackRow struct {
	ID      string
	Day     int
	F       Features
	Ordered bool
	Amount  float64
}

// Backtest makes the rows to check a forecast on: weekly snapshots from
// the latest days whose orders are in, ProofWeeks of them, every
// customer seen before each day. Teaching kept those weeks aside, so its
// models never learned from them. Big lists are thinned to MaxProofRows
// by customer, the same customers every week.
func (h *History) Backtest(today, delay int) ([]BackRow, error) {
	end := min(h.Last+1, today) - delay
	ids := make([]string, 0, len(h.Customers))
	for id := range h.Customers {
		ids = append(ids, id)
	}
	slices.Sort(ids)
	keep := 1.0
	if n := len(ids) * ProofWeeks; n > MaxProofRows {
		keep = float64(MaxProofRows) / float64(n)
	}
	var rows []BackRow
	for w := range ProofWeeks {
		day := end - ProofWindow - 7*w
		if day < h.First+MinHistoryDays {
			break
		}
		for _, id := range ids {
			if keep < 1 && pick(id) >= keep {
				continue
			}
			c := h.Customers[id]
			if c.start() >= day {
				continue
			}
			orders, amount := c.window(day, ProofWindow)
			rows = append(rows, BackRow{ID: id, Day: day, F: h.describe(c, day, ProofWindow, c.AtWith(day, h.Look)), Ordered: orders > 0, Amount: amount})
		}
	}
	if len(rows) < 50 {
		return nil, fmt.Errorf("too few recent weeks to check it on")
	}
	return rows, nil
}

// pick is a steady number in [0, 1) for id.
func pick(id string) float64 {
	f := fnv.New32a()
	f.Write([]byte(id))
	return float64(f.Sum32()) / (1 << 32)
}

// Check is how a forecast did on rows it never learned from.
type Check struct {
	From, To string // the first and last snapshot days
	Rows     int
	Ordered  int
	Sales    float64
	// Gain is, for each tenth of the rows by the forecast's ranking, the
	// share of orders and sales reached by visiting the top that many,
	// and the share by the simple rule of visiting the most overdue.
	Gain []GainPoint
	// Calibration bins rows by the chance the forecast gave.
	Calibration []Bin
	// Amounts are guessed against real amounts on orders, by size.
	Sizes  []Size
	Points [][2]float64 // a sample of guessed, real
	// Rate is the share of rows that ordered.
	Rate float64
	// AUC is the chance that a customer who ordered was ranked above one
	// who didn't; 0.5 is guessing.
	AUC float64
}

// GainPoint is how much visiting the top Share of customers reaches.
type GainPoint struct {
	Share, Orders, Sales, Overdue, OverdueSales float64
}

// Bin is the customers given a chance in [From, To): how many, the
// average chance given, and how many really ordered.
type Bin struct {
	From, To  float64
	Customers int
	Given     float64
	Ordered   float64
}

// Size is the orders of one size of customer: what they were, and how
// far the guess was off on average.
type Size struct {
	Name   string // small, medium, large
	Orders int
	Real   float64 // the typical (median) real amount
	Off    float64 // mean absolute error
}

// Prove checks the forecast's chance and amount for each row (chance in
// [0, 1], amount the money guessed should they order).
func Prove(rows []BackRow, chance, amount []float64) Check {
	n := len(rows)
	out := Check{Rows: n}
	if n == 0 {
		return out
	}
	first, last := rows[0].Day, rows[0].Day
	for _, r := range rows {
		first, last = min(first, r.Day), max(last, r.Day)
		if r.Ordered {
			out.Ordered++
			out.Sales += r.Amount
		}
	}
	out.From, out.To = Date(first), Date(last)
	out.Rate = float64(out.Ordered) / float64(n)
	out.AUC = AUC(rows, chance)

	// The forecast ranks by expected sales, as plans do; the rule by how
	// overdue a customer is.
	byForecast := order(n, func(i int) float64 { return chance[i] * max(amount[i], 0) })
	byOverdue := order(n, func(i int) float64 {
		if d := rows[i].F.Due; d > 0 && rows[i].F.Gap < never {
			return d
		}
		return 0
	})
	reach := func(idx []int, k int) (orders, sales float64) {
		for _, i := range idx[:k] {
			if rows[i].Ordered {
				orders++
				sales += rows[i].Amount
			}
		}
		return
	}
	for t := 1; t <= 10; t++ {
		k := int(math.Round(float64(n) * float64(t) / 10))
		o, s := reach(byForecast, k)
		oo, os := reach(byOverdue, k)
		out.Gain = append(out.Gain, GainPoint{Share: float64(t) / 10, Orders: share(o, float64(out.Ordered)), Sales: share(s, out.Sales), Overdue: share(oo, float64(out.Ordered)), OverdueSales: share(os, out.Sales)})
	}

	for b := range 10 {
		bin := Bin{From: float64(b) / 10, To: float64(b+1) / 10}
		var given, ordered float64
		for i, r := range rows {
			c := min(max(chance[i], 0), 0.999999)
			if int(c*10) != b {
				continue
			}
			bin.Customers++
			given += chance[i]
			if r.Ordered {
				ordered++
			}
		}
		if bin.Customers > 0 {
			bin.Given, bin.Ordered = given/float64(bin.Customers), ordered/float64(bin.Customers)
			out.Calibration = append(out.Calibration, bin)
		}
	}

	var real []int
	for i, r := range rows {
		if r.Ordered && r.Amount > 0 {
			real = append(real, i)
		}
	}
	slices.SortFunc(real, func(a, b int) int { return cmp.Compare(rows[a].Amount, rows[b].Amount) })
	names := []string{"small", "medium", "large"}
	for s := range 3 {
		part := real[len(real)*s/3 : len(real)*(s+1)/3]
		if len(part) == 0 {
			continue
		}
		var off float64
		for _, i := range part {
			off += math.Abs(amount[i] - rows[i].Amount)
		}
		out.Sizes = append(out.Sizes, Size{Name: names[s], Orders: len(part), Real: rows[part[len(part)/2]].Amount, Off: off / float64(len(part))})
	}
	step := max(1, len(real)/300)
	for j := 0; j < len(real); j += step {
		i := real[j]
		out.Points = append(out.Points, [2]float64{math.Round(amount[i]), math.Round(rows[i].Amount)})
	}
	return out
}

// order is 0..n-1 by score, highest first; ties keep their order.
func order(n int, score func(int) float64) []int {
	idx := make([]int, n)
	for i := range idx {
		idx[i] = i
	}
	sort.SliceStable(idx, func(a, b int) bool { return score(idx[a]) > score(idx[b]) })
	return idx
}

func share(part, whole float64) float64 {
	if whole <= 0 {
		return 0
	}
	return part / whole
}

// AUC is the chance a row that ordered is scored above one that didn't
// (ties count half); 0.5 when either kind is missing.
func AUC(rows []BackRow, score []float64) float64 {
	idx := order(len(rows), func(i int) float64 { return -score[i] }) // lowest first
	var pos, neg, rankSum float64
	for r := 0; r < len(idx); {
		e := r
		for e < len(idx) && score[idx[e]] == score[idx[r]] {
			e++
		}
		mid := float64(r+e+1) / 2 // average 1-based rank of the tie
		for _, i := range idx[r:e] {
			if rows[i].Ordered {
				pos++
				rankSum += mid
			} else {
				neg++
			}
		}
		r = e
	}
	if pos == 0 || neg == 0 {
		return 0.5
	}
	return (rankSum - pos*(pos+1)/2) / (pos * neg)
}

// Shuffled is rows with feature column k's values moved between rows in a
// steady order, to see how much the forecast leans on that column.
func Shuffled(rows []BackRow, k int) []map[string]string {
	return ShuffledSet(rows, []int{k})
}

// ShuffledSet is rows with the values of columns ks moved between rows
// together, to see how much the forecast leans on them as a group.
func ShuffledSet(rows []BackRow, ks []int) []map[string]string {
	n := len(rows)
	perm := make([]int, n)
	for i := range perm {
		perm[i] = (i*7919 + 13) % n
	}
	if gcd(7919, n) != 1 {
		for i := range perm {
			perm[i] = (i + n/2 + 1) % n
		}
	}
	out := make([]map[string]string, n)
	for i, r := range rows {
		m := r.F.Map()
		cols, other := r.F.Columns(), rows[perm[i]].F.Values()
		for _, k := range ks {
			if k < len(cols) && k < len(other) {
				m[cols[k]] = num(other[k])
			}
		}
		m[ColSnapshot] = Date(r.Day)
		out[i] = m
	}
	return out
}

func gcd(a, b int) int {
	for b != 0 {
		a, b = b, a%b
	}
	return a
}
