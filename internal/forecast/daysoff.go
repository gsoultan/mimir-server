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

// Days off are optional. A days-off list says which days nobody works,
// such as Lebaran or Christmas, past and coming, and which days one
// salesperson is on leave. With a list, the models also read how many
// working days a window has and how far the nearest day off for everyone
// is; a plan leaves the days off out, for everyone or for that one
// salesperson.

// DayOff is a day, or days in a row from Start to End, nobody works; or,
// with Salesperson, that one salesperson doesn't.
type DayOff struct {
	Start, End  int
	Salesperson string
	Name        string
}

// Everyone says whether d is a day off for the whole team.
func (d DayOff) Everyone() bool { return d.Salesperson == "" }

// Covers says whether day falls in d.
func (d DayOff) Covers(day int) bool { return day >= d.Start && day <= d.End }

// The columns the models read beside FeatureColumns when the forecast has
// a days-off list.
const (
	ColWorkDays    = "working_days_in_window"
	ColToDayOff    = "days_to_next_day_off"
	ColSinceDayOff = "days_since_last_day_off"
)

// DaysOffColumns are the days-off columns, in order.
var DaysOffColumns = []string{ColWorkDays, ColToDayOff, ColSinceDayOff}

const (
	// MaxDaysOff bounds a days-off list.
	MaxDaysOff = 5000
	// MaxDaysOffRun is the longest run of days one row can cover.
	MaxDaysOffRun = 62
	// farDayOff stands for "no day off near", in days.
	farDayOff = 60
)

var (
	colOffStart = []string{"date", "start_date", "off_date", "day_off", "holiday_date", "from", "from_date", "leave_date", "start"}
	colOffEnd   = []string{"end_date", "until", "until_date", "to", "to_date", "end"}
	colOffWho   = []string{"salesperson_id", "salesperson", "sales_id", "employee_id", "person_id", "user_id"}
	colOffName  = []string{"name", "holiday", "reason", "description", "note", "title"}
)

// ReadDaysOff reads a days-off list: date, and optionally end_date for
// several days in a row, salesperson_id when it is one salesperson's
// leave, and a name. A list with a header and no rows is no days off.
func ReadDaysOff(b []byte) ([]DayOff, error) {
	header, rows, err := readCSV(tidy.Read(b, tidy.Options{}).CSV)
	if err != nil {
		return nil, fmt.Errorf("days off: %w", err)
	}
	cs := columnIndex(header, colOffStart)
	if cs < 0 {
		return nil, errors.New("the days off need a date column")
	}
	ce, cw, cn := columnIndex(header, colOffEnd), columnIndex(header, colOffWho), columnIndex(header, colOffName)
	out := []DayOff{}
	bad := 0
	var why unread
	ns, ne := columnName(header, cs), columnName(header, ce)
	for _, row := range rows {
		start, ok := parseDay(cell(row, cs))
		if !ok {
			if cell(row, cs) == "" {
				why.empty(ns)
			} else {
				why.bad(ns, cell(row, cs), "a date")
			}
			bad++
			continue
		}
		end := start
		if v := cell(row, ce); v != "" {
			e, ok := parseDay(v)
			switch {
			case !ok:
				why.bad(ne, v, "a date")
			case e < start:
				why.skip("end before start", fmt.Sprintf("%s %s is before %s %s", ne, v, ns, cell(row, cs)))
			case e-start >= MaxDaysOffRun:
				why.skip("too long", fmt.Sprintf("%s %s is more than %d days after %s %s", ne, v, MaxDaysOffRun-1, ns, cell(row, cs)))
			}
			if !ok || e < start || e-start >= MaxDaysOffRun {
				bad++
				continue
			}
			end = e
		}
		out = append(out, DayOff{Start: start, End: end, Salesperson: cell(row, cw), Name: cell(row, cn)})
		if len(out) > MaxDaysOff {
			return nil, fmt.Errorf("the days off have more than %d rows", MaxDaysOff)
		}
	}
	if len(out) == 0 && bad > 0 {
		return nil, errors.New(why.explain("day off", "days off", len(rows)))
	}
	slices.SortStableFunc(out, func(a, b DayOff) int { return cmp.Compare(a.Start, b.Start) })
	return out, nil
}

// SetDaysOff gives h a days-off list; nil takes it away. An empty list
// still has the models read the days-off columns, so a forecast taught
// with days off can be asked when none are near.
func (h *History) SetDaysOff(ds []DayOff) { h.DaysOff = ds }

// HasDaysOff says whether the forecast reads days off: it was given a
// days-off list, even an empty one.
func (h *History) HasDaysOff() bool { return h.DaysOff != nil }

// OffForAll says whether day is a day off for everyone, and its name.
func (h *History) OffForAll(day int) (string, bool) {
	for _, d := range h.DaysOff {
		if d.Start > day {
			break
		}
		if d.Everyone() && d.Covers(day) {
			return d.Name, true
		}
	}
	return "", false
}

// OffFor says whether day is a day off for salesperson who: for everyone,
// or their own leave. It also says whose day off it is ("" everyone) and
// its name.
func OffFor(ds []DayOff, who string, day int) (d DayOff, ok bool) {
	for _, x := range ds {
		if x.Start > day {
			break
		}
		if x.Covers(day) && (x.Everyone() || strings.EqualFold(x.Salesperson, who)) {
			if x.Everyone() {
				return x, true // everyone's wins over one person's
			}
			d, ok = x, true
		}
	}
	return d, ok
}

// withDaysOff adds the days-off columns to f for the window of n days
// from day. Without a days-off list it leaves them out.
func (h *History) withDaysOff(day, n int, f Features) Features {
	if !h.HasDaysOff() {
		return f
	}
	f.daysOff = true
	f.WorkDays = float64(n)
	f.ToDayOff, f.SinceDayOff = farDayOff, farDayOff
	for _, d := range h.DaysOff {
		if !d.Everyone() {
			continue
		}
		if d.Start > day+farDayOff {
			break
		}
		for x := max(d.Start, day); x <= d.End && x < day+n; x++ {
			f.WorkDays--
		}
		switch {
		case d.Start >= day:
			f.ToDayOff = math.Min(f.ToDayOff, float64(d.Start-day))
		case d.End >= day:
			f.ToDayOff = 0 // the day itself is off
		default:
			f.SinceDayOff = math.Min(f.SinceDayOff, float64(day-d.End))
		}
	}
	return f
}

// describe is c's numbers on day for a window of n days, as the models
// read them: f with the promo and days-off columns the forecast has.
func (h *History) describe(c *Customer, day, n int, f Features) Features {
	return h.withDaysOff(day, n, h.withPromos(c, day, n, f))
}

// DaysOffFound is what a days-off list shows.
type DaysOffFound struct {
	// Days is how many days off for everyone fall in the history, and
	// Leave how many days of one salesperson's leave.
	Days, Leave int
	// Soon are the dates of the days off for everyone in the next 31
	// days, up to 6.
	Soon      []string `json:",omitempty"`
	SoonCount int
	// Name is the day off the orders move most around, Before how many
	// orders a day the two weeks before it bring against usual (1.38 is
	// 38% more), and After the week after it. 0 when it can't be told.
	Name          string  `json:",omitempty"`
	Before, After float64 `json:",omitempty"`
	// Coming are the days off from today to two months on, for everyone
	// and for one salesperson, up to 200: what a plan would keep clear.
	Coming []DayOff `json:",omitempty"`
}

// FindDaysOff looks over h's days-off list as of day today.
func (h *History) FindDaysOff(today int) DaysOffFound {
	var out DaysOffFound
	seen := map[int]bool{}
	leave := map[string]bool{}
	for _, d := range h.DaysOff {
		for x := d.Start; x <= d.End; x++ {
			switch {
			case d.Everyone() && x >= h.First && x <= h.Last && !seen[x]:
				seen[x] = true
				out.Days++
			case !d.Everyone() && x >= h.First && x <= h.Last && !leave[d.Salesperson+"|"+Date(x)]:
				leave[d.Salesperson+"|"+Date(x)] = true
				out.Leave++
			}
		}
	}
	for x := today; x < today+MaxWindow; x++ {
		if _, ok := h.OffForAll(x); ok {
			out.SoonCount++
			if len(out.Soon) < 6 {
				out.Soon = append(out.Soon, Date(x))
			}
		}
	}
	for _, d := range h.DaysOff {
		if d.Start >= today+62 {
			break
		}
		if d.End >= today && len(out.Coming) < 200 {
			out.Coming = append(out.Coming, d)
		}
	}
	out.Name, out.Before, out.After = h.dayOffLift()
	return out
}

// dayOffLift finds the named day off for everyone the orders move most
// around: their orders a day in the 14 days before it and the 7 days
// after it, against their orders a day over the whole history.
func (h *History) dayOffLift() (name string, before, after float64) {
	if h.Last <= h.First {
		return "", 0, 0
	}
	perDay := make(map[int]float64)
	total := 0.0
	for _, c := range h.Customers {
		for _, o := range c.Orders {
			perDay[o.Day]++
			total++
		}
	}
	usual := total / float64(h.Last-h.First+1)
	if usual <= 0 {
		return "", 0, 0
	}
	type sums struct {
		before, after float64
		bn, an        int
	}
	by := map[string]*sums{}
	var names []string
	for _, d := range h.DaysOff {
		if !d.Everyone() || d.Name == "" || d.Start-14 < h.First || d.End+7 > h.Last {
			continue
		}
		key := strings.ToLower(d.Name)
		s := by[key]
		if s == nil {
			s = &sums{}
			by[key] = s
			names = append(names, d.Name)
		}
		for x := d.Start - 14; x < d.Start; x++ {
			s.before += perDay[x]
			s.bn++
		}
		for x := d.End + 1; x <= d.End+7; x++ {
			s.after += perDay[x]
			s.an++
		}
	}
	best := 0.0
	for _, n := range names {
		s := by[strings.ToLower(n)]
		b := s.before / float64(s.bn) / usual
		a := s.after / float64(s.an) / usual
		if move := math.Abs(b-1) + math.Abs(a-1); move > best {
			best, name, before, after = move, n, math.Round(b*100)/100, math.Round(a*100)/100
		}
	}
	if best < 0.1 {
		return "", 0, 0 // nothing worth saying
	}
	return name, before, after
}

// exampleDaysOff are the example's days off, by days from today: holidays
// for everyone, past and coming, and two salespeople's leave.
var exampleDaysOff = []struct {
	name, who string
	from, to  int
}{
	{"Public holidays", "", -300, -298},
	{"Public holiday", "", -200, -200},
	{"Public holiday", "", -120, -120},
	{"Company outing", "", -45, -44},
	{"Leave", "S-01", 4, 5},
	{"Public holiday", "", 9, 9},
	{"Leave", "S-02", 12, 12},
}

// ExampleDaysOff makes up a days-off list for the example's orders, as of
// today.
func ExampleDaysOff(today int) []byte {
	var b strings.Builder
	b.WriteString("date,end_date,salesperson_id,name\n")
	for _, d := range exampleDaysOff {
		end := ""
		if d.to != d.from {
			end = Date(today + d.to)
		}
		fmt.Fprintf(&b, "%s,%s,%s,%s\n", Date(today+d.from), end, d.who, d.name)
	}
	return []byte(b.String())
}
