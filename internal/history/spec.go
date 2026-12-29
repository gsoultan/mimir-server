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
	"slices"
	"strings"

	"github.com/gsoultan/mimir-server/internal/plain"
	"github.com/gsoultan/mimir-server/internal/schema"
)

// Spec says how to read the records and what to predict.
type Spec struct {
	// Logs are the records; the first is the main one, and says what each
	// answer is about: one column, such as a customer, or several
	// together, such as a customer and a product. The other logs name the
	// same ids, by all of those columns or some of them.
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
	// Reads is Plainly for a spec whose tables are put in plain form
	// first (see package tidy), so 1.250,50, 31 Desember 2026 and NULL
	// read as people mean them, yes and no can be averaged, and an
	// average of nothing is unknown. 0 is a spec made before that: its
	// model keeps being told about its ids as it was taught.
	Reads int `json:"reads,omitempty"`
}

// Plainly is Spec.Reads for tables put in plain form first.
const Plainly = 1

// Known are the columns of the examples as training.ParseTable takes
// them: written plainly, or nil for a spec made before that was kept.
func (s Spec) Known() []schema.Column {
	if s.Reads == 0 {
		return nil
	}
	return []schema.Column{{Name: s.Logs[0].Who, Reads: plain.Usual}}
}

// Kinds are the examples' columns that say which row is which, not what
// is likely: the id and the date it is described on. A model that learned
// from them would remember what happened to one id in one month, such as
// a shop whose records stopped for half a year, instead of what the past
// says about what comes next, and today's date is always past every date
// it learned from. The date still says which examples are the latest, to
// score on.
func (s Spec) Kinds() map[string]schema.Kind {
	out := map[string]schema.Kind{AsOf: schema.ID}
	for _, c := range s.Who() {
		out[c] = schema.ID
	}
	return out
}

// Log is one table of records.
type Log struct {
	// Name says what a row is, in the plural, such as "invoices". It
	// names the columns made from the log.
	Name string `json:"name"`
	// Who is the column with the id each row is about, When the column
	// with the date it happened.
	Who string `json:"who"`
	// Also are more columns that, together with Who, say what each row is
	// about. In a log after the first they are in the main log's order,
	// with "" (Who too) for a column the log doesn't have: visits that
	// name the customer alone then count for each of their products.
	Also []string `json:"also,omitempty"`
	When string   `json:"when"`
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
	// From, when set, makes each row's number the days from this date
	// column to Column, such as from a due date to a payment date: below
	// 0 when Column comes first. A row counts once both days are past.
	From  string `json:"from,omitempty"`
	Where *Cond  `json:"where,omitempty"`
	// Name is the start of the measure's column names; "" makes one.
	Name string `json:"name,omitempty"`
}

// Keep is one column of a log carried as its latest value.
type Keep struct {
	Log    int    `json:"log"`
	Column string `json:"column"`
}

// Details is a table of one row per id, or per some of its columns: a
// customer list when the ids are customers and products. Who and Also are
// as in a log after the first.
type Details struct {
	Who     string   `json:"who"`
	Also    []string `json:"also,omitempty"`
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
// (with Where) in the Ahead days from a date, or, with a Period, in
// calendar periods after it (see Window).
type Question struct {
	Kind   string `json:"kind"`
	Log    int    `json:"log"`
	Column string `json:"column,omitempty"`
	Where  *Cond  `json:"where,omitempty"`
	// None turns a yes-or-no question around: yes when no row happens.
	None  bool `json:"none,omitempty"`
	Ahead int  `json:"ahead"`
	// Period is a calendar period (Day to Year) to answer for instead of
	// the Ahead days: Count of them (1 when 0) after skipping Skip, from
	// the next one on; or with Rest, the rest of the one a date is in and
	// Count-1 more.
	Period string `json:"period,omitempty"`
	Count  int    `json:"count,omitempty"`
	Skip   int    `json:"skip,omitempty"`
	Rest   bool   `json:"rest,omitempty"`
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
	MaxWho      = 5
	MaxMeasures = 12
	MaxKeep     = 6
	MaxDetails  = 10
	MaxAhead    = 365
	// MaxPeriods is the most calendar periods a question can count and
	// skip together.
	MaxPeriods = 24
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
		if err := s.checkWho("the "+what, i == 0, l.Who, l.Also); err != nil {
			return err
		}
		switch {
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
			if m.From != "" && strings.EqualFold(strings.TrimSpace(m.From), strings.TrimSpace(m.Column)) {
				return bad("pick two different dates to count the days between")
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
		if err := s.checkWho("the details table", false, d.Who, d.Also); err != nil {
			return err
		}
		switch {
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
	case q.Period == "" && (q.Ahead < 1 || q.Ahead > MaxAhead):
		return bad("the question looks %d days ahead; pick 1 to %d", q.Ahead, MaxAhead)
	case q.Period != "" && !slices.Contains(Periods, q.Period):
		return bad("answer for a day, week, month, quarter, half year or year")
	case q.Period != "" && (q.Count < 0 || q.Skip < 0 || max(q.Count, 1)+q.Skip > MaxPeriods):
		return bad("count and skip at most %d periods together", MaxPeriods)
	case q.Period != "" && q.Rest && q.Skip > 0:
		return bad("the rest of this period can't skip periods; skip them or answer for the rest, not both")
	case q.Period == "" && (q.Count != 0 || q.Skip != 0 || q.Rest):
		return bad("pick a calendar period to count, skip or finish")
	case s.Months < 0 || s.Months > 120:
		return bad("learn from up to 120 months back, or from all of it")
	}
	seen := map[string]bool{}
	who := s.Who()
	for _, c := range who {
		seen[c] = true
	}
	for _, c := range append(s.Columns(), AsOf, s.AnswerColumn()) {
		if slices.Contains(who, c) {
			return bad("%s already says what each answer is about; leave it out of the clues and the details", c)
		}
		if seen[c] {
			return bad("two columns would both be called %s; give one of the measures another name", c)
		}
		seen[c] = true
	}
	return nil
}

// checkWho checks the columns that say what the rows of a table are
// about: all of them in the main log, at least one in the others.
func (s Spec) checkWho(table string, main bool, who string, also []string) error {
	cols := whoColumns(who, also)
	named := slices.DeleteFunc(slices.Clone(cols), func(c string) bool { return c == "" })
	switch {
	case len(named) == 0:
		return bad("say which column of %s names who or what each row is about", table)
	case main && len(named) < len(cols):
		return bad("one of the columns that name what each row of %s is about is empty", table)
	case len(cols) > MaxWho:
		return bad("an answer can be about at most %d columns together", MaxWho)
	case len(cols) > len(s.Who()):
		return bad("%s names more columns than the %s say each answer is about", table, s.logName(0))
	}
	for i, c := range named {
		if slices.ContainsFunc(named[:i], func(o string) bool { return strings.EqualFold(o, c) }) {
			return bad("%s names the column %s twice", table, c)
		}
	}
	return nil
}

// whoColumns are who and also together, without spaces around them.
func whoColumns(who string, also []string) []string {
	cols := make([]string, 0, 1+len(also))
	for _, c := range append([]string{who}, also...) {
		cols = append(cols, strings.TrimSpace(c))
	}
	return cols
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
	col := slug(m.Column)
	if m.From != "" {
		col = "days_" + slug(m.From) + "_to_" + col
	}
	var b string
	switch m.Agg {
	case Count:
		b = s.logName(m.Log)
	case Sum:
		b = col
	default:
		b = m.Agg + "_" + col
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
	cols = append(cols, s.Question.periodColumns()...)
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
		if m.Log == i && (m.Agg == Count || m.Agg == Sum && m.From == "") {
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
	if q.Period != "" {
		return b + "_" + q.span()
	}
	return fmt.Sprintf("%s_next_%dd", b, q.Ahead)
}

// Who are the columns that together say what each answer is about, and
// the id columns of the examples: the main log's.
func (s Spec) Who() []string {
	if len(s.Logs) == 0 {
		return nil
	}
	return whoColumns(s.Logs[0].Who, s.Logs[0].Also)
}

// WhoAt is which column of log i holds the k-th of Who, "" when the log
// doesn't have it; log -1 is the details table.
func (s Spec) WhoAt(i, k int) string {
	var cols []string
	switch {
	case i >= 0 && i < len(s.Logs):
		cols = whoColumns(s.Logs[i].Who, s.Logs[i].Also)
	case i < 0 && s.Details != nil:
		cols = whoColumns(s.Details.Who, s.Details.Also)
	}
	if k >= len(cols) {
		return ""
	}
	return cols[k]
}

// WhoWords are the columns of Who for people: "customer_id and product".
func (s Spec) WhoWords() string { return Words(s.Who()) }

// Words joins names for people: "a", "a and b", "a, b and c".
func Words(names []string) string {
	if n := len(names); n > 1 {
		return strings.Join(names[:n-1], ", ") + " and " + names[n-1]
	}
	return strings.Join(names, "")
}
