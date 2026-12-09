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

// Package history turns raw records, one row per thing that happened
// (an invoice, an order, a visit, a reading), into the examples a model
// learns from: every week of the past, each customer, machine or account
// described only from the rows before that date, with what happened in
// the days after it as the answer. A model taught on them is then asked
// about an id alone, described the same way as of today.
//
// It is the general form of what package forecast does for orders.
package history

import (
	"cmp"
	"errors"
	"fmt"
	"regexp"
	"strings"
)

// Spec says how to read the records and what to predict.
type Spec struct {
	// Logs are the records; the first is the main one. Each names the
	// same ids in its Who column.
	Logs []Log `json:"logs"`
	// Measures are what is counted and added up over the recent past.
	Measures []Measure `json:"measures"`
	// Keep are columns of a log whose latest value before each date
	// describes the id, such as a category the rows carry.
	Keep []Keep `json:"keep,omitempty"`
	// Details is a table with one row per id, such as a customer list;
	// its values are today's, used for every past date.
	Details  *Details `json:"details,omitempty"`
	Question Question `json:"question"`
	Look     Lookback `json:"look"`
	// Months keeps only the last that many months of rows; 0 keeps all.
	Months int `json:"months,omitempty"`
}

// Log is one table of records.
type Log struct {
	// Name says what a row is, in the plural, such as "invoices". It
	// names the columns made from the log.
	Name string `json:"name"`
	// Who is the column with the id each row is about, When the column
	// with the date it happened.
	Who  string `json:"who"`
	When string `json:"when"`
	// Query reads the log from a database; "" for an upload.
	Query string `json:"query,omitempty"`
}

// Cond keeps the rows whose Column is Value (case and spaces aside), or
// is not when Not.
type Cond struct {
	Column string `json:"column"`
	Value  string `json:"value"`
	Not    bool   `json:"not,omitempty"`
}

// The ways a measure adds rows up.
const (
	Count = "count" // how many rows
	Sum   = "sum"   // the total of a number column
	Avg   = "avg"   // its average
	Max   = "max"   // its highest
	Min   = "min"   // its lowest
)

// Measure is one thing counted or added up over the Recent and Longer
// windows, such as invoices_last_30d or total_amount_last_90d.
type Measure struct {
	Log    int    `json:"log"`
	Agg    string `json:"agg"`
	Column string `json:"column,omitempty"`
	Where  *Cond  `json:"where,omitempty"`
	// Name is the start of the measure's column names; "" makes one.
	Name string `json:"name,omitempty"`
}

// Keep is one column of a log carried as its latest value.
type Keep struct {
	Log    int    `json:"log"`
	Column string `json:"column"`
}

// Details is a table of one row per id.
type Details struct {
	Who     string   `json:"who"`
	Columns []string `json:"columns"`
	Query   string   `json:"query,omitempty"`
}

// The kinds of question.
const (
	YesNo  = "yes_no" // will a row happen in the next days
	Number = "number" // the total of a column in the next days
	Many   = "count"  // how many rows in the next days
)

// Question is what the model answers about an id: about the rows of Log
// (with Where) in the Ahead days from a date.
type Question struct {
	Kind   string `json:"kind"`
	Log    int    `json:"log"`
	Column string `json:"column,omitempty"`
	Where  *Cond  `json:"where,omitempty"`
	// None turns a yes-or-no question around: yes when no row happens.
	None  bool `json:"none,omitempty"`
	Ahead int  `json:"ahead"`
	// Name is the answer column; "" makes one.
	Name string `json:"name,omitempty"`
}

// Lookback is how far back an id is looked at, in days: Recent and
// Longer for the measures, Usual for the usual days between rows.
type Lookback struct {
	Recent int `json:"recent"`
	Longer int `json:"longer"`
	Usual  int `json:"usual"`
}

// Limits on a spec.
const (
	MaxLogs     = 3
	MaxMeasures = 12
	MaxKeep     = 6
	MaxDetails  = 10
	MaxAhead    = 365
)

// Normal is s with its defaults filled in: looking back 30, 90 and 365
// days, answering for the next 30.
func (s Spec) Normal() Spec {
	s.Look.Recent = cmp.Or(s.Look.Recent, 30)
	s.Look.Longer = cmp.Or(s.Look.Longer, 90)
	s.Look.Usual = cmp.Or(s.Look.Usual, 365)
	s.Question.Ahead = cmp.Or(s.Question.Ahead, 30)
	return s
}

// ErrSpec marks a spec that can't be used; its message is for people.
var ErrSpec = errors.New("history")

func bad(format string, a ...any) error {
	return fmt.Errorf("%w: "+format, append([]any{ErrSpec}, a...)...)
}

// Check says why s can't be used, for people; nil when it can. It looks
// at s alone, not at the tables.
func (s Spec) Check() error {
	s = s.Normal()
	switch {
	case len(s.Logs) == 0:
		return bad("bring the history: a table of rows, one per thing that happened")
	case len(s.Logs) > MaxLogs:
		return bad("use at most %d histories", MaxLogs)
	}
	for i, l := range s.Logs {
		what := s.logName(i)
		switch {
		case strings.TrimSpace(l.Who) == "":
			return bad("say which column of the %s names who or what each row is about", what)
		case strings.TrimSpace(l.When) == "":
			return bad("say which column of the %s says when it happened", what)
		}
	}
	if len(s.Measures) == 0 {
		return bad("pick at least one thing to count or add up")
	}
	if len(s.Measures) > MaxMeasures {
		return bad("pick at most %d things to count or add up", MaxMeasures)
	}
	for _, m := range s.Measures {
		if m.Log < 0 || m.Log >= len(s.Logs) {
			return bad("a measure names a history that isn't there")
		}
		switch m.Agg {
		case Count:
		case Sum, Avg, Max, Min:
			if strings.TrimSpace(m.Column) == "" {
				return bad("say which column to add up")
			}
		default:
			return bad("a measure must count, add up, average, or take the highest or lowest")
		}
		if err := checkCond(m.Where); err != nil {
			return err
		}
	}
	if len(s.Keep) > MaxKeep {
		return bad("keep at most %d details from the history", MaxKeep)
	}
	for _, k := range s.Keep {
		if k.Log < 0 || k.Log >= len(s.Logs) || strings.TrimSpace(k.Column) == "" {
			return bad("a detail names a history or column that isn't there")
		}
	}
	if d := s.Details; d != nil {
		switch {
		case strings.TrimSpace(d.Who) == "":
			return bad("say which column of the details table has the id")
		case len(d.Columns) == 0:
			return bad("pick at least one column of the details table, or leave it out")
		case len(d.Columns) > MaxDetails:
			return bad("pick at most %d columns of the details table", MaxDetails)
		}
	}
	q := s.Question
	if q.Log < 0 || q.Log >= len(s.Logs) {
		return bad("the question names a history that isn't there")
	}
	switch q.Kind {
	case YesNo, Many:
	case Number:
		if strings.TrimSpace(q.Column) == "" {
			return bad("say which column the question adds up")
		}
	default:
		return bad("the question must be yes or no, a number, or a count")
	}
	if err := checkCond(q.Where); err != nil {
		return err
	}
	l := s.Look
	switch {
	case l.Recent < 7 || l.Recent > 180:
		return bad("the recent window is %d days; pick 7 to 180", l.Recent)
	case l.Longer <= l.Recent || l.Longer > 365:
		return bad("the longer window is %d days; pick more than the recent %d, up to 365", l.Longer, l.Recent)
	case l.Usual < 30 || l.Usual > 730:
		return bad("the usual window is %d days; pick 30 to 730", l.Usual)
	case q.Ahead < 1 || q.Ahead > MaxAhead:
		return bad("the question looks %d days ahead; pick 1 to %d", q.Ahead, MaxAhead)
	case s.Months < 0 || s.Months > 120:
		return bad("learn from up to 120 months back, or from all of it")
	}
	seen := map[string]bool{}
	for _, c := range append(s.Columns(), s.Logs[0].Who, AsOf, s.AnswerColumn()) {
		if seen[c] {
			return bad("two columns would both be called %s; give one of the measures another name", c)
		}
		seen[c] = true
	}
	return nil
}

func checkCond(c *Cond) error {
	if c != nil && strings.TrimSpace(c.Column) == "" {
		return bad("say which column the condition looks at")
	}
	return nil
}

// AsOf is the column with each example's date.
const AsOf = "as_of_date"

var notName = regexp.MustCompile(`[^a-z0-9]+`)

// slug makes a column name of s: lower case, words joined by _.
func slug(s string) string {
	s = strings.Trim(notName.ReplaceAllString(strings.ToLower(strings.TrimSpace(s)), "_"), "_")
	return cmp.Or(s, "rows")
}

// one is the singular of a plural name, roughly: invoices is invoice.
func one(s string) string {
	switch {
	case strings.HasSuffix(s, "ies") && len(s) > 4:
		return s[:len(s)-3] + "y"
	case strings.HasSuffix(s, "ss"):
		return s
	case strings.HasSuffix(s, "s") && len(s) > 3:
		return s[:len(s)-1]
	}
	return s
}

func (s Spec) logName(i int) string {
	if i < len(s.Logs) && strings.TrimSpace(s.Logs[i].Name) != "" {
		return slug(s.Logs[i].Name)
	}
	if i == 0 {
		return "rows"
	}
	return fmt.Sprintf("rows_%d", i+1)
}

// base is the start of a measure's column names.
func (s Spec) base(m Measure) string {
	if strings.TrimSpace(m.Name) != "" {
		return slug(m.Name)
	}
	var b string
	switch m.Agg {
	case Count:
		b = s.logName(m.Log)
	case Sum:
		b = slug(m.Column)
	default:
		b = m.Agg + "_" + slug(m.Column)
	}
	if w := m.Where; w != nil {
		v := slug(w.Value)
		if w.Not {
			v = "not_" + v
		}
		b += "_" + v
	}
	return b
}

// Columns are the columns an id is described by, in order: each
// measure over the recent and longer windows, the trend of each log's
// first count or total, the days since each log's last row and the
// usual days between them, the days since the first row, the kept
// details and the details table's columns.
func (s Spec) Columns() []string {
	s = s.Normal()
	l := s.Look
	var cols []string
	for _, m := range s.Measures {
		b := s.base(m)
		cols = append(cols, fmt.Sprintf("%s_last_%dd", b, l.Recent), fmt.Sprintf("%s_last_%dd", b, l.Longer))
	}
	for i := range s.Logs {
		if m, ok := s.trended(i); ok {
			cols = append(cols, fmt.Sprintf("%s_trend_%dd", s.base(m), l.Longer))
		}
	}
	for i := range s.Logs {
		r := one(s.logName(i))
		cols = append(cols, "days_since_last_"+r, "avg_days_between_"+r)
	}
	cols = append(cols, "days_since_first_"+one(s.logName(0)))
	for _, k := range s.Keep {
		cols = append(cols, slug(k.Column))
	}
	if d := s.Details; d != nil {
		for _, c := range d.Columns {
			cols = append(cols, slug(c))
		}
	}
	return cols
}

// trended is log i's first measure that counts or adds up, whose trend
// is a column too.
func (s Spec) trended(i int) (Measure, bool) {
	for _, m := range s.Measures {
		if m.Log == i && (m.Agg == Count || m.Agg == Sum) {
			return m, true
		}
	}
	return Measure{}, false
}

// AnswerColumn is the column with the answer.
func (s Spec) AnswerColumn() string {
	s = s.Normal()
	q := s.Question
	if strings.TrimSpace(q.Name) != "" {
		return slug(q.Name)
	}
	var b string
	switch q.Kind {
	case Number:
		b = slug(q.Column)
	case Many:
		b = s.logName(q.Log)
	default:
		b = one(s.logName(q.Log))
	}
	if w := q.Where; w != nil {
		v := slug(w.Value)
		if w.Not {
			v = "not_" + v
		}
		b += "_" + v
	}
	if q.Kind == YesNo && q.None {
		b = "no_" + b
	}
	return fmt.Sprintf("%s_next_%dd", b, q.Ahead)
}

// Who is the id column of the examples: the main log's.
func (s Spec) Who() string { return s.Logs[0].Who }
