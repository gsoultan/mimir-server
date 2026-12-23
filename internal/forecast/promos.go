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
	"errors"
	"fmt"
	"math"
	"slices"
	"strings"

	"github.com/gsoultan/mimir-server/internal/tidy"
)

// Promos are optional. The orders can name the promo each line was bought
// under (a promo column), and a promo list can say when each promo runs
// and who it is for. With a list, the models also read three numbers:
// how many of the coming days have a promo open to the customer, how many
// of the past promos open to them they joined, and how much more they
// order during promos.

// Promo is one promo of a promo list: its name, its first and last days,
// and who it is for (a product, a kind of customer, a branch; "" for
// everyone).
type Promo struct {
	Name         string
	Start, End   int
	Product      string
	Kind, Branch string
}

// PromoColumns are the columns the models read beside FeatureColumns when
// the forecast has a promo list.
const (
	ColPromoDays  = "promo_days_in_window"
	ColJoined     = "joined_promos_share"
	ColPromoRatio = "promo_order_ratio"
)

// PromoColumns are the promo columns, in order.
var PromoColumns = []string{ColPromoDays, ColJoined, ColPromoRatio}

// MaxPromos bounds a promo list.
const MaxPromos = 5000

var (
	colPromoName  = []string{"promo", "promo_name", "promotion", "campaign", "name"}
	colPromoStart = []string{"start_date", "start", "from", "from_date", "begin_date"}
	colPromoEnd   = []string{"end_date", "end", "to", "to_date", "until"}
	colPromoKind  = append(slices.Clone(ColKinds), "category", "type", "kind")
)

// ReadPromos reads a promo list: promo, start_date and end_date, and
// optionally product, customer_category and branch.
func ReadPromos(b []byte) ([]Promo, error) {
	header, rows, err := readCSV(tidy.Read(b, tidy.Options{}).CSV)
	if err != nil {
		return nil, fmt.Errorf("promos: %w", err)
	}
	cn, cs, ce := columnIndex(header, colPromoName), columnIndex(header, colPromoStart), columnIndex(header, colPromoEnd)
	if cn < 0 || cs < 0 || ce < 0 {
		return nil, errors.New("the promos need the columns promo, start_date and end_date")
	}
	cp, ck, cb := columnIndex(header, colProduct), columnIndex(header, colPromoKind), columnIndex(header, colBranch)
	var out []Promo
	var why unread
	nn, ns, ne := columnName(header, cn), columnName(header, cs), columnName(header, ce)
	for _, row := range rows {
		name := cell(row, cn)
		start, ok1 := parseDay(cell(row, cs))
		end, ok2 := parseDay(cell(row, ce))
		switch {
		case name == "":
			why.empty(nn)
		case cell(row, cs) == "":
			why.empty(ns)
		case !ok1:
			why.bad(ns, cell(row, cs), "a date")
		case cell(row, ce) == "":
			why.empty(ne)
		case !ok2:
			why.bad(ne, cell(row, ce), "a date")
		case end < start:
			why.skip("end before start", fmt.Sprintf("%s %s is before %s %s", ne, cell(row, ce), ns, cell(row, cs)))
		}
		if name == "" || !ok1 || !ok2 || end < start {
			continue
		}
		out = append(out, Promo{Name: name, Start: start, End: end, Product: cell(row, cp), Kind: cell(row, ck), Branch: cell(row, cb)})
		if len(out) > MaxPromos {
			return nil, fmt.Errorf("the promo list has more than %d promos", MaxPromos)
		}
	}
	if len(out) == 0 {
		return nil, errors.New(why.explain("promo", "promos", len(rows)))
	}
	slices.SortStableFunc(out, func(a, b Promo) int { return cmp.Compare(a.Start, b.Start) })
	return out, nil
}

// SetPromos gives h a promo list; nil takes it away.
func (h *History) SetPromos(ps []Promo) { h.PromoList = ps }

// Promoted says whether the forecast reads promos: it has a promo list.
func (h *History) Promoted() bool { return len(h.PromoList) > 0 }

// opensTo says whether promo p is open to customer c.
func (p Promo) opensTo(c *Customer) bool {
	return (p.Kind == "" || strings.EqualFold(p.Kind, c.Kind)) && (p.Branch == "" || strings.EqualFold(p.Branch, c.Branch))
}

// inPromo says whether order o of c was bought under a promo: it names
// one, or, without a promo column, it falls in a promo open to c.
func (h *History) inPromo(c *Customer, o Order) (string, bool) {
	if len(o.Promos) > 0 {
		return o.Promos[0], true
	}
	if h.PromoColumn != "" {
		return "", false
	}
	for _, p := range h.PromoList {
		if p.Start > o.Day {
			break
		}
		if o.Day <= p.End && p.opensTo(c) {
			return p.Name, true
		}
	}
	return "", false
}

// joined says whether c joined promo p: an order naming it, or, without
// a promo column, an order while it ran.
func (h *History) joined(c *Customer, p Promo) bool {
	i, _ := slices.BinarySearchFunc(c.Orders, p.Start, func(o Order, d int) int { return cmp.Compare(o.Day, d) })
	for ; i < len(c.Orders) && c.Orders[i].Day <= p.End; i++ {
		if h.PromoColumn == "" || slices.Contains(c.Orders[i].Promos, p.Name) {
			return true
		}
	}
	if h.PromoColumn != "" {
		// A promo line may be dated a little after the promo ends.
		for _, o := range c.Orders {
			if slices.Contains(o.Promos, p.Name) {
				return true
			}
		}
	}
	return false
}

// promoShares fills in how much of f's last 90 days, and of the 90 before,
// came from promo orders, and the promo behind most of each.
func (h *History) promoShares(c *Customer, day int, f *Features) {
	if h.PromoColumn == "" && !h.Promoted() {
		return
	}
	var now, before float64
	nowBy, beforeBy := map[string]float64{}, map[string]float64{}
	for _, o := range c.Orders {
		if o.Day >= day {
			break
		}
		ago := day - o.Day
		if ago > 180 {
			continue
		}
		name, ok := h.inPromo(c, o)
		if !ok {
			continue
		}
		if ago <= 90 {
			now += o.Amount
			nowBy[name] += o.Amount
		} else {
			before += o.Amount
			beforeBy[name] += o.Amount
		}
	}
	if f.Total90 > 0 {
		f.PromoShare90 = now / f.Total90
	}
	if f.Before90 > 0 {
		f.PromoShareBefore = before / f.Before90
	}
	f.Promo90, f.PromoBefore = top(nowBy), top(beforeBy)
}

func top(m map[string]float64) string {
	best, name := 0.0, ""
	for k, v := range m {
		if v > best || (v == best && k < name) {
			best, name = v, k
		}
	}
	return name
}

// withPromos adds the promo columns to f, c's numbers on day, for a window
// of n days. Without a promo list it leaves them out.
func (h *History) withPromos(c *Customer, day, n int, f Features) Features {
	h.promoShares(c, day, &f)
	if !h.Promoted() {
		return f
	}
	f.promos = true
	f.Joined, f.PromoRatio = -1, 1
	covered := make([]bool, n)
	var open, joined int
	for _, p := range h.PromoList {
		if p.Start >= day+n {
			break
		}
		if !p.opensTo(c) {
			continue
		}
		for d := max(p.Start, day); d <= p.End && d < day+n; d++ {
			covered[d-day] = true
		}
		// A past promo, within a year, they were a customer for.
		if p.End < day && p.End >= day-365 && c.start() < p.Start {
			open++
			if h.joined(c, p) {
				joined++
			}
		}
		if p.Start <= day+n-1 && p.End >= day && (f.NextPromo == "" || p.Start < f.NextPromoDay) {
			f.NextPromo, f.NextPromoDay = p.Name, p.Start
		}
	}
	for _, v := range covered {
		if v {
			f.PromoDays++
		}
	}
	f.PromosOpen, f.PromosJoined = open, joined
	if open > 0 {
		f.Joined = float64(joined) / float64(open)
	}
	var in, out float64
	var nin, nout int
	for _, o := range c.Orders {
		if o.Day >= day {
			break
		}
		if day-o.Day > 365 {
			continue
		}
		if _, ok := h.inPromo(c, o); ok {
			in += o.Amount
			nin++
		} else {
			out += o.Amount
			nout++
		}
	}
	if nin > 0 && nout > 0 && out > 0 {
		f.PromoRatio = math.Min(10, (in/float64(nin))/(out/float64(nout)))
	}
	return f
}

// PromoLift is how much more customers order, on average, during the
// promos open to them than outside them, over the last year before day:
// 1.6 is 60% more. 0 when it can't be told.
func (h *History) PromoLift(day int) float64 {
	var sum float64
	var n int
	for _, c := range h.Customers {
		f := h.withPromos(c, day, 1, Features{})
		if f.PromoRatio != 1 && f.PromoRatio > 0 {
			sum += f.PromoRatio
			n++
		}
	}
	if n < 5 {
		return 0
	}
	return math.Round(sum/float64(n)*10) / 10
}

// PromosSoon counts the promos of the list that run in the n days from
// day.
func (h *History) PromosSoon(day, n int) int {
	count := 0
	for _, p := range h.PromoList {
		if p.Start < day+n && p.End >= day {
			count++
		}
	}
	return count
}

// promoNames counts the different promos of the list.
func (h *History) promoNames() int {
	names := map[string]bool{}
	for _, p := range h.PromoList {
		names[p.Name] = true
	}
	return len(names)
}
