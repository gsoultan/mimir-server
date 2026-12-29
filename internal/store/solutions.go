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

package store

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/gsoultan/storm/v2"
	stormrt "github.com/gsoultan/storm/v2/runtime"

	"github.com/gsoultan/mimir-server/internal/store/db/solution"
	"github.com/gsoultan/mimir-server/internal/store/db/solutionrun"
)

// Solution is one a person built: it reads rows from an upload, a table
// dataset (DatasetID) or a query through a saved database or web API
// connection (Driver, DSN and Query, read again on every run), asks each
// row its questions, works out its combined answers and shapes the
// result. Each run is a SolutionRun.
type Solution struct {
	ID        string
	Name      string
	About     string // what each row is, in the person's words
	DatasetID string
	// Driver, DSN and Query read the rows from a database or a web API;
	// ConnectionID is the saved connection DSN came from.
	Driver       string
	DSN          string
	ConnectionID string
	Query        string
	Steps        SolutionSteps
	CreatedBy    string
	Created      time.Time
	TeamID       string
}

// SolutionSteps are a solution's questions and combined answers, in the
// order they are worked out, and the shape of its result.
type SolutionSteps struct {
	// Lists are other lists the steps read, by name, such as the people
	// a plan gives rows to or their days off.
	Lists []SolutionList `json:"lists,omitempty"`
	// Joins bring columns from another list into each row, before any
	// question is asked.
	Joins     []SolutionJoin     `json:"joins,omitempty"`
	Questions []SolutionQuestion `json:"questions,omitempty"`
	Combines  []SolutionCombine  `json:"combines,omitempty"`
	Result    SolutionResult     `json:"result"`
	// Adds are more rows from other lists, put under the main list's:
	// columns are matched by name, and a Kind column says where each row
	// came from when any of MainKind and the adds' kinds is set.
	Adds     []SolutionAdd `json:"adds,omitempty"`
	MainKind string        `json:"main_kind,omitempty"`
	// Schedule runs the solution again on its own, if set.
	Schedule *SolutionSchedule `json:"schedule,omitempty"`
}

// SolutionAdd adds the rows of the list named List, each marked Kind.
type SolutionAdd struct {
	List string `json:"list"`
	Kind string `json:"kind,omitempty"`
}

// SolutionSchedule says when a solution runs again on its own: every
// day, every week on Weekday (0 is Sunday) or every hour, at At (HH:MM in
// TimeZone, or the server's own zone); and, with After, each time that
// other solution of the team finishes a run.
type SolutionSchedule struct {
	Every    string `json:"every,omitempty"`
	At       string `json:"at,omitempty"`
	Weekday  int    `json:"weekday,omitempty"`
	TimeZone string `json:"time_zone,omitempty"`
	After    string `json:"after,omitempty"`
	// Day and Month say when a monthly to yearly schedule runs: the day of
	// the month (0 for the last) and the month of the quarter, half year
	// or year (0 for the last).
	Day   int `json:"day,omitempty"`
	Month int `json:"month,omitempty"`
}

// Empty reports whether the steps ask nothing and work nothing out: a
// solution needs a question, rules and math over its list's columns, or
// a result that recommends from what similar ids have.
func (st SolutionSteps) Empty() bool {
	return len(st.Questions) == 0 && len(st.Combines) == 0 && !st.Result.FromSimilar()
}

// FromSimilar says the result recommends from what similar ids have,
// which needs no question: it counts.
func (r SolutionResult) FromSimilar() bool {
	return r.Shape == ShapeRecommend && strings.TrimSpace(r.FromList) != ""
}

// SolutionJoin brings Bring, columns of the list named List, into each
// row: the list's rows whose ListColumn holds the row's Column. Without
// Column every row takes the whole list. Several says what to do when
// more than one list row matches ("first", "sum", "avg", "count", "min"
// or "max"; first by default); None, when none does ("empty", the
// default, or "drop" to leave the row out).
type SolutionJoin struct {
	List       string   `json:"list"`
	Column     string   `json:"column,omitempty"`
	ListColumn string   `json:"list_column,omitempty"`
	Bring      []string `json:"bring"`
	Several    string   `json:"several,omitempty"`
	None       string   `json:"none,omitempty"`
}

// SolutionCondition compares Column with Value, or with the column
// ValueColumn: Op is one of the condition words in the api package
// ("over", "at_least", "between", "one_of", "days_ago_over", "top"...).
// Value2 is between's upper end.
type SolutionCondition struct {
	Column      string `json:"column"`
	Op          string `json:"op"`
	Value       string `json:"value,omitempty"`
	Value2      string `json:"value2,omitempty"`
	ValueColumn string `json:"value_column,omitempty"`
}

// SolutionQuestion is one question, answered by one model (ModelID),
// another solution (SolutionID) or an order forecast (ForecastID). Its
// answer is a column named Label. Matches maps a column the model,
// solution or forecast reads to the list's column, with another name,
// that holds it.
type SolutionQuestion struct {
	ModelID    string            `json:"model_id,omitempty"`
	SolutionID string            `json:"solution_id,omitempty"`
	ForecastID string            `json:"forecast_id,omitempty"`
	Label      string            `json:"label"`
	Matches    map[string]string `json:"matches,omitempty"`
	// OnlyWhen, when set, asks only about rows it holds for (all of it,
	// or any or none of it, by Match); the others get an empty answer.
	OnlyWhen []SolutionCondition `json:"only_when,omitempty"`
	Match    string              `json:"match,omitempty"`
}

// SolutionCombine is one step that puts the answers together. Kind ""
// is a column named Name: either Math over numbers (chance * amount) or
// Rules, the first that holds giving its answer, else Otherwise (or
// OtherwiseMath worked out). Kind "keep" keeps only the rows When holds
// for (by Match) and adds no column. Replace changes the earlier column
// called Name instead of adding one; with no rule holding and no
// otherwise, it keeps its value. Pick is only how the builder shows
// rules: the column a "pick by one column" decision looks at.
type SolutionCombine struct {
	Kind          string              `json:"kind,omitempty"`
	Name          string              `json:"name"`
	Math          string              `json:"math,omitempty"`
	Rules         []SolutionRule      `json:"rules,omitempty"`
	Otherwise     string              `json:"otherwise,omitempty"`
	OtherwiseMath string              `json:"otherwise_math,omitempty"`
	Replace       bool                `json:"replace,omitempty"`
	When          []SolutionCondition `json:"when,omitempty"`
	Match         string              `json:"match,omitempty"`
	Pick          string              `json:"pick,omitempty"`
}

// CombineKeep is a combine that keeps only some rows.
const CombineKeep = "keep"

// SolutionSay is one line of wording for a recommendation from similar
// ones. It holds when What ("share", a percent of them; "have", how many
// of them; "usual", the usual amount an order; or "always") is Op
// ("at_least" or "under") Value. Text is the sentence, with {item},
// {have}, {of}, {share}, {usual} and {km} put in.
type SolutionSay struct {
	What  string  `json:"what"`
	Op    string  `json:"op,omitempty"`
	Value float64 `json:"value,omitempty"`
	Text  string  `json:"text"`
}

// SolutionRule gives Label (or Math worked out) when its conditions hold:
// When, all of them or any or none by Match; or, as rules saved before
// conditions, when Column is over, under, equal or not Value.
type SolutionRule struct {
	Label  string              `json:"label"`
	Column string              `json:"column,omitempty"`
	Op     string              `json:"op,omitempty"` // "over", "under", "equal" or "not"
	Value  string              `json:"value,omitempty"`
	Math   string              `json:"math,omitempty"`
	When   []SolutionCondition `json:"when,omitempty"`
	Match  string              `json:"match,omitempty"`
}

// Conditions are the rule's conditions, its old single one included.
func (r SolutionRule) Conditions() []SolutionCondition {
	if len(r.When) > 0 || r.Column == "" {
		return r.When
	}
	return []SolutionCondition{{Column: r.Column, Op: r.Op, Value: r.Value}}
}

// The shapes a solution's result can take.
const (
	ShapeTable     = "table"     // every row with its answers
	ShapeRanked    = "ranked"    // sorted by By, the Top in each group
	ShapeSummary   = "summary"   // Sums per group
	ShapeAlerts    = "alerts"    // only the rows a rule holds for
	ShapeAssign    = "assign"    // each row given to one of People
	ShapePlan      = "plan"      // rows spread over People and days
	ShapeRecommend = "recommend" // the Top items for each Key
	ShapeTimeline  = "timeline"  // Value for each Key over the coming periods
	ShapeGroups    = "groups"    // rows sorted into Count groups
)

// SolutionResult is the shape of a solution's result and what it needs.
// Key, when set, is the list's id column: an app can then ask for one
// id's latest result. Main is the column that is the answer; Keep, when
// set, the columns a result of rows keeps.
type SolutionResult struct {
	Shape string   `json:"shape,omitempty"`
	Key   string   `json:"key,omitempty"`
	Main  string   `json:"main,omitempty"`
	Keep  []string `json:"keep,omitempty"`

	// By sorts (ranked, alerts, assign, plan, recommend), highest first
	// unless Ascending; Top keeps that many (in each group); GroupBy
	// groups (ranked, summary).
	By        string `json:"by,omitempty"`
	Ascending bool   `json:"ascending,omitempty"`
	Top       int    `json:"top,omitempty"`
	GroupBy   string `json:"group_by,omitempty"`
	// Sums are a summary's numbers.
	Sums []SolutionSum `json:"sums,omitempty"`
	// Rules pick an alert's rows; each one's label says why.
	Rules []SolutionRule `json:"rules,omitempty"`
	// People take the rows (assign, plan); MatchColumn, when set, gives
	// a row only to people whose Match is its value there.
	People      []SolutionPerson `json:"people,omitempty"`
	MatchColumn string           `json:"match_column,omitempty"`
	// A plan's days: Days working days from Start (a date, or empty for
	// the next working day) on Weekdays (0 is Sunday), PerDay rows a day
	// for each person.
	Start    string `json:"start,omitempty"`
	Days     int    `json:"days,omitempty"`
	Weekdays []int  `json:"weekdays,omitempty"`
	PerDay   int    `json:"per_day,omitempty"`
	// Item is what a recommendation recommends.
	Item string `json:"item,omitempty"`
	// A recommendation from similar ids, instead of By: FromList is a
	// list of who has what (its FromKey column says who, Key's name when
	// empty; Item what; FromAmount, optional, how many). Each id gets
	// what others like it have and it doesn't yet (unless KeepOwned):
	// others that share its Same column, within NearKm of its Lat and Lon
	// (a number of km, or a column of them; empty for any distance).
	FromList   string `json:"from_list,omitempty"`
	FromKey    string `json:"from_key,omitempty"`
	FromAmount string `json:"from_amount,omitempty"`
	Same       string `json:"same,omitempty"`
	NearKm     string `json:"near_km,omitempty"`
	KeepOwned  bool   `json:"keep_owned,omitempty"`
	// MinShare, 0 to 100, keeps only items at least that percent of the
	// similar ones have, such as 80 for 8 of 10.
	MinShare int `json:"min_share,omitempty"`
	// Say words each recommendation from similar ones: the first line
	// that holds gives the Says column.
	Say []SolutionSay `json:"say,omitempty"`
	// Reorder adds what each id already takes, ahead of what similar
	// ones have: each row is then one of its items (ReorderItem, such as
	// product), and ReorderBy, such as a model's forecast, ranks them,
	// the top ReorderTop (5 when 0) with more than 0.
	ReorderItem string `json:"reorder_item,omitempty"`
	ReorderBy   string `json:"reorder_by,omitempty"`
	ReorderTop  int    `json:"reorder_top,omitempty"`
	// KeyName and ItemName are columns with the name to show for each Key
	// and Item: KeyName one of the rows', ItemName one of FromList's, or
	// of the rows' without one.
	KeyName  string `json:"key_name,omitempty"`
	ItemName string `json:"item_name,omitempty"`
	// A timeline asks about each Key's latest row moved Ahead periods of
	// Every ("day", "week" or "month") along its Date column, and gives
	// Value for each.
	Date  string `json:"date,omitempty"`
	Every string `json:"every,omitempty"`
	Ahead int    `json:"ahead,omitempty"`
	Value string `json:"value,omitempty"`
	// Groups: Count groups, sorted by the numbers in Using.
	Count int      `json:"count,omitempty"`
	Using []string `json:"using,omitempty"`

	// A plan's or assignment's people can come from a list (PeopleList, a
	// list's name) instead of People: each row a person, with the columns
	// named for their name, the value they take rows with, where they
	// start the day, when they work (HH:MM) and the most rows a day.
	PeopleList  string `json:"people_list,omitempty"`
	PeopleName  string `json:"people_name,omitempty"`
	PeopleMatch string `json:"people_match,omitempty"`
	PeopleLat   string `json:"people_lat,omitempty"`
	PeopleLon   string `json:"people_lon,omitempty"`
	PeopleStart string `json:"people_start,omitempty"`
	PeopleEnd   string `json:"people_end,omitempty"`
	PeopleLimit string `json:"people_limit,omitempty"`
	// Days off come from a list (DaysOffList) of a person and a date, and
	// an optional last date; a row with no person is everyone's.
	// PeopleFromRows takes the people from the rows instead: one for each
	// value of MatchColumn, named by the rows' PeopleName column when set.
	PeopleFromRows bool `json:"people_from_rows,omitempty"`
	// IgnoreCompanyDaysOff plans without the company's days off.
	IgnoreCompanyDaysOff bool   `json:"ignore_company_days_off,omitempty"`
	DaysOffList          string `json:"days_off_list,omitempty"`
	DaysOffPerson        string `json:"days_off_person,omitempty"`
	DaysOffDate          string `json:"days_off_date,omitempty"`
	DaysOffEnd           string `json:"days_off_end,omitempty"`
	// Must names a column: rows where it is yes always go in first.
	Must string `json:"must,omitempty"`
	// Route orders each person's day by place, the shortest drive, from
	// the Lat and Lon columns: Minutes at each row (or MinutesColumn), and
	// a row may start between its Opens and Closes columns (HH:MM).
	// SpeedKmh and RoadFactor are 0 for 30 km/h and 1.3.
	Route         bool    `json:"route,omitempty"`
	Lat           string  `json:"lat,omitempty"`
	Lon           string  `json:"lon,omitempty"`
	Minutes       int     `json:"minutes,omitempty"`
	MinutesColumn string  `json:"minutes_column,omitempty"`
	Opens         string  `json:"opens,omitempty"`
	Closes        string  `json:"closes,omitempty"`
	SpeedKmh      float64 `json:"speed_kmh,omitempty"`
	RoadFactor    float64 `json:"road_factor,omitempty"`
	// CapColumn and CapValue, with CapPerDay, limit how many rows a day
	// one person takes whose CapColumn is CapValue, such as 2 prospects.
	CapColumn string `json:"cap_column,omitempty"`
	CapValue  string `json:"cap_value,omitempty"`
	CapPerDay int    `json:"cap_per_day,omitempty"`
}

// SolutionList is another list a solution reads, besides its rows: an
// upload kept with the solution (none of the others set), a table
// dataset, a query through a saved connection (read again on every run),
// or another solution's latest result.
type SolutionList struct {
	Name         string `json:"name"`
	DatasetID    string `json:"dataset_id,omitempty"`
	ConnectionID string `json:"connection_id,omitempty"`
	Query        string `json:"query,omitempty"`
	SolutionID   string `json:"solution_id,omitempty"`
}

// Upload reports whether the list was uploaded.
func (l SolutionList) Upload() bool {
	return l.DatasetID == "" && l.ConnectionID == "" && l.SolutionID == ""
}

// SolutionSum is one number of a summary: How ("count", "sum", "avg",
// "min" or "max") of Column, named Name.
type SolutionSum struct {
	Name   string `json:"name"`
	How    string `json:"how"`
	Column string `json:"column,omitempty"`
}

// SolutionPerson is one who takes rows in an assignment or a plan: Limit
// rows at most (0 for no limit), and only rows whose match column is
// Match, when the result names one.
type SolutionPerson struct {
	Name  string `json:"name"`
	Match string `json:"match,omitempty"`
	Limit int    `json:"limit,omitempty"`
	// Off are the dates (YYYY-MM-DD) they don't work.
	Off []string `json:"off,omitempty"`
	// A plan by place starts and ends their day at Lat, Lon, working from
	// Start to End (HH:MM; empty for 08:00 to 17:00).
	Lat   float64 `json:"lat,omitempty"`
	Lon   float64 `json:"lon,omitempty"`
	Start string  `json:"start,omitempty"`
	End   string  `json:"end,omitempty"`
}

// Upload reports whether the solution's rows were uploaded.
func (s Solution) Upload() bool { return s.DatasetID == "" && s.Driver == "" }

// FromQuery reports whether the solution reads its rows through a
// connection.
func (s Solution) FromQuery() bool { return s.Driver != "" }

func solutionContext(id string) string { return "solutions.dsn:" + id }

// SolutionRun is one run of a solution.
type SolutionRun struct {
	ID         string
	SolutionID string
	Source     string // "saved" or "upload"
	Status     JobStatus
	Error      string
	// Rows is how many rows it read; Done how many it has answered so
	// far, Failed how many of those had a question it couldn't answer.
	Rows, Done, Failed int64
	// Columns are the result's header; Results how many rows it has,
	// Keys how many different ids.
	Columns       []string
	Results, Keys int64
	ResultBytes   int64
	Notes         json.RawMessage
	CreatedBy     string
	Created       time.Time
	Started       time.Time // zero until it runs
	Ended         time.Time // zero until it's done
}

// Run sources.
const (
	RunSaved  = "saved"
	RunUpload = "upload"
)

// SolutionResults is what a finished run made.
type SolutionResults struct {
	Rows, Done, Failed int64
	Columns            []string
	Results, Keys      int64
	Bytes              int64
	Notes              json.RawMessage
}

// solutionRunsKept is how many runs a solution keeps; older ones go with
// their files.
const solutionRunsKept = 20

// SolutionDir is where solution id's rows and results live.
func (s *Store) SolutionDir(id string) string { return filepath.Join(s.Dir(), "solutions", id) }

// SolutionRowsPath is where an uploaded solution's saved rows live.
func (s *Store) SolutionRowsPath(id string) string {
	return filepath.Join(s.SolutionDir(id), "rows.csv")
}

// SolutionListPath is where a solution keeps a list uploaded for it.
func (s *Store) SolutionListPath(id, name string) string {
	var b strings.Builder
	for _, r := range strings.ToLower(name) {
		if r >= 'a' && r <= 'z' || r >= '0' && r <= '9' {
			b.WriteRune(r)
		} else {
			b.WriteByte('_')
		}
	}
	return filepath.Join(s.SolutionDir(id), "list-"+b.String()+".csv")
}

// WriteSolutionList keeps a list uploaded for solution id.
func (s *Store) WriteSolutionList(id, name string, b []byte) error {
	return s.writeSolutionFile(id, s.SolutionListPath(id, name), b)
}

// RunInputPath is where the rows an app sent for one run live.
func (s *Store) RunInputPath(r SolutionRun) string {
	return filepath.Join(s.SolutionDir(r.SolutionID), r.ID+".in.csv")
}

// RunAllPath is where a run keeps every row with all its answers.
func (s *Store) RunAllPath(r SolutionRun) string {
	return filepath.Join(s.SolutionDir(r.SolutionID), r.ID+".all.csv")
}

// RunResultPath is where a run keeps its shaped result.
func (s *Store) RunResultPath(r SolutionRun) string {
	return filepath.Join(s.SolutionDir(r.SolutionID), r.ID+".csv")
}

// RunKeysPath is where a run keeps where each id is in its result.
func (s *Store) RunKeysPath(r SolutionRun) string {
	return filepath.Join(s.SolutionDir(r.SolutionID), r.ID+".keys")
}

// runFiles are every file a run may have, finished or not.
func (s *Store) runFiles(r SolutionRun) []string {
	var out []string
	for _, p := range []string{s.RunInputPath(r), s.RunAllPath(r), s.RunResultPath(r), s.RunKeysPath(r)} {
		out = append(out, p, p+".part")
	}
	return out
}

func (s *Store) fromSolution(r solution.Row) (Solution, error) {
	var steps SolutionSteps
	json.Unmarshal(r.Steps, &steps)
	dsn, err := s.openSecret(r.Dsn, solutionContext(r.ID))
	if err != nil {
		return Solution{}, err
	}
	return Solution{
		ID: r.ID, Name: r.Name, About: r.About, DatasetID: r.DatasetID,
		Driver: r.Driver, DSN: dsn, ConnectionID: r.ConnectionID, Query: r.SourceQuery, Steps: steps,
		CreatedBy: r.CreatedBy, Created: r.CreateTime.UTC(), TeamID: r.TeamID.V,
	}, nil
}

// setSource sets where a solution's rows come from on m: a dataset, a
// query (its DSN sealed to the solution) or neither, for an upload.
func (s *Store) setSource(m interface {
	SetDatasetID(string)
	SetDriver(string)
	SetDsn(string)
	SetConnectionID(string)
	SetSourceQuery(string)
}, sol Solution) error {
	dsn := ""
	if sol.DSN != "" {
		var err error
		if dsn, err = s.box.Seal(sol.DSN, solutionContext(sol.ID)); err != nil {
			return err
		}
	}
	m.SetDatasetID(sol.DatasetID)
	m.SetDriver(sol.Driver)
	m.SetDsn(dsn)
	m.SetConnectionID(sol.ConnectionID)
	m.SetSourceQuery(sol.Query)
	return nil
}

func fromRun(r solutionrun.Row) SolutionRun {
	run := SolutionRun{
		ID: r.ID, SolutionID: r.SolutionID, Source: r.Source, Status: JobStatus(r.Status), Error: r.Error,
		Rows: r.Rows, Done: r.Done, Failed: r.Failed, Columns: fromStrs(r.Columns), Results: r.Results, Keys: r.Keys,
		ResultBytes: r.ResultBytes, CreatedBy: r.CreatedBy, Created: r.CreateTime.UTC(),
		Started: timeOf(r.StartTime), Ended: timeOf(r.EndTime),
	}
	if len(r.Notes) > 0 && string(r.Notes) != "{}" {
		run.Notes = json.RawMessage(r.Notes)
	}
	return run
}

func stepsJSON(st SolutionSteps) (stormrt.JSON, error) {
	b, err := json.Marshal(st)
	if err != nil {
		return nil, fmt.Errorf("store: solution steps: %w", err)
	}
	return stormrt.JSON(b), nil
}

// writeSolutionFile keeps b at path, in solution id's folder.
func (s *Store) writeSolutionFile(id, path string, b []byte) error {
	if err := os.MkdirAll(s.SolutionDir(id), 0o700); err != nil {
		return fmt.Errorf("store: solution folder: %w", err)
	}
	if err := writeFileAtomic(path, b); err != nil {
		return fmt.Errorf("store: write solution rows: %w", err)
	}
	return nil
}

// insertRun adds a queued run of solution solID.
func insertRun(ctx context.Context, ex storm.Executor, id, solID, source, by string) (SolutionRun, error) {
	run := SolutionRun{ID: id, SolutionID: solID, Source: source, Status: JobQueued, CreatedBy: by, Created: now()}
	n := solutionrun.Create()
	n.SetID(run.ID)
	n.SetCreateTime(run.Created)
	n.SetSolutionID(solID)
	n.SetSource(source)
	n.SetStatus(int32(JobQueued))
	n.SetCreatedBy(by)
	if _, err := n.Insert(ctx, ex); err != nil {
		return SolutionRun{}, fmt.Errorf("store: insert solution run: %w", err)
	}
	return run, nil
}

// CreateSolution saves a solution, filling in ID and Created, and queues
// its first run. upload, when set, is its rows.
func (s *Store) CreateSolution(ctx context.Context, sol Solution, upload []byte) (Solution, SolutionRun, error) {
	return s.CreateSolutionWithLists(ctx, sol, upload, nil)
}

// CreateSolutionWithLists is CreateSolution keeping files uploaded for
// the solution's lists too, by list name, before its first run is queued.
func (s *Store) CreateSolutionWithLists(ctx context.Context, sol Solution, upload []byte, lists map[string][]byte) (Solution, SolutionRun, error) {
	id, err := newID()
	if err != nil {
		return Solution{}, SolutionRun{}, err
	}
	runID, err := newID()
	if err != nil {
		return Solution{}, SolutionRun{}, err
	}
	sol.ID, sol.Created = id, now()
	if sol.TeamID == "" {
		sol.TeamID = DefaultTeam
	}
	if upload != nil {
		if err := s.writeSolutionFile(id, s.SolutionRowsPath(id), upload); err != nil {
			return Solution{}, SolutionRun{}, err
		}
	}
	for name, b := range lists {
		if err := s.WriteSolutionList(id, name, b); err != nil {
			return Solution{}, SolutionRun{}, err
		}
	}
	steps, err := stepsJSON(sol.Steps)
	if err != nil {
		return Solution{}, SolutionRun{}, err
	}
	var run SolutionRun
	err = storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		n := solution.Create()
		n.SetID(sol.ID)
		n.SetCreateTime(sol.Created)
		n.SetName(sol.Name)
		n.SetTeamID(sol.TeamID)
		n.SetAbout(sol.About)
		if err := s.setSource(&n, sol); err != nil {
			return err
		}
		n.SetSteps(steps)
		n.SetCreatedBy(sol.CreatedBy)
		if _, err := n.Insert(ctx, ex); err != nil {
			return fmt.Errorf("store: insert solution: %w", err)
		}
		run, err = insertRun(ctx, ex, runID, sol.ID, RunSaved, sol.CreatedBy)
		return err
	})
	if err != nil {
		os.RemoveAll(s.SolutionDir(sol.ID))
		return Solution{}, SolutionRun{}, err
	}
	return sol, run, nil
}

// GetSolution returns one solution.
func (s *Store) GetSolution(ctx context.Context, id string) (Solution, error) {
	r, ok, err := solution.New().Where(solution.ID.Eq(id)).One(ctx, s.ex)
	if err != nil {
		return Solution{}, err
	}
	if !ok {
		return Solution{}, ErrNotFound
	}
	return s.fromSolution(r)
}

// ListSolutions returns a team's solutions, newest first.
func (s *Store) ListSolutions(ctx context.Context, teamID string) ([]Solution, error) {
	rows, err := solution.New().
		Where(solution.TeamID.Eq(teamID)).
		Order(solution.CreateTime.Desc(), solution.ID.Desc()).
		Limit(1000).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: list solutions: %w", err)
	}
	out := make([]Solution, len(rows))
	for i, r := range rows {
		if out[i], err = s.fromSolution(r); err != nil {
			return nil, err
		}
	}
	return out, nil
}

// ScheduledSolutions returns every solution, of any team, whose steps
// say to run again on their own.
func (s *Store) ScheduledSolutions(ctx context.Context) ([]Solution, error) {
	rows, err := solution.New().
		Order(solution.CreateTime.Desc(), solution.ID.Desc()).
		Limit(20000).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: scheduled solutions: %w", err)
	}
	var out []Solution
	for _, r := range rows {
		sol, err := s.fromSolution(r)
		if err != nil {
			return nil, err
		}
		if sol.Steps.Schedule != nil {
			out = append(out, sol)
		}
	}
	return out, nil
}

// running reports whether a run of solution id is running.
func running(ctx context.Context, ex storm.Executor, id string) (bool, error) {
	return solutionrun.New().
		Where(solutionrun.SolutionID.Eq(id), solutionrun.Status.Eq(int32(JobRunning))).
		Exists(ctx, ex)
}

// ErrSolutionRunning is a change refused while a run of the solution is
// running.
var ErrSolutionRunning = errors.New("store: solution is running")

// UpdateSolution changes a solution's name, what each row is and its
// steps, and, when newRows, where its rows come from: upload (an upload),
// its DatasetID or its query. It queues a run with them. While one runs it can't
// change.
func (s *Store) UpdateSolution(ctx context.Context, sol Solution, newRows bool, upload []byte, by string) (SolutionRun, error) {
	steps, err := stepsJSON(sol.Steps)
	if err != nil {
		return SolutionRun{}, err
	}
	runID, err := newID()
	if err != nil {
		return SolutionRun{}, err
	}
	var run SolutionRun
	err = storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		if _, ok, err := solution.New().Where(solution.ID.Eq(sol.ID)).ForUpdate().One(ctx, ex); err != nil {
			return err
		} else if !ok {
			return ErrNotFound
		}
		if busy, err := running(ctx, ex, sol.ID); err != nil {
			return err
		} else if busy {
			return ErrSolutionRunning
		}
		if newRows && upload != nil {
			if err := s.writeSolutionFile(sol.ID, s.SolutionRowsPath(sol.ID), upload); err != nil {
				return err
			}
		}
		m := solution.MutateKey(sol.ID)
		m.SetName(sol.Name)
		m.SetAbout(sol.About)
		m.SetSteps(steps)
		if newRows {
			if err := s.setSource(&m, sol); err != nil {
				return err
			}
		}
		if err := m.Update(ctx, ex); err != nil {
			return fmt.Errorf("store: update solution: %w", err)
		}
		// What is still waiting runs as changed: one run is enough.
		if _, err := solutionrun.New().
			Where(solutionrun.SolutionID.Eq(sol.ID), solutionrun.Status.Eq(int32(JobQueued)), solutionrun.Source.Eq(RunSaved)).
			DeleteAll(ctx, ex); err != nil {
			return err
		}
		run, err = insertRun(ctx, ex, runID, sol.ID, RunSaved, by)
		return err
	})
	if err != nil {
		return SolutionRun{}, err
	}
	if newRows && upload == nil {
		os.Remove(s.SolutionRowsPath(sol.ID)) // its rows are a dataset's now
	}
	return run, nil
}

// maxQueuedRuns is how many runs of one solution may wait at once.
const maxQueuedRuns = 10

// ErrTooManyRuns is a run refused because enough are waiting.
var ErrTooManyRuns = errors.New("store: too many runs waiting")

// StartSolutionRun queues a run of solution solID: over its saved rows,
// or, when upload is set, over upload alone.
func (s *Store) StartSolutionRun(ctx context.Context, solID string, upload []byte, by string) (SolutionRun, error) {
	runID, err := newID()
	if err != nil {
		return SolutionRun{}, err
	}
	source := RunSaved
	if upload != nil {
		source = RunUpload
	}
	var run SolutionRun
	err = storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		if _, ok, err := solution.New().Where(solution.ID.Eq(solID)).ForUpdate().One(ctx, ex); err != nil {
			return err
		} else if !ok {
			return ErrNotFound
		}
		waiting, err := solutionrun.New().
			Where(solutionrun.SolutionID.Eq(solID), solutionrun.Status.Eq(int32(JobQueued))).
			Count(ctx, ex)
		if err != nil {
			return err
		}
		if waiting >= maxQueuedRuns {
			return ErrTooManyRuns
		}
		if source == RunSaved && waiting > 0 {
			// One run of the saved rows waiting is enough.
			if dup, err := solutionrun.New().
				Where(solutionrun.SolutionID.Eq(solID), solutionrun.Status.Eq(int32(JobQueued)), solutionrun.Source.Eq(RunSaved)).
				Exists(ctx, ex); err != nil {
				return err
			} else if dup {
				return ErrSolutionRunning
			}
		}
		run = SolutionRun{ID: runID, SolutionID: solID}
		if upload != nil {
			if err := s.writeSolutionFile(solID, s.RunInputPath(run), upload); err != nil {
				return err
			}
		}
		run, err = insertRun(ctx, ex, runID, solID, source, by)
		return err
	})
	if err != nil {
		if upload != nil {
			os.Remove(s.RunInputPath(SolutionRun{ID: runID, SolutionID: solID}))
		}
		return SolutionRun{}, err
	}
	return run, nil
}

// GetSolutionRun returns one run.
func (s *Store) GetSolutionRun(ctx context.Context, id string) (SolutionRun, error) {
	r, ok, err := solutionrun.New().Where(solutionrun.ID.Eq(id)).One(ctx, s.ex)
	if err != nil {
		return SolutionRun{}, err
	}
	if !ok {
		return SolutionRun{}, ErrNotFound
	}
	return fromRun(r), nil
}

// ListSolutionRuns returns a solution's runs, newest first.
func (s *Store) ListSolutionRuns(ctx context.Context, solID string) ([]SolutionRun, error) {
	rows, err := solutionrun.New().
		Where(solutionrun.SolutionID.Eq(solID)).
		Order(solutionrun.CreateTime.Desc(), solutionrun.ID.Desc()).
		Limit(solutionRunsKept+maxQueuedRuns).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: list solution runs: %w", err)
	}
	out := make([]SolutionRun, len(rows))
	for i, r := range rows {
		out[i] = fromRun(r)
	}
	return out, nil
}

// LatestSolutionRuns returns the newest run of each solution in ids, by
// solution id.
func (s *Store) LatestSolutionRuns(ctx context.Context, ids []string) (map[string]SolutionRun, error) {
	out := make(map[string]SolutionRun, len(ids))
	if len(ids) == 0 {
		return out, nil
	}
	rows, err := solutionrun.New().
		Where(solutionrun.SolutionID.In(ids...)).
		Order(solutionrun.SolutionID.Asc(), solutionrun.CreateTime.Desc(), solutionrun.ID.Desc()).
		AllDistinctOn(ctx, s.ex, 1, nil)
	if err != nil {
		return nil, fmt.Errorf("store: latest solution runs: %w", err)
	}
	for _, r := range rows {
		out[r.SolutionID] = fromRun(r)
	}
	return out, nil
}

// LatestSolutionResult returns the newest run of a solution that
// finished with results.
func (s *Store) LatestSolutionResult(ctx context.Context, solID string) (SolutionRun, error) {
	r, ok, err := solutionrun.New().
		Where(solutionrun.SolutionID.Eq(solID), solutionrun.Status.Eq(int32(JobSucceeded))).
		Order(solutionrun.EndTime.Desc(), solutionrun.ID.Desc()).
		One(ctx, s.ex)
	if err != nil {
		return SolutionRun{}, err
	}
	if !ok {
		return SolutionRun{}, ErrNotFound
	}
	return fromRun(r), nil
}

// ClaimSolutionRun takes the oldest queued run not in skip and marks it
// running. It returns ErrNotFound when there is none.
func (s *Store) ClaimSolutionRun(ctx context.Context, skip ...string) (SolutionRun, error) {
	var run SolutionRun
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		r, ok, err := solutionrun.New().
			Where(solutionrun.Status.Eq(int32(JobQueued))).
			WhereIf(len(skip) > 0, solutionrun.ID.NotIn(skip...)).
			Order(solutionrun.CreateTime.Asc(), solutionrun.ID.Asc()).
			ForUpdateSkipLocked().
			One(ctx, ex)
		if err != nil {
			return err
		}
		if !ok {
			return ErrNotFound
		}
		t := now()
		m := solutionrun.Mutate(r)
		m.SetStatus(int32(JobRunning))
		m.SetStartTime(t)
		m.SetEndTimeNull()
		m.SetError("")
		m.SetRows(0)
		m.SetDone(0)
		m.SetFailed(0)
		if err := m.Update(ctx, ex); err != nil {
			return err
		}
		run = fromRun(r)
		run.Status, run.Started, run.Ended, run.Error = JobRunning, t, time.Time{}, ""
		run.Rows, run.Done, run.Failed = 0, 0, 0
		return nil
	})
	if err != nil {
		return SolutionRun{}, err
	}
	return run, nil
}

// SolutionRunProgress records how far a running run is. One that is gone
// is not an error.
func (s *Store) SolutionRunProgress(ctx context.Context, id string, rows, done, failed int64) error {
	m := solutionrun.MutateKey(id)
	m.SetRows(rows)
	m.SetDone(done)
	m.SetFailed(failed)
	if err := m.Update(ctx, s.ex); err != nil && !errors.Is(err, stormrt.ErrNoRow) {
		return fmt.Errorf("store: solution run progress: %w", err)
	}
	return nil
}

// FinishSolutionRun ends a running run: with its results, or failed with
// why. One cancelled meanwhile stays cancelled; it then reports false.
// Runs past the newest solutionRunsKept go, with their files.
func (s *Store) FinishSolutionRun(ctx context.Context, run SolutionRun, res SolutionResults, failure string) (bool, error) {
	finished := false
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		r, ok, err := solutionrun.New().
			Where(solutionrun.ID.Eq(run.ID), solutionrun.Status.Eq(int32(JobRunning))).
			ForUpdate().
			One(ctx, ex)
		if err != nil || !ok {
			return err
		}
		m := solutionrun.Mutate(r)
		m.SetEndTime(now())
		if failure != "" {
			m.SetStatus(int32(JobFailed))
			m.SetError(failure)
		} else {
			m.SetStatus(int32(JobSucceeded))
			m.SetError("")
			m.SetRows(res.Rows)
			m.SetDone(res.Done)
			m.SetFailed(res.Failed)
			m.SetColumns(strs(res.Columns))
			m.SetResults(res.Results)
			m.SetKeys(res.Keys)
			m.SetResultBytes(res.Bytes)
			notes := stormrt.JSON("{}")
			if len(res.Notes) > 0 {
				notes = stormrt.JSON(res.Notes)
			}
			m.SetNotes(notes)
		}
		finished = true
		return m.Update(ctx, ex)
	})
	if err != nil {
		return false, fmt.Errorf("store: finish solution run: %w", err)
	}
	if finished {
		s.pruneSolutionRuns(ctx, run.SolutionID)
	}
	return finished, nil
}

// pruneSolutionRuns removes a solution's finished runs past the newest
// solutionRunsKept, with their files. Failing only leaves them a while.
func (s *Store) pruneSolutionRuns(ctx context.Context, solID string) {
	old, err := solutionrun.New().
		Where(solutionrun.SolutionID.Eq(solID), solutionrun.Status.Gte(int32(JobSucceeded))).
		Order(solutionrun.CreateTime.Desc(), solutionrun.ID.Desc()).
		Offset(solutionRunsKept).
		Limit(100).
		All(ctx, s.ex, nil)
	if err != nil || len(old) == 0 {
		return
	}
	ids := make([]string, len(old))
	for i, r := range old {
		ids[i] = r.ID
	}
	if _, err := solutionrun.New().Where(solutionrun.ID.In(ids...)).DeleteAll(ctx, s.ex); err != nil {
		return
	}
	for _, r := range old {
		for _, p := range s.runFiles(fromRun(r)) {
			os.Remove(p)
		}
	}
}

// SolutionRunStatus returns just a run's status, for a runner polling for
// cancel.
func (s *Store) SolutionRunStatus(ctx context.Context, id string) (JobStatus, error) {
	r, ok, err := solutionrun.New().Where(solutionrun.ID.Eq(id)).One(ctx, s.ex)
	if err != nil {
		return 0, err
	}
	if !ok {
		return 0, ErrNotFound
	}
	return JobStatus(r.Status), nil
}

// CancelSolutionRuns stops a solution's queued and running runs and
// returns the ones it stopped.
func (s *Store) CancelSolutionRuns(ctx context.Context, solID string) ([]string, error) {
	rows, err := solutionrun.New().
		Where(solutionrun.SolutionID.Eq(solID), solutionrun.Status.In(int32(JobQueued), int32(JobRunning))).
		All(ctx, s.ex, nil)
	if err != nil || len(rows) == 0 {
		return nil, err
	}
	ids := make([]string, len(rows))
	for i, r := range rows {
		ids[i] = r.ID
	}
	var m solutionrun.Mut
	m.SetStatus(int32(JobCancelled))
	m.SetEndTime(now())
	if _, err := solutionrun.New().
		Where(solutionrun.ID.In(ids...), solutionrun.Status.In(int32(JobQueued), int32(JobRunning))).
		UpdateAll(ctx, s.ex, m); err != nil {
		return nil, fmt.Errorf("store: cancel solution runs: %w", err)
	}
	return ids, nil
}

// DeleteSolution removes a solution, its runs and its files. While one
// runs it can't go.
func (s *Store) DeleteSolution(ctx context.Context, id string) error {
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		if busy, err := running(ctx, ex, id); err != nil {
			return err
		} else if busy {
			return ErrSolutionRunning
		}
		n, err := solution.New().Where(solution.ID.Eq(id)).DeleteAll(ctx, ex)
		if err != nil {
			return fmt.Errorf("store: delete solution: %w", err)
		}
		if n == 0 {
			return ErrNotFound
		}
		return nil
	})
	if err != nil {
		return err
	}
	if err := s.deleteSolutionAPIFields(ctx, id); err != nil {
		return fmt.Errorf("store: delete solution: %w", err)
	}
	return os.RemoveAll(s.SolutionDir(id))
}

// ResetRunningSolutionRuns queues again the runs a previous process left
// running. They start over.
func (s *Store) ResetRunningSolutionRuns(ctx context.Context) error {
	var m solutionrun.Mut
	m.SetStatus(int32(JobQueued))
	if _, err := solutionrun.New().Where(solutionrun.Status.Eq(int32(JobRunning))).UpdateAll(ctx, s.ex, m); err != nil {
		return fmt.Errorf("store: reset running solution runs: %w", err)
	}
	return nil
}
