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

package api

import (
	"cmp"
	"errors"
	"fmt"
	"math"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/visit"
)

// A plan gives rows to people over working days. Its people are typed or
// come from a list, with their days off typed or from a list. Each day
// is filled best rows first, must rows before all; by place, each day is
// the shortest drive, with an arrival time for each row.

// Result columns a plan by place adds.
const (
	colArrive = "Arrive"
	colLeave  = "Leave"
	colKm     = "Km"
)

// peopleOf are the people of a plan or an assignment: those typed, then
// those of its people list, with the days off of its days-off list.
// warnings are for people: names in the days off nobody has.
func peopleOf(r store.SolutionResult, lists map[string]extraList) (people []store.SolutionPerson, warnings []string, err error) {
	people = slices.Clone(r.People)
	if r.PeopleList != "" {
		l, ok := lists[listKey(r.PeopleList)]
		if !ok {
			return nil, nil, errShape("There's no list called %q for the people", r.PeopleList)
		}
		col := func(name, what string, need bool) (int, error) {
			if strings.TrimSpace(name) == "" {
				if need {
					return -1, errShape("Pick the column of %s with %s", l.name, what)
				}
				return -1, nil
			}
			i := l.col(name)
			if i < 0 {
				return -1, errShape("%s has no column called %q for %s", l.name, name, what)
			}
			return i, nil
		}
		cName, err := col(cmp.Or(r.PeopleName, guessColumn(l.header, "name", "salesperson", "person", "employee")), "each person's name", true)
		if err != nil {
			return nil, nil, err
		}
		cMatch, err := col(cmp.Or(r.PeopleMatch, guessColumn(l.header, "area", "region", "territory", "zone")), "what they take", false)
		if err != nil {
			return nil, nil, err
		}
		cLat, err := col(cmp.Or(r.PeopleLat, guessColumn(l.header, "lat", "latitude")), "where they start", false)
		if err != nil {
			return nil, nil, err
		}
		cLon, err := col(cmp.Or(r.PeopleLon, guessColumn(l.header, "lon", "lng", "long", "longitude")), "where they start", false)
		if err != nil {
			return nil, nil, err
		}
		cStart, err := col(cmp.Or(r.PeopleStart, guessColumn(l.header, "start", "starts", "start_time", "from")), "when they start", false)
		if err != nil {
			return nil, nil, err
		}
		cEnd, err := col(cmp.Or(r.PeopleEnd, guessColumn(l.header, "end", "ends", "end_time", "finish", "until")), "when they finish", false)
		if err != nil {
			return nil, nil, err
		}
		cLimit, err := col(cmp.Or(r.PeopleLimit, guessColumn(l.header, "limit", "most", "max", "max_visits")), "the most they take", false)
		if err != nil {
			return nil, nil, err
		}
		for _, row := range l.rows {
			name := cell(row, cName)
			if name == "" {
				continue
			}
			p := store.SolutionPerson{Name: name, Match: cell(row, cMatch), Start: cell(row, cStart), End: cell(row, cEnd)}
			p.Lat, _ = number(cell(row, cLat))
			p.Lon, _ = number(cell(row, cLon))
			if n, ok := number(cell(row, cLimit)); ok && n > 0 {
				p.Limit = int(n)
			}
			people = append(people, p)
		}
		if len(people) == 0 {
			return nil, nil, errShape("%s has nobody in it", l.name)
		}
	}
	return withDaysOff(r, lists, people)
}

// withDaysOff gives people their days off from the days-off list.
// warnings are for people: names in the days off nobody has.
func withDaysOff(r store.SolutionResult, lists map[string]extraList, people []store.SolutionPerson) (_ []store.SolutionPerson, warnings []string, err error) {
	// A day off names its person by name, or by the value they take rows
	// with, such as their salesperson_id.
	byName := map[string]int{}
	for i, p := range people {
		if m := strings.ToLower(strings.TrimSpace(p.Match)); m != "" && !strings.ContainsAny(m, ",;") {
			byName[m] = i
		}
	}
	for i, p := range people {
		byName[strings.ToLower(strings.TrimSpace(p.Name))] = i
	}
	unknown := map[string]bool{}
	add := func(l extraList, cDate, cWho, cEnd int, tell bool) {
		for _, row := range l.rows {
			from, ok := arch.ParseDate(cell(row, cDate))
			if !ok {
				continue
			}
			to := from
			if e, ok := arch.ParseDate(cell(row, cEnd)); ok && !e.Before(from) && e.Sub(from) < 62*24*time.Hour {
				to = e
			}
			var dates []string
			for d := from; !d.After(to); d = d.AddDate(0, 0, 1) {
				dates = append(dates, d.Format(time.DateOnly))
			}
			who := cell(row, cWho)
			if who == "" {
				for i := range people {
					people[i].Off = append(people[i].Off, dates...)
				}
				continue
			}
			i, ok := byName[strings.ToLower(who)]
			if !ok {
				// The company's days off name people of every plan; one
				// not in this plan is no news.
				if tell {
					unknown[who] = true
				}
				continue
			}
			people[i].Off = append(people[i].Off, dates...)
		}
	}
	if r.DaysOffList != "" {
		l, ok := lists[listKey(r.DaysOffList)]
		if !ok {
			return nil, nil, errShape("There's no list called %q for the days off", r.DaysOffList)
		}
		cDate := l.col(cmp.Or(r.DaysOffDate, guessColumn(l.header, "date", "day_off", "start_date", "from", "leave_date")))
		if cDate < 0 {
			return nil, nil, errShape("Pick the column of %s with each day off's date", l.name)
		}
		cWho := l.col(cmp.Or(r.DaysOffPerson, guessColumn(l.header, "person", "name", "salesperson", "employee", "who")))
		cEnd := l.col(cmp.Or(r.DaysOffEnd, guessColumn(l.header, "end", "end_date", "to", "until", "last_day")))
		if r.DaysOffPerson != "" && cWho < 0 {
			return nil, nil, errShape("%s has no column called %q", l.name, r.DaysOffPerson)
		}
		add(l, cDate, cWho, cEnd, true)
	}
	if l, ok := lists[listKey(companyDaysOffName)]; ok && !r.IgnoreCompanyDaysOff {
		add(l, 1, 0, 2, false)
	}
	for who := range unknown {
		warnings = append(warnings, fmt.Sprintf("%s has days off but isn't among the people", who))
	}
	slices.Sort(warnings)
	return people, warnings, nil
}

// peopleFromRows are the people a plan or an assignment takes from its
// own rows: one for each value of the match column, in the order they
// first come, named by the name column when there is one. Where and when
// their day starts and ends come from the rows' columns for them, when
// set.
func (sh *shape) peopleFromRows(rows []held) []store.SolutionPerson {
	type found struct{ p store.SolutionPerson }
	var order []string
	byValue := map[string]*found{}
	for _, h := range rows {
		v := strings.TrimSpace(cell(h.row, sh.match))
		if v == "" {
			continue
		}
		key := strings.ToLower(v)
		f, ok := byValue[key]
		if !ok {
			f = &found{p: store.SolutionPerson{Match: v}}
			byValue[key] = f
			order = append(order, key)
		}
		f.p.Name = cmp.Or(f.p.Name, strings.TrimSpace(cell(h.row, sh.peopleName)))
		f.p.Start = cmp.Or(f.p.Start, strings.TrimSpace(cell(h.row, sh.peopleStart)))
		f.p.End = cmp.Or(f.p.End, strings.TrimSpace(cell(h.row, sh.peopleEnd)))
		if f.p.Lat == 0 && f.p.Lon == 0 {
			lat, okLat := number(cell(h.row, sh.peopleLat))
			lon, okLon := number(cell(h.row, sh.peopleLon))
			if okLat && okLon && onEarth(lat, lon) {
				f.p.Lat, f.p.Lon = lat, lon
			}
		}
	}
	people := make([]store.SolutionPerson, 0, len(order))
	names := map[string]int{}
	for _, key := range order {
		f := byValue[key]
		f.p.Name = cmp.Or(f.p.Name, f.p.Match)
		names[strings.ToLower(f.p.Name)]++
		people = append(people, f.p)
	}
	// Two people with the same name, such as two Budis, keep their value
	// beside it so the plan tells them apart.
	for i, p := range people {
		if names[strings.ToLower(p.Name)] > 1 && !strings.EqualFold(p.Name, p.Match) {
			people[i].Name = fmt.Sprintf("%s (%s)", p.Name, p.Match)
		}
	}
	return people
}

// middleOf is the middle of the places of the rows p may take, and
// whether any of them has a place.
func (sh *shape) middleOf(p store.SolutionPerson, rows []held) (lat, lon float64, ok bool) {
	n := 0
	for _, h := range rows {
		if !sh.takes(p, h.row) {
			continue
		}
		la, okLa := number(cell(h.row, sh.lat))
		lo, okLo := number(cell(h.row, sh.lon))
		if okLa && okLo && onEarth(la, lo) {
			lat, lon, n = lat+la, lon+lo, n+1
		}
	}
	if n == 0 {
		return 0, 0, false
	}
	return lat / float64(n), lon / float64(n), true
}

// guessColumn is the first of header named like one of names, or "".
func guessColumn(header []string, names ...string) string {
	for _, n := range names {
		for _, h := range header {
			if normal(h) == normal(n) {
				return h
			}
		}
	}
	return ""
}

// offSet is a person's days off as dates.
func offSet(p store.SolutionPerson) map[string]bool {
	out := map[string]bool{}
	for _, d := range p.Off {
		if t, ok := arch.ParseDate(d); ok {
			out[t.Format(time.DateOnly)] = true
		}
	}
	return out
}

// takes says whether person p may take row: they match it, when the plan
// matches people by a column.
func (sh *shape) takes(p store.SolutionPerson, row []string) bool {
	m := strings.TrimSpace(p.Match)
	if sh.match < 0 || m == "" {
		return true
	}
	// A person can match several values, such as "north, east".
	v := strings.TrimSpace(cell(row, sh.match))
	for _, part := range strings.FieldsFunc(m, func(r rune) bool { return r == ',' || r == ';' }) {
		if strings.EqualFold(strings.TrimSpace(part), v) {
			return true
		}
	}
	return false
}

// mustOf says whether a row must go in.
func (sh *shape) mustOf(row []string) bool { return sh.must >= 0 && yes(cell(row, sh.must)) }

// capped says whether a row counts toward the plan's cap a day.
func (sh *shape) capped(row []string) bool {
	return sh.cap >= 0 && sh.r.CapPerDay > 0 && strings.EqualFold(cell(row, sh.cap), strings.TrimSpace(sh.r.CapValue))
}

// planShares is what the plan notes say for each person.
type planShare struct {
	Name     string  `json:"name"`
	Rows     int     `json:"rows"`
	DaysOff  int     `json:"days_off,omitempty"`
	Km       float64 `json:"km,omitempty"`
	WorkDays int     `json:"work_days"`
	// Lat and Lon are where a plan by place starts their day.
	Lat float64 `json:"lat,omitempty"`
	Lon float64 `json:"lon,omitempty"`
}

// planRoute is one person's day in the notes of a plan by place.
type planRoute struct {
	Person string  `json:"person"`
	Day    string  `json:"day"`
	Stops  int     `json:"stops"`
	Km     float64 `json:"km"`
	Back   string  `json:"back"`
}

// plan spreads the best rows over each person's working days.
func (sh *shape) planRows(rows []held) (shaped, error) {
	slices.SortStableFunc(rows, func(a, b held) int {
		if ma, mb := sh.mustOf(a.row), sh.mustOf(b.row); ma != mb {
			if ma {
				return -1
			}
			return 1
		}
		return sh.better(a, b)
	})
	days := planDays(sh.r)
	if sh.r.Route {
		return sh.planByPlace(rows, days)
	}
	type slot struct{ rows, capped int }
	people := sh.people
	load := make([][]slot, len(people))
	total := make([]int, len(people))
	off := make([]map[string]bool, len(people))
	for i, p := range people {
		load[i] = make([]slot, len(days))
		off[i] = offSet(p)
	}
	// A person's limit is the most they take over the whole plan, as it
	// was before plans could read people from a list; the day's limit is
	// the plan's.
	full := func(i int) bool { return people[i].Limit > 0 && total[i] >= people[i].Limit }
	type placed struct {
		person, day int
		h           held
	}
	var out []placed
	left := 0
	for _, h := range rows {
		capped := sh.capped(h.row)
		best, bestDay := -1, -1
		for i, p := range people {
			if !sh.takes(p, h.row) || full(i) || (best >= 0 && total[i] >= total[best]) {
				continue
			}
			for d, day := range days {
				s := load[i][d]
				if off[i][day] || s.rows >= sh.r.PerDay || (capped && s.capped >= sh.r.CapPerDay) {
					continue
				}
				best, bestDay = i, d
				break
			}
		}
		if best < 0 {
			left++
			continue
		}
		load[best][bestDay].rows++
		if capped {
			load[best][bestDay].capped++
		}
		total[best]++
		out = append(out, placed{best, bestDay, h})
	}
	slices.SortStableFunc(out, func(a, b placed) int { return cmp.Or(cmp.Compare(a.person, b.person), cmp.Compare(a.day, b.day)) })
	var res [][]string
	stop := 0
	for i, x := range out {
		if i == 0 || out[i-1].person != x.person || out[i-1].day != x.day {
			stop = 0
		}
		stop++
		res = append(res, append([]string{people[x.person].Name, days[x.day], strconv.Itoa(stop)}, x.h.cells...))
	}
	notes := sh.planNotes(days, left, func(i int) planShare { return planShare{Rows: total[i]} })
	return shaped{header: append(append([]string{colPerson, colDay, colStop}, sh.keptHeader()...), sh.offerHeader...), rows: sliceRows(res), key: sh.keptKey(3), notes: notes}, nil
}

// planNotes are what a plan found besides its rows.
func (sh *shape) planNotes(days []string, left int, share func(i int) planShare) map[string]any {
	var shares []planShare
	for i, p := range sh.people {
		s := share(i)
		s.Name = p.Name
		off := offSet(p)
		for _, d := range days {
			if off[d] {
				s.DaysOff++
			} else {
				s.WorkDays++
			}
		}
		shares = append(shares, s)
	}
	notes := map[string]any{"left_out": left, "people": shares, "days": days}
	if len(sh.warnings) > 0 {
		notes["warnings"] = sh.warnings
	}
	return notes
}

// planByPlace plans each person's days as the shortest drives that keep
// their hours and each row's opening times.
func (sh *shape) planByPlace(rows []held, days []string) (shaped, error) {
	if len(days) > visit.MaxDays {
		return shaped{}, errShape("A plan by place covers up to %d days", visit.MaxDays)
	}
	req := visit.Request{Days: len(days), SpeedKmh: sh.r.SpeedKmh, RoadFactor: sh.r.RoadFactor}
	if sh.r.CapPerDay > 0 && sh.cap >= 0 {
		req.KindMax = map[string]int{"cap": sh.r.CapPerDay}
	}
	for i, p := range sh.people {
		if !onEarth(p.Lat, p.Lon) {
			// Without a place to start, the day starts in the middle of
			// the rows they may take.
			lat, lon, ok := sh.middleOf(p, rows)
			if !ok {
				return shaped{}, errShape("%s needs a place to start the day: give their latitude and longitude", p.Name)
			}
			sh.people[i].Lat, sh.people[i].Lon = lat, lon
			p = sh.people[i]
		}
		sp := visit.Salesperson{ID: strconv.Itoa(i), Name: p.Name, Lat: p.Lat, Lon: p.Lon, MaxVisits: sh.r.PerDay}
		if p.Start != "" || p.End != "" {
			sp.Start, sp.End = minuteOf(cmp.Or(p.Start, "08:00")), minuteOf(cmp.Or(p.End, "17:00"))
			if sp.Start < 0 || sp.End < 0 || sp.End <= sp.Start {
				return shaped{}, errShape("%s works from %q to %q; give times like 08:00 and 17:00", p.Name, p.Start, p.End)
			}
		}
		off := offSet(p)
		for d, day := range days {
			if off[day] {
				sp.Off = append(sp.Off, d+1)
			}
		}
		req.Salespeople = append(req.Salespeople, sp)
	}
	byID := map[string]held{}
	left, noPlace := 0, 0
	for i, h := range rows {
		lat, okLat := number(cell(h.row, sh.lat))
		lon, okLon := number(cell(h.row, sh.lon))
		if !okLat || !okLon || !onEarth(lat, lon) {
			noPlace++
			continue
		}
		if len(req.Stops) >= visit.MaxStops {
			left++
			continue
		}
		st := visit.Stop{ID: strconv.Itoa(i), Lat: lat, Lon: lon, Minutes: cmp.Or(sh.r.Minutes, 30), Must: sh.mustOf(h.row), Priority: 1}
		if h.isN && h.n > 0 && !sh.r.Ascending {
			st.Priority = h.n
		} else if sh.by >= 0 {
			// Lowest first, or no number: earlier rows count for more.
			st.Priority = float64(len(rows) - i)
		}
		if n, ok := number(cell(h.row, sh.minutes)); ok && n > 0 && n <= 24*60 {
			st.Minutes = int(n)
		}
		if o, c := minuteOf(cell(h.row, sh.opens)), minuteOf(cell(h.row, sh.closes)); o >= 0 || c >= 0 {
			st.Open, st.Close = max(o, 0), c
			if c < 0 {
				st.Close = 24 * 60
			}
			if st.Close < st.Open {
				st.Open, st.Close = 0, 0
			}
		}
		if sh.capped(h.row) {
			st.Kind = "cap"
		}
		if sh.match >= 0 {
			for j, p := range sh.people {
				if sh.takes(p, h.row) {
					st.Salespeople = append(st.Salespeople, strconv.Itoa(j))
				}
			}
			if len(st.Salespeople) == 0 {
				left++
				continue
			}
		}
		byID[st.ID] = h
		req.Stops = append(req.Stops, st)
	}
	if len(req.Stops) == 0 {
		return shaped{}, errShape("No row has a place: check the latitude and longitude columns")
	}
	pl, err := visit.Make(req)
	if errors.Is(err, visit.ErrBad) {
		return shaped{}, errShape("%s", strings.TrimPrefix(err.Error(), visit.ErrBad.Error()+": "))
	}
	if err != nil {
		return shaped{}, err
	}
	slices.SortStableFunc(pl.Routes, func(a, b visit.Route) int {
		ia, _ := strconv.Atoi(a.Salesperson)
		ib, _ := strconv.Atoi(b.Salesperson)
		return cmp.Or(cmp.Compare(ia, ib), cmp.Compare(a.Day, b.Day))
	})
	rowsOf := make([]int, len(sh.people))
	kmOf := make([]float64, len(sh.people))
	var res [][]string
	var routes []planRoute
	over, km := 0, 0.0
	for _, rt := range pl.Routes {
		pi, _ := strconv.Atoi(rt.Salesperson)
		name, day := sh.people[pi].Name, days[rt.Day-1]
		visits := rt.Visits
		// A person's limit counts over the whole plan: their later days
		// give up what goes past it.
		if l := sh.people[pi].Limit; l > 0 && rowsOf[pi]+len(visits) > l {
			over += rowsOf[pi] + len(visits) - l
			visits = visits[:max(l-rowsOf[pi], 0)]
		}
		if len(visits) == 0 {
			continue
		}
		rtKm := rt.Km
		if len(visits) < len(rt.Visits) {
			rtKm = 0
			for _, v := range visits {
				rtKm += v.Km
			}
		}
		for n, v := range visits {
			h := byID[v.Stop]
			res = append(res, append([]string{name, day, strconv.Itoa(n + 1), clockOf(v.Arrive), clockOf(v.Leave), strconv.FormatFloat(v.Km, 'f', 1, 64)}, h.cells...))
		}
		rowsOf[pi] += len(visits)
		kmOf[pi] += rtKm
		km += rtKm
		back := rt.End
		if len(visits) < len(rt.Visits) {
			back = visits[len(visits)-1].Leave
		}
		routes = append(routes, planRoute{Person: name, Day: day, Stops: len(visits), Km: math.Round(rtKm*10) / 10, Back: clockOf(back)})
	}
	notes := sh.planNotes(days, left+over+len(pl.Unplanned), func(i int) planShare {
		p := sh.people[i]
		return planShare{Rows: rowsOf[i], Km: math.Round(kmOf[i]*10) / 10, Lat: p.Lat, Lon: p.Lon}
	})
	notes["no_place"], notes["km"], notes["routes"] = noPlace, math.Round(km*10)/10, routes
	header := append([]string{colPerson, colDay, colStop, colArrive, colLeave, colKm}, sh.keptHeader()...)
	header = append(header, sh.offerHeader...)
	return shaped{header: header, rows: sliceRows(res), key: sh.keptKey(6), notes: notes}, nil
}

// clockOf writes minutes after midnight as HH:MM.
func clockOf(m int) string { return fmt.Sprintf("%02d:%02d", m/60, m%60) }
