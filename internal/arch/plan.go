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
	"context"
	"encoding/json"
	"fmt"
	"regexp"
	"slices"
	"strings"
	"time"

	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/rl"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// PlanScore is how a step-by-step plan did on the journeys it didn't
// learn from: what each brought as it was done, against what following
// the plan would likely have brought, per journey.
type PlanScore struct {
	Journeys int     // journeys scored
	Steps    float64 // decisions per journey, on average, in the whole log
	// Logged is the mean total a journey brought as it was done; Plan
	// the mean total it would likely have brought following the plan,
	// and Low and High the range that falls in 9 times in 10.
	Logged, Plan, Low, High float64
	// Effective is how many journeys the estimate rests on, after
	// weighing each by how much it went as the plan says; the model's
	// own view of each step fills in the rest.
	Effective float64
	// Agrees is the share of decisions where the plan picks what was
	// done.
	Agrees float64
}

// Planning limits: the most actions a plan compares, the fewest journeys
// and decisions it learns from, and the most decisions it reads.
const (
	PlanMaxActions   = 20
	planMinJourneys  = 20
	planMinDecisions = 100
	PlanMaxDecisions = 200_000
)

var (
	// strongRewardWords name a reward surely, so they win over a column
	// such as spend_last_month that rewardWords also match.
	strongRewardWords = regexp.MustCompile(`reward|revenue|profit|outcome|result|return|gain|earned|income|margin`)
	// journeyWords name the column that says whose journey a row is part
	// of; whenWords the one that says the order of a journey's rows; and
	// endWords a yes or no column that says a journey ended for good
	// there, as a customer leaving.
	journeyWords = regexp.MustCompile(`user|customer|client|member|account|buyer|shopper|visitor|person|patient|student|guest|player|machine|device|vehicle|truck|asset|equipment|sensor|store|shop|branch|site|farm|field|household|company|lead|case|ticket|episode|journey|session|(^|[_ ])id$|^id([_ ]|$)`)
	whenWords    = regexp.MustCompile(`date|time|day|week|month|quarter|year|step|turn|visit|seq|period|round|stage|when`)
	stepWords    = regexp.MustCompile(`^(step|turn|visit|seq|sequence|period|round|stage|week|month|day|quarter|year)s?([_ ]?(no|nr|number|num|index|idx))?$`)
	endWords     = regexp.MustCompile(`ended|^end$|left|leave|churn|lost|cancel|closed|finished|gone|quit|stopped|dropped|failed|broke|dead|died`)
)

// planner learns, from a log of journeys, such as each customer's offers
// and calls in turn and what each brought, which action leads to the
// most in total from a situation, now and in the steps after it: offline
// reinforcement learning, by fitted Q-iteration with gradient-boosted
// trees (see rl.FittedQ). The answer column is the action taken; a
// column names whose journey each row is part of, another may say their
// order, and a number column says what each step brought.
var planner = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		act := slices.Index(c.Header, c.Target)
		if act < 0 {
			return Learned{}, cellsError("there is no column called %q", c.Target)
		}
		var others []int
		for j := range c.Header {
			if j != act {
				others = append(others, j)
			}
		}
		scored := func(j int) bool { cells := c.column(j); return numbers(cells) || yesNo(cells) }
		// The reward first, so a "visit" or "result" column isn't taken
		// for something else.
		reward := -1
		for _, words := range []*regexp.Regexp{strongRewardWords, rewardWords} {
			for _, j := range others {
				if reward < 0 && words.MatchString(strings.ToLower(c.Header[j])) && scored(j) {
					reward = j
				}
			}
		}
		if reward < 0 {
			return Learned{}, cellsError("no column says what each step brought; name one reward, revenue, profit or outcome, holding numbers or yes and no")
		}
		others = without(others, reward)
		// Whose journey: by name, or the first other column of repeated
		// names that aren't numbers or dates.
		who := -1
		for _, j := range others {
			if cells := c.column(j); journeyWords.MatchString(strings.ToLower(c.Header[j])) && !dates(cells) && !numbers(cells) {
				who = j
				break
			}
		}
		if who < 0 {
			for _, j := range others {
				if cells := c.column(j); !numbers(cells) && !dates(cells) && !yesNo(cells) && distinct(cells) < len(cells) {
					who = j
					break
				}
			}
		}
		if who < 0 {
			return Learned{}, cellsError("no column says whose journey each row is part of; name one customer, account or machine, the same on each of its rows")
		}
		others = without(others, who)
		// Their order: a date column, or a step number named as one, so
		// a number such as days_since_signup stays part of the situation.
		when, byDate := -1, false
		for _, j := range others {
			if whenWords.MatchString(strings.ToLower(c.Header[j])) && dates(c.column(j)) {
				when, byDate = j, true
				break
			}
		}
		if when < 0 {
			for _, j := range others {
				if stepWords.MatchString(strings.ToLower(strings.TrimSpace(c.Header[j]))) && numbers(c.column(j)) {
					when = j
					break
				}
			}
		}
		if when >= 0 {
			others = without(others, when)
		}
		ended := -1
		for _, j := range others {
			if endWords.MatchString(strings.ToLower(c.Header[j])) && yesNo(c.column(j)) {
				ended = j
				break
			}
		}
		if ended >= 0 {
			others = without(others, ended)
		}
		situation := others

		// Each journey's rows with an action and a reward, in order.
		type step struct {
			row    []string
			reward float64
			at     float64 // the order, or the row's place in the table
			end    bool
		}
		journeys := map[string][]step{}
		var names []string
		for i, r := range c.Rows {
			a, v, id := strings.TrimSpace(r[act]), strings.TrimSpace(r[reward]), strings.TrimSpace(r[who])
			y, ok := yesNoNumber(v)
			if a == "" || id == "" || !ok {
				continue
			}
			s := step{row: r, reward: y, at: float64(i)}
			if when >= 0 {
				w := strings.TrimSpace(r[when])
				if byDate {
					t, ok := parseDate(w)
					if !ok {
						continue
					}
					s.at = float64(t.Sub(time.Time{}) / time.Second)
				} else if n, ok := schema.ParseNumber(w); ok {
					s.at = n
				} else {
					continue
				}
			}
			if ended >= 0 {
				e, _ := yesNoNumber(strings.TrimSpace(r[ended]))
				s.end = e > 0
			}
			if _, seen := journeys[id]; !seen {
				names = append(names, id)
			}
			journeys[id] = append(journeys[id], s)
		}
		var ordered [][]string
		var log []rl.Episode
		long, decisions := 0, 0
		for _, id := range names {
			steps := journeys[id]
			slices.SortStableFunc(steps, func(a, b step) int {
				switch {
				case a.at < b.at:
					return -1
				case a.at > b.at:
					return 1
				}
				return 0
			})
			// A journey ends for good at its first row that says so.
			var e rl.Episode
			for _, s := range steps {
				ordered = append(ordered, s.row)
				e.Reward = append(e.Reward, s.reward)
				if s.end {
					e.Ended = true
					break
				}
			}
			if len(e.Reward) > 1 {
				long++
			}
			decisions += len(e.Reward)
			log = append(log, e)
		}
		switch {
		case decisions < planMinDecisions:
			return Learned{}, cellsError("only %d rows have an action, what it brought and whose journey it is; at least %d are needed", decisions, planMinDecisions)
		case decisions > PlanMaxDecisions:
			return Learned{}, cellsError("the table has %d decisions; at most %d can be learned from at once, so keep the most recent", decisions, PlanMaxDecisions)
		case len(log) < planMinJourneys:
			return Learned{}, cellsError("the %q column names only %d journeys; at least %d are needed to learn what tends to follow what", c.Header[who], len(log), planMinJourneys)
		case long*5 < len(log):
			return Learned{}, cellsError("few journeys have more than one step, so there is nothing to plan ahead; use Pick the best action to learn from one decision each")
		}
		sub := Cells{Header: c.Header, Rows: ordered, Kinds: c.Kinds}
		actions := index(sub.column(act))
		if len(actions) < 2 {
			return Learned{}, cellsError("the %q column names only one action, so there is nothing to choose between", c.Target)
		}
		if len(actions) > PlanMaxActions {
			return Learned{}, cellsError("the %q column names %d actions; at most %d can be planned with", c.Target, len(actions), PlanMaxActions)
		}
		id := map[string]int{}
		for i, a := range actions {
			id[a] = i
		}
		var cols []schema.Column
		var x []float32
		if len(situation) > 0 {
			cols, x = sub.encode(situation)
		}
		f := schema.Width(cols)
		row := 0
		for i := range log {
			e := &log[i]
			for range e.Reward {
				e.Obs = append(e.Obs, x[row*f:(row+1)*f]...)
				e.Action = append(e.Action, id[strings.TrimSpace(ordered[row][act])])
				row++
			}
		}
		all := rl.Log{Features: f, Actions: len(actions), Episodes: log}
		train, held := all.Split(0.2, 17)
		q, err := rl.FittedQ(ctx, train, rl.OfflineConfig{Gamma: planGamma, Seed: 17, Progress: progress})
		if err != nil {
			return Learned{}, err
		}
		est, err := q.Estimate(ctx, train, held, 17)
		if err != nil {
			return Learned{}, err
		}
		score := &PlanScore{
			Journeys: est.Episodes, Steps: float64(decisions) / float64(len(log)),
			Logged: est.Logged, Plan: est.Policy, Low: est.Low, High: est.High, Effective: est.Effective, Agrees: est.Agrees,
		}
		s, err := shapeJSON(q.Shape())
		return Learned{Module: q, Shape: s, Columns: cols, Labels: actions, Plan: score}, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s rl.QShape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("a plan's shape: %w", err)
		}
		return rl.NewQ(s), nil
	},
}

// planGamma is how much a step's result counts against the one before:
// 0.9 looks about ten steps ahead.
const planGamma = 0.9

// without returns idx without j.
func without(idx []int, j int) []int {
	return slices.DeleteFunc(slices.Clone(idx), func(i int) bool { return i == j })
}

// yesNoNumber reads a number, or yes as 1 and no as 0.
func yesNoNumber(v string) (float64, bool) {
	if y, ok := schema.ParseNumber(v); ok {
		return y, true
	}
	switch strings.ToLower(v) {
	case "yes", "y", "true", "t":
		return 1, true
	case "no", "n", "false", "f":
		return 0, true
	}
	return 0, false
}
