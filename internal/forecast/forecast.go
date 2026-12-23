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

// Package forecast turns a sales team's order and visit history into what
// visit planning needs: the examples two models learn from (will a
// customer order within the next N days, and how much), and, for today,
// each customer's numbers, how their orders are moving, and a reason a
// salesperson can read.
//
// Days are whole days counted from 1970-01-01, so a customer's history is
// a list of numbers and the package needs no time zone.
package forecast

import (
	"bytes"
	"cmp"
	"encoding/csv"
	"errors"
	"fmt"
	"io"
	"math"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/gsoultan/mimir-server/internal/tidy"
)

// Column names the models read. The window and the yes-or-no label use
// the names of the "Who to visit next" template, so plan making fills in
// the window for a model taught here as it does for one taught there.
const (
	ColCustomer     = "customer_id"
	ColSnapshot     = "snapshot_date"
	ColWindow       = "visit_window_days"
	ColBuys         = "buys_in_window"
	ColAmount       = "amount_in_window"
	ColSinceOrder   = "days_since_last_order"
	ColGap          = "avg_days_between_orders"
	ColOrders30     = "orders_last_30d"
	ColOrders90     = "orders_last_90d"
	ColTotal90      = "order_total_last_90d"
	ColAvgAmount    = "avg_order_amount"
	ColTrend        = "trend_pct"
	ColDue          = "due_ratio"
	ColSinceVisit   = "days_since_last_visit"
	ColVisits30     = "visits_last_30d"
	ColVisitNoOrder = "visits_without_order_90d"
	ColLastYear     = "orders_same_weeks_last_year"
)

// FeatureColumns are the columns a customer is described by, in order.
var FeatureColumns = []string{ColSinceOrder, ColGap, ColOrders30, ColOrders90, ColTotal90, ColAvgAmount, ColTrend, ColDue, ColSinceVisit, ColVisits30, ColVisitNoOrder, ColLastYear}

// Lookback says how many days back a customer's numbers look: Recent
// for orders_last_30d and visits_last_30d, Longer for orders_last_90d,
// order_total_last_90d and visits_without_order_90d (and the trend, the
// Longer days against the Longer before them), and Average for the
// average order and the days between orders. 0 is the default.
type Lookback struct {
	Recent, Longer, Average int
}

// DefaultLookback is how far back the numbers look unless told.
var DefaultLookback = Lookback{Recent: 30, Longer: 90, Average: 365}

// Days is l with each 0 as the default.
func (l Lookback) Days() Lookback {
	return Lookback{Recent: cmp.Or(l.Recent, 30), Longer: cmp.Or(l.Longer, 90), Average: cmp.Or(l.Average, 365)}
}

// Check says why l can't be used, for people; nil when it can.
func (l Lookback) Check() error {
	d := l.Days()
	switch {
	case d.Recent < 7 || d.Recent > 180:
		return fmt.Errorf("the recent window is %d days; pick 7 to 180", d.Recent)
	case d.Longer <= d.Recent || d.Longer > 365:
		return fmt.Errorf("the longer window is %d days; pick more than the recent %d, up to 365", d.Longer, d.Recent)
	case d.Average < 30 || d.Average > 730:
		return fmt.Errorf("the average looks back %d days; pick 30 to 730", d.Average)
	}
	return nil
}

// Windows are the window lengths examples are made for, in days; a model
// taught on them answers for any window from 1 to 31 days.
var Windows = []int{1, 2, 3, 5, 7, 10, 14, 21, 31}

const (
	// MaxWindow is the longest window, in days.
	MaxWindow = 31
	// never stands for "no order yet" or "no visit yet", in days.
	never = 365
	// MinHistoryDays is how much order history teaching needs: three
	// months, so a customer's last 90 days can be seen whole.
	MinHistoryDays = 90
	// Boosts for customers whose orders are falling or stopped, so a
	// visit can win them back before they're gone.
	BoostDropping = 1.4
	BoostStopped  = 1.6
)

// Order is one order: the day it was placed, its amount, the products on
// it and the promos it was bought under, when the orders say.
type Order struct {
	Day      int
	Amount   float64
	Products []string
	Promos   []string
}

// Visit is one visit: its day, and whether an order was taken on it.
type Visit struct {
	Day     int
	Ordered bool
	// Known is false when the visits table doesn't say how it went.
	Known bool
}

// Customer is one customer's history, oldest first.
type Customer struct {
	ID     string
	Orders []Order
	Visits []Visit
	// Kind is what kind of customer they are, such as minimarket, and
	// Branch the branch or area they belong to, when the orders say; the
	// latest order's value wins.
	Kind, Branch string
}

// History is everyone's orders and visits.
type History struct {
	Customers map[string]*Customer
	// First and Last are the first and last days with an order or visit.
	First, Last int
	Orders      int
	Visits      int
	// Skipped counts rows that couldn't be read, such as no customer or
	// no date.
	Skipped int
	// Products counts the different products the orders name; 0 when
	// they name none.
	Products int
	// KindColumn is the orders' column saying what kind of customer each
	// is, and Kinds how many kinds it names; "" and 0 without one, or
	// when it names so many it can't be a kind (KindIgnored).
	KindColumn  string
	Kinds       int
	KindIgnored bool
	// PromoColumn is the orders' column naming the promo each line was
	// bought under, and PromoNames how many promos it names.
	PromoColumn string
	PromoNames  int
	// PromoList is the promos a promo list gave, past and coming; nil
	// without one. Plans read them from SetPromos.
	PromoList []Promo
	// DaysOff are the days nobody works, and one salesperson's leave, a
	// days-off list gave, past and coming; nil without one.
	DaysOff []DayOff

	// Look is how far back customers' numbers look; zero is the default.
	Look Lookback
	// Sampled is set when a query gave more rows than are read, so only
	// the newest were kept.
	Sampled *Sampled

	mu    sync.Mutex
	pairs *together // made on the first Suggest
}

// Day is the whole day t falls on.
func Day(t time.Time) int {
	y, m, d := t.Date()
	return int(time.Date(y, m, d, 0, 0, 0, 0, time.UTC).Unix() / 86400)
}

// Date is the date of day d, as YYYY-MM-DD.
func Date(d int) string { return time.Unix(int64(d)*86400, 0).UTC().Format(time.DateOnly) }

// Column names people use, first match wins.
var (
	colCustomer = []string{"customer_id", "customer", "customer_code", "outlet_id", "store_id", "account_id"}
	colOrderDay = []string{"order_date", "date", "ordered_at", "created_at", "invoice_date", "order_time"}
	colAmount   = []string{"amount", "total", "order_total", "order_amount", "value", "net_amount", "revenue"}
	colVisitDay = []string{"visit_date", "date", "visited_at", "visit_time", "check_in", "created_at"}
	colOutcome  = []string{"outcome", "result", "status"}
	colOrderID  = []string{"order_id", "order_no", "order_number", "invoice_id", "invoice_no"}
	colProduct  = []string{"product", "product_name", "product_id", "sku", "item", "item_name"}
	// ColKinds name a customer's kind in the orders. Plain category and
	// type are left out: in orders they usually describe the product.
	ColKinds  = []string{"customer_category", "customer_type", "customer_segment", "customer_group", "segment", "channel", "outlet_type", "store_type", "business_type"}
	colBranch = []string{"branch", "customer_branch", "area", "territory", "region"}
	colPromo  = []string{"promo", "promo_name", "promo_code", "promotion", "campaign"}
)

// OrderColumns names the customer and date columns of the orders, as
// Read finds them; "" for one it doesn't find.
func OrderColumns(header []string) (customer, day string) {
	return columnName(header, columnIndex(header, colCustomer)), columnName(header, columnIndex(header, colOrderDay))
}

// VisitColumns names the customer and date columns of the visits, as
// Read finds them; "" for one it doesn't find.
func VisitColumns(header []string) (customer, day string) {
	return columnName(header, columnIndex(header, colCustomer)), columnName(header, columnIndex(header, colVisitDay))
}

// Sampled says that a query gave more orders or visits than are read, so
// only the newest were kept.
type Sampled struct {
	// Seen counts the rows the queries gave and Kept those kept.
	Seen, Kept int64
	// From is the earliest day kept, as 2006-01-02.
	From string `json:",omitempty"`
	// Capped says a query gave more rows than are even read.
	Capped bool `json:",omitempty"`
}

// Too many kinds means the column is an id or a name, not a kind.
const maxKinds = 50

func columnIndex(header []string, names []string) int {
	for _, n := range names {
		for i, h := range header {
			if strings.EqualFold(strings.TrimSpace(h), n) {
				return i
			}
		}
	}
	return -1
}

// columnName is the name the table gives column i, as people wrote it.
func columnName(header []string, i int) string {
	if i < 0 || i >= len(header) {
		return ""
	}
	return strings.TrimSpace(header[i])
}

func cell(row []string, i int) string {
	if i < 0 || i >= len(row) {
		return ""
	}
	return strings.TrimSpace(row[i])
}

var dateLayouts = []string{time.DateOnly, time.RFC3339, time.DateTime, "2006-01-02T15:04:05", "2006-01-02 15:04:05.999999", "2006/01/02", "02/01/2006", "2/1/2006", "02-01-2006"}

// parseDay reads a date the ways tables and databases write them.
func parseDay(s string) (int, bool) {
	if s == "" {
		return 0, false
	}
	for _, l := range dateLayouts {
		if t, err := time.Parse(l, s); err == nil {
			return Day(t), true
		}
	}
	// A timestamp with a zone name or more digits: the date part is enough.
	if len(s) >= 10 {
		if t, err := time.Parse(time.DateOnly, s[:10]); err == nil {
			return Day(t), true
		}
	}
	return numberDay(s)
}

// numberDay reads a date a database keeps as a number, as SQLite often
// does: Unix seconds or milliseconds from 2001 to 2100, or a Julian day
// number such as 2461383.5.
func numberDay(s string) (int, bool) {
	f, err := strconv.ParseFloat(s, 64)
	if err != nil {
		return 0, false
	}
	const from, to = 978307200, 4102444800 // 2001-01-01 and 2100-01-01, in Unix seconds
	switch {
	case f >= from && f < to:
		return Day(time.Unix(int64(f), 0).UTC()), true
	case f >= from*1000 && f < to*1000:
		return Day(time.UnixMilli(int64(f)).UTC()), true
	case f >= 2451910.5 && f < 2488069.5: // the same years as Julian days
		return int(math.Floor(f - 2440587.5)), true
	}
	return 0, false
}

// ordered reads an outcome: true when it says an order was taken.
func ordered(s string) (yes, known bool) {
	s = strings.ToLower(strings.TrimSpace(s))
	switch s {
	case "":
		return false, false
	case "ordered", "order", "yes", "y", "true", "1", "sold", "sale", "pesan", "order_taken", "closed_won", "won":
		return true, true
	}
	return false, true
}

func readCSV(b []byte) ([]string, [][]string, error) {
	r := csv.NewReader(bytes.NewReader(tidy.Commas(b)))
	r.FieldsPerRecord = -1
	r.ReuseRecord = false
	header, err := r.Read()
	if errors.Is(err, io.EOF) {
		return nil, nil, errors.New("the table is empty")
	}
	if err != nil {
		return nil, nil, fmt.Errorf("the table can't be read: %w", err)
	}
	if len(header) > 0 {
		header[0] = strings.TrimPrefix(header[0], "\ufeff")
	}
	var rows [][]string
	for {
		row, err := r.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return nil, nil, fmt.Errorf("the table can't be read: %w", err)
		}
		rows = append(rows, row)
	}
	return header, rows, nil
}

// Read reads the orders and visits tables (CSV with a header row). The
// orders need a customer id, a date and an amount; the visits a customer
// id and a date, and an outcome column ("ordered" or not) when it is
// known. Visits may be nil.
//
// Orders may have a product column, one row per product of an order;
// rows with the same order id are then one order, whose amount is their
// sum.
func Read(orders, visits []byte) (*History, error) {
	h := &History{Customers: map[string]*Customer{}, First: math.MaxInt, Last: math.MinInt}
	get := func(id string) *Customer {
		c := h.Customers[id]
		if c == nil {
			c = &Customer{ID: id}
			h.Customers[id] = c
		}
		return c
	}
	see := func(d int) { h.First, h.Last = min(h.First, d), max(h.Last, d) }

	header, rows, err := readCSV(orders)
	if err != nil {
		return nil, fmt.Errorf("orders: %w", err)
	}
	cc, cd, ca := columnIndex(header, colCustomer), columnIndex(header, colOrderDay), columnIndex(header, colAmount)
	co, cp := columnIndex(header, colOrderID), columnIndex(header, colProduct)
	ck, cb, cpr := columnIndex(header, ColKinds), columnIndex(header, colBranch), columnIndex(header, colPromo)
	if ck >= 0 {
		h.KindColumn = strings.TrimSpace(header[ck])
	}
	if cpr >= 0 {
		h.PromoColumn = strings.TrimSpace(header[cpr])
	}
	promos := map[string]bool{}
	kindDay, branchDay := map[string]int{}, map[string]int{} // the day each customer's kind and branch were read on
	type key struct{ customer, order string }
	lines := map[key]int{} // an order's index in its customer's orders
	products := map[string]bool{}
	var missing []string
	if cc < 0 {
		missing = append(missing, "customer_id")
	}
	if cd < 0 {
		missing = append(missing, "order_date")
	}
	if ca < 0 {
		missing = append(missing, "amount")
	}
	if len(missing) > 0 {
		return nil, fmt.Errorf("the orders need the columns %s", strings.Join(missing, ", "))
	}
	var why unread
	nc, nd, na := columnName(header, cc), columnName(header, cd), columnName(header, ca)
	for _, row := range rows {
		id := cell(row, cc)
		d, okDay := parseDay(cell(row, cd))
		a, okAmount := parseAmount(cell(row, ca))
		switch {
		case id == "":
			why.empty(nc)
		case cell(row, cd) == "":
			why.empty(nd)
		case !okDay:
			why.bad(nd, cell(row, cd), "a date")
		case cell(row, ca) == "":
			why.empty(na)
		case !okAmount:
			why.bad(na, cell(row, ca), "a number")
		}
		if id == "" || !okDay || !okAmount {
			h.Skipped++
			continue
		}
		c := get(id)
		if k := cell(row, ck); k != "" && (c.Kind == "" || d >= kindDay[id]) {
			c.Kind, kindDay[id] = k, d
		}
		if b := cell(row, cb); b != "" && (c.Branch == "" || d >= branchDay[id]) {
			c.Branch, branchDay[id] = b, d
		}
		product, promo := cell(row, cp), cell(row, cpr)
		if product != "" {
			products[product] = true
		}
		if promo != "" {
			promos[promo] = true
		}
		if oid := cell(row, co); oid != "" && (cp >= 0 || cpr >= 0) {
			if i, ok := lines[key{id, oid}]; ok {
				o := &c.Orders[i]
				o.Amount += a
				if product != "" && !slices.Contains(o.Products, product) {
					o.Products = append(o.Products, product)
				}
				if promo != "" && !slices.Contains(o.Promos, promo) {
					o.Promos = append(o.Promos, promo)
				}
				continue
			}
			lines[key{id, oid}] = len(c.Orders)
		}
		o := Order{Day: d, Amount: a}
		if product != "" {
			o.Products = []string{product}
		}
		if promo != "" {
			o.Promos = []string{promo}
		}
		c.Orders = append(c.Orders, o)
		h.Orders++
		see(d)
	}
	h.Products, h.PromoNames = len(products), len(promos)
	if h.Orders == 0 {
		return nil, errors.New(why.explain("order", "orders", len(rows)))
	}

	if len(visits) > 0 {
		header, rows, err := readCSV(visits)
		if err != nil {
			return nil, fmt.Errorf("visits: %w", err)
		}
		cc, cd, co := columnIndex(header, colCustomer), columnIndex(header, colVisitDay), columnIndex(header, colOutcome)
		if cc < 0 || cd < 0 {
			return nil, errors.New("the visits need the columns customer_id and visit_date")
		}
		var why unread
		nc, nd := columnName(header, cc), columnName(header, cd)
		for _, row := range rows {
			id := cell(row, cc)
			d, ok := parseDay(cell(row, cd))
			switch {
			case id == "":
				why.empty(nc)
			case cell(row, cd) == "":
				why.empty(nd)
			case !ok:
				why.bad(nd, cell(row, cd), "a date")
			}
			if id == "" || !ok {
				h.Skipped++
				continue
			}
			yes, known := ordered(cell(row, co))
			c := get(id)
			c.Visits = append(c.Visits, Visit{Day: d, Ordered: yes, Known: known})
			h.Visits++
			see(d)
		}
		if h.Visits == 0 && len(rows) > 0 {
			return nil, errors.New(why.explain("visit", "visits", len(rows)))
		}
	}
	for _, c := range h.Customers {
		slices.SortStableFunc(c.Orders, func(a, b Order) int { return cmp.Compare(a.Day, b.Day) })
		slices.SortStableFunc(c.Visits, func(a, b Visit) int { return cmp.Compare(a.Day, b.Day) })
	}
	h.countKinds()
	return h, nil
}

// countKinds counts the kinds the orders name, and drops them when there
// are so many the column must be an id or a name: over maxKinds, or more
// than half the customers once there are 20.
func (h *History) countKinds() {
	if h.KindColumn == "" {
		return
	}
	kinds := map[string]bool{}
	for _, c := range h.Customers {
		if c.Kind != "" {
			kinds[strings.ToLower(c.Kind)] = true
		}
	}
	h.Kinds = len(kinds)
	if h.Kinds > maxKinds || (len(h.Customers) >= 20 && h.Kinds*2 > len(h.Customers)) {
		h.KindIgnored, h.Kinds = true, 0
		for _, c := range h.Customers {
			c.Kind = ""
		}
	}
}

// Features are one customer's numbers on a day, from what happened before
// it.
type Features struct {
	SinceOrder   float64 // days since the last order; never with none
	Gap          float64 // average days between orders over the last year; never with fewer than two
	Orders30     float64
	Orders90     float64
	Total90      float64
	AvgAmount    float64 // average order over the last year
	Trend        float64 // percent change of the last 90 days' total on the 90 days before
	Due          float64 // SinceOrder / Gap: past 1 means an order is overdue
	SinceVisit   float64
	Visits30     float64
	VisitNoOrder float64 // visits in the last 90 days without an order on the day
	// LastYear is the orders in the four weeks from this day a year ago:
	// a season the models can learn.
	LastYear float64
	// Before90 is the total of the 90 days before the last 90; Orders180
	// the orders in the last 180 days. Not read by the models.
	Before90  float64
	Orders180 float64
	Orders365 float64

	// With a promo list (promos): PromoDays is how many days of the
	// window have a promo open to them; Joined the share of the past
	// year's promos open to them that they joined (PromosJoined of
	// PromosOpen; -1 with none); PromoRatio their average order during
	// promos against outside them (1 when it can't be told); NextPromo
	// the first promo open to them in the window, from NextPromoDay.
	PromoDays                float64
	Joined, PromoRatio       float64
	PromosOpen, PromosJoined int
	NextPromo                string
	NextPromoDay             int
	promos                   bool
	// PromoShare90 and PromoShareBefore are the shares of Total90 and
	// Before90 bought under promos, and Promo90 and PromoBefore the
	// promos behind most of each. Not read by the models.
	PromoShare90, PromoShareBefore float64
	Promo90, PromoBefore           string

	// With a days-off list: WorkDays is how many days of the window
	// aren't a day off for everyone; ToDayOff the days to the next day
	// off (0 when today is one) and SinceDayOff the days since the last,
	// each up to 60.
	WorkDays, ToDayOff, SinceDayOff float64
	daysOff                         bool

	// look is how far back the numbers looked, which names their columns.
	look Lookback
}

// Columns are the columns f gives a model: FeatureColumns, the promo
// columns with a promo list, and the days-off columns with a days-off
// list.
func (f Features) Columns() []string {
	return modelColumns(f.promos, f.daysOff, f.look)
}

// LookColumns are FeatureColumns named for l: a window other than the
// default says its days, as orders_last_45d.
func LookColumns(l Lookback) []string {
	l = l.Days()
	if l == DefaultLookback {
		return FeatureColumns
	}
	cols := slices.Clone(FeatureColumns)
	for i, c := range cols {
		switch c {
		case ColOrders30:
			cols[i] = fmt.Sprintf("orders_last_%dd", l.Recent)
		case ColVisits30:
			cols[i] = fmt.Sprintf("visits_last_%dd", l.Recent)
		case ColOrders90:
			cols[i] = fmt.Sprintf("orders_last_%dd", l.Longer)
		case ColTotal90:
			cols[i] = fmt.Sprintf("order_total_last_%dd", l.Longer)
		case ColVisitNoOrder:
			cols[i] = fmt.Sprintf("visits_without_order_%dd", l.Longer)
		case ColAvgAmount:
			if l.Average != DefaultLookback.Average {
				cols[i] = fmt.Sprintf("avg_order_amount_%dd", l.Average)
			}
		case ColGap:
			if l.Average != DefaultLookback.Average {
				cols[i] = fmt.Sprintf("avg_days_between_orders_%dd", l.Average)
			}
		}
	}
	return cols
}

func modelColumns(promos, daysOff bool, l Lookback) []string {
	base := LookColumns(l)
	if !promos && !daysOff {
		return base
	}
	cols := slices.Clone(base)
	if promos {
		cols = append(cols, PromoColumns...)
	}
	if daysOff {
		cols = append(cols, DaysOffColumns...)
	}
	return cols
}

// Values are f's numbers in the order of Columns.
func (f Features) Values() []float64 {
	v := []float64{f.SinceOrder, f.Gap, f.Orders30, f.Orders90, f.Total90, f.AvgAmount, f.Trend, f.Due, f.SinceVisit, f.Visits30, f.VisitNoOrder, f.LastYear}
	if f.promos {
		v = append(v, f.PromoDays, f.Joined, f.PromoRatio)
	}
	if f.daysOff {
		v = append(v, f.WorkDays, f.ToDayOff, f.SinceDayOff)
	}
	return v
}

// Map is f by column name, as text, for asking a model.
func (f Features) Map() map[string]string {
	cols := f.Columns()
	out := make(map[string]string, len(cols))
	for i, v := range f.Values() {
		out[cols[i]] = num(v)
	}
	return out
}

func num(v float64) string { return strconv.FormatFloat(math.Round(v*100)/100, 'f', -1, 64) }

// At describes c on day day, from orders and visits before it, looking
// back the default number of days.
func (c *Customer) At(day int) Features { return c.AtWith(day, DefaultLookback) }

// AtWith describes c on day day, looking back as l says.
func (c *Customer) AtWith(day int, l Lookback) Features {
	l = l.Days()
	f := Features{SinceOrder: never, Gap: never, SinceVisit: never, look: l}
	last, count, sum := -1, 0, 0.0
	firstYear := -1
	for _, o := range c.Orders {
		if o.Day >= day {
			break
		}
		ago := day - o.Day
		if ago <= l.Recent {
			f.Orders30++
		}
		if ago <= l.Longer {
			f.Orders90++
			f.Total90 += o.Amount
		} else if ago <= 2*l.Longer {
			f.Before90 += o.Amount
		}
		if ago <= 180 {
			f.Orders180++
		}
		if ago >= 337 && ago <= 364 {
			f.LastYear++ // in [day-364, day-336]: the next four weeks, a year ago
		}
		if ago <= 365 {
			f.Orders365++
		}
		if ago <= l.Average {
			count++
			sum += o.Amount
			if firstYear < 0 {
				firstYear = o.Day
			}
		}
		last = o.Day
	}
	if last >= 0 {
		f.SinceOrder = float64(min(day-last, never))
	}
	if count > 0 {
		f.AvgAmount = sum / float64(count)
	}
	if count >= 2 && last > firstYear {
		f.Gap = float64(last-firstYear) / float64(count-1)
	}
	if f.Gap < never {
		f.Due = f.SinceOrder / math.Max(f.Gap, 1)
	}
	switch {
	case f.Before90 > 0:
		f.Trend = math.Max(-100, math.Min(300, (f.Total90-f.Before90)/f.Before90*100))
	case f.Total90 > 0 && c.ordersBefore(day-l.Longer):
		f.Trend = 100
	}
	for _, v := range c.Visits {
		if v.Day >= day {
			break
		}
		ago := day - v.Day
		f.SinceVisit = float64(min(ago, never))
		if ago <= l.Recent {
			f.Visits30++
		}
		if ago <= l.Longer && !c.orderedOn(v) {
			f.VisitNoOrder++
		}
	}
	return f
}

// ordersBefore says whether c ordered before day.
func (c *Customer) ordersBefore(day int) bool { return len(c.Orders) > 0 && c.Orders[0].Day < day }

// orderedOn says whether a visit took an order: as the visit says, or an
// order the same day.
func (c *Customer) orderedOn(v Visit) bool {
	if v.Known {
		return v.Ordered
	}
	_, found := slices.BinarySearchFunc(c.Orders, v.Day, func(o Order, d int) int { return cmp.Compare(o.Day, d) })
	return found
}

// window sums c's orders in [day, day+n).
func (c *Customer) window(day, n int) (orders int, amount float64) {
	i, _ := slices.BinarySearchFunc(c.Orders, day, func(o Order, d int) int { return cmp.Compare(o.Day, d) })
	for ; i < len(c.Orders) && c.Orders[i].Day < day+n; i++ {
		orders++
		amount += c.Orders[i].Amount
	}
	return orders, amount
}

// start is the first day c was seen.
func (c *Customer) start() int {
	s := math.MaxInt
	if len(c.Orders) > 0 {
		s = c.Orders[0].Day
	}
	if len(c.Visits) > 0 {
		s = min(s, c.Visits[0].Day)
	}
	return s
}

// Sold is what customer id ordered from day from up to, not including,
// day to.
func (h *History) Sold(id string, from, to int) float64 {
	c := h.Customers[id]
	if c == nil || to <= from {
		return 0
	}
	_, amount := c.window(from, to-from)
	return amount
}

// MonthDays is the length of an average month, in days.
const MonthDays = 30.44

// Recent keeps only the last months months of h, counted back from its
// last day, and drops customers left with nothing. months <= 0 keeps it
// all. It returns an error when no order is left.
func (h *History) Recent(months int) error {
	if months <= 0 {
		return nil
	}
	from := h.Last - int(float64(months)*MonthDays)
	if from <= h.First {
		return nil
	}
	first, orders, visits := math.MaxInt, 0, 0
	products, promos := map[string]bool{}, map[string]bool{}
	for id, c := range h.Customers {
		c.Orders = slices.DeleteFunc(c.Orders, func(o Order) bool { return o.Day < from })
		c.Visits = slices.DeleteFunc(c.Visits, func(v Visit) bool { return v.Day < from })
		if len(c.Orders) == 0 && len(c.Visits) == 0 {
			delete(h.Customers, id)
			continue
		}
		first = min(first, c.start())
		orders += len(c.Orders)
		visits += len(c.Visits)
		for _, o := range c.Orders {
			for _, p := range o.Products {
				products[p] = true
			}
			for _, p := range o.Promos {
				promos[p] = true
			}
		}
	}
	if orders == 0 {
		return fmt.Errorf("no order in the last %d months", months)
	}
	h.First, h.Orders, h.Visits, h.Products, h.PromoNames = first, orders, visits, len(products), len(promos)
	h.pairs = nil
	h.countKinds()
	return nil
}

// LastVisit is the last day customer id was visited, and false when no
// visit of theirs is known.
func (h *History) LastVisit(id string) (int, bool) {
	c := h.Customers[id]
	if c == nil || len(c.Visits) == 0 {
		return 0, false
	}
	return c.Visits[len(c.Visits)-1].Day, true
}

// ParseDay reads a date the ways tables and databases write them, as a
// whole day; false when it can't.
func ParseDay(s string) (int, bool) { return parseDay(strings.TrimSpace(s)) }

// ReadCSV reads a table with a header row: the header and every row.
func ReadCSV(b []byte) ([]string, [][]string, error) { return readCSV(b) }
