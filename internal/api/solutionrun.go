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
	"bytes"
	"cmp"
	"context"
	"encoding/csv"
	"errors"
	"fmt"
	"io"
	"math"
	"os"
	"slices"
	"strconv"
	"strings"
	"sync"
	"time"
	"unicode"
	"unicode/utf8"

	"connectrpc.com/connect"
	"golang.org/x/sync/singleflight"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/ask"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/safe"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/tidy"
	"github.com/gsoultan/mimir-server/internal/training"
)

// A solution built by a person reads a list of rows, asks each row its
// questions in order (each answered by a model through the rowAsker
// scorings use, by another solution, or by an order forecast), works out
// its combined answers, and then shapes the result (solutionshape.go).

const (
	// solutionTryRows is how many rows TrySolution answers.
	solutionTryRows = 20
	// maxAnswerRows is how many rows one AnswerSolution call may send.
	maxAnswerRows = 100
	// maxSolutionDepth is how deep solutions may ask solutions: one that
	// asks one that asks a third.
	maxSolutionDepth = 3
	// maxNestedAsks is how many questions a solution may reach through
	// the solutions it asks, all levels together. Its own questions have
	// no limit; this stops a few solutions that each ask the next one
	// many times from multiplying into billions of questions per row.
	maxNestedAsks = 10_000
	// forecastQuestionDays is the window an order forecast question asks
	// about: will they order in the next 30 days, and how much.
	forecastQuestionDays = 30
)

// answersOf names how architecture a answers, for people and the builder.
func answersOf(a arch.Architecture) string {
	switch a.Answers() {
	case arch.Class:
		return "label"
	case arch.Number:
		return "number"
	case arch.Ranked:
		return "ranked"
	case arch.Several:
		return "several"
	case arch.Details:
		return "details"
	}
	return ""
}

// stepSource finds what answers a solution's questions, for one team:
// models, other solutions and order forecasts. Forecasts are read once.
type stepSource struct {
	team     string
	model    func(id string) (store.Model, error)
	solution func(id string) (store.Solution, error)
	// askedBy are the columns forecast id is asked by: the customer for
	// one from orders, a history's own for the rest.
	askedBy   func(id string) []string
	forecasts map[string]*planForecast
	failures  map[string]string
	forecast  func(id string) (*planForecast, string)
	mu        sync.Mutex
	// reached keeps, by solution id, how many questions per row asking
	// that solution comes to, all levels down.
	reached map[string]int
	// readList reads a list a lookup brings columns from, by its name in
	// the steps; nil reads none.
	readList func(st store.SolutionSteps, name string) ([]string, [][]string, error)
}

// useLists makes joins read lists, as loaded for a run or a try.
func (src *stepSource) useLists(lists map[string]extraList) {
	src.readList = func(_ store.SolutionSteps, name string) ([]string, [][]string, error) { return listRows(lists, name) }
}

// listRows finds the list called name among lists.
func listRows(lists map[string]extraList, name string) ([]string, [][]string, error) {
	l, ok := lists[listKey(name)]
	if !ok {
		return nil, nil, fmt.Errorf("there's no list called %s; add it first", name)
	}
	return l.header, l.rows, nil
}

// nestedAsks counts the questions per row that steps reach through the
// solutions they ask, all levels down, before any is planned. It stops
// counting past maxNestedAsks, and leaves cycles and depth to planning,
// which says what is wrong with them.
func (src *stepSource) nestedAsks(st store.SolutionSteps, depth int) int {
	n := 0
	for _, q := range st.Questions {
		if q.SolutionID == "" || depth >= maxSolutionDepth {
			continue
		}
		src.mu.Lock()
		got, ok := src.reached[q.SolutionID]
		src.mu.Unlock()
		if !ok {
			sub, err := src.solution(q.SolutionID)
			if err != nil {
				continue
			}
			got = min(len(sub.Steps.Questions)+src.nestedAsks(sub.Steps, depth+1), maxNestedAsks+1)
			src.mu.Lock()
			if src.reached == nil {
				src.reached = map[string]int{}
			}
			src.reached[q.SolutionID] = got
			src.mu.Unlock()
		}
		n = min(n+got, maxNestedAsks+1)
	}
	return n
}

// sourceFor returns a stepSource for team.
func (s *Service) sourceFor(ctx context.Context, team string) *stepSource {
	src := &stepSource{team: team, forecasts: map[string]*planForecast{}, failures: map[string]string{}}
	// Each model and solution is read once per plan, however many
	// questions, here or in the solutions asked, name it.
	models := map[string]store.Model{}
	solutions := map[string]store.Solution{}
	src.model = func(id string) (store.Model, error) {
		src.mu.Lock()
		m, ok := models[id]
		src.mu.Unlock()
		if ok {
			return m, nil
		}
		m, err := s.store.Get(ctx, id)
		if err == nil && m.TeamID != team {
			err = store.ErrNotFound
		}
		if err == nil {
			src.mu.Lock()
			models[id] = m
			src.mu.Unlock()
		}
		return m, err
	}
	src.solution = func(id string) (store.Solution, error) {
		src.mu.Lock()
		sol, ok := solutions[id]
		src.mu.Unlock()
		if ok {
			return sol, nil
		}
		sol, err := s.store.GetSolution(ctx, id)
		if err == nil && sol.TeamID != team {
			err = store.ErrNotFound
		}
		if err == nil {
			src.mu.Lock()
			solutions[id] = sol
			src.mu.Unlock()
		}
		return sol, err
	}
	asked := map[string][]string{}
	src.askedBy = func(id string) []string {
		src.mu.Lock()
		cols, ok := asked[id]
		src.mu.Unlock()
		if ok {
			return cols
		}
		cols = []string{forecast.ColCustomer}
		if fc, err := s.store.GetVisitForecast(ctx, id); err == nil && fc.TeamID == team {
			cols = askedBy(fc)
		}
		src.mu.Lock()
		asked[id] = cols
		src.mu.Unlock()
		return cols
	}
	src.forecast = func(id string) (*planForecast, string) {
		src.mu.Lock()
		defer src.mu.Unlock()
		if f, ok := src.forecasts[id]; ok {
			return f, src.failures[id]
		}
		fc, err := s.store.GetVisitForecast(ctx, id)
		if err != nil || fc.TeamID != team {
			src.forecasts[id], src.failures[id] = nil, "It was deleted. Pick another one."
			return nil, src.failures[id]
		}
		f, why := s.histories.get(fc, func() (*planForecast, string) { return s.planForecastOf(ctx, fc) })
		src.forecasts[id], src.failures[id] = f, why
		return f, why
	}
	return src
}

// historyCache keeps order forecasts made ready to answer for a few
// minutes, so an app asking about a few rows at a time doesn't read the
// whole order history each time.
type historyCache struct {
	mu   sync.Mutex
	kept map[string]keptForecast
	// loading makes calls that miss together read the history once:
	// each read holds a whole order history in memory.
	loading singleflight.Group
}

type keptForecast struct {
	f      *planForecast
	taught time.Time
	at     time.Time
}

// historyFresh is how long a forecast made ready is kept.
const historyFresh = 5 * time.Minute

type loadedForecast struct {
	f   *planForecast
	why string
}

func (c *historyCache) get(fc store.VisitForecast, load func() (*planForecast, string)) (*planForecast, string) {
	c.mu.Lock()
	k, ok := c.kept[fc.ID]
	c.mu.Unlock()
	if ok && k.taught.Equal(fc.TaughtAt) && time.Since(k.at) < historyFresh {
		return k.f, ""
	}
	v, _, _ := c.loading.Do(fc.ID+"|"+fc.TaughtAt.String(), func() (any, error) {
		f, why := load()
		if why == "" {
			c.keep(fc, f)
		}
		return loadedForecast{f, why}, nil
	})
	got := v.(loadedForecast)
	return got.f, got.why
}

// keep keeps f, dropping the forecasts that are no longer fresh so their
// histories don't stay in memory until the next one is kept.
func (c *historyCache) keep(fc store.VisitForecast, f *planForecast) {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.kept == nil {
		c.kept = map[string]keptForecast{}
	}
	for id, k := range c.kept {
		if time.Since(k.at) >= historyFresh {
			delete(c.kept, id)
		}
	}
	if len(c.kept) > 16 {
		clear(c.kept)
	}
	c.kept[fc.ID] = keptForecast{f: f, taught: fc.TaughtAt, at: time.Now()}
}

// planQuestion is one question ready to ask: its rowAsker and the names
// of the columns its answers fill (without its problem column). only,
// when set, says which rows it asks about.
type planQuestion struct {
	label string
	q     rowAsker
	names []string
	only  *condGroup
}

// solutionPlan is a solution's steps made ready for a list with header.
type solutionPlan struct {
	header    []string
	lookups   []lookupPlan
	questions []planQuestion
	combines  []combiner
	// split is the first combine that needs the whole list: it and the
	// ones after it are worked out once every row is answered.
	split int
	// at finds a column's place in a row, by its name in lower case.
	at map[string]int
	// checks, when set, counts what each step did, for a try.
	checks *stepChecks
	// columns is every row's header: the list's columns, every answer's,
	// every combined answer's, then colProblem.
	columns []string
	// main is the column that is the answer.
	main string
}

// added is how many columns the plan adds after the list's own.
func (p solutionPlan) added() int { return len(p.columns) - len(p.header) }

// planSolution makes steps ready for a list with header; depth is how
// deep it is (1 for a solution itself) and path the solutions above it.
// failure says, for people, what's wrong.
func (s *Service) planSolution(ctx context.Context, header []string, st store.SolutionSteps, src *stepSource, depth int, path []string) (solutionPlan, string) {
	p := solutionPlan{header: header}
	known := append([]string(nil), header...)
	// Counted once, from the top, before anything is planned.
	if len(path) <= 1 {
		if src.nestedAsks(st, depth) > maxNestedAsks {
			return p, fmt.Sprintf("The solutions this one asks add up to more than %d questions for each row. Ask fewer solutions, or ask their models directly.", maxNestedAsks)
		}
	}
	read := src.readList
	if read == nil || depth > 1 {
		// A solution asked by another, or answering the API, reads its
		// own saved lists.
		var loaded map[string]extraList
		read = func(st store.SolutionSteps, name string) ([]string, [][]string, error) {
			if loaded == nil {
				self := ""
				if len(path) > 0 {
					self = path[len(path)-1]
				}
				var failure string
				if loaded, failure = s.loadLists(ctx, st.Lists, nil, self, src.team); failure != "" {
					return nil, nil, errors.New(strings.TrimSuffix(failure, "."))
				}
			}
			return listRows(loaded, name)
		}
	}
	for _, l := range st.Joins {
		lh, lrows, err := read(st, l.List)
		if err != nil {
			return p, fmt.Sprintf("The list %s can't be read: %v", l.List, err)
		}
		lp, err := newLookup(l, known, lh, lrows)
		if err != nil {
			return p, err.Error() + "."
		}
		for i, n := range lp.names {
			lp.names[i] = unique(known, n)
			known = append(known, lp.names[i])
		}
		p.lookups = append(p.lookups, lp)
	}
	// words are the answers' columns that hold words, never a number
	// ("Will they order? why"), each with its question's answer column.
	words := map[string]string{}
	for _, q := range st.Questions {
		// A later question reads the list and every earlier answer.
		var only *condGroup
		if len(q.OnlyWhen) > 0 {
			g, err := newCondGroup(q.Label+": only ask when", q.Match, q.OnlyWhen, known)
			if err != nil {
				return p, err.Error() + "."
			}
			if g.listWide() {
				return p, fmt.Sprintf("%s: only ask when can't compare with the whole list. Use keep only some rows after the questions instead.", q.Label)
			}
			only = &g
		}
		var ra rowAsker
		var failure string
		switch {
		case q.SolutionID != "":
			ra, failure = s.solutionAsker(ctx, q, known, src, depth, path)
		case q.ForecastID != "":
			ra, failure = s.forecastAsker(ctx, q, known, src)
		default:
			m, err := src.model(q.ModelID)
			if err != nil {
				return p, fmt.Sprintf("The model for %q was deleted. Pick another one.", q.Label)
			}
			ra, failure = s.newRowAsker(ctx, m, known, q.Matches)
			if failure != "" {
				failure = fmt.Sprintf("%s: %s", q.Label, failure)
			}
		}
		if failure != "" {
			return p, failure
		}
		pq := planQuestion{label: q.Label, q: ra, only: only}
		for i, c := range ra.added[:len(ra.added)-1] {
			// The answer takes the question's name; the rest add theirs:
			// "Will it fail? confidence".
			name := q.Label
			if i > 0 {
				name = q.Label + " " + c
			}
			name = unique(known, name)
			if i > 0 && wordColumns[c] {
				words[strings.ToLower(name)] = pq.names[0]
			}
			pq.names = append(pq.names, name)
			known = append(known, name)
		}
		p.questions = append(p.questions, pq)
	}
	p.split = -1
	for _, c := range st.Combines {
		cb, err := newCombiner(c, known, words)
		if err != nil {
			return p, err.Error() + "."
		}
		switch {
		case cb.keep != nil:
		case cb.replace:
			cb.at = slices.IndexFunc(known, func(k string) bool { return strings.EqualFold(k, cb.name) })
		default:
			cb.name = unique(known, cb.name)
			cb.at = len(known)
			known = append(known, cb.name)
		}
		if p.split < 0 && cb.listWide() {
			p.split = len(p.combines)
		}
		p.combines = append(p.combines, cb)
	}
	if p.split < 0 {
		p.split = len(p.combines)
	}
	p.columns = append(known, unique(known, colProblem))
	p.at = make(map[string]int, len(p.columns))
	for i, c := range p.columns[:len(p.columns)-1] {
		if _, ok := p.at[strings.ToLower(c)]; !ok {
			p.at[strings.ToLower(c)] = i
		}
	}
	p.main = mainColumn(st, p.columns[len(header):len(p.columns)-1])
	return p, ""
}

// mainColumn is the column of added that is the answer: the one the
// result names, else the last combined answer, else the first question's.
func mainColumn(st store.SolutionSteps, added []string) string {
	if m := st.Result.Main; m != "" {
		for _, c := range added {
			if strings.EqualFold(c, m) {
				return c
			}
		}
	}
	if n := len(st.Combines); n > 0 {
		for _, c := range added {
			if strings.EqualFold(c, st.Combines[n-1].Name) {
				return c
			}
		}
	}
	if len(added) > 0 {
		return added[0]
	}
	return ""
}

// solutionAsker asks another solution about each row: its answers, with
// its main answer first, and a problem cell. Its own columns come from the
// list or earlier answers of the same name, or the ones q matches.
func (s *Service) solutionAsker(ctx context.Context, q store.SolutionQuestion, known []string, src *stepSource, depth int, path []string) (rowAsker, string) {
	sub, err := src.solution(q.SolutionID)
	if err != nil {
		return rowAsker{}, fmt.Sprintf("The solution for %q was deleted. Pick another one.", q.Label)
	}
	if slices.Contains(path, sub.ID) {
		return rowAsker{}, fmt.Sprintf("%q asks %s, which asks it back. A solution can't ask itself.", q.Label, sub.Name)
	}
	if depth >= maxSolutionDepth {
		return rowAsker{}, fmt.Sprintf("%q asks %s, which goes more than %d solutions deep. Ask its models directly instead.", q.Label, sub.Name, maxSolutionDepth)
	}
	// The other solution reads the list's columns under its own names.
	header := slices.Clone(known)
	for want, from := range q.Matches {
		if i := slices.Index(known, from); i >= 0 && want != "" && !slices.Contains(known, want) {
			header[i] = want
		}
	}
	sp, failure := s.planSolution(ctx, header, sub.Steps, src, depth+1, append(slices.Clone(path), sub.ID))
	if failure != "" {
		return rowAsker{}, fmt.Sprintf("%s (in %s): %s", q.Label, sub.Name, failure)
	}
	if sp.listWide() {
		return rowAsker{}, fmt.Sprintf("%s: %s compares rows with its whole list, so it can't answer one row at a time. Ask its models directly, or move that step into this solution.", q.Label, sub.Name)
	}
	added := sp.columns[len(header) : len(sp.columns)-1]
	order := make([]int, 0, len(added))
	for i, c := range added {
		if c == sp.main {
			order = append([]int{i}, order...)
		} else {
			order = append(order, i)
		}
	}
	names := make([]string, 0, len(added)+1)
	for _, i := range order {
		names = append(names, added[i])
	}
	names = append(names, colProblem)
	n := len(header)
	return rowAsker{added: names, ask: func(row []string) asked {
		out, bad := sp.answer(row[:min(len(row), n)])
		if out == nil {
			// It leaves the row out: no answers.
			return asked{cells: make([]string, len(names))}
		}
		cells := make([]string, 0, len(names))
		for _, i := range order {
			cells = append(cells, out[n+i])
		}
		return asked{cells: append(cells, out[len(out)-1]), bad: bad}
	}}, ""
}

// forecastColumns are what an order forecast question adds after its
// main answer, the expected sales.
var forecastColumns = []string{"chance", "amount", "why"}

// singleColumns are what a model from orders adds after its answer.
var singleColumns = []string{"why"}

// wordColumns are the columns a question adds that hold words, never a
// number, so math can't read them.
var wordColumns = map[string]bool{"why": true, colSuggestions: true}

// forecastAsker asks an order forecast about each row's customer: what
// they are expected to order in the next forecastQuestionDays days (the
// chance times the amount), the chance, the amount and why.
func (s *Service) forecastAsker(ctx context.Context, q store.SolutionQuestion, known []string, src *stepSource) (rowAsker, string) {
	f, why := src.forecast(q.ForecastID)
	if why != "" {
		return rowAsker{}, fmt.Sprintf("%s: %s", q.Label, why)
	}
	if f.general != nil {
		return s.historyAsker(ctx, q, known, f)
	}
	id := slices.Index(known, cmpOr(q.Matches[forecast.ColCustomer], forecast.ColCustomer))
	if id < 0 {
		id = slices.Index(known, suggest(known, forecast.ColCustomer))
	}
	if id < 0 {
		return rowAsker{}, fmt.Sprintf("%s: pick the column with the customer id; the forecast knows customers by it.", q.Label)
	}
	var chance, amount planModel
	var err error
	if f.question != store.QuestionAmount {
		if chance, err = newPlanModel(f.chance); err != nil {
			return rowAsker{}, fmt.Sprintf("%s: %v", q.Label, err)
		}
	}
	if f.question != store.QuestionChance {
		if amount, err = newPlanModel(f.amount); err != nil {
			return rowAsker{}, fmt.Sprintf("%s: %v", q.Label, err)
		}
	}
	today := forecast.Day(time.Now())
	ahead := cmp.Or(f.ahead, forecastQuestionDays)
	window := strconv.Itoa(ahead)
	added := append([]string{"expected"}, forecastColumns...)
	if f.question != "" {
		// A model from orders answers its one number, and why.
		added = append([]string{colAnswer}, singleColumns...)
	}
	added = append(added, colProblem)
	timeout := cmp.Or(s.PredictTimeout, DefaultPredictTimeout)
	ask1 := func(pm planModel, fields map[string]string) (runtime.Result, error) {
		in := make(map[string]string, len(fields)+2)
		for k, v := range fields {
			if reads(pm.m, k) {
				in[k] = v
			}
		}
		if pm.window {
			in[windowColumn] = window
		}
		if pm.within {
			in[arch.WithinColumn] = window
		}
		input, err := ask.Encode(pm.a, pm.m.Columns, pm.m.Features, in, nil, nil)
		if err != nil {
			return runtime.Result{}, err
		}
		actx, cancel := context.WithTimeout(ctx, timeout)
		defer cancel()
		load := func() ([]byte, error) { return s.store.Weights(pm.m.ID) }
		open := func() (runtime.Weights, error) { return s.store.OpenWeights(pm.m.ID) }
		return s.answer(actx, pm.m, pm.a, pm.spec, load, open, input)
	}
	return rowAsker{added: added, ids: []int{id}, ask: func(row []string) asked {
		cust := ""
		if id < len(row) {
			cust = strings.TrimSpace(row[id])
		}
		if cust == "" {
			return problem(len(added), "no customer id")
		}
		o := f.history.Outlook(cust, today, ahead)
		fields := o.Map()
		fields[forecast.ColSnapshot] = forecast.Date(today)
		if f.question == store.QuestionAmount {
			a, err := ask1(amount, fields)
			if err != nil || len(a.Output) == 0 {
				if ctx.Err() != nil {
					return problem(len(added), "stopped")
				}
				return problem(len(added), "the model couldn't answer")
			}
			amt := math.Round(o.AvgAmount)
			if v := float64(a.Output[0]); v > 0 && !math.IsInf(v, 0) && !math.IsNaN(v) {
				amt = math.Round(v)
			}
			return asked{cells: []string{roundCell(amt), o.Reason, ""}}
		}
		c, err := ask1(chance, fields)
		if err != nil || chance.positive >= len(c.Probability) {
			if ctx.Err() != nil {
				return problem(len(added), "stopped")
			}
			return problem(len(added), "the forecast couldn't answer")
		}
		p := float64(c.Probability[chance.positive])
		if f.question == store.QuestionChance {
			return asked{cells: []string{strconv.FormatFloat(p, 'f', 4, 64), o.Reason, ""}}
		}
		amt := math.Round(o.AvgAmount)
		if a, err := ask1(amount, fields); err == nil && len(a.Output) > 0 {
			if v := float64(a.Output[0]); v > 0 && !math.IsInf(v, 0) && !math.IsNaN(v) {
				amt = math.Round(v)
			}
		}
		return asked{cells: []string{
			roundCell(p * amt * o.Boost), strconv.FormatFloat(p, 'f', 4, 64), roundCell(amt), o.Reason, "",
		}}
	}}, ""
}

// answer answers one row: the row as long as the list's header, the
// columns lookups bring, every answer, combined answer and the problem
// cell. bad says a question couldn't be answered; out is nil when a step
// leaves the row out. Steps that need the whole list are left empty here
// and worked out by finish.
func (p solutionPlan) answer(row []string) (out []string, bad bool) {
	out = make([]string, len(p.header), len(p.columns))
	copy(out, row)
	for _, l := range p.lookups {
		cells, drop := l.cells(out)
		if drop {
			return nil, false
		}
		out = append(out, cells...)
	}
	env := p.env(&out)
	var problems []string
	for i, q := range p.questions {
		if q.only != nil && !q.only.holds(env) {
			out = append(out, make([]string, len(q.names))...)
			continue
		}
		p.checks.asked(i)
		got := q.q.ask(out)
		n := len(got.cells) - 1
		out = append(out, got.cells[:n]...)
		if got.bad || got.cells[n] != "" {
			problems = append(problems, q.label+": "+got.cells[n])
			bad = true
		}
	}
	out = out[:len(p.columns)-1]
	for i, c := range p.combines[:p.split] {
		if !p.work(i, c, env, out) {
			return nil, bad
		}
	}
	return append(out, strings.Join(problems, "; ")), bad
}

// colAt finds column col in at, whose names are in lower case, ignoring
// col's case. It makes nothing for a name of plain letters up to 128
// long: steps read a column for every row.
func colAt(at map[string]int, col string) (int, bool) {
	if i, ok := at[col]; ok {
		return i, true
	}
	var buf [128]byte
	if len(col) > len(buf) {
		i, ok := at[strings.ToLower(col)]
		return i, ok
	}
	b := buf[:len(col)]
	for k := 0; k < len(col); k++ {
		c := col[k]
		if c >= utf8.RuneSelf {
			i, ok := at[strings.ToLower(col)]
			return i, ok
		}
		if 'A' <= c && c <= 'Z' {
			c += 'a' - 'A'
		}
		b[k] = c
	}
	i, ok := at[string(b)]
	return i, ok
}

// env reads the cells of the row out points to by column name.
func (p solutionPlan) env(out *[]string) *mathEnv {
	return &mathEnv{get: func(col string) string {
		if i, ok := colAt(p.at, col); ok && i < len(*out) {
			return (*out)[i]
		}
		return ""
	}}
}

// work works step i, c, out into row; false means it leaves the row out.
func (p solutionPlan) work(i int, c combiner, env *mathEnv, row []string) bool {
	cur := ""
	if c.at >= 0 {
		cur = row[c.at]
	}
	cell, keep, rule := c.workEnv(env, cur)
	if c.at >= 0 {
		row[c.at] = cell
	}
	p.checks.worked(i, rule, keep, cell)
	return keep
}

// forRows is p for the per row API, which answers each row an app sends
// whatever the steps that pick rows say: no keep step leaves a row out,
// and a row a looked-up list doesn't hold gets that list's columns
// empty. An app sends a row to get its answers, and keep steps that
// compare with the whole list can't judge a row sent alone. leftOut says
// when a whole run would leave the row out.
func (p solutionPlan) forRows() solutionPlan {
	var kept []combiner
	split := -1
	for _, c := range p.combines {
		if c.keep != nil {
			continue
		}
		if split < 0 && c.listWide() {
			split = len(kept)
		}
		kept = append(kept, c)
	}
	if split < 0 {
		split = len(kept)
	}
	q := p
	q.combines, q.split = kept, split
	q.lookups = make([]lookupPlan, len(p.lookups))
	for i, l := range p.lookups {
		l.drop = false
		q.lookups[i] = l
	}
	return q
}

// leftOut says why a run of p over the whole list would leave out row,
// answered by p.forRows(), or "" when it wouldn't. Keep steps that
// compare with the whole list aren't judged.
func (p solutionPlan) leftOut(row []string) string {
	out := row[:len(p.header):len(p.header)]
	for _, l := range p.lookups {
		cells, drop := l.cells(out)
		if drop {
			return fmt.Sprintf("A run over the whole list would leave this row out: %s has no row for it.", l.name)
		}
		out = append(slices.Clone(out), cells...)
	}
	env := p.env(&row)
	for _, c := range p.combines {
		if c.keep == nil || c.listWide() {
			continue
		}
		if _, keep, _ := c.workEnv(env, ""); !keep {
			return "A run over the whole list would leave this row out: a step keeps only some rows, and this one isn't among them."
		}
	}
	return ""
}

// listWide reports whether some steps need the whole list.
func (p solutionPlan) listWide() bool { return p.split < len(p.combines) }

// finish works out the steps that need the whole list over rows, in
// order, as answer left them; a row such a step leaves out becomes nil.
func (p solutionPlan) finish(rows [][]string) {
	for k, c := range p.combines[p.split:] {
		var live [][]string
		var where []int
		for i, r := range rows {
			if r != nil {
				live = append(live, r)
				where = append(where, i)
			}
		}
		lists := map[*mathNode][]mval{}
		for _, n := range c.listNodes() {
			lists[n] = workList(n, live, func(row []string, col string) string {
				if i, ok := colAt(p.at, col); ok && i < len(row) {
					return row[i]
				}
				return ""
			})
		}
		for j, r := range live {
			env := p.env(&r)
			env.row, env.list = j, lists
			if !p.work(p.split+k, c, env, r) {
				rows[where[j]] = nil
			}
		}
	}
}

// needs returns the list columns steps read, in the order first read,
// mapped through each question's matches: what a question that asks the
// solution must find in another list.
func (s *Service) needs(st store.SolutionSteps, src *stepSource, depth int) []string {
	var out []string
	// made are the answers' names so far; an answer's other columns
	// start with its name: "Fruit confidence".
	var made []string
	isMade := func(c string) bool {
		c = strings.ToLower(c)
		return slices.ContainsFunc(made, func(m string) bool { return c == m || strings.HasPrefix(c, m+" ") })
	}
	add := func(c string) {
		if c != "" && !isMade(c) && !slices.Contains(out, c) {
			out = append(out, c)
		}
	}
	for _, l := range st.Joins {
		add(l.Column)
		for _, b := range l.Bring {
			made = append(made, strings.ToLower(b))
		}
	}
	addConds := func(cs []store.SolutionCondition) {
		for _, c := range cs {
			add(c.Column)
			add(c.ValueColumn)
		}
	}
	addMath := func(src string) {
		if n, err := parseMath(src); err == nil {
			for _, col := range n.columns(nil) {
				if !strings.EqualFold(col, "today") {
					add(col)
				}
			}
		}
	}
	for _, q := range st.Questions {
		addConds(q.OnlyWhen)
		switch {
		case q.SolutionID != "":
			if sub, err := src.solution(q.SolutionID); err == nil && depth < maxSolutionDepth {
				for _, c := range s.needs(sub.Steps, src, depth+1) {
					add(cmpOr(q.Matches[c], c))
				}
			}
		case q.ForecastID != "":
			for _, c := range src.askedBy(q.ForecastID) {
				add(cmpOr(q.Matches[c], c))
			}
		default:
			if m, err := src.model(q.ModelID); err == nil {
				for _, c := range modelReads(m) {
					add(cmpOr(q.Matches[c], c))
				}
			}
		}
		made = append(made, strings.ToLower(q.Label))
	}
	for _, c := range st.Combines {
		addMath(c.Math)
		addMath(c.OtherwiseMath)
		addConds(c.When)
		for _, r := range c.Rules {
			addConds(r.Conditions())
			addMath(r.Math)
		}
		if c.Kind != store.CombineKeep && !c.Replace {
			made = append(made, strings.ToLower(c.Name))
		}
	}
	return out
}

// modelReads are the columns model m reads.
func modelReads(m store.Model) []string {
	var names []string
	for _, c := range m.Columns {
		names = append(names, c.Name)
	}
	if len(names) == 0 {
		names = m.Features
	}
	return names
}

// readHeader reads a CSV's header, cleaned.
func readHeader(rows []byte) (*csv.Reader, []string, error) {
	cr := csv.NewReader(bytes.NewReader(rows))
	cr.FieldsPerRecord, cr.LazyQuotes = -1, true
	header, err := cr.Read()
	if err != nil {
		return nil, nil, errors.New("The rows can't be read: send a CSV with a header row.")
	}
	for i := range header {
		header[i] = cleanHeader(header[i])
	}
	return cr, header, nil
}

// storedRows reads a saved solution's rows: its upload, its dataset's, or
// its query's, read again through its connection so each run answers
// about the list as it is now.
func (s *Service) storedRows(ctx context.Context, sol store.Solution) ([]byte, string) {
	switch {
	case sol.FromQuery():
		r, err := dbsource.Fetch(ctx, sol.Driver, sol.DSN, sol.Query, training.MaxRows, s.store.RefuseOwnDatabase)
		if err != nil {
			return nil, fmt.Sprintf("The query didn't give the list: %v", strings.TrimPrefix(err.Error(), "dbsource: bad query: "))
		}
		b := r.CSV()
		if len(b) > maxCSVBytes {
			return nil, fmt.Sprintf("The query gives more than %d MB. Pick fewer rows or columns under Change.", maxCSVBytes>>20)
		}
		return b, ""
	case sol.Upload():
		b, err := os.ReadFile(s.store.SolutionRowsPath(sol.ID))
		if err != nil {
			return nil, "The uploaded rows are gone. Upload the file again under Change."
		}
		return b, ""
	}
	b, err := s.store.ReadDataset(sol.DatasetID)
	if err != nil {
		return nil, "The dataset these rows came from was deleted. Pick other rows under Change."
	}
	return b, ""
}

// requestRows reads the rows a request names: rows sent (CSV or Excel), a
// dataset, a query through a saved connection, or a saved solution's.
// upload is set for rows sent, as CSV; source says where they came from,
// in words. A query's rows are read here; querySource says what a saved
// solution keeps to read them again.
func (s *Service) requestRows(ctx context.Context, in *mimirv1.SolutionRows, solutionID string) (rows, upload []byte, datasetID, source string, err error) {
	ways := 0
	for _, given := range []bool{len(in.GetCsv()) > 0, in.GetDatasetId() != "", fromQuery(in)} {
		if given {
			ways++
		}
	}
	if ways > 1 {
		return nil, nil, "", "", invalid("Give the rows one way: a file, a dataset or a query.")
	}
	switch {
	case len(in.GetCsv()) > 0:
		b, err := listFile(in.GetCsv())
		if err != nil {
			return nil, nil, "", "", err
		}
		return b, b, "", "an uploaded file", nil
	case in.GetDatasetId() != "":
		d, err := s.getDataset(ctx, in.GetDatasetId())
		if err != nil {
			return nil, nil, "", "", err
		}
		if d.Kind != store.DatasetTable {
			return nil, nil, "", "", invalid("%s isn't a table; pick a table dataset.", d.Name)
		}
		b, err := s.store.ReadDataset(d.ID)
		if err != nil {
			return nil, nil, "", "", s.internal(ctx, err)
		}
		return b, nil, d.ID, d.Name, nil
	case fromQuery(in):
		b, err := s.queryRows(ctx, in)
		return b, nil, "", "a query", err
	case solutionID != "":
		sol, err := s.getSolution(ctx, solutionID)
		if err != nil {
			return nil, nil, "", "", err
		}
		b, failure := s.storedRows(ctx, sol)
		if failure != "" {
			return nil, nil, "", "", connect.NewError(connect.CodeFailedPrecondition, errors.New(failure))
		}
		return b, nil, sol.DatasetID, "", nil
	}
	return nil, nil, "", "", invalid("Give the rows: a CSV or Excel file, a table dataset, or a query.")
}

// fromQuery says the rows are to be read through a connection.
func fromQuery(in *mimirv1.SolutionRows) bool {
	return in.GetConnection() != nil || strings.TrimSpace(in.GetQuery()) != ""
}

// queryConnection checks a list's query and the saved database or web API
// connection it reads through.
func (s *Service) queryConnection(ctx context.Context, in *mimirv1.SolutionRows) (*mimirv1.Connection, string, string, error) {
	p, _ := auth.From(ctx)
	if !p.Can(auth.DatabaseQuery) {
		return nil, "", "", connect.NewError(connect.CodePermissionDenied, errors.New("Only admins can connect a database."))
	}
	if in.GetConnection().GetConnectionId() == "" {
		return nil, "", "", invalid("Pick a saved connection to read the list through.")
	}
	query := strings.TrimSpace(in.GetQuery())
	if query == "" {
		return nil, "", "", invalid("Write the query that gives the list, or the path to call for a web API.")
	}
	conn, connID, err := s.useConnection(ctx, in.GetConnection())
	if err != nil {
		return nil, "", "", err
	}
	return conn, connID, query, nil
}

// queryRows reads a list through a saved database or web API connection.
func (s *Service) queryRows(ctx context.Context, in *mimirv1.SolutionRows) ([]byte, error) {
	conn, _, query, err := s.queryConnection(ctx, in)
	if err != nil {
		return nil, err
	}
	r, err := s.fetch(ctx, conn, query)
	if err != nil {
		return nil, err
	}
	b := r.CSV()
	if len(b) > maxCSVBytes {
		return nil, invalid("The query gives more than %d MB. Pick fewer rows or columns.", maxCSVBytes>>20)
	}
	return b, nil
}

// querySource sets where sol reads its rows from to the query in, read
// again on every run.
func (s *Service) querySource(ctx context.Context, in *mimirv1.SolutionRows, sol *store.Solution) error {
	conn, connID, query, err := s.queryConnection(ctx, in)
	if err != nil {
		return err
	}
	sol.DatasetID, sol.Driver, sol.DSN, sol.ConnectionID, sol.Query = "", conn.GetDriver(), strings.TrimSpace(conn.GetDsn()), connID, query
	return nil
}

// listFile reads a list sent as CSV or as an Excel workbook (its first
// sheet), as CSV.
func listFile(b []byte) ([]byte, error) {
	if len(b) > maxCSVBytes {
		return nil, invalid("That file is too big. Lists up to %d MB work here.", maxCSVBytes>>20)
	}
	if isWorkbook(b) {
		out, err := workbookCSV(b)
		if err != nil {
			return nil, invalid("That Excel file can't be read: %v. Save it as CSV and send that.", err)
		}
		return out, nil
	}
	return tidy.Commas(b), nil
}

// normal turns a column name into lower-case letters and digits, so
// "Customer ID" and "customer_id" match.
func normal(name string) string {
	var b strings.Builder
	for _, r := range strings.ToLower(name) {
		if unicode.IsLetter(r) || unicode.IsDigit(r) {
			b.WriteRune(r)
		}
	}
	return b.String()
}

// suggest returns the list column most likely to hold column want, or "".
func suggest(header []string, want string) string {
	w := normal(want)
	if w == "" {
		return ""
	}
	for _, h := range header {
		if normal(h) == w {
			return h
		}
	}
	for _, h := range header {
		if n := normal(h); len(n) >= 3 && (strings.Contains(n, w) || strings.Contains(w, n)) {
			return h
		}
	}
	return ""
}

// fitOf says how model m fits a list with header.
func fitOf(m store.Model, header []string) *mimirv1.ModelFit {
	f := &mimirv1.ModelFit{Kind: "model", ModelId: m.ID, ModelName: m.Name}
	a, err := scorable(m)
	if err != nil {
		f.Why = fmt.Sprintf("It %v.", err)
		if strings.HasPrefix(err.Error(), "its ") {
			f.Why = strings.ToUpper(err.Error()[:1]) + err.Error()[1:] + "."
		}
		return f
	}
	f.Answers = answersOf(a)
	f.Adds = answerColumns(a, m)[1:]
	f.Reads = modelReads(m)
	for _, n := range f.Reads {
		if reads(m, n) && slices.Contains(header, n) {
			f.Found = append(f.Found, n)
		} else {
			f.Missing = append(f.Missing, n)
			f.Suggestions = append(f.Suggestions, suggest(header, n))
		}
	}
	f.Fits = true
	return f
}

// fitOfColumns fills f with which of reads a list with header has.
func fitOfColumns(f *mimirv1.ModelFit, reads, header []string) {
	f.Reads = reads
	for _, n := range reads {
		if slices.Contains(header, n) {
			f.Found = append(f.Found, n)
		} else {
			f.Missing = append(f.Missing, n)
			f.Suggestions = append(f.Suggestions, suggest(header, n))
		}
	}
}

// fitOfSolution says how solution sol fits a list with header, as a
// question of solution parent ("" for a new one).
func (s *Service) fitOfSolution(sol store.Solution, header []string, src *stepSource, parent string) *mimirv1.ModelFit {
	f := &mimirv1.ModelFit{Kind: "solution", ModelId: sol.ID, ModelName: sol.Name, Answers: "solution"}
	switch {
	case sol.ID == parent && parent != "":
		f.Why = "This is the solution you're building; a solution can't ask itself."
		return f
	case parent != "" && s.asks(sol.Steps, parent, src, 1):
		f.Why = "It asks the solution you're building, so this one can't ask it back."
		return f
	}
	fitOfColumns(f, s.needs(sol.Steps, src, 1), header)
	f.Adds = s.solutionAdds(sol, src)
	f.Fits = true
	return f
}

// solutionAdds names the columns solution sol adds as a question, after
// its main answer, which takes the question's name.
func (s *Service) solutionAdds(sol store.Solution, src *stepSource) []string {
	needs := s.needs(sol.Steps, src, 1)
	sp, failure := s.planSolution(context.Background(), needs, sol.Steps, src, 2, []string{sol.ID})
	if failure != "" {
		return nil
	}
	var adds []string
	for _, c := range sp.columns[len(needs) : len(sp.columns)-1] {
		if c != sp.main {
			adds = append(adds, c)
		}
	}
	return adds
}

// asks reports whether steps ask solution id, directly or deeper down.
func (s *Service) asks(st store.SolutionSteps, id string, src *stepSource, depth int) bool {
	if depth > maxSolutionDepth+1 {
		return false
	}
	for _, q := range st.Questions {
		if q.SolutionID == "" {
			continue
		}
		if q.SolutionID == id {
			return true
		}
		if sub, err := src.solution(q.SolutionID); err == nil && s.asks(sub.Steps, id, src, depth+1) {
			return true
		}
	}
	return false
}

// askedBy are the columns forecast fc is asked by.
func askedBy(fc store.VisitForecast) []string {
	if fc.FromHistory() {
		return specOf(fc).Who()
	}
	return []string{forecast.ColCustomer}
}

// fitOfForecast says how order forecast fc fits a list with header.
func fitOfForecast(fc store.VisitForecast, header []string) *mimirv1.ModelFit {
	f := &mimirv1.ModelFit{Kind: "forecast", ModelId: fc.ID, ModelName: fc.Name, Answers: "forecast"}
	if fc.Single() {
		// One model: a yes or no answers with a chance, the rest a number.
		f.Answers = "number"
		if fc.Question == store.QuestionChance {
			f.Answers = "chance"
		}
	}
	if !fc.Ready() {
		f.Why = "It isn't taught yet. Teach it, and use it once its models are made."
		return f
	}
	fitOfColumns(f, askedBy(fc), header)
	f.Adds = forecastColumns
	if fc.Single() {
		f.Adds = singleColumns
	}
	f.Fits = true
	return f
}

// tryRows answers up to n rows of a list with a plan, a few at a time.
// read is how many list rows it tried; steps may leave some out.
func (s *Service) tryRows(ctx context.Context, cr *csv.Reader, p solutionPlan, n int) (out [][]string, read int, err error) {
	var rows [][]string
	for len(rows) < n {
		row, err := cr.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			var pe *csv.ParseError
			if errors.As(err, &pe) {
				continue
			}
			return nil, 0, invalid("The rows can't be read.")
		}
		rows = append(rows, row)
	}
	return s.answerAll(ctx, p, rows), len(rows), nil
}

// answerAll answers rows with plan p, scoringAsk at a time, in order,
// without the rows a step leaves out.
func (s *Service) answerAll(ctx context.Context, p solutionPlan, rows [][]string) [][]string {
	return slices.DeleteFunc(s.answerRows(ctx, p, rows), func(r []string) bool { return r == nil })
}

// answerRows answers rows with plan p, scoringAsk at a time; a row a
// step leaves out is nil, so the answers stay in line with rows.
func (s *Service) answerRows(ctx context.Context, p solutionPlan, rows [][]string) [][]string {
	out := make([][]string, len(rows))
	next := make(chan int)
	var wg sync.WaitGroup
	for range min(scoringAsk, len(rows)) {
		wg.Go(func() {
			for i := range next {
				out[i], _ = p.answerSafely(s.log, rows[i])
			}
		})
	}
	for i := range rows {
		if ctx.Err() != nil {
			break
		}
		next <- i
	}
	close(next)
	wg.Wait()
	if p.listWide() && ctx.Err() == nil {
		if err := safe.Run(s.log, "working out steps over the whole list", func() { p.finish(out) }); err != nil {
			for _, r := range out {
				if r != nil {
					r[len(r)-1] = rowPanic
				}
			}
		}
	}
	return out
}

// solver runs queued solution runs in the background, one at a time.
type solver struct {
	kick    chan struct{}
	mu      sync.Mutex
	running map[string]context.CancelFunc // by run id
}

func (sv *solver) init() {
	sv.mu.Lock()
	defer sv.mu.Unlock()
	if sv.kick == nil {
		sv.kick = make(chan struct{}, 1)
		sv.running = map[string]context.CancelFunc{}
	}
}

func (sv *solver) cancel(ids ...string) {
	sv.mu.Lock()
	defer sv.mu.Unlock()
	for _, id := range ids {
		if c, ok := sv.running[id]; ok {
			c()
		}
	}
}

// KickSolutions asks the solution runner to look at the queue now.
func (s *Service) KickSolutions() {
	s.solver.init()
	select {
	case s.solver.kick <- struct{}{}:
	default:
	}
}

// RunSolutions runs queued solution runs, one at a time, until ctx ends.
func (s *Service) RunSolutions(ctx context.Context, every time.Duration) {
	s.solver.init()
	t := time.NewTicker(every)
	defer t.Stop()
	var checked time.Time
	for {
		// Schedules are looked at every half minute at most.
		if now := time.Now(); now.Sub(checked) >= 30*time.Second {
			checked = now
			s.runSchedules(ctx, now)
		}
		for ctx.Err() == nil {
			run, err := s.store.ClaimSolutionRun(ctx)
			if err != nil {
				if !errors.Is(err, store.ErrNotFound) && ctx.Err() == nil {
					s.log.ErrorContext(ctx, "solution: claim", "error", err)
				}
				break
			}
			rctx, cancel := context.WithCancel(ctx)
			s.solver.mu.Lock()
			s.solver.running[run.ID] = cancel
			s.solver.mu.Unlock()
			s.runSolution(rctx, run)
			s.solver.mu.Lock()
			delete(s.solver.running, run.ID)
			s.solver.mu.Unlock()
			cancel()
		}
		select {
		case <-ctx.Done():
			return
		case <-t.C:
		case <-s.solver.kick:
		}
	}
}

// runSolution runs one claimed run to its end and records how it went.
func (s *Service) runSolution(ctx context.Context, run store.SolutionRun) {
	start := time.Now()
	done := context.WithoutCancel(ctx)
	sol, err := s.store.GetSolution(done, run.SolutionID)
	if err != nil {
		return // deleted meanwhile; its runs went with it
	}
	var res store.SolutionResults
	failure := ""
	if err := safe.Run(s.log, "solution run "+run.ID, func() { res, failure = s.solve(ctx, sol, run) }); err != nil {
		failure = panicFailure
	}
	if ctx.Err() != nil && failure != "" {
		s.removePartial(run)
		return
	}
	if failure == "" {
		for _, p := range []string{s.store.RunAllPath(run), s.store.RunResultPath(run), s.store.RunKeysPath(run)} {
			if _, err := os.Stat(p + ".part"); err == nil {
				if err := os.Rename(p+".part", p); err != nil {
					s.log.ErrorContext(done, "solution: keep results", "run_id", run.ID, "error", err)
					failure = "The results couldn't be kept."
				}
			}
		}
	}
	finished, err := s.store.FinishSolutionRun(done, run, res, failure)
	if err != nil {
		s.log.ErrorContext(done, "solution: finish", "run_id", run.ID, "error", err)
	}
	s.removePartial(run)
	if err != nil || !finished {
		// Cancelled meanwhile: what it made goes.
		for _, p := range []string{s.store.RunAllPath(run), s.store.RunResultPath(run), s.store.RunKeysPath(run)} {
			os.Remove(p)
		}
		return
	}
	if run.Source == store.RunUpload {
		os.Remove(s.store.RunInputPath(run)) // its answers keep its rows
	}
	event := map[string]any{
		"id": sol.ID, "name": sol.Name, "run_id": run.ID, "source": run.Source,
		"rows": res.Rows, "failed": res.Failed, "results": res.Results, "error": failure,
	}
	if failure == "" {
		event["download"] = runResultsURL(sol.ID, run.ID)
		s.log.InfoContext(done, "solution finished", "solution_id", sol.ID, "run_id", run.ID, "rows", res.Rows, "took", time.Since(start).Round(time.Millisecond))
		s.auditIn(done, sol.TeamID, "server", "solution.finished", sol.Name, fmt.Sprintf("%d rows, %d with a question not answered", res.Done, res.Failed))
		s.emitIn(done, sol.TeamID, "solution.finished", event)
		s.runAfter(done, sol)
		return
	}
	s.log.WarnContext(done, "solution failed", "solution_id", sol.ID, "run_id", run.ID, "error", failure)
	s.auditIn(done, sol.TeamID, "server", "solution.failed", sol.Name, failure)
	s.emitIn(done, sol.TeamID, "solution.failed", event)
	s.Notifier.Notify(done, "Solution failed: "+sol.Name, failure)
}

// removePartial removes what an unfinished run wrote.
func (s *Service) removePartial(run store.SolutionRun) {
	for _, p := range []string{s.store.RunAllPath(run), s.store.RunResultPath(run), s.store.RunKeysPath(run)} {
		os.Remove(p + ".part")
	}
}

// runRows reads the rows of one run: what an app sent for it, or the
// solution's saved rows.
func (s *Service) runRows(ctx context.Context, sol store.Solution, run store.SolutionRun) ([]byte, string) {
	if run.Source == store.RunUpload {
		b, err := os.ReadFile(s.store.RunInputPath(run))
		if err != nil {
			return nil, "The list sent for this run is gone. Send it again."
		}
		return b, ""
	}
	return s.storedRows(ctx, sol)
}

// solve answers every row of a run into its "all" file, then shapes the
// result into its result file, both still .part.
func (s *Service) solve(ctx context.Context, sol store.Solution, run store.SolutionRun) (store.SolutionResults, string) {
	if sol.Steps.Empty() {
		return store.SolutionResults{}, "Add a question first."
	}
	rows, failure := s.runRows(ctx, sol, run)
	if failure != "" {
		return store.SolutionResults{}, failure
	}
	lists, failure := s.loadLists(ctx, sol.Steps.Lists, nil, sol.ID, sol.TeamID)
	if failure != "" {
		return store.SolutionResults{}, failure
	}
	lists = s.withCompanyDaysOff(ctx, sol.Steps.Result, lists)
	rows, err := unionRows(rows, sol.Steps, lists)
	if err != nil {
		return store.SolutionResults{}, err.Error() + "."
	}
	cr, header, err := readHeader(rows)
	if err != nil {
		return store.SolutionResults{}, err.Error()
	}
	src := s.sourceFor(ctx, sol.TeamID)
	src.useLists(lists)
	plan, failure := s.planSolution(ctx, header, sol.Steps, src, 1, []string{sol.ID})
	if failure != "" {
		return store.SolutionResults{}, failure
	}
	result := sol.Steps.Result
	if strings.TrimSpace(result.Key) == "" {
		// With no id column picked, the one every question asks about by
		// is the id, so an app can still look rows up by it; of several
		// together, the first, such as the customer of each product.
		if ids := plan.askedIDs(); len(ids) > 0 {
			result.Key = plan.header[ids[0]]
		}
	}
	shape, err := newShape(result, plan, lists)
	if err != nil {
		return store.SolutionResults{}, err.Error()
	}
	next := csvRows(cr)
	total := int64(countRows(rows))
	if ids := plan.idOnly(); shape.expand == nil && slices.Contains(ids, shape.key) {
		// Every answer is about the row's id alone, so a list with an id
		// on several rows (a log of orders) would give the same answers
		// again and again: each id is asked about once, on its last row.
		if next, total, err = lastPerID(rows, ids); err != nil {
			return store.SolutionResults{}, err.Error()
		}
	}
	if shape.expand != nil {
		// A timeline asks about rows it makes from each id's latest.
		all, err := collect(next)
		if err != nil {
			return store.SolutionResults{}, err.Error()
		}
		made, err := shape.expand(all)
		if err != nil {
			return store.SolutionResults{}, err.Error()
		}
		total = int64(len(made))
		next = sliceRows(made)
	}
	if err := os.MkdirAll(s.store.SolutionDir(sol.ID), 0o700); err != nil {
		return store.SolutionResults{}, "The results couldn't be written."
	}
	all, err := newCSVFile(s.store.RunAllPath(run) + ".part")
	if err != nil {
		s.log.ErrorContext(ctx, "solution: results file", "error", err)
		return store.SolutionResults{}, "The results couldn't be written."
	}
	defer all.close()
	all.write(plan.columns)

	var read, done, failed int64
	last := time.Now()
	chunk := make([][]string, 0, scoringChunk)
	flush := func() string {
		out := s.answerAll(ctx, plan, chunk)
		if ctx.Err() != nil {
			return "stopped"
		}
		for _, row := range out {
			all.write(row)
			done++
			if row[len(row)-1] != "" {
				failed++
			}
		}
		chunk = chunk[:0]
		if time.Since(last) >= scoringCheck {
			last = time.Now()
			if st, err := s.store.SolutionRunStatus(ctx, run.ID); err == nil && st != store.JobRunning {
				return "stopped"
			}
			if err := s.store.SolutionRunProgress(ctx, run.ID, total, done, failed); err != nil && ctx.Err() == nil {
				s.log.WarnContext(ctx, "solution: progress", "run_id", run.ID, "error", err)
			}
		}
		return ""
	}
	for {
		row, err := next()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return store.SolutionResults{}, err.Error()
		}
		read++
		chunk = append(chunk, row)
		// Steps over the whole list need every row answered at once.
		if len(chunk) == scoringChunk && !plan.listWide() {
			if f := flush(); f != "" {
				return store.SolutionResults{}, f
			}
		}
	}
	if len(chunk) > 0 {
		if f := flush(); f != "" {
			return store.SolutionResults{}, f
		}
	}
	if read == 0 {
		return store.SolutionResults{}, "There were no rows to answer."
	}
	if _, err := all.finish(); err != nil {
		return store.SolutionResults{}, "The results couldn't be written."
	}
	out, err := shape.applyFile(s.store.RunAllPath(run) + ".part")
	if err != nil {
		return store.SolutionResults{}, err.Error()
	}
	res, err := s.writeResult(run, out)
	if err != nil {
		s.log.ErrorContext(ctx, "solution: result file", "run_id", run.ID, "error", err)
		return store.SolutionResults{}, "The results couldn't be written."
	}
	res.Rows, res.Done, res.Failed = read, done, failed
	return res, ""
}

// idOnly are the list's columns every question's answers depend on
// alone, or nil when any answer reads more of the row or only some rows
// are asked about.
func (p solutionPlan) idOnly() []int {
	for _, q := range p.questions {
		if q.only != nil {
			return nil
		}
	}
	return p.askedIDs()
}

// askedIDs are the list's columns every question asks about by, such as
// customer_id for models from a history, or nil when a question reads
// more of the row or they ask by different ones.
func (p solutionPlan) askedIDs() []int {
	var ids []int
	for i, q := range p.questions {
		if len(q.q.ids) == 0 || (i > 0 && !slices.Equal(q.q.ids, ids)) {
			return nil
		}
		ids = q.q.ids
	}
	if slices.ContainsFunc(ids, func(id int) bool { return id >= len(p.header) }) {
		return nil
	}
	return ids
}

// lastPerID gives the rows of a CSV (after its header) keeping, of the
// rows that share an id in the columns ids, only the last; rows missing
// one all stay. It reads the list twice rather than holding its rows. n is how
// many rows it gives.
func lastPerID(rows []byte, ids []int) (next rowSource, n int64, err error) {
	cr, _, err := readHeader(rows)
	if err != nil {
		return nil, 0, err
	}
	cr.ReuseRecord = true
	last := map[string]int64{}
	// The unit separator sits between the values of several columns.
	keyOf := func(row []string) string {
		if len(ids) == 1 {
			return cell(row, ids[0])
		}
		vals := make([]string, len(ids))
		for k, id := range ids {
			if vals[k] = cell(row, id); vals[k] == "" {
				return ""
			}
		}
		return strings.Join(vals, "\x1f")
	}
	read := csvRows(cr)
	var i int64
	for ; ; i++ {
		row, err := read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return nil, 0, err
		}
		if k := keyOf(row); k != "" {
			if _, ok := last[k]; !ok {
				n++
			}
			last[k] = i
		} else {
			n++
		}
	}
	cr, _, err = readHeader(rows)
	if err != nil {
		return nil, 0, err
	}
	read, i = csvRows(cr), -1
	return func() ([]string, error) {
		for {
			row, err := read()
			if err != nil {
				return nil, err
			}
			i++
			if k := keyOf(row); k == "" || last[k] == i {
				return row, nil
			}
		}
	}, n, nil
}

// rowSource gives rows one at a time, io.EOF after the last.
type rowSource func() ([]string, error)

// csvRows gives the rows of cr, skipping ones that can't be read.
func csvRows(cr *csv.Reader) rowSource {
	return func() ([]string, error) {
		for {
			row, err := cr.Read()
			if err == nil || errors.Is(err, io.EOF) {
				return row, err
			}
			var pe *csv.ParseError
			if !errors.As(err, &pe) {
				return nil, errors.New("The rows can't be read.")
			}
		}
	}
}

// sliceRows gives rows.
func sliceRows(rows [][]string) rowSource {
	i := 0
	return func() ([]string, error) {
		if i >= len(rows) {
			return nil, io.EOF
		}
		i++
		return rows[i-1], nil
	}
}

// collect reads every row of next.
func collect(next rowSource) ([][]string, error) {
	var out [][]string
	for {
		row, err := next()
		if errors.Is(err, io.EOF) {
			return out, nil
		}
		if err != nil {
			return nil, err
		}
		out = append(out, row)
	}
}
