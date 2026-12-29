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

package arch

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"regexp"
	"slices"
	"strings"
	"time"

	"github.com/gsoultan/mimir/cluster"
	"github.com/gsoultan/mimir/forecast"
	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/recommend"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/tree"
	"github.com/gsoultan/mimir/vision"

	"github.com/gsoultan/mimir-server/internal/picture"
	"github.com/gsoultan/mimir-server/internal/schema"
)

// Target says what a dataset's answer column is to an architecture.
type Target string

const (
	// AnswerTarget is the answer a model learns to give.
	AnswerTarget Target = ""
	// NoTarget is nothing: the model reads every column and needs no
	// answers to learn from.
	NoTarget Target = "none"
	// ItemTarget is the item someone picked, bought or rated; another
	// column says who.
	ItemTarget Target = "item"
	// ValueTarget is a value measured over time, to forecast; another
	// column says when.
	ValueTarget Target = "value"
)

// Cells is a table as text, for a Learner that reads the cells
// themselves.
type Cells struct {
	Header []string
	Rows   [][]string // each row's cells, in Header's order
	// Target is the column picked as the answer, which Target says the
	// meaning of.
	Target string
	// Also are more columns to answer beside Target, for a Learner that
	// answers several at once; nil otherwise.
	Also []string
	// Kinds are the column kinds the table was first read with.
	Kinds map[string]schema.Kind
	// Groups, when 2 or more, is how many groups a grouping makes, in
	// place of the number that fits best.
	Groups int
	// DaysOff are days nobody works, such as holidays, past and coming,
	// for a Learner that forecasts over time; nil when none were given.
	DaysOff []DayOff
}

// DayOff is a day, or days in a row from First to Last, nobody works.
type DayOff struct {
	First, Last time.Time
	Name        string
}

// Learned is what a Learner's Cells made.
type Learned struct {
	Module nn.Module
	Shape  string // for Build
	// Columns are what a question to the model names, Labels what it
	// answers.
	Columns []schema.Column
	Labels  []string
	// Accuracy and MAE score the model on rows it didn't learn from,
	// when it has a way to; 0 otherwise.
	Accuracy, MAE float64
	// Found and Truth are, for a model that finds things in photos, what it
	// found in each photo kept aside and what is really there, for a
	// detailed report; empty when no photo was kept aside.
	Found, Truth [][]vision.Detection
	// Plan is, for a model that plans step by step, how following it
	// would likely have done on the journeys it didn't learn from.
	Plan *PlanScore
	// Map is, for a model that draws rows on a map, some rows on it and
	// what its sides mean; nil otherwise.
	Map *MapView
	// Grouping sums up a grouping model's groups for its pictures.
	Grouping *picture.Grouping
}

// errCells reports a table a Cells learner can't learn from; its message
// is for people.
var errCells = errors.New("this table doesn't fit")

func cellsError(format string, args ...any) error {
	return fmt.Errorf("%w: %s", errCells, fmt.Sprintf(format, args...))
}

// column returns the cells of column j.
func (c Cells) column(j int) []string {
	out := make([]string, len(c.Rows))
	for i, r := range c.Rows {
		out[i] = strings.TrimSpace(r[j])
	}
	return out
}

// encode finds the kinds of the columns at idx and turns every row into
// their numbers. A photo column, and an id, are left out.
func (c Cells) encode(idx []int) ([]schema.Column, []float32) {
	names := make([]string, len(idx))
	for k, j := range idx {
		names[k] = c.Header[j]
	}
	d := schema.NewDetector(names, c.Kinds)
	replay := func(add func(j int, v string)) {
		for _, r := range c.Rows {
			for k, j := range idx {
				add(k, r[j])
			}
		}
	}
	replay(d.Add)
	cols := d.Columns(replay)
	keep := idx[:0:0]
	var kept []schema.Column
	for k, col := range cols {
		if col.Kind != schema.Photo && col.Kind != schema.ID {
			keep, kept = append(keep, idx[k]), append(kept, col)
		}
	}
	x := make([]float32, 0, len(c.Rows)*schema.Width(kept))
	cells := make([]string, len(keep))
	for _, r := range c.Rows {
		for k, j := range keep {
			cells[k] = r[j]
		}
		x = schema.EncodeRow(x, kept, cells, nil)
	}
	return kept, x
}

// all returns the index of every column.
func (c Cells) all() []int {
	out := make([]int, len(c.Header))
	for j := range out {
		out[j] = j
	}
	return out
}

// wardRows is the most rows groups also tries Ward's hierarchy on: it
// keeps the distance between every pair, 32 MB at this many.
const wardRows = 4000

// groups finds groups of similar rows by k-means and, on small tables,
// Ward's hierarchy, picking the number of groups, 2 to 8, and the
// grouping whose rows sit best in them by their silhouette.
var groups = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		cols, x := c.encode(c.all())
		f := schema.Width(cols)
		n := len(c.Rows)
		if f == 0 {
			return Learned{}, cellsError("no column holds numbers, categories or text to group by")
		}
		most := min(8, n-1)
		// The best grouping of each number of groups, and how it was found.
		type tried struct {
			m      *cluster.Means
			score  float64
			method string
		}
		byK := map[int]tried{}
		consider := func(k int, m *cluster.Means, method string) {
			if s := m.Silhouette(x, 1); byK[k].m == nil || s > byK[k].score {
				byK[k] = tried{m, s, method}
			}
		}
		steps := most - 1
		if n <= wardRows {
			steps *= 2
		}
		for k := 2; k <= most; k++ {
			m, err := cluster.KMeans(ctx, x, f, k)
			if err != nil {
				return Learned{}, err
			}
			consider(k, m, "k-means")
			if progress != nil {
				progress(k-1, steps)
			}
		}
		// Ward's hierarchy, built once and cut at each number of groups,
		// finds groups of uneven size that k-means splits or merges. It
		// holds the distance between every pair of rows, so only tables
		// small enough.
		if n <= wardRows && most >= 2 {
			l, err := cluster.Agglomerative(ctx, x, f, 2)
			if err != nil {
				return Learned{}, err
			}
			for k := 2; k <= most; k++ {
				consider(k, l.Centers(x, k), "ward")
				if progress != nil {
					progress(most-1+k-1, steps)
				}
			}
		}
		if len(byK) == 0 {
			return Learned{}, cellsError("at least 3 rows are needed to find groups")
		}
		chosen, forced := 0, false
		if c.Groups >= 2 {
			if c.Groups > most {
				return Learned{}, cellsError("%d groups need at least %d rows; there are %d", c.Groups, c.Groups+1, n)
			}
			chosen, forced = c.Groups, true
		} else {
			for k := 2; k <= most; k++ {
				if chosen == 0 || byK[k].score > byK[chosen].score {
					chosen = k
				}
			}
		}
		best := byK[chosen].m
		names := groupNames(best, cols)
		g := picture.Describe(x, best.Scaler.Transform(x), f, best.Assign(x), best.K(), cols, names)
		g.Chosen, g.Forced = chosen, forced
		for k := 2; k <= most; k++ {
			g.Fits = append(g.Fits, picture.Fit{K: k, Score: byK[k].score, Method: byK[k].method})
		}
		s, err := shapeJSON(best.Shape())
		return Learned{Module: best.Module(), Shape: s, Columns: cols, Labels: names, Grouping: &g}, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s cluster.Shape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("a grouping's shape: %w", err)
		}
		return cluster.NewModule(s), nil
	},
}

// groupNames names each group after the features that set it apart
// most: "Group 2: high temp_c". When two groups would share a name, each
// adds its next feature until they differ, at most three:
// "Group 1: region north, high spend" and "Group 3: region north, low
// spend".
func groupNames(m *cluster.Means, cols []schema.Column) []string {
	features := schema.Features(cols)
	kinds := make([]schema.Kind, 0, len(features))
	owner := make([]int, 0, len(features))
	for i, c := range cols {
		for range c.Width() {
			kinds = append(kinds, c.Kind)
			owner = append(owner, i)
		}
	}
	words := make([][]string, m.K())
	for a := range words {
		center := m.Centers[a*m.Features : (a+1)*m.Features]
		words[a] = traitWords(center, features, kinds, owner)
	}
	used := make([]int, m.K())
	for a := range used {
		used[a] = min(1, len(words[a]))
	}
	for range 2 {
		clash := make([]bool, len(words))
		for a := range words {
			for b := range a {
				if used[a] > 0 && slices.Equal(words[a][:used[a]], words[b][:used[b]]) {
					clash[a], clash[b] = true, true
				}
			}
		}
		grew := false
		for a, c := range clash {
			if c && used[a] < min(3, len(words[a])) {
				used[a]++
				grew = true
			}
		}
		if !grew {
			break
		}
	}
	out := make([]string, m.K())
	for a := range out {
		out[a] = fmt.Sprintf("Group %d", a+1)
		if used[a] > 0 {
			out[a] += ": " + strings.Join(words[a][:used[a]], ", ")
		}
	}
	return out
}

// traitWords puts a group's center into words, the column furthest from
// the average first, one word per column, leaving out text and features
// under a quarter of a spread away. owner is the column each feature
// comes from. A category column is named by the value the group holds
// more often than everyone ("region north") and only by one it holds
// less often ("not region north") when none stands out.
func traitWords(center []float32, features []string, kinds []schema.Kind, owner []int) []string {
	order := make([]int, 0, len(center))
	for j, v := range center {
		if kinds[j] != schema.Text && math.Abs(float64(v)) >= 0.25 {
			order = append(order, j)
		}
	}
	slices.SortStableFunc(order, func(i, j int) int {
		return cmp.Compare(math.Abs(float64(center[j])), math.Abs(float64(center[i])))
	})
	out := make([]string, 0, len(order))
	said := map[int]bool{}
	for _, j := range order {
		if said[owner[j]] {
			continue
		}
		said[owner[j]] = true
		if kinds[j] == schema.Category && center[j] < 0 {
			for k := range center {
				if owner[k] == owner[j] && center[k] >= 0.25 && (center[j] < 0 || center[k] > center[j]) {
					j = k
				}
			}
		}
		name, high := features[j], center[j] > 0
		switch kinds[j] {
		case schema.Category:
			name = strings.Replace(name, "=", " ", 1)
			if !high {
				name = "not " + name
			}
		case schema.YesNo:
			if !high {
				name = "not " + name
			}
		default:
			if high {
				name = "high " + name
			} else {
				name = "low " + name
			}
		}
		out = append(out, name)
	}
	return out
}

// oddOne learns what usual rows look like with an isolation forest and
// answers how unusual a row is, from 0 to 1.
var oddOne = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		cols, x := c.encode(c.all())
		f := schema.Width(cols)
		if f == 0 {
			return Learned{}, cellsError("no column holds numbers, categories or text to compare")
		}
		opts := []tree.Option{tree.Trees(200)}
		if progress != nil {
			opts = append(opts, tree.Progress(progress))
		}
		m, err := tree.IsolationForest(ctx, x, f, opts...)
		if err != nil {
			return Learned{}, err
		}
		s, err := shapeJSON(m.Shape())
		return Learned{Module: m.Module(), Shape: s, Columns: cols, Labels: []string{"how unusual"}}, err
	},
	Build: buildTree,
}

// localRows bounds the rows the local outlier factor keeps: it compares
// every row with every other, when learning and when asked.
const localRows = 5000

// oddLocal learns what usual rows look like by their neighbors, with the
// local outlier factor, and answers how unusual a row is from 0 to 1 as
// oddOne does: 1 - 0.5/factor, so a row as crowded as its neighbors
// scores 0.5 and one in a gap next to a crowd nears 1.
var oddLocal = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		cols, x := c.encode(c.all())
		f := schema.Width(cols)
		if f == 0 {
			return Learned{}, cellsError("no column holds numbers, categories or text to compare")
		}
		n := len(x) / f
		if n < 25 {
			return Learned{}, cellsError("spotting the odd one by its neighbors needs at least 25 rows; there are %d", n)
		}
		if n > localRows {
			// Every so many rows, evenly over the table.
			kept := make([]float32, 0, localRows*f)
			for i := range localRows {
				r := i * n / localRows
				kept = append(kept, x[r*f:(r+1)*f]...)
			}
			x, n = kept, localRows
		}
		m, err := cluster.LocalOutlier(ctx, x, f, min(20, n-1))
		if err != nil {
			return Learned{}, err
		}
		if progress != nil {
			progress(1, 1)
		}
		s, err := shapeJSON(m.Shape())
		return Learned{Module: localOdd(m.Module()), Shape: s, Columns: cols, Labels: []string{"how unusual"}}, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s cluster.OutlierShape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("a local outlier model's shape: %w", err)
		}
		return localOdd(cluster.NewOutlierModule(s)), nil
	},
}

// localOdd turns the factor of mod into a score from 0 to 1.
func localOdd(mod *cluster.OutlierModule) nn.Module {
	return nn.NewSequential(mod, nn.Func(func(x *tensor.Tensor) *tensor.Tensor {
		return tensor.Scalar[float32](1).Sub(tensor.Scalar[float32](0.5).Div(x.Maximum(tensor.Scalar[float32](0.5))))
	}))
}

// pick returns the first of the columns at idx whose name holds one of
// words, or -1.
func pick(header []string, idx []int, words *regexp.Regexp) int {
	for _, j := range idx {
		if words.MatchString(strings.ToLower(header[j])) {
			return j
		}
	}
	return -1
}

var (
	whoWords    = regexp.MustCompile(`user|customer|client|member|account|buyer|shopper|visitor|person|people|who|reader|viewer|player|patient|student|guest`)
	ratingWords = regexp.MustCompile(`rating|stars|score|grade`)
	amountWords = regexp.MustCompile(`quantity|qty|count|amount|units|times|clicks|views|plays|minutes`)
)

// numbers reports whether every filled cell of cells is a number, and
// some are.
func numbers(cells []string) bool {
	any := false
	for _, v := range cells {
		if v == "" {
			continue
		}
		if _, ok := schema.ParseNumber(v); !ok {
			return false
		}
		any = true
	}
	return any
}

// recommendTop is how many items a recommender lists.
const recommendTop = 10

// recommender learns which items each person will want from who picked
// what, by matrix factorization. The answer column is the item; the who
// column is found by its name, or is the first other column whose
// values repeat.
var recommender = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		item := slices.Index(c.Header, c.Target)
		if item < 0 {
			return Learned{}, cellsError("there is no column called %q", c.Target)
		}
		var others []int
		for j := range c.Header {
			if j != item {
				others = append(others, j)
			}
		}
		who := pick(c.Header, others, whoWords)
		if who < 0 {
			for _, j := range others {
				cells := c.column(j)
				if !numbers(cells) && !dates(cells) && distinct(cells) < len(cells) {
					who = j
					break
				}
			}
		}
		if who < 0 {
			return Learned{}, cellsError("no column says who picked each item; name one customer, user or member")
		}
		var rest []int
		for _, j := range others {
			if j != who {
				rest = append(rest, j)
			}
		}
		value, ratings := -1, false
		if j := pick(c.Header, rest, ratingWords); j >= 0 && numbers(c.column(j)) {
			value, ratings = j, true
		} else if j := pick(c.Header, rest, amountWords); j >= 0 && numbers(c.column(j)) {
			value = j
		}

		users, items := index(c.column(who)), index(c.column(item))
		uid, iid := map[string]int{}, map[string]int{}
		for i, u := range users {
			uid[u] = i
		}
		for i, v := range items {
			iid[v] = i
		}
		events := make([]recommend.Event, 0, len(c.Rows))
		for _, r := range byDate(c, rest) {
			u, v := strings.TrimSpace(r[who]), strings.TrimSpace(r[item])
			if u == "" || v == "" {
				continue
			}
			e := recommend.Event{User: uid[u], Item: iid[v], Value: 1}
			if value >= 0 {
				f, ok := schema.ParseNumber(r[value])
				if !ok || (!ratings && f <= 0) {
					continue
				}
				e.Value = float32(f)
			}
			events = append(events, e)
		}
		if len(items) < 2 {
			return Learned{}, cellsError("the %q column names only one item, so there is nothing to recommend", c.Target)
		}
		// Fewer factors than items, so a person's few picks speak for
		// items like them rather than only for themselves.
		opts := []recommend.Option{recommend.Factors(min(32, max(2, len(items)/4)))}
		if ratings {
			opts = append(opts, recommend.Ratings())
		} else {
			// Picks weigh 1+alpha each; a firmer penalty keeps a person of
			// a few picks from fitting only those.
			opts = append(opts, recommend.L2(10), recommend.Alpha(1))
		}
		// Score it by hiding the last item each person picked for the
		// first time, then learn from everything.
		train, held := holdLast(events)
		if !ratings {
			train, events = interest(train), interest(events)
		}
		hit := 0.0
		if len(held) > 0 {
			m, err := recommend.Fit(ctx, len(users), len(items), train, opts...)
			if err != nil {
				return Learned{}, err
			}
			hit = m.HitRate(train, held, recommendTop)
		}
		if progress != nil {
			progress(1, 2)
		}
		m, err := recommend.Fit(ctx, len(users), len(items), events, opts...)
		if err != nil {
			return Learned{}, err
		}
		// Someone it has never seen gets the average person's taste: the
		// items most people like.
		avg := make([]float32, m.Factors)
		for u := range m.Users {
			for k, v := range m.UserFactors[u*m.Factors : (u+1)*m.Factors] {
				avg[k] += v / float32(m.Users)
			}
		}
		m.UserFactors = append(m.UserFactors, avg...)
		m.Users++
		s, err := shapeJSON(m.Shape())
		cols := []schema.Column{{Name: c.Header[who], Kind: schema.Key, Values: users}}
		return Learned{Module: m.Module(), Shape: s, Columns: cols, Labels: items, Accuracy: hit}, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s recommend.Shape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("a recommender's shape: %w", err)
		}
		return recommend.NewModule(s), nil
	},
}

// index returns the distinct filled cells, most common first.
func index(cells []string) []string {
	count := map[string]int{}
	for _, v := range cells {
		if v != "" {
			count[v]++
		}
	}
	out := make([]string, 0, len(count))
	for v := range count {
		out = append(out, v)
	}
	slices.SortFunc(out, func(a, b string) int { return cmp.Or(cmp.Compare(count[b], count[a]), cmp.Compare(a, b)) })
	return out
}

func distinct(cells []string) int { return len(index(cells)) }

// byDate is a table's rows, oldest first when one of the columns cols
// holds dates, and as they come otherwise.
func byDate(c Cells, cols []int) [][]string {
	for _, j := range cols {
		if !dates(c.column(j)) {
			continue
		}
		type dated struct {
			at  time.Time
			row []string
		}
		ds := make([]dated, len(c.Rows))
		for i, r := range c.Rows {
			at, _ := parseDate(strings.TrimSpace(r[j]))
			ds[i] = dated{at, r}
		}
		slices.SortStableFunc(ds, func(a, b dated) int { return a.at.Compare(b.at) })
		out := make([][]string, len(ds))
		for i, d := range ds {
			out[i] = d.row
		}
		return out
	}
	return c.Rows
}

// interest turns picks into how much each person likes each item, one
// event a pair. Someone who picked an item in many rows likes it more,
// but the tenth time says less than the second. How many they took in one
// row says little: a shop orders napkins by the hundred and lamps one at
// a time, and counting pieces makes everyone's taste napkins. Only when
// every pair has a single row, as in a table of totals, do the amounts
// say how much.
func interest(events []recommend.Event) []recommend.Event {
	at := map[[2]int]int{}
	var out []recommend.Event
	var rows []float32
	for _, e := range events {
		k := [2]int{e.User, e.Item}
		i, ok := at[k]
		if !ok {
			i = len(out)
			at[k] = i
			out, rows = append(out, recommend.Event{User: e.User, Item: e.Item}), append(rows, 0)
		}
		out[i].Value += e.Value
		rows[i]++
	}
	totals := len(out) == len(events)
	for i := range out {
		n := rows[i]
		if totals {
			n = out[i].Value
		}
		out[i].Value = float32(math.Log1p(float64(n)))
	}
	return out
}

// holdLast splits events, oldest first, into the last item each user with
// more than one picked for the first time, and the events of all their
// other items. Hiding an item someone keeps picking would ask for one
// they already have, which nobody needs recommended.
func holdLast(events []recommend.Event) (train, held []recommend.Event) {
	last, count := map[int]int{}, map[int]int{}
	seen := map[[2]int]bool{}
	for i, e := range events {
		if k := [2]int{e.User, e.Item}; !seen[k] {
			seen[k] = true
			last[e.User] = i
			count[e.User]++
		}
	}
	for i, e := range events {
		l := last[e.User]
		switch {
		case count[e.User] < 2 || events[l].Item != e.Item:
			train = append(train, e)
		case i == l:
			held = append(held, e)
		}
	}
	return train, held
}

// dateLayouts are the ways a date or time cell may be written.
var dateLayouts = schema.DateLayouts

// parseDate reads a date or time cell.
func parseDate(v string) (time.Time, bool) { return schema.ParseDate(v) }

// ParseDate reads a date or time cell, in any of the ways a table may
// write one.
func ParseDate(v string) (time.Time, bool) { return parseDate(strings.TrimSpace(v)) }

// dates reports whether nine in ten filled cells, and at least one, are
// dates.
func dates(cells []string) bool {
	n, ok := 0, 0
	for _, v := range cells {
		if v == "" {
			continue
		}
		if n++; n > 200 {
			break
		}
		if _, d := parseDate(v); d {
			ok++
		}
	}
	return n > 0 && ok*10 >= n*9
}

// cadence is how far apart a series' steps are.
type cadence struct {
	name    string // "days", for "days ahead"
	season  int    // steps in a cycle
	horizon int    // steps to forecast
	// least is how many steps a series needs to learn from; 12 when 0.
	least int
	slot  func(t time.Time) int
	// days returns the calendar days a slot covers: the first, as days
	// from 1 January 1970, and how many.
	days func(slot int) (first, n int)
}

var cadences = []struct {
	every time.Duration
	cadence
}{
	{time.Hour, cadence{name: "hours", season: 24, horizon: 48, slot: func(t time.Time) int { return int(t.Unix() / 3600) },
		days: func(s int) (int, int) { return floorDiv(s, 24), 1 }}},
	{24 * time.Hour, cadence{name: "days", season: 7, horizon: 30, slot: func(t time.Time) int { return int(t.Unix() / 86400) },
		days: func(s int) (int, int) { return s, 1 }}},
	// Weeks run from Monday: 1 January 1970 was a Thursday, 3 days in.
	{7 * 24 * time.Hour, cadence{name: "weeks", season: 52, horizon: 13, slot: func(t time.Time) int { return floorDiv(int(floorDiv64(t.Unix(), 86400))+3, 7) },
		days: func(s int) (int, int) { return s*7 - 3, 7 }}},
	{30 * 24 * time.Hour, monthly("months", 1, 12, 12, 12)},
	{91 * 24 * time.Hour, monthly("quarters", 3, 4, 8, 8)},
	{182 * 24 * time.Hour, monthly("half years", 6, 2, 4, 6)},
	{365 * 24 * time.Hour, monthly("years", 12, 0, 3, 4)},
}

// monthly is the cadence of steps of n months from January: months,
// quarters, half years or years. A slot counts them from year 0, plus 1.
func monthly(name string, n, season, horizon, least int) cadence {
	per := 12 / n
	return cadence{name: name, season: season, horizon: horizon, least: least,
		slot: func(t time.Time) int { return t.Year()*per + (int(t.Month())-1)/n + 1 },
		days: func(s int) (int, int) {
			first := monthlyStart(n, s)
			return int(first.Unix() / 86400), int(first.AddDate(0, n, 0).Sub(first).Hours() / 24)
		}}
}

// monthlyStart is the first moment of slot s of a cadence of n months.
func monthlyStart(n, s int) time.Time {
	per := 12 / n
	y, k := floorDiv(s-1, per), (s-1)-floorDiv(s-1, per)*per
	return time.Date(y, time.Month(k*n+1), 1, 0, 0, 0, 0, time.UTC)
}

// floorDiv64 is a / b rounded down.
func floorDiv64(a, b int64) int64 {
	q := a / b
	if a%b != 0 && (a < 0) != (b < 0) {
		q--
	}
	return q
}

// cadenceOf returns the cadence of times: the one nearest their usual
// gap.
func cadenceOf(times []time.Time) cadence {
	ts := slices.Clone(times)
	slices.SortFunc(ts, func(a, b time.Time) int { return a.Compare(b) })
	var gaps []float64
	for i := 1; i < len(ts); i++ {
		if d := ts[i].Sub(ts[i-1]); d > 0 {
			gaps = append(gaps, d.Hours())
		}
	}
	if len(gaps) == 0 {
		return cadences[1].cadence
	}
	slices.Sort(gaps)
	median := gaps[len(gaps)/2]
	best, far := 0, math.Inf(1)
	for i, c := range cadences {
		if d := math.Abs(math.Log(median / c.every.Hours())); d < far {
			best, far = i, d
		}
	}
	return cadences[best].cadence
}

var seriesWords = regexp.MustCompile(`store|shop|branch|series|product|item|sku|region|location|site|city|country|machine|sensor|device|account|customer|channel|category`)

// forecaster learns the values to come from the values so far with
// boosted trees over recent values. The answer column is the value; a
// date column says when, and a category column, when there is one and
// dates repeat, which series each row is of.
var forecaster = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		value := slices.Index(c.Header, c.Target)
		if value < 0 {
			return Learned{}, cellsError("there is no column called %q", c.Target)
		}
		if !numbers(c.column(value)) {
			return Learned{}, cellsError("the %q column needs a number in every row to forecast", c.Target)
		}
		var others []int
		for j := range c.Header {
			if j != value {
				others = append(others, j)
			}
		}
		when := -1
		for _, j := range others {
			if dates(c.column(j)) {
				when = j
				break
			}
		}
		// The series column: needed only when times repeat.
		series := -1
		if when >= 0 && distinct(c.column(when)) < len(c.Rows)*95/100 {
			var cands []int
			for _, j := range others {
				if cells := c.column(j); j != when && !numbers(cells) && !yesNo(cells) {
					cands = append(cands, j)
				}
			}
			series = pick(c.Header, cands, seriesWords)
			if series < 0 && len(cands) > 0 {
				series = cands[0]
			}
		}
		cad := cadence{name: "steps", horizon: 30}
		var times []time.Time
		if when >= 0 {
			for _, v := range c.column(when) {
				t, _ := parseDate(v)
				times = append(times, t)
			}
			cad = cadenceOf(times)
		}
		var names []string
		if series >= 0 {
			names = index(c.column(series))
			slices.Sort(names)
		}
		hist := histories(c, value, when, series, names, times, cad)
		longest := 0
		for _, h := range hist {
			longest = max(longest, len(h))
		}
		if least := cmp.Or(cad.least, 12); longest < least {
			return Learned{}, cellsError("a forecast needs at least %d steps of history; the longest series has %d", least, longest)
		}
		season := cad.season
		if longest < 3*season {
			season = 0
		}
		lags := max(4, min(max(2*season, 14), longest/3))
		opts := []forecast.Option{forecast.Lags(lags), forecast.Season(season)}
		// With days off and dates, each step also reads its days-off
		// columns, for every series' steps so far and to come.
		var inputs [][][]float32
		if len(c.DaysOff) > 0 && when >= 0 {
			inputs = offInputs(c.DaysOff, hist, lastSlot(times, cad), cad.horizon, cad)
		}
		// next returns the days-off columns of series i's steps after its
		// first n, or nil without days off.
		next := func(i, n int) [][]float32 {
			if inputs == nil {
				return nil
			}
			return inputs[i][n:]
		}
		// Boosted trees learn from every series long enough at once, or
		// are nil when none is; a series is smoothed on its own when
		// that forecast its last steps better, or it is too short for
		// the trees.
		fit := func(series [][]float32) (*forecast.Model, error) {
			var long [][]float32
			var in [][][]float32
			for i, s := range series {
				if len(s) >= lags+2 {
					long = append(long, s)
					if inputs != nil {
						in = append(in, inputs[i])
					}
				}
			}
			if len(long) == 0 {
				return nil, nil
			}
			if in != nil {
				return forecast.Fit(ctx, long, append(opts, forecast.Inputs(in))...)
			}
			return forecast.Fit(ctx, long, opts...)
		}
		// smooth forecasts one series on its own: by Holt-Winters
		// smoothing, or, for a series with demand at few steps such as
		// a slow seller, by Croston's method. Such a series is not
		// judged by its mean error, which a forecast of 0 wins, though
		// it plans no stock.
		smooth := func(s []float32) interface{ Forecast(int) []float32 } {
			if forecast.Sparse(s) {
				if c, err := forecast.Croston(s); err == nil {
					return c
				}
			}
			season := season
			if len(s) < 2*season {
				season = 0
			}
			m, err := forecast.Smooth(s, forecast.Season(season))
			if err != nil {
				return nil
			}
			return m
		}
		// Score it on each series' last steps, learning from the rest,
		// then learn from everything.
		back := min(cad.horizon, longest/5)
		smoothed := make([]bool, len(hist))
		var mae float64
		if back > 0 {
			short := make([][]float32, len(hist))
			for i, h := range hist {
				short[i] = h[:max(len(h)-back, 0)]
			}
			trees, err := fit(short)
			if err != nil && ctx.Err() != nil {
				return Learned{}, err
			}
			var sum float64
			n := 0
			for i, h := range hist {
				held := h[len(short[i]):]
				score := func(f []float32) (float64, int) {
					var e float64
					k := 0
					for j, v := range f {
						if want := held[j]; want == want {
							e += math.Abs(float64(v - want))
							k++
						}
					}
					return e, k
				}
				te, tn := 0.0, 0
				if trees != nil && len(short[i]) >= lags+2 {
					te, tn = score(trees.ForecastWith(short[i], next(i, len(short[i])), len(held)))
				}
				se, sn := 0.0, 0
				if sm := smooth(short[i]); sm != nil {
					se, sn = score(sm.Forecast(len(held)))
				}
				if sn > 0 && (tn == 0 || se/float64(sn) < te/float64(tn) || forecast.Sparse(short[i])) {
					smoothed[i] = true
					sum, n = sum+se, n+sn
				} else {
					sum, n = sum+te, n+tn
				}
			}
			if n > 0 {
				mae = sum / float64(n)
			}
		}
		if progress != nil {
			progress(1, 2)
		}
		trees, err := fit(hist)
		if err != nil {
			return Learned{}, err
		}
		h := cad.horizon
		table := make([]float32, 0, (len(hist)+1)*h)
		total := make([]float32, h)
		forecasts := 0
		for i, s := range hist {
			var f []float32
			sm := smooth(s)
			switch {
			case sm != nil && (smoothed[i] || trees == nil || len(s) < lags+2 || forecast.Sparse(s)):
				f = sm.Forecast(h)
			case trees != nil:
				f = trees.ForecastWith(s, next(i, len(s)), h)
			default:
				f = make([]float32, h)
				forecasts--
			}
			forecasts++
			for k, v := range f {
				total[k] += v
			}
			table = append(table, f...)
		}
		if forecasts == 0 {
			return Learned{}, cellsError("each series needs at least 3 steps of history")
		}
		var cols []schema.Column
		if series >= 0 {
			// A series it hasn't seen, or none named, gets the total.
			table = append(table, total...)
			cols = append(cols, schema.Column{Name: c.Header[series], Kind: schema.Key, Values: names})
		}
		ahead := cad.name + " ahead"
		cols = append(cols, schema.Column{Name: ahead, Kind: schema.Number, Fill: 1})
		rows := len(table) / h
		mod := &Ahead{Table: tensor.NewBuffer(tensor.FromSlice(table, rows*h, 1)), shape: AheadShape{Rows: rows, Steps: h, Keyed: series >= 0}}
		s, err := shapeJSON(mod.shape)
		return Learned{Module: mod, Shape: s, Columns: cols, Labels: []string{c.Target}, MAE: mae}, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s AheadShape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("a forecast's shape: %w", err)
		}
		return NewAhead(s), nil
	},
}

// yesNo reports whether every filled cell is a yes or a no.
func yesNo(cells []string) bool {
	for _, v := range cells {
		switch strings.ToLower(v) {
		case "", "yes", "no", "y", "n", "true", "false", "t", "f":
		default:
			return false
		}
	}
	return true
}

// histories returns each series' values at every step from its first to
// the table's last, NaN where a step has none and summed where it has
// several: the rows in order when there is no date column.
func histories(c Cells, value, when, series int, names []string, times []time.Time, cad cadence) [][]float32 {
	if when < 0 {
		var s []float32
		for _, r := range c.Rows {
			f, ok := schema.ParseNumber(r[value])
			if !ok {
				f = math.NaN()
			}
			s = append(s, float32(f))
		}
		return [][]float32{s}
	}
	of := func(i int) int { return 0 }
	n := 1
	if series >= 0 {
		at := map[string]int{}
		for k, v := range names {
			at[v] = k
		}
		of = func(i int) int {
			if k, ok := at[strings.TrimSpace(c.Rows[i][series])]; ok {
				return k
			}
			return -1
		}
		n = len(names)
	}
	first := make([]int, n)
	for k := range first {
		first[k] = math.MaxInt
	}
	last := math.MinInt
	for i, t := range times {
		if k := of(i); k >= 0 && !t.IsZero() {
			s := cad.slot(t)
			first[k], last = min(first[k], s), max(last, s)
		}
	}
	out := make([][]float32, n)
	for k := range out {
		if first[k] == math.MaxInt {
			continue
		}
		out[k] = make([]float32, last-first[k]+1)
		for i := range out[k] {
			out[k][i] = float32(math.NaN())
		}
	}
	for i, t := range times {
		k := of(i)
		f, ok := schema.ParseNumber(c.Rows[i][value])
		if k < 0 || t.IsZero() || !ok {
			continue
		}
		at := cad.slot(t) - first[k]
		if v := out[k][at]; v != v {
			out[k][at] = float32(f)
		} else {
			out[k][at] = v + float32(f)
		}
	}
	return out
}

// AheadShape is what sizes an Ahead.
type AheadShape struct {
	Rows, Steps int
	// Keyed says the input leads with the row's index; otherwise there
	// is one row.
	Keyed bool
}

// Ahead answers from a table of values worked out when it was taught:
// a forecast's value for a series and a number of steps ahead. Forward
// maps x, shape [batch, 2] (the series' index, the steps ahead) or
// [batch, 1] (the steps ahead) for one row, to [batch, 1]. Steps ahead
// are rounded and kept between 1 and Steps.
type Ahead struct {
	Table *tensor.Param // Float32 [Rows*Steps, 1]
	shape AheadShape
}

// NewAhead returns an Ahead of shape s whose table is zero, for saved
// weights to be loaded into.
func NewAhead(s AheadShape) *Ahead {
	return &Ahead{Table: tensor.NewBuffer(tensor.Zeros(tensor.Float32, max(s.Rows*s.Steps, 1), 1)), shape: s}
}

// Forward looks up each row of x.
func (l *Ahead) Forward(x *tensor.Tensor) *tensor.Tensor {
	if err := x.Err(); err != nil {
		return x
	}
	s := l.shape
	in := 1
	if s.Keyed {
		in = 2
	}
	if x.Rank() != 2 || x.Shape()[1] != in {
		return tensor.Failed(fmt.Errorf("ahead: input %v, want [batch, %d]: %w", x.Shape(), in, tensor.ErrShape))
	}
	n := x.Shape()[0]
	f := func(v float64) *tensor.Tensor { return tensor.Scalar[float32](float32(v)) }
	step := x.Shrink([][2]int{{0, n}, {in - 1, in}})
	// NaN, from an empty cell, reads as the first step.
	step = tensor.Where(step.Equal(step), step, f(1))
	idx := step.Maximum(f(1)).Minimum(f(float64(s.Steps))).Sub(f(0.5))
	if s.Keyed {
		row := x.Shrink([][2]int{{0, n}, {0, 1}}).Maximum(f(0)).Minimum(f(float64(s.Rows - 1)))
		idx = idx.Add(row.Mul(f(float64(s.Steps))))
	}
	return l.Table.Value().Gather(0, idx.Cast(tensor.Int32))
}
