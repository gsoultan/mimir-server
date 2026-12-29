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
	"encoding/csv"
	"errors"
	"fmt"
	"io"
	"math"
	"math/rand/v2"
	"os"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
)

// A solution's result takes one of a few shapes, made from every row
// with all its answers: the rows themselves, ranked, summed up, only the
// ones to look at, given out to people, planned over days, the best
// items for each id, a timeline for each id, or sorted into groups.

// Result column names the shapes add.
const (
	colRank     = "Rank"
	colAlert    = "Why"
	colAssigned = "Assigned to"
	colPerson   = "Person"
	colDay      = "Day"
	colStop     = "Stop"
	colGroup    = "Group"
	colAllRows  = "All rows"
)

// Limits on what a shape asks for.
const (
	maxShapeRows     = 2_000_000 // rows a shape that sorts or groups holds
	maxTimeline      = 52        // periods a timeline looks ahead
	maxGroups        = 12
	maxShapePlanDays = 60
	maxPlanPerDay    = 200
	maxPeople        = 500
	maxShapeTop      = 1_000_000
)

// shapeOf names the shapes for people.
var shapeNames = map[string]string{
	store.ShapeTable: "table", store.ShapeRanked: "ranked list", store.ShapeSummary: "summary",
	store.ShapeAlerts: "alerts", store.ShapeAssign: "assignment", store.ShapePlan: "plan",
	store.ShapeRecommend: "recommendations", store.ShapeTimeline: "timeline", store.ShapeGroups: "groups",
}

// shaped is a result made: its header, its rows, the index of its id
// column (-1 for none) and what it found besides, for people.
type shaped struct {
	header []string
	rows   rowSource
	key    int
	notes  any
}

// shape is a solution's result settings made ready for a plan's columns.
type shape struct {
	r    store.SolutionResult
	plan solutionPlan
	// The columns it reads, as indexes into plan.columns; -1 for unset.
	key, main, by, groupBy, match, item, date, value int
	// The rows' columns with the name of each key and each item.
	keyName, itemName int
	// A plan's columns: must go in, place, minutes, opening times, cap.
	must, lat, lon, minutes, opens, closes, cap int
	keep                                        []int
	// people take an assignment's or a plan's rows: typed and from a
	// list; warnings say what of their lists didn't fit.
	people   []store.SolutionPerson
	warnings []string
	// peopleName is the rows' column with each person's name, and lists
	// the extra lists, when the people come from the rows themselves.
	peopleName int
	// peopleLat, peopleLon, peopleStart and peopleEnd are the rows'
	// columns with where and when each person's day starts and ends.
	peopleLat, peopleLon, peopleStart, peopleEnd int
	lists                                        map[string]extraList
	using                                        []int
	sums                                         []shapeSum
	rules                                        []shapeRule
	// expand, for a timeline, makes the rows to ask about from the list's.
	expand  func(rows [][]string) ([][]string, error)
	periods []string
	// similar, when set, recommends from what similar ids have.
	similar *fromSimilar
	// offerHeader names the columns a plan adds with what to offer at
	// each visit, when it recommends too.
	offerHeader []string
}

type shapeSum struct {
	name, how string
	col       int // -1 for count
}

type shapeRule struct {
	store.SolutionRule
	col int
	num float64
	isN bool
}

// errShape is a result setting that doesn't fit, for people.
func errShape(format string, args ...any) error { return fmt.Errorf(format, args...) }

// newShape checks r against a plan's columns and makes it ready.
func newShape(r store.SolutionResult, plan solutionPlan, lists map[string]extraList) (*shape, error) {
	r.Shape = cmp.Or(r.Shape, store.ShapeTable)
	if _, ok := shapeNames[r.Shape]; !ok {
		return nil, errShape("%q isn't a shape a result can take", r.Shape)
	}
	sh := &shape{r: r, plan: plan, key: -1, main: -1, by: -1, groupBy: -1, match: -1, item: -1, date: -1, value: -1, keyName: -1, itemName: -1,
		must: -1, lat: -1, lon: -1, minutes: -1, opens: -1, closes: -1, cap: -1, peopleName: -1, peopleLat: -1, peopleLon: -1, peopleStart: -1, peopleEnd: -1}
	cols := plan.columns
	find := func(name, what string, need bool) (int, error) {
		name = strings.TrimSpace(name)
		if name == "" {
			if need {
				return -1, errShape("Pick the column %s", what)
			}
			return -1, nil
		}
		for i, c := range cols {
			if strings.EqualFold(c, name) {
				return i, nil
			}
		}
		return -1, errShape("There's no column called %q for %s. Pick one of the list's columns or answers", name, what)
	}
	var err error
	if sh.key, err = find(r.Key, "with each row's id", false); err != nil {
		return nil, err
	}
	if sh.main, err = find(cmp.Or(r.Main, plan.main), "that is the answer", false); err != nil {
		return nil, err
	}
	if sh.keyName, err = find(r.KeyName, "with each id's name", false); err != nil {
		return nil, err
	}
	for _, k := range r.Keep {
		i, err := find(k, "the columns to keep", true)
		if err != nil {
			return nil, err
		}
		if !slices.Contains(sh.keep, i) {
			sh.keep = append(sh.keep, i)
		}
	}
	if len(sh.keep) > 0 {
		for _, i := range []int{sh.main, sh.key, sh.keyName} {
			if i >= 0 && !slices.Contains(sh.keep, i) {
				sh.keep = append(sh.keep, i)
			}
		}
		slices.Sort(sh.keep)
	} else {
		for i := range cols {
			sh.keep = append(sh.keep, i)
		}
	}
	if r.Top < 0 || r.Top > maxShapeTop {
		return nil, errShape("Keep between 1 and %d rows, or 0 for all", maxShapeTop)
	}
	switch r.Shape {
	case store.ShapeRanked:
		if sh.by, err = find(r.By, "to rank by", true); err != nil {
			return nil, err
		}
		if sh.groupBy, err = find(r.GroupBy, "to rank within", false); err != nil {
			return nil, err
		}
	case store.ShapeSummary:
		if sh.groupBy, err = find(r.GroupBy, "to sum up by", false); err != nil {
			return nil, err
		}
		if len(r.Sums) == 0 {
			r.Sums = []store.SolutionSum{{Name: "Rows", How: "count"}}
		}
		names := map[string]bool{}
		for _, s := range r.Sums {
			ss := shapeSum{name: strings.TrimSpace(s.Name), how: s.How, col: -1}
			if !slices.Contains([]string{"count", "sum", "avg", "min", "max"}, s.How) {
				return nil, errShape("A sum adds up, averages, counts, or takes the lowest or highest; %q isn't one of those", s.How)
			}
			if s.How != "count" {
				if ss.col, err = find(s.Column, "to sum up", true); err != nil {
					return nil, err
				}
			}
			if ss.name == "" {
				ss.name = sumName(s.How, s.Column)
			}
			if names[strings.ToLower(ss.name)] {
				return nil, errShape("Two sums are called %q; give each its own name", ss.name)
			}
			names[strings.ToLower(ss.name)] = true
			sh.sums = append(sh.sums, ss)
		}
	case store.ShapeAlerts:
		if len(r.Rules) == 0 {
			return nil, errShape("Add a rule that says which rows to flag")
		}
		if sh.by, err = find(r.By, "to sort by", false); err != nil {
			return nil, err
		}
		for _, ru := range r.Rules {
			sr := shapeRule{SolutionRule: ru}
			if sr.col, err = find(ru.Column, "a rule looks at", true); err != nil {
				return nil, err
			}
			if !slices.Contains([]string{"over", "under", "equal", "not"}, ru.Op) {
				return nil, errShape("A rule checks over, under, equal or not equal; %q isn't one of those", ru.Op)
			}
			if strings.TrimSpace(ru.Label) == "" {
				return nil, errShape("Say why each rule flags a row")
			}
			if ru.Op == "over" || ru.Op == "under" {
				n, ok := ruleNumber(ru.Value)
				if !ok {
					return nil, errShape("%q needs a number to compare with", ru.Label)
				}
				sr.num, sr.isN = n, true
			}
			sh.rules = append(sh.rules, sr)
		}
	case store.ShapeAssign, store.ShapePlan:
		if r.PeopleFromRows {
			// The people are read from the rows when they come.
			if sh.match, err = find(r.MatchColumn, "that says whose each row is, such as salesperson_id", true); err != nil {
				return nil, err
			}
			for _, c := range []struct {
				at   *int
				name string
				what string
			}{
				{&sh.peopleName, r.PeopleName, "with each person's name"},
				{&sh.peopleLat, r.PeopleLat, "with where each person starts the day"},
				{&sh.peopleLon, r.PeopleLon, "with where each person starts the day"},
				{&sh.peopleStart, r.PeopleStart, "with when each person starts"},
				{&sh.peopleEnd, r.PeopleEnd, "with when each person finishes"},
			} {
				if *c.at, err = find(c.name, c.what, false); err != nil {
					return nil, err
				}
			}
			sh.lists = lists
		} else {
			if sh.people, sh.warnings, err = peopleOf(r, lists); err != nil {
				return nil, err
			}
			if err := checkPeople(sh.people); err != nil {
				return nil, err
			}
			if sh.match, err = find(r.MatchColumn, "to match people by", false); err != nil {
				return nil, err
			}
		}
		if sh.by, err = find(r.By, "to put first", false); err != nil {
			return nil, err
		}
		if r.Shape == store.ShapePlan && strings.TrimSpace(r.FromList) != "" {
			// Each visit offers what similar ones have, and what it
			// reorders: one visit for each id.
			if sh.key < 0 {
				return nil, errShape("Pick the id column: each id gets one visit with what to offer")
			}
			r.Top = cmp.Or(r.Top, 3)
			if sh.similar, err = newFromSimilar(r, cols, sh.key, lists, find); err != nil {
				return nil, err
			}
			if sh.similar.reorderItem >= 0 {
				sh.offerHeader = append(sh.offerHeader, colReorderOffer)
			}
			sh.offerHeader = append(sh.offerHeader, colTryOffer)
		}
		if r.Shape == store.ShapePlan {
			r.Days, r.PerDay = cmp.Or(r.Days, 5), cmp.Or(r.PerDay, 8)
			if r.Days < 1 || r.Days > maxShapePlanDays {
				return nil, errShape("Plan between 1 and %d days", maxShapePlanDays)
			}
			if r.PerDay < 1 || r.PerDay > maxPlanPerDay {
				return nil, errShape("Plan between 1 and %d rows a day for each person", maxPlanPerDay)
			}
			for _, d := range r.Weekdays {
				if d < 0 || d > 6 {
					return nil, errShape("Weekdays go from 0 (Sunday) to 6 (Saturday)")
				}
			}
			if r.Start != "" {
				if _, err := time.Parse(time.DateOnly, r.Start); err != nil {
					return nil, errShape("Give the start date as YYYY-MM-DD")
				}
			}
			if sh.must, err = find(r.Must, "of rows that must go in", false); err != nil {
				return nil, err
			}
			if sh.cap, err = find(r.CapColumn, "to limit a day", false); err != nil {
				return nil, err
			}
			if sh.cap >= 0 && (r.CapPerDay < 1 || strings.TrimSpace(r.CapValue) == "") {
				return nil, errShape("Say which value of %s to limit, and to how many a day", r.CapColumn)
			}
			if r.Route {
				if sh.lat, err = find(r.Lat, "with each row's latitude", true); err != nil {
					return nil, err
				}
				if sh.lon, err = find(r.Lon, "with each row's longitude", true); err != nil {
					return nil, err
				}
				// A route's places stay in its rows, so it can be drawn.
				for _, i := range []int{sh.lat, sh.lon} {
					if !slices.Contains(sh.keep, i) {
						sh.keep = append(sh.keep, i)
					}
				}
				slices.Sort(sh.keep)
				if sh.minutes, err = find(r.MinutesColumn, "with each row's minutes", false); err != nil {
					return nil, err
				}
				if sh.opens, err = find(r.Opens, "with when a row can start", false); err != nil {
					return nil, err
				}
				if sh.closes, err = find(r.Closes, "with when a row must start by", false); err != nil {
					return nil, err
				}
				if r.Minutes < 0 || r.Minutes > 24*60 {
					return nil, errShape("Each row takes between 0 and %d minutes", 24*60)
				}
				if r.SpeedKmh < 0 || r.SpeedKmh > 200 || (r.RoadFactor != 0 && (r.RoadFactor < 1 || r.RoadFactor > 3)) {
					return nil, errShape("Use a speed up to 200 km/h and roads 1 to 3 times the straight line")
				}
			}
		}
	case store.ShapeRecommend:
		if sh.key < 0 {
			return nil, errShape("Pick the id column: recommendations are for each id")
		}
		r.Top = cmp.Or(r.Top, 3)
		if strings.TrimSpace(r.FromList) != "" {
			if sh.similar, err = newFromSimilar(r, cols, sh.key, lists, find); err != nil {
				return nil, err
			}
			break
		}
		if sh.item, err = find(r.Item, "with what to recommend", true); err != nil {
			return nil, err
		}
		if sh.by, err = find(r.By, "to pick the best by", true); err != nil {
			return nil, err
		}
		if sh.itemName, err = find(r.ItemName, "with each item's name", false); err != nil {
			return nil, err
		}
	case store.ShapeTimeline:
		if sh.key < 0 {
			return nil, errShape("Pick the id column: a timeline is for each id")
		}
		if sh.key >= len(plan.header) {
			return nil, errShape("The id column must be one of the list's own columns")
		}
		if sh.date, err = find(r.Date, "with each row's date", true); err != nil {
			return nil, err
		}
		if sh.date >= len(plan.header) {
			return nil, errShape("The date column must be one of the list's own columns")
		}
		if sh.value, err = find(cmp.Or(r.Value, cols[max(sh.main, 0)]), "to show over time", true); err != nil {
			return nil, err
		}
		r.Every, r.Ahead = cmp.Or(r.Every, "week"), cmp.Or(r.Ahead, 4)
		if !slices.Contains([]string{"day", "week", "month", "quarter", "semester", "year"}, r.Every) {
			return nil, errShape("A timeline goes by day, week, month, quarter, half year or year")
		}
		if r.Ahead < 1 || r.Ahead > maxTimeline {
			return nil, errShape("Look between 1 and %d periods ahead", maxTimeline)
		}
		sh.periods = periodsAhead(time.Now().UTC(), r.Every, r.Ahead)
		sh.expand = sh.expandTimeline
	case store.ShapeGroups:
		r.Count = cmp.Or(r.Count, 3)
		if r.Count < 2 || r.Count > maxGroups {
			return nil, errShape("Make between 2 and %d groups", maxGroups)
		}
		if len(r.Using) == 0 {
			return nil, errShape("Pick the numbers that sort rows into groups")
		}
		for _, u := range r.Using {
			i, err := find(u, "to group by", true)
			if err != nil {
				return nil, err
			}
			if !slices.Contains(sh.using, i) {
				sh.using = append(sh.using, i)
			}
		}
	}
	sh.r = r
	return sh, nil
}

// sumName names a sum for people: "Total amount", "Rows".
func sumName(how, col string) string {
	switch how {
	case "sum":
		return "Total " + col
	case "avg":
		return "Average " + col
	case "min":
		return "Lowest " + col
	case "max":
		return "Highest " + col
	}
	return "Rows"
}

// periodsAhead are the dates of ahead periods of every after from.
func periodsAhead(from time.Time, every string, ahead int) []string {
	out := make([]string, ahead)
	d := time.Date(from.Year(), from.Month(), from.Day(), 0, 0, 0, 0, time.UTC)
	for i := range ahead {
		switch every {
		case "day":
			d = d.AddDate(0, 0, 1)
		case "week":
			d = d.AddDate(0, 0, 7)
		case "quarter":
			d = d.AddDate(0, 3, 0)
		case "semester":
			d = d.AddDate(0, 6, 0)
		case "year":
			d = d.AddDate(1, 0, 0)
		default:
			d = d.AddDate(0, 1, 0)
		}
		out[i] = d.Format(time.DateOnly)
	}
	return out
}

// expandTimeline makes, from each id's latest row, one row for each
// period ahead with its date set to the period's.
func (sh *shape) expandTimeline(rows [][]string) ([][]string, error) {
	if len(rows) > maxShapeRows {
		return nil, errShape("A timeline reads up to %d rows", maxShapeRows)
	}
	type latest struct {
		row []string
		at  time.Time
	}
	var order []string
	last := map[string]latest{}
	for _, row := range rows {
		id := cell(row, sh.key)
		if id == "" {
			continue
		}
		at, _ := arch.ParseDate(cell(row, sh.date))
		l, ok := last[id]
		if !ok {
			order = append(order, id)
		}
		if !ok || !at.Before(l.at) {
			last[id] = latest{row: row, at: at}
		}
	}
	if len(order) == 0 {
		return nil, errShape("No row has an id in %s", sh.plan.columns[sh.key])
	}
	out := make([][]string, 0, len(order)*len(sh.periods))
	for _, id := range order {
		for _, p := range sh.periods {
			row := slices.Clone(last[id].row)
			for len(row) <= sh.date {
				row = append(row, "")
			}
			row[sh.date] = p
			out = append(out, row)
		}
	}
	return out, nil
}

// number reads a cell as a number: "1,200", "45%" and "$3.5" read too.
func number(v string) (float64, bool) {
	v = strings.TrimSpace(v)
	if v == "" {
		return 0, false
	}
	if n, err := strconv.ParseFloat(v, 64); err == nil && !math.IsNaN(n) && !math.IsInf(n, 0) {
		return n, true
	}
	return ruleNumber(strings.NewReplacer(",", "", "$", "", "€", "", "£", "", "Rp", "").Replace(v))
}

// project returns the kept cells of row.
func (sh *shape) project(row []string) []string {
	out := make([]string, len(sh.keep))
	for i, c := range sh.keep {
		out[i] = cell(row, c)
		if c < len(row) {
			out[i] = row[c]
		}
	}
	return out
}

// keptHeader is the kept columns' names.
func (sh *shape) keptHeader() []string {
	out := make([]string, len(sh.keep))
	for i, c := range sh.keep {
		out[i] = sh.plan.columns[c]
	}
	return out
}

// keptKey is where the id column is among the kept, or -1.
func (sh *shape) keptKey(offset int) int {
	if i := slices.Index(sh.keep, sh.key); i >= 0 && sh.key >= 0 {
		return i + offset
	}
	return -1
}

// applyFile shapes the rows of an "all" file.
func (sh *shape) applyFile(path string) (shaped, error) {
	f, err := os.Open(path)
	if err != nil {
		return shaped{}, errors.New("The results couldn't be read.")
	}
	cr := csv.NewReader(f)
	cr.FieldsPerRecord, cr.LazyQuotes, cr.ReuseRecord = -1, true, false
	if _, err := cr.Read(); err != nil {
		f.Close()
		return shaped{}, errors.New("The results couldn't be read.")
	}
	next := csvRows(cr)
	out, err := sh.apply(next)
	if err != nil {
		f.Close()
		return shaped{}, err
	}
	// The rows read the file as they are written out; close it after.
	rows := out.rows
	out.rows = func() ([]string, error) {
		row, err := rows()
		if err != nil {
			f.Close()
		}
		return row, err
	}
	return out, nil
}

// apply shapes rows, each with all its answers.
func (sh *shape) apply(next rowSource) (shaped, error) {
	switch sh.r.Shape {
	case store.ShapeRanked:
		return sh.ranked(next)
	case store.ShapeSummary:
		return sh.summary(next)
	case store.ShapeAlerts:
		return sh.alerts(next)
	case store.ShapeAssign, store.ShapePlan:
		return sh.assign(next)
	case store.ShapeRecommend:
		if sh.similar != nil {
			return sh.recommendSimilar(next)
		}
		return sh.recommend(next)
	case store.ShapeTimeline:
		return sh.timeline(next)
	case store.ShapeGroups:
		return sh.groups(next)
	}
	return shaped{header: sh.keptHeader(), key: sh.keptKey(0), rows: func() ([]string, error) {
		row, err := next()
		if err != nil {
			return nil, err
		}
		return sh.project(row), nil
	}}, nil
}

// held is a row kept to sort: its kept cells and what it sorts by.
type held struct {
	cells []string
	row   []string
	n     float64
	isN   bool
	group string
}

// hold reads every row, up to maxShapeRows.
func (sh *shape) hold(next rowSource, what string) ([]held, error) {
	var out []held
	for {
		row, err := next()
		if err != nil {
			if errors.Is(err, io.EOF) {
				return out, nil
			}
			return nil, err
		}
		if len(out) >= maxShapeRows {
			return nil, errShape("A %s holds up to %d rows; use a table, a summary or alerts for more", what, maxShapeRows)
		}
		h := held{cells: sh.project(row), row: row, group: cell(row, sh.groupBy)}
		if sh.by >= 0 {
			h.n, h.isN = number(cell(row, sh.by))
		}
		out = append(out, h)
	}
}

// better sorts held rows best first: numbers before blanks, highest first
// unless ascending; ties keep the list's order.
func (sh *shape) better(a, b held) int {
	if a.isN != b.isN {
		if a.isN {
			return -1
		}
		return 1
	}
	if !a.isN {
		return 0
	}
	if sh.r.Ascending {
		return cmp.Compare(a.n, b.n)
	}
	return cmp.Compare(b.n, a.n)
}

func (sh *shape) ranked(next rowSource) (shaped, error) {
	rows, err := sh.hold(next, "ranked list")
	if err != nil {
		return shaped{}, err
	}
	slices.SortStableFunc(rows, sh.better)
	// Groups go in the order of their best row.
	first := map[string]int{}
	for i, h := range rows {
		if _, ok := first[h.group]; !ok {
			first[h.group] = i
		}
	}
	slices.SortStableFunc(rows, func(a, b held) int { return cmp.Compare(first[a.group], first[b.group]) })
	var out [][]string
	rank, group := 0, ""
	for i, h := range rows {
		if i == 0 || h.group != group {
			rank, group = 0, h.group
		}
		rank++
		if sh.r.Top > 0 && rank > sh.r.Top {
			continue
		}
		out = append(out, append([]string{strconv.Itoa(rank)}, h.cells...))
	}
	return shaped{header: append([]string{colRank}, sh.keptHeader()...), rows: sliceRows(out), key: sh.keptKey(1)}, nil
}

// sums is one group's running sums.
type sums struct {
	count []int64
	total []float64
	low   []float64
	high  []float64
}

func (sh *shape) summary(next rowSource) (shaped, error) {
	var order []string
	groups := map[string]*sums{}
	for {
		row, err := next()
		if err != nil {
			if errors.Is(err, io.EOF) {
				break
			}
			return shaped{}, err
		}
		g := colAllRows
		if sh.groupBy >= 0 {
			g = cell(row, sh.groupBy)
		}
		s, ok := groups[g]
		if !ok {
			if len(groups) >= maxShapeRows {
				return shaped{}, errShape("A summary has up to %d groups", maxShapeRows)
			}
			n := len(sh.sums)
			s = &sums{count: make([]int64, n), total: make([]float64, n), low: make([]float64, n), high: make([]float64, n)}
			groups[g] = s
			order = append(order, g)
		}
		for i, ss := range sh.sums {
			if ss.how == "count" {
				s.count[i]++
				continue
			}
			v, ok := number(cell(row, ss.col))
			if !ok {
				continue
			}
			if s.count[i] == 0 || v < s.low[i] {
				s.low[i] = v
			}
			if s.count[i] == 0 || v > s.high[i] {
				s.high[i] = v
			}
			s.count[i]++
			s.total[i] += v
		}
	}
	value := func(s *sums, i int) (float64, bool) {
		switch sh.sums[i].how {
		case "count":
			return float64(s.count[i]), true
		case "sum":
			return s.total[i], true
		case "avg":
			if s.count[i] == 0 {
				return 0, false
			}
			return s.total[i] / float64(s.count[i]), true
		case "min":
			return s.low[i], s.count[i] > 0
		}
		return s.high[i], s.count[i] > 0
	}
	slices.SortStableFunc(order, func(a, b string) int {
		va, _ := value(groups[a], 0)
		vb, _ := value(groups[b], 0)
		return cmp.Compare(vb, va)
	})
	header := []string{colAllRows}
	key := -1
	if sh.groupBy >= 0 {
		header[0], key = sh.plan.columns[sh.groupBy], 0
	}
	for _, ss := range sh.sums {
		header = append(header, ss.name)
	}
	out := make([][]string, 0, len(order))
	for _, g := range order {
		row := []string{g}
		for i := range sh.sums {
			if v, ok := value(groups[g], i); ok {
				row = append(row, roundCell(v))
			} else {
				row = append(row, "")
			}
		}
		out = append(out, row)
	}
	return shaped{header: header, rows: sliceRows(out), key: key}, nil
}

// holds reports whether rule r holds for v.
func (r shapeRule) holds(v string) bool {
	switch r.Op {
	case "equal":
		return strings.EqualFold(strings.TrimSpace(v), strings.TrimSpace(r.Value))
	case "not":
		return !strings.EqualFold(strings.TrimSpace(v), strings.TrimSpace(r.Value))
	}
	n, ok := number(v)
	if !ok {
		return false
	}
	if r.Op == "over" {
		return n > r.num
	}
	return n < r.num
}

func (sh *shape) alerts(next rowSource) (shaped, error) {
	header := append(sh.keptHeader(), colAlert)
	flag := func(row []string) ([]string, bool) {
		var why []string
		for _, r := range sh.rules {
			if r.holds(cell(row, r.col)) {
				why = append(why, r.Label)
			}
		}
		if len(why) == 0 {
			return nil, false
		}
		return append(sh.project(row), strings.Join(why, "; ")), true
	}
	if sh.by < 0 {
		return shaped{header: header, key: sh.keptKey(0), rows: func() ([]string, error) {
			for {
				row, err := next()
				if err != nil {
					return nil, err
				}
				if out, ok := flag(row); ok {
					return out, nil
				}
			}
		}}, nil
	}
	rows, err := sh.hold(func() ([]string, error) {
		for {
			row, err := next()
			if err != nil {
				return nil, err
			}
			if _, ok := flag(row); ok {
				return row, nil
			}
		}
	}, "list of alerts")
	if err != nil {
		return shaped{}, err
	}
	slices.SortStableFunc(rows, sh.better)
	out := make([][]string, len(rows))
	for i, h := range rows {
		out[i], _ = flag(h.row)
	}
	return shaped{header: header, rows: sliceRows(out), key: sh.keptKey(0)}, nil
}

// personLoad is one person's share in an assignment or a plan.
type personLoad struct {
	store.SolutionPerson
	room int // rows they can still take; -1 for no limit
	rows []held
}

// checkPeople says what is wrong with an assignment's or a plan's
// people, if anything.
func checkPeople(people []store.SolutionPerson) error {
	if len(people) == 0 {
		return errShape("Add the people who take the rows")
	}
	if len(people) > maxPeople {
		return errShape("Add up to %d people", maxPeople)
	}
	seen := map[string]bool{}
	for _, p := range people {
		n := strings.TrimSpace(p.Name)
		if n == "" {
			return errShape("Give each person a name")
		}
		if seen[strings.ToLower(n)] {
			return errShape("%s is on the list twice", n)
		}
		seen[strings.ToLower(n)] = true
		if p.Limit < 0 {
			return errShape("%s can't take fewer than 0 rows", n)
		}
	}
	return nil
}

// assign gives rows out to people, best first, each to the matching
// person with the fewest so far; a plan spreads them over people's days
// (planRows).
func (sh *shape) assign(next rowSource) (shaped, error) {
	what := "assignment"
	if sh.r.Shape == store.ShapePlan {
		what = "plan"
	}
	rows, err := sh.hold(next, what)
	if err != nil {
		return shaped{}, err
	}
	if sh.similar != nil {
		if rows, err = sh.withOffers(rows); err != nil {
			return shaped{}, err
		}
	}
	if sh.r.PeopleFromRows {
		if sh.people, sh.warnings, err = withDaysOff(sh.r, sh.lists, sh.peopleFromRows(rows)); err != nil {
			return shaped{}, err
		}
		if len(sh.people) == 0 {
			return shaped{}, errShape("No row says whose it is: the %s column is empty", sh.plan.columns[sh.match])
		}
		if err := checkPeople(sh.people); err != nil {
			return shaped{}, err
		}
	}
	if sh.r.Shape == store.ShapePlan {
		return sh.planRows(rows)
	}
	if sh.by >= 0 {
		slices.SortStableFunc(rows, sh.better)
	}
	people := make([]*personLoad, len(sh.people))
	for i, p := range sh.people {
		pl := &personLoad{SolutionPerson: p, room: -1}
		pl.Name = strings.TrimSpace(p.Name)
		if p.Limit > 0 {
			pl.room = p.Limit
		}
		people[i] = pl
	}
	var left []held
	for _, h := range rows {
		var pick *personLoad
		for _, p := range people {
			if p.room == 0 {
				continue
			}
			if !sh.takes(p.SolutionPerson, h.row) {
				continue
			}
			if pick == nil || len(p.rows) < len(pick.rows) {
				pick = p
			}
		}
		if pick == nil {
			left = append(left, h)
			continue
		}
		pick.rows = append(pick.rows, h)
		if pick.room > 0 {
			pick.room--
		}
	}
	type share struct {
		Name string `json:"name"`
		Rows int    `json:"rows"`
	}
	notes := map[string]any{"left_out": len(left)}
	var shares []share
	for _, p := range people {
		shares = append(shares, share{p.Name, len(p.rows)})
	}
	notes["people"] = shares
	kept := sh.keptHeader()
	var out [][]string
	for _, p := range people {
		for _, h := range p.rows {
			out = append(out, append([]string{p.Name}, h.cells...))
		}
	}
	for _, h := range left {
		out = append(out, append([]string{""}, h.cells...))
	}
	return shaped{header: append([]string{colAssigned}, kept...), rows: sliceRows(out), key: sh.keptKey(1), notes: notes}, nil
}

// planDays are a plan's working days: Days of them from Start, or from
// tomorrow, on its weekdays (Monday to Friday when none).
func planDays(r store.SolutionResult) []string {
	days := r.Weekdays
	if len(days) == 0 {
		days = []int{1, 2, 3, 4, 5}
	}
	d := time.Now().UTC().AddDate(0, 0, 1)
	if t, err := time.Parse(time.DateOnly, r.Start); err == nil {
		d = t
	}
	d = time.Date(d.Year(), d.Month(), d.Day(), 0, 0, 0, 0, time.UTC)
	var out []string
	for len(out) < r.Days {
		if slices.Contains(days, int(d.Weekday())) {
			out = append(out, d.Format(time.DateOnly))
		}
		d = d.AddDate(0, 0, 1)
	}
	return out
}

func (sh *shape) recommend(next rowSource) (shaped, error) {
	var order []string
	names := firstNames{}
	best := map[string][]held{}
	for {
		row, err := next()
		if err != nil {
			if errors.Is(err, io.EOF) {
				break
			}
			return shaped{}, err
		}
		id := cell(row, sh.key)
		if id == "" {
			continue
		}
		names.see(id, cell(row, sh.keyName))
		h := held{cells: []string{cell(row, sh.item), cell(row, sh.by), cell(row, sh.itemName)}}
		h.n, h.isN = number(h.cells[1])
		list, ok := best[id]
		if !ok {
			if len(best) >= maxShapeRows {
				return shaped{}, errShape("Recommendations are for up to %d ids", maxShapeRows)
			}
			order = append(order, id)
		}
		// Keep the top few: insert in order, drop past Top.
		i, _ := slices.BinarySearchFunc(list, h, func(a, b held) int {
			if c := sh.better(a, b); c != 0 {
				return c
			}
			return -1 // ties go after
		})
		if i < sh.r.Top {
			list = slices.Insert(list, i, h)
			if len(list) > sh.r.Top {
				list = list[:sh.r.Top]
			}
		}
		best[id] = list
	}
	var out [][]string
	for _, id := range order {
		for i, h := range best[id] {
			out = append(out, sh.withNames([]string{id, strconv.Itoa(i + 1), h.cells[0], h.cells[1]}, names[id], h.cells[2]))
		}
	}
	cols := sh.plan.columns
	header := []string{cols[sh.key], colRank, cols[sh.item], cols[sh.by]}
	itemName := ""
	if sh.itemName >= 0 {
		itemName = cols[sh.itemName]
	}
	header, notes := sh.nameHeader(header, itemName)
	return shaped{header: header, rows: sliceRows(out), key: 0, notes: notesOrNil(notes)}, nil
}

// firstNames is each id's name: the first one its rows give.
type firstNames map[string]string

func (f firstNames) see(id, name string) {
	if name != "" && f[id] == "" {
		f[id] = name
	}
}

// nameHeader adds the columns that hold each key's and each item's name
// to header, as the result's last columns, and notes what they are
// called. itemName is the item's column, or "" for none. A name header
// already has gets " name" after it, so no two columns share one.
func (sh *shape) nameHeader(header []string, itemName string) ([]string, map[string]any) {
	notes := map[string]any{}
	add := func(note, name string) {
		for slices.ContainsFunc(header, func(h string) bool { return strings.EqualFold(h, name) }) {
			name += " name"
		}
		header = append(header, name)
		notes[note] = name
	}
	if sh.keyName >= 0 {
		add("key_name", sh.plan.columns[sh.keyName])
	}
	if itemName != "" {
		add("item_name", itemName)
	}
	return header, notes
}

// withNames adds a row's cells for nameHeader's columns.
func (sh *shape) withNames(row []string, key, item string) []string {
	if sh.keyName >= 0 {
		row = append(row, key)
	}
	if sh.itemName >= 0 || (sh.similar != nil && sh.similar.listName >= 0) {
		row = append(row, item)
	}
	return row
}

func notesOrNil(notes map[string]any) any {
	if len(notes) == 0 {
		return nil
	}
	return notes
}

func (sh *shape) timeline(next rowSource) (shaped, error) {
	var order []string
	values := map[string]map[string]string{}
	names := firstNames{}
	for {
		row, err := next()
		if err != nil {
			if errors.Is(err, io.EOF) {
				break
			}
			return shaped{}, err
		}
		id := cell(row, sh.key)
		if _, ok := values[id]; !ok {
			values[id] = map[string]string{}
			order = append(order, id)
		}
		values[id][cell(row, sh.date)] = cell(row, sh.value)
		names.see(id, cell(row, sh.keyName))
	}
	out := make([][]string, 0, len(order))
	for _, id := range order {
		row := []string{id}
		for _, p := range sh.periods {
			row = append(row, values[id][p])
		}
		out = append(out, sh.withNames(row, names[id], ""))
	}
	header := append([]string{sh.plan.columns[sh.key]}, sh.periods...)
	header, notes := sh.nameHeader(header, "")
	notes["periods"], notes["every"], notes["value"] = sh.periods, sh.r.Every, sh.plan.columns[sh.value]
	return shaped{header: header, rows: sliceRows(out), key: 0, notes: notes}, nil
}

// groupNote describes one group for people.
type groupNote struct {
	Name     string             `json:"name"`
	Rows     int                `json:"rows"`
	Averages map[string]float64 `json:"averages"`
	About    string             `json:"about"`
}

func (sh *shape) groups(next rowSource) (shaped, error) {
	rows, err := sh.hold(next, "grouping")
	if err != nil {
		return shaped{}, err
	}
	k := sh.r.Count
	if len(rows) < k {
		return shaped{}, errShape("Making %d groups needs at least %d rows", k, k)
	}
	// Each row's numbers, scaled so each counts the same; a blank is the
	// average.
	d := len(sh.using)
	mean, spread := make([]float64, d), make([]float64, d)
	seen := make([]int, d)
	vec := make([][]float64, len(rows))
	for i, h := range rows {
		vec[i] = make([]float64, d)
		for j, c := range sh.using {
			if v, ok := number(cell(h.row, c)); ok {
				vec[i][j] = v
				mean[j] += v
				seen[j]++
			} else {
				vec[i][j] = math.NaN()
			}
		}
	}
	for j := range d {
		if seen[j] == 0 {
			return shaped{}, errShape("%s has no numbers to group by", sh.plan.columns[sh.using[j]])
		}
		mean[j] /= float64(seen[j])
	}
	for i := range vec {
		for j := range d {
			if math.IsNaN(vec[i][j]) {
				vec[i][j] = mean[j]
			}
			spread[j] += (vec[i][j] - mean[j]) * (vec[i][j] - mean[j])
		}
	}
	for j := range d {
		spread[j] = math.Sqrt(spread[j] / float64(len(vec)))
		if spread[j] == 0 {
			spread[j] = 1
		}
	}
	scaled := make([][]float64, len(vec))
	for i := range vec {
		scaled[i] = make([]float64, d)
		for j := range d {
			scaled[i][j] = (vec[i][j] - mean[j]) / spread[j]
		}
	}
	of := kmeans(scaled, k)
	// Groups are numbered biggest first.
	size := make([]int, k)
	for _, g := range of {
		size[g]++
	}
	rank := make([]int, k)
	for i := range rank {
		rank[i] = i
	}
	slices.SortStableFunc(rank, func(a, b int) int { return cmp.Compare(size[b], size[a]) })
	name := make([]int, k)
	for n, g := range rank {
		name[g] = n
	}
	notes := make([]groupNote, k)
	sum := make([][]float64, k)
	for g := range k {
		notes[name[g]] = groupNote{Name: fmt.Sprintf("%s %d", colGroup, name[g]+1), Rows: size[g], Averages: map[string]float64{}}
		sum[g] = make([]float64, d)
	}
	for i, g := range of {
		for j := range d {
			sum[g][j] += vec[i][j]
		}
	}
	for g := range k {
		var about []string
		for j, c := range sh.using {
			if size[g] == 0 {
				continue
			}
			avg := sum[g][j] / float64(size[g])
			col := sh.plan.columns[c]
			notes[name[g]].Averages[col] = math.Round(avg*100) / 100
			switch z := (avg - mean[j]) / spread[j]; {
			case z >= 0.5:
				about = append(about, "high "+col)
			case z <= -0.5:
				about = append(about, "low "+col)
			}
		}
		notes[name[g]].About = cmp.Or(strings.Join(about, ", "), "about average")
	}
	idx := make([]int, len(rows))
	for i := range idx {
		idx[i] = i
	}
	slices.SortStableFunc(idx, func(a, b int) int { return cmp.Compare(name[of[a]], name[of[b]]) })
	out := make([][]string, len(rows))
	for n, i := range idx {
		out[n] = append([]string{notes[name[of[i]]].Name}, rows[i].cells...)
	}
	return shaped{header: append([]string{colGroup}, sh.keptHeader()...), rows: sliceRows(out), key: sh.keptKey(1), notes: map[string]any{"groups": notes}}, nil
}

// kmeans sorts points into k groups, the same way each time: k-means++
// from a fixed seed, then up to 50 rounds.
func kmeans(pts [][]float64, k int) []int {
	rng := rand.New(rand.NewPCG(1, 2))
	dist := func(a, b []float64) float64 {
		s := 0.0
		for i := range a {
			s += (a[i] - b[i]) * (a[i] - b[i])
		}
		return s
	}
	centres := [][]float64{slices.Clone(pts[rng.IntN(len(pts))])}
	near := make([]float64, len(pts))
	for len(centres) < k {
		total := 0.0
		for i, p := range pts {
			near[i] = math.Inf(1)
			for _, c := range centres {
				near[i] = math.Min(near[i], dist(p, c))
			}
			total += near[i]
		}
		if total == 0 {
			centres = append(centres, slices.Clone(pts[rng.IntN(len(pts))]))
			continue
		}
		pick := rng.Float64() * total
		for i := range pts {
			pick -= near[i]
			if pick <= 0 {
				centres = append(centres, slices.Clone(pts[i]))
				break
			}
		}
		if pick > 0 {
			centres = append(centres, slices.Clone(pts[len(pts)-1]))
		}
	}
	of := make([]int, len(pts))
	for round := range 50 {
		changed := false
		for i, p := range pts {
			best, bestD := 0, math.Inf(1)
			for g, c := range centres {
				if dd := dist(p, c); dd < bestD {
					best, bestD = g, dd
				}
			}
			if of[i] != best {
				of[i], changed = best, true
			}
		}
		if round > 0 && !changed {
			break
		}
		count := make([]int, k)
		for g := range centres {
			clear(centres[g])
		}
		for i, p := range pts {
			count[of[i]]++
			for j, v := range p {
				centres[of[i]][j] += v
			}
		}
		for g := range centres {
			if count[g] == 0 {
				copy(centres[g], pts[rng.IntN(len(pts))])
				continue
			}
			for j := range centres[g] {
				centres[g][j] /= float64(count[g])
			}
		}
	}
	return of
}
