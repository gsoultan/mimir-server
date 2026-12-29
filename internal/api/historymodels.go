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
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"math"
	"os"
	"slices"
	"strconv"
	"strings"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/ask"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/history"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/sample"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/tidy"
	"github.com/gsoultan/mimir-server/internal/training"
)

// A model from a history is a visit forecast row with a Spec: one model,
// taught from any raw records (history.Spec) instead of orders, which a
// solution asks by the main history's id columns. Its question is
// QuestionChance for a yes-or-no question and QuestionAmount for a
// number or a count, so it is stored, taught, settled and asked as a
// model from orders is.

// historyTaught describes a model taught from a history.
const historyTaught = "Taught from a history; a solution asks it by id."

// historyFindings are a model from a history's findings as kept: what
// the records showed, and the last examples.
type historyFindings struct {
	history.Findings
	Examples int64    `json:"examples,omitempty"`
	Dates    int      `json:"dates,omitempty"`
	Step     int      `json:"step,omitempty"`
	Happened float64  `json:"happened,omitempty"`
	Leaks    []string `json:"leaks,omitempty"`
}

// peekRows is how many rows PeekHistory shows of each table.
const peekRows = 6

func condOf(c *mimirv1.HistoryCond) *history.Cond {
	if c == nil || strings.TrimSpace(c.GetColumn()) == "" {
		return nil
	}
	return &history.Cond{Column: strings.TrimSpace(c.GetColumn()), Value: c.GetValue(), Not: c.GetNot()}
}

func condProto(c *history.Cond) *mimirv1.HistoryCond {
	if c == nil {
		return nil
	}
	return &mimirv1.HistoryCond{Column: c.Column, Value: c.Value, Not: c.Not}
}

// historySpecOf is the spec a request gives.
func historySpecOf(p *mimirv1.HistorySpec) history.Spec {
	var s history.Spec
	for _, l := range p.GetLogs() {
		s.Logs = append(s.Logs, history.Log{Name: strings.TrimSpace(l.GetName()), Who: strings.TrimSpace(l.GetWho()), Also: l.GetAlso(), When: strings.TrimSpace(l.GetWhen()), Query: strings.TrimSpace(l.GetQuery())})
	}
	for _, m := range p.GetMeasures() {
		s.Measures = append(s.Measures, history.Measure{Log: int(m.GetLog()), Agg: m.GetAgg(), Column: strings.TrimSpace(m.GetColumn()), From: strings.TrimSpace(m.GetFrom()), Where: condOf(m.GetWhere()), Name: strings.TrimSpace(m.GetName())})
	}
	for _, k := range p.GetKeep() {
		s.Keep = append(s.Keep, history.Keep{Log: int(k.GetLog()), Column: strings.TrimSpace(k.GetColumn())})
	}
	if d := p.GetDetails(); d != nil && (d.GetWho() != "" || len(d.GetAlso()) > 0 || len(d.GetColumns()) > 0) {
		s.Details = &history.Details{Who: strings.TrimSpace(d.GetWho()), Also: d.GetAlso(), Columns: d.GetColumns(), Query: strings.TrimSpace(d.GetQuery())}
	}
	q := p.GetQuestion()
	s.Question = history.Question{Kind: q.GetKind(), Log: int(q.GetLog()), Column: strings.TrimSpace(q.GetColumn()), Where: condOf(q.GetWhere()),
		None: q.GetNone(), Ahead: int(q.GetAheadDays()), Name: strings.TrimSpace(q.GetName()),
		Period: q.GetPeriod(), Count: int(q.GetCount()), Skip: int(q.GetSkip()), Rest: q.GetRest()}
	s.Look = history.Lookback{Recent: int(p.GetRecentDays()), Longer: int(p.GetLongerDays()), Usual: int(p.GetUsualDays())}
	return s.Normal()
}

func historySpecProto(s history.Spec) *mimirv1.HistorySpec {
	out := &mimirv1.HistorySpec{RecentDays: int32(s.Look.Recent), LongerDays: int32(s.Look.Longer), UsualDays: int32(s.Look.Usual)}
	for _, l := range s.Logs {
		out.Logs = append(out.Logs, &mimirv1.HistoryLog{Name: l.Name, Who: l.Who, Also: l.Also, When: l.When, Query: l.Query})
	}
	for _, m := range s.Measures {
		out.Measures = append(out.Measures, &mimirv1.HistoryMeasure{Log: int32(m.Log), Agg: m.Agg, Column: m.Column, From: m.From, Where: condProto(m.Where), Name: m.Name})
	}
	for _, k := range s.Keep {
		out.Keep = append(out.Keep, &mimirv1.HistoryKeep{Log: int32(k.Log), Column: k.Column})
	}
	if d := s.Details; d != nil {
		out.Details = &mimirv1.HistoryDetails{Who: d.Who, Also: d.Also, Columns: d.Columns, Query: d.Query}
	}
	q := s.Question
	out.Question = &mimirv1.HistoryQuestion{Kind: q.Kind, Log: int32(q.Log), Column: q.Column, Where: condProto(q.Where), None: q.None, AheadDays: int32(q.Ahead), Name: q.Name,
		Period: q.Period, Count: int32(q.Count), Skip: int32(q.Skip), Rest: q.Rest}
	return out
}

// specOf is the spec kept on fc.
func specOf(fc store.VisitForecast) history.Spec {
	var s history.Spec
	json.Unmarshal(fc.Spec, &s) // a bad one fails to read, with a reason
	return s.Normal()
}

// storedQuestion is where a spec's model is kept: the chance model for yes
// or no, the amount model for a number or a count.
func storedQuestion(s history.Spec) string {
	if s.Question.Kind == history.YesNo {
		return store.QuestionChance
	}
	return store.QuestionAmount
}

// specError is a spec's problem as an error for people.
func specError(err error) error {
	if errors.Is(err, history.ErrSpec) {
		return invalid("%s.", capital(strings.TrimPrefix(err.Error(), "history: ")))
	}
	return err
}

// historyTables reads the tables of spec s: uploaded (csvs, details) or
// read from conn by each one's query. It checks a query may be run.
func (s *Service) historyTables(ctx context.Context, spec history.Spec, csvs [][]byte, details []byte, conn *mimirv1.Connection) (logs [][]byte, det []byte, err error) {
	p, _ := auth.From(ctx)
	// Tables read by a query are sampled together first, so a big history
	// keeps the same customers in every table.
	for i, l := range spec.Logs {
		if l.Query != "" && i < len(csvs) && len(csvs[i]) > 0 {
			return nil, nil, invalid("Give each history one way: a file or a database query.")
		}
	}
	if d := spec.Details; d != nil && d.Query != "" && len(details) > 0 {
		return nil, nil, invalid("Give the details one way: a file or a database query.")
	}
	read := func(_ int, q string, plan sample.Plan) (dbsource.Result, sample.Report, error) {
		if conn == nil || conn.GetDriver() == "" {
			return dbsource.Result{}, sample.Report{}, invalid("Pick the database to read from.")
		}
		if !p.Can(auth.DatabaseQuery) {
			return dbsource.Result{}, sample.Report{}, connect.NewError(connect.CodePermissionDenied, errors.New("Only admins can connect a database."))
		}
		return s.fetchSample(ctx, conn, q, plan)
	}
	read2, readDet, err := sampleHistory(spec, read)
	if err != nil {
		return nil, nil, err
	}
	for i, l := range spec.Logs {
		var b []byte
		switch {
		case l.Query != "" && i < len(csvs) && len(csvs[i]) > 0:
			return nil, nil, invalid("Give each history one way: a file or a database query.")
		case l.Query != "":
			b = read2[i]
		case i < len(csvs) && len(csvs[i]) > 0:
			if len(csvs[i]) > maxCSVBytes {
				return nil, nil, invalid("That file is too big. Tables up to %d MB work here; for more, read them from a database.", maxCSVBytes>>20)
			}
			b = csvs[i]
		default:
			return nil, nil, invalid("Bring the %s: a file or a database query.", cmp.Or(l.Name, "history"))
		}
		logs = append(logs, b)
	}
	if d := spec.Details; d != nil {
		switch {
		case d.Query != "" && len(details) > 0:
			return nil, nil, invalid("Give the details one way: a file or a database query.")
		case d.Query != "":
			det = readDet
		case len(details) > maxCSVBytes:
			return nil, nil, invalid("That file is too big. Tables up to %d MB work here; for more, read them from a database.", maxCSVBytes>>20)
		case len(details) > 0:
			det = details
		default:
			return nil, nil, invalid("Bring the details table, or leave the details out.")
		}
	}
	return logs, det, nil
}

func historyTableProto(header []string, rows [][]string) *mimirv1.HistoryTable {
	t := &mimirv1.HistoryTable{Columns: header}
	for _, r := range rows {
		t.Rows = append(t.Rows, &mimirv1.HistoryRow{Cells: r})
	}
	return t
}

func (s *Service) PeekHistory(ctx context.Context, req *connect.Request[mimirv1.PeekHistoryRequest]) (*connect.Response[mimirv1.PeekHistoryResponse], error) {
	p, _ := auth.From(ctx)
	msg := req.Msg
	n := max(len(msg.GetCsvs()), len(msg.GetQueries()))
	if n == 0 || n > history.MaxLogs+1 {
		return nil, invalid("Give 1 to %d tables to look at.", history.MaxLogs+1)
	}
	conn, _, err := s.useConnection(ctx, msg.GetConnection())
	if err != nil {
		return nil, err
	}
	out := &mimirv1.PeekHistoryResponse{}
	for i := range n {
		var q string
		if i < len(msg.GetQueries()) {
			q = strings.TrimSpace(msg.GetQueries()[i])
		}
		if q != "" {
			if conn == nil || conn.GetDriver() == "" {
				return nil, invalid("Pick the database to read from.")
			}
			if !p.Can(auth.DatabaseQuery) {
				return nil, connect.NewError(connect.CodePermissionDenied, errors.New("Only admins can connect a database."))
			}
			r, err := s.fetchUpTo(ctx, conn, q, peekRows)
			if err != nil {
				return nil, err
			}
			b, err := tableCSV(r.Columns, r.Rows)
			if err != nil {
				return nil, s.internal(ctx, err)
			}
			if _, rows, err := forecast.ReadCSV(tidy.Read(b, tidy.Options{Query: true}).CSV); err == nil {
				r.Rows = rows
			}
			out.Tables = append(out.Tables, historyTableProto(r.Columns, r.Rows))
			continue
		}
		var b []byte
		if i < len(msg.GetCsvs()) {
			b = msg.GetCsvs()[i]
		}
		if len(b) > maxCSVBytes {
			return nil, invalid("That file is too big. Tables up to %d MB work here; for more, read them from a database.", maxCSVBytes>>20)
		}
		if len(b) == 0 {
			out.Tables = append(out.Tables, &mimirv1.HistoryTable{})
			continue
		}
		header, rows, err := forecast.ReadCSV(tidy.Read(b, tidy.Options{}).CSV)
		if err != nil {
			return nil, invalid("%s.", capital(err.Error()))
		}
		out.Tables = append(out.Tables, historyTableProto(header, rows[:min(len(rows), peekRows)]))
	}
	return connect.NewResponse(out), nil
}

// readHistory reads a spec's records and looks them over.
func readHistory(spec history.Spec, logs [][]byte, details []byte, months int64) (*history.History, historyFindings, error) {
	spec.Months = int(months)
	today := forecast.Day(time.Now())
	h, err := history.Read(spec, logs, details, today)
	if err != nil {
		return nil, historyFindings{}, err
	}
	return h, historyFindings{Findings: h.Find(today)}, nil
}

func (s *Service) CheckHistory(ctx context.Context, req *connect.Request[mimirv1.CheckHistoryRequest]) (*connect.Response[mimirv1.CheckHistoryResponse], error) {
	msg := req.Msg
	spec := historySpecOf(msg.GetSpec())
	spec.Reads = history.Plainly
	if err := spec.Check(); err != nil {
		return nil, specError(err)
	}
	months := int64(msg.GetHistoryMonths())
	if err := checkHistoryMonths(months); err != nil {
		return nil, err
	}
	conn, _, err := s.useConnection(ctx, msg.GetConnection())
	if err != nil {
		return nil, err
	}
	logs, det, err := s.historyTables(ctx, spec, msg.GetLogCsvs(), msg.GetDetailsCsv(), conn)
	if err != nil {
		return nil, err
	}
	h, found, err := readHistory(spec, logs, det, months)
	if err != nil {
		return nil, specError(err)
	}
	out := &mimirv1.CheckHistoryResponse{}
	if found.Problem == "" {
		ex, err := h.Examples(forecast.Day(time.Now()))
		if err != nil {
			found.Problem = capital(strings.TrimPrefix(err.Error(), "history: ")) + "."
		} else {
			found.Examples, found.Dates, found.Step, found.Happened, found.Leaks = int64(ex.Rows), ex.Dates, ex.Step, ex.Happened, ex.Leaks
			out.Sample = historyTableProto(ex.Sample[0], ex.Sample[1:])
		}
	}
	out.Findings = historyFindingsProto(found, spec)
	return connect.NewResponse(out), nil
}

func historyFindingsProto(f historyFindings, spec history.Spec) *mimirv1.HistoryFindings {
	out := &mimirv1.HistoryFindings{From: f.From, To: f.To, Days: int32(f.Days), Entities: int32(f.Entities), DetailRows: int32(f.DetailRows),
		NeedDays: int32(f.NeedDays), ReadyOn: f.ReadyOn, Problem: f.Problem, Examples: f.Examples, Dates: int32(f.Dates), StepDays: int32(f.Step),
		Happened: f.Happened, Leaks: f.Leaks}
	for _, n := range f.Rows {
		out.Rows = append(out.Rows, int32(n))
	}
	for _, n := range f.Skipped {
		out.Skipped = append(out.Skipped, int32(n))
	}
	for _, x := range f.Fixes {
		out.Fixes = append(out.Fixes, &mimirv1.HistoryFix{Kind: x.Kind, Days: int32(x.Days), Dates: int32(x.Dates)})
	}
	if len(spec.Logs) > 0 {
		out.Columns, out.Answer = spec.Columns(), spec.AnswerColumn()
	}
	return out
}

func (s *Service) GetHistoryExample(_ context.Context, _ *connect.Request[mimirv1.GetHistoryExampleRequest]) (*connect.Response[mimirv1.GetHistoryExampleResponse], error) {
	inv, vis, com := history.Example(forecast.Day(time.Now()))
	return connect.NewResponse(&mimirv1.GetHistoryExampleResponse{
		LogCsvs: [][]byte{inv, vis}, LogNames: []string{"example-invoices.csv", "example-visits.csv"},
		DetailsCsv: com, DetailsName: "example-companies.csv", Spec: historySpecProto(history.ExampleSpec().Normal()),
	}), nil
}

// createHistoryModel makes a model from a history: CreateVisitForecast
// with a history spec.
func (s *Service) createHistoryModel(ctx context.Context, msg *mimirv1.CreateVisitForecastRequest) (*connect.Response[mimirv1.CreateVisitForecastResponse], error) {
	p, _ := auth.From(ctx)
	spec := historySpecOf(msg.GetHistory())
	spec.Reads = history.Plainly
	if err := spec.Check(); err != nil {
		return nil, specError(err)
	}
	name, err := cleanName("model", cmp.Or(strings.TrimSpace(msg.GetName()), "Model from "+strings.ReplaceAll(cmp.Or(spec.Logs[0].Name, "a history"), "_", " ")))
	if err != nil {
		return nil, err
	}
	conn, connID, err := s.useConnection(ctx, msg.GetConnection())
	if err != nil {
		return nil, err
	}
	fc := store.VisitForecast{Name: name, CreatedBy: p.Actor(), TeamID: p.Team(), RepeatSeconds: msg.GetRepeatSeconds(), HistoryMonths: int64(msg.GetHistoryMonths()),
		Question: storedQuestion(spec), RecentDays: int64(spec.Look.Recent), LongerDays: int64(spec.Look.Longer), AverageDays: int64(spec.Look.Usual), AheadDays: int64(spec.Question.Ahead)}
	if err := checkHistoryMonths(fc.HistoryMonths); err != nil {
		return nil, err
	}
	logs, det, err := s.historyTables(ctx, spec, msg.GetLogCsvs(), msg.GetDetailsCsv(), conn)
	if err != nil {
		return nil, err
	}
	fromDB := false
	for _, l := range spec.Logs {
		fromDB = fromDB || l.Query != ""
	}
	if fromDB || (spec.Details != nil && spec.Details.Query != "") {
		fc.Driver, fc.DSN, fc.ConnectionID, fc.OrdersQuery = conn.GetDriver(), strings.TrimSpace(conn.GetDsn()), connID, spec.Logs[0].Query
	}
	if fc.RepeatSeconds != 0 {
		if !fromDB {
			return nil, invalid("Uploaded files don't change, so they can't be taught again on a schedule. Read the history from a database to keep learning.")
		}
		if err := checkRepeat(fc.RepeatSeconds, 0); err != nil {
			return nil, err
		}
	}
	h, found, err := readHistory(spec, logs, det, fc.HistoryMonths)
	if err != nil {
		return nil, specError(err)
	}
	fc.Findings, _ = json.Marshal(found)
	fc.Spec, _ = json.Marshal(spec)
	if fc, err = s.store.CreateVisitForecast(ctx, fc, nil, nil, nil); err != nil {
		return nil, s.internal(ctx, err)
	}
	// Uploads are kept; what a query read is read again each time.
	keep := make([][]byte, len(logs))
	for i, l := range spec.Logs {
		if l.Query == "" {
			keep[i] = logs[i]
		}
	}
	var keepDet []byte
	if spec.Details != nil && spec.Details.Query == "" {
		keepDet = det
	}
	if err := s.store.SetVisitForecastLogs(fc.ID, keep, keepDet); err != nil {
		s.store.DeleteVisitForecast(ctx, fc.ID)
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "visit_forecast.created", fc.Name, fmt.Sprintf("from a history of %d ids", found.Entities))
	if msg.GetTeach() && found.Problem == "" {
		if err := s.checkTrainingLimit(ctx, p); err != nil {
			if connect.CodeOf(err) == connect.CodeResourceExhausted {
				return nil, err
			}
			return nil, s.internal(ctx, err)
		}
		if fc, err = s.teachHistory(ctx, fc, h, p.Actor()); err != nil {
			return nil, err
		}
	}
	return connect.NewResponse(&mimirv1.CreateVisitForecastResponse{Forecast: s.visitForecastProto(ctx, fc)}), nil
}

// modelHistory reads a model from a history's records: kept from the
// upload, or read again. It returns why it can't, for people.
func (s *Service) modelHistory(ctx context.Context, fc store.VisitForecast) (*history.History, historyFindings, string) {
	spec := specOf(fc)
	whatOf := func(i int) string {
		if i < 0 {
			return "details"
		}
		return strings.ReplaceAll(cmp.Or(spec.Logs[i].Name, "history"), "_", " ")
	}
	queried, queriedDet, err := sampleHistory(spec, func(i int, q string, plan sample.Plan) (dbsource.Result, sample.Report, error) {
		plan.Max, plan.Memory = training.MaxRows, s.trainingMemory()
		r, rep, err := sample.Fetch(ctx, fc.Driver, fc.DSN, q, s.store.RefuseOwnDatabase, plan)
		if err != nil {
			return r, rep, fmt.Errorf("The %s query didn't give rows: %v", whatOf(i), strings.TrimPrefix(err.Error(), "dbsource: bad query: "))
		}
		return r, rep, nil
	})
	if err != nil {
		return nil, historyFindings{}, err.Error()
	}
	var logs [][]byte
	for i, l := range spec.Logs {
		what := strings.ReplaceAll(cmp.Or(l.Name, "history"), "_", " ")
		if l.Query != "" {
			logs = append(logs, queried[i])
			continue
		}
		b, err := os.ReadFile(s.store.VisitForecastLogPath(fc.ID, i))
		if err != nil {
			return nil, historyFindings{}, fmt.Sprintf("The uploaded %s are gone. Make the model again with the files.", what)
		}
		logs = append(logs, b)
	}
	var det []byte
	if d := spec.Details; d != nil {
		if d.Query != "" {
			det = queriedDet
		} else {
			det, _ = os.ReadFile(s.store.VisitForecastDetailsPath(fc.ID))
		}
	}
	h, found, err := readHistory(spec, logs, det, fc.HistoryMonths)
	if err != nil {
		return nil, historyFindings{}, capital(strings.TrimPrefix(err.Error(), "history: ")) + "."
	}
	return h, found, ""
}

// teachHistory makes the examples from h and starts a run on them. A
// history that can't be taught is recorded on the model and returned as
// an error for people.
func (s *Service) teachHistory(ctx context.Context, fc store.VisitForecast, h *history.History, actor string) (store.VisitForecast, error) {
	today := forecast.Day(time.Now())
	found := historyFindings{Findings: h.Find(today)}
	fail := func(why string) (store.VisitForecast, error) {
		b, _ := json.Marshal(found)
		if err := s.store.TaughtVisitForecast(ctx, fc, b, "", "", why); err != nil {
			return fc, s.internal(ctx, err)
		}
		return fc, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
	}
	if found.Problem != "" {
		return fail(found.Problem)
	}
	ex, err := h.Examples(today)
	if err != nil {
		return fail(capital(strings.TrimPrefix(err.Error(), "history: ")) + ".")
	}
	found.Examples, found.Dates, found.Step, found.Happened, found.Leaks = int64(ex.Rows), ex.Dates, ex.Step, ex.Happened, ex.Leaks
	spec := h.Spec
	// Score on the latest eight weeks or so: the rows are dated, so the
	// latest are kept aside.
	hold := math.Min(0.3, math.Max(0.1, 8/math.Max(float64(ex.Dates), 1)))
	d, err := describeExamples(ex.Table, spec)
	if err != nil {
		return fail(capital(err.Error()) + ".")
	}
	// The rows go into the model's own dataset, and the run learns from
	// a version of it, which stays as it is when the dataset is built
	// again.
	lead, err := s.saveHistoryRows(ctx, fc, d, ex.Table)
	if err != nil {
		return fc, s.internal(ctx, err)
	}
	if d, err = s.store.NewDatasetVersion(ctx, lead); err != nil {
		return fc, s.internal(ctx, err)
	}
	set := training.SettingsFor(d)
	set.Epochs, set.HoldOut = 1, hold // boosted trees learn in one go; the network beside them takes its usual passes
	archName := historyChanceArch
	if spec.Question.Kind != history.YesNo {
		archName = historyAmountArch
	}
	job, err := s.store.CreateJob(ctx, store.Job{
		Name: fc.Name, Description: historyTaught,
		Architecture: archName, DatasetID: d.ID, Settings: set, CreatedBy: actor, TeamID: fc.TeamID, TrainedRows: d.Rows,
	})
	if err != nil {
		return fc, s.internal(ctx, err)
	}
	if _, err := s.store.PruneDatasetVersions(ctx, lead.ID); err != nil {
		s.log.WarnContext(ctx, "history model: prune versions", "forecast_id", fc.ID, "error", err)
	}
	var chance, amount string
	if fc.Question == store.QuestionChance {
		chance = job.ID
	} else {
		amount = job.ID
	}
	b, _ := json.Marshal(found)
	if err := s.store.TaughtVisitForecast(ctx, fc, b, chance, amount, ""); err != nil {
		return fc, s.internal(ctx, err)
	}
	s.auditIn(ctx, fc.TeamID, actor, "visit_forecast.taught", fc.Name, fmt.Sprintf("%d examples", ex.Rows))
	if s.KickTraining != nil {
		s.KickTraining()
	}
	if fc, err = s.store.GetVisitForecast(ctx, fc.ID); err != nil {
		return fc, s.internal(ctx, err)
	}
	return fc, nil
}

// historyForPlan readies a model from a history for a solution: its
// model in use and its records read fresh.
func (s *Service) historyForPlan(ctx context.Context, fc store.VisitForecast) (*planForecast, string) {
	if !fc.Ready() {
		return nil, fmt.Sprintf("%s isn't taught yet. Teach it, and use it once its model is made.", fc.Name)
	}
	m, err := s.store.Get(ctx, cmp.Or(fc.ChanceModelID, fc.AmountModelID))
	if err != nil {
		return nil, fmt.Sprintf("The model %s was deleted. Teach it again.", fc.Name)
	}
	h, _, why := s.modelHistory(ctx, fc)
	if why != "" {
		return nil, why
	}
	pf := &planForecast{name: fc.Name, question: fc.Question, ahead: h.Spec.Question.Ahead, general: h}
	if fc.Question == store.QuestionChance {
		pf.chance = m
	} else {
		pf.amount = m
	}
	return pf, ""
}

// idsIn finds the list's column for each of the columns who that name
// what a model from a history answers about: the one matched to it, the
// one with its name, or one with a name like it that no other took.
// missing is the first with none.
func idsIn(who []string, matches map[string]string, known []string) (ids []int, missing string) {
	ids = make([]int, len(who))
	left := slices.Clone(known)
	take := func(k, at int) {
		if ids[k] = at; at >= 0 {
			left[at] = ""
		}
	}
	for k, w := range who {
		take(k, slices.Index(known, cmpOr(matches[w], w)))
	}
	for k, w := range who {
		if ids[k] < 0 {
			if like := suggest(left, w); like != "" {
				take(k, slices.Index(left, like))
			}
		}
		if ids[k] < 0 {
			return nil, w
		}
	}
	return ids, ""
}

// historyAsker asks a model from a history about each row's id: the
// row's id, one column or several together, is described as of today from the records, the same way the
// examples were, and the model answers its one number: the chance of a
// yes, or the count or total it expects.
func (s *Service) historyAsker(ctx context.Context, q store.SolutionQuestion, known []string, f *planForecast) (rowAsker, string) {
	h := f.general
	who := h.Spec.Who()
	ids, missing := idsIn(who, q.Matches, known)
	if missing != "" {
		return rowAsker{}, fmt.Sprintf("%s: pick the column with the %s; the model knows them by it.", q.Label, missing)
	}
	m := f.chance
	if f.question == store.QuestionAmount {
		m = f.amount
	}
	pm, err := newPlanModel(m)
	if err != nil {
		return rowAsker{}, fmt.Sprintf("%s: %v", q.Label, err)
	}
	today := forecast.Day(time.Now())
	added := append(append([]string{colAnswer}, singleColumns...), colProblem)
	timeout := cmp.Or(s.PredictTimeout, DefaultPredictTimeout)
	return rowAsker{added: added, ids: ids, ask: func(row []string) asked {
		vals := make([]string, len(ids))
		for k, id := range ids {
			if vals[k] = cell(row, id); vals[k] == "" {
				return problem(len(added), "no "+who[k])
			}
		}
		fields, why := h.At(today, vals...)
		in := make(map[string]string, len(fields))
		for k, v := range fields {
			if reads(pm.m, k) {
				in[k] = v
			}
		}
		input, err := ask.Encode(pm.a, pm.m.Columns, pm.m.Features, in, nil, nil)
		if err != nil {
			return problem(len(added), "the model couldn't read it")
		}
		actx, cancel := context.WithTimeout(ctx, timeout)
		defer cancel()
		load := func() ([]byte, error) { return s.store.Weights(pm.m.ID) }
		open := func() (runtime.Weights, error) { return s.store.OpenWeights(pm.m.ID) }
		r, err := s.answer(actx, pm.m, pm.a, pm.spec, load, open, input)
		if ctx.Err() != nil {
			return problem(len(added), "stopped")
		}
		if f.question == store.QuestionAmount {
			if err != nil || len(r.Output) == 0 {
				return problem(len(added), "the model couldn't answer")
			}
			v := float64(r.Output[0])
			if math.IsInf(v, 0) || math.IsNaN(v) {
				return problem(len(added), "the model couldn't answer")
			}
			return asked{cells: []string{roundCell(math.Max(0, v)), why, ""}}
		}
		if err != nil || pm.positive >= len(r.Probability) {
			return problem(len(added), "the model couldn't answer")
		}
		return asked{cells: []string{strconv.FormatFloat(float64(r.Probability[pm.positive]), 'f', 4, 64), why, ""}}
	}}, ""
}
