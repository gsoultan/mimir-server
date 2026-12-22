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
	"context"
	"encoding/csv"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"os"
	"slices"
	"strings"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/encoding/protojson"
	"google.golang.org/protobuf/proto"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/store"
)

// The HTTP paths of a solution's results and runs, with {id} for the
// solution's id, {key} for an id in its id column and {run} for a run's.
const (
	SolutionPath           = "/api/solutions/{id}/results"
	SolutionKeyPath        = "/api/solutions/{id}/results/{key}"
	SolutionRunsPath       = "/api/solutions/{id}/runs"
	SolutionRunPath        = "/api/solutions/{id}/runs/{run}"
	SolutionRunResultsPath = "/api/solutions/{id}/runs/{run}/results"
)

// runResultsURL is where run's result downloads.
func runResultsURL(solID, runID string) string {
	return strings.NewReplacer("{id}", solID, "{run}", runID).Replace(SolutionRunResultsPath)
}

// solutionSample is how many result rows GetSolution returns.
const solutionSample = 100

// maxLookupKeys is how many ids one LookupSolution call may ask about.
const maxLookupKeys = 1000

func noSolution() error {
	return connect.NewError(connect.CodeNotFound, errors.New("No such solution."))
}

func noRun() error {
	return connect.NewError(connect.CodeNotFound, errors.New("No such run."))
}

// getSolution returns a solution the caller's team owns; others read as
// missing.
func (s *Service) getSolution(ctx context.Context, id string) (store.Solution, error) {
	if !store.ValidID(id) {
		return store.Solution{}, noSolution()
	}
	sol, err := s.store.GetSolution(ctx, id)
	if errors.Is(err, store.ErrNotFound) {
		return store.Solution{}, noSolution()
	}
	if err != nil {
		return store.Solution{}, s.internal(ctx, err)
	}
	if p, _ := auth.From(ctx); sol.TeamID != p.Team() {
		return store.Solution{}, noSolution()
	}
	return sol, nil
}

// getRun returns a run of a solution the caller's team owns.
func (s *Service) getRun(ctx context.Context, id string) (store.Solution, store.SolutionRun, error) {
	if !store.ValidID(id) {
		return store.Solution{}, store.SolutionRun{}, noRun()
	}
	run, err := s.store.GetSolutionRun(ctx, id)
	if errors.Is(err, store.ErrNotFound) {
		return store.Solution{}, store.SolutionRun{}, noRun()
	}
	if err != nil {
		return store.Solution{}, store.SolutionRun{}, s.internal(ctx, err)
	}
	sol, err := s.getSolution(ctx, run.SolutionID)
	if err != nil {
		return store.Solution{}, store.SolutionRun{}, noRun()
	}
	return sol, run, nil
}

// stepsOf reads steps from a request, checking their shape and that what
// answers each question is the team's; the columns are checked against
// the rows by checkPlan. self is the solution being changed, "" for a new
// one.
func (s *Service) stepsOf(ctx context.Context, in *mimirv1.SolutionSteps, self string) (store.SolutionSteps, map[string][]byte, error) {
	var st store.SolutionSteps
	p, _ := auth.From(ctx)
	lists, sent, err := s.listsOf(ctx, in.GetLists(), self)
	if err != nil {
		return st, nil, err
	}
	st.Lists = lists
	if st.Schedule, err = s.scheduleOf(ctx, in.GetSchedule(), self, p.Team()); err != nil {
		return st, nil, err
	}
	st.MainKind = strings.TrimSpace(in.GetMainKind())
	for _, a := range in.GetAdds() {
		name := strings.TrimSpace(a.GetList())
		if !slices.ContainsFunc(st.Lists, func(l store.SolutionList) bool { return listKey(l.Name) == listKey(name) }) {
			return st, nil, invalid("Add the list %q before adding its rows.", name)
		}
		if len([]rune(a.GetKind())) > 60 || len([]rune(st.MainKind)) > 60 {
			return st, nil, invalid("Keep each kind under 60 letters, such as Customer or Lead.")
		}
		st.Adds = append(st.Adds, store.SolutionAdd{List: name, Kind: strings.TrimSpace(a.GetKind())})
	}
	src := s.sourceFor(ctx, p.Team())
	names := map[string]bool{}
	name := func(n, what string) (string, error) {
		n = strings.TrimSpace(n)
		switch {
		case n == "":
			return "", invalid("Give each %s a name.", what)
		case len([]rune(n)) > 80:
			return "", invalid("%q is too long; keep names under 80 letters.", n)
		case names[strings.ToLower(n)]:
			return "", invalid("Two steps are called %q; give each its own name.", n)
		}
		names[strings.ToLower(n)] = true
		return n, nil
	}
	for _, q := range in.GetQuestions() {
		label, err := name(q.GetLabel(), "question")
		if err != nil {
			return st, nil, err
		}
		sq := store.SolutionQuestion{Label: label, Matches: map[string]string{}, OnlyWhen: conditionsOf(q.GetOnlyWhen()), Match: strings.TrimSpace(q.GetMatch())}
		for k, v := range q.GetMatches() {
			if k, v = strings.TrimSpace(k), strings.TrimSpace(v); k != "" && v != "" {
				sq.Matches[k] = v
			}
		}
		set := 0
		for _, id := range []string{q.GetModelId(), q.GetSolutionId(), q.GetForecastId()} {
			if id != "" {
				set++
			}
		}
		if set != 1 {
			return st, nil, invalid("%q needs one model, solution or order forecast to answer it.", label)
		}
		switch {
		case q.GetSolutionId() != "":
			sub, err := src.solution(q.GetSolutionId())
			if err != nil {
				return st, nil, invalid("The solution for %q isn't there. Pick another one.", label)
			}
			if self != "" && (sub.ID == self || s.asks(sub.Steps, self, src, 1)) {
				return st, nil, invalid("%q asks %s, which is this solution or asks it. A solution can't ask itself.", label, sub.Name)
			}
			sq.SolutionID = sub.ID
		case q.GetForecastId() != "":
			fc, err := s.store.GetVisitForecast(ctx, q.GetForecastId())
			if err != nil || fc.TeamID != p.Team() {
				return st, nil, invalid("The order forecast for %q isn't there. Pick another one.", label)
			}
			sq.ForecastID = fc.ID
		default:
			m, err := s.get(ctx, q.GetModelId())
			if err != nil {
				return st, nil, invalid("The model for %q isn't there. Pick another one.", label)
			}
			if _, err := scorable(m); err != nil {
				return st, nil, invalid("%s can't answer %q: %v.", m.Name, label, err)
			}
			sq.ModelID = m.ID
		}
		st.Questions = append(st.Questions, sq)
	}
	for _, c := range in.GetCombines() {
		sc := store.SolutionCombine{
			Kind: strings.TrimSpace(c.GetKind()), Name: strings.TrimSpace(c.GetName()), Math: strings.TrimSpace(c.GetMath()),
			Otherwise: strings.TrimSpace(c.GetOtherwise()), OtherwiseMath: strings.TrimSpace(c.GetOtherwiseMath()), Replace: c.GetReplace(),
			When: conditionsOf(c.GetWhen()), Match: strings.TrimSpace(c.GetMatch()), Pick: strings.TrimSpace(c.GetPick()),
		}
		switch {
		case sc.Kind == store.CombineKeep:
			// Keeping rows adds no column, so its name is only a label.
			if len([]rune(sc.Name)) > 80 {
				return st, nil, invalid("%q is too long; keep names under 80 letters.", sc.Name)
			}
		case sc.Replace:
			// It changes an earlier column, so it takes that one's name.
			if sc.Name == "" {
				return st, nil, invalid("Say which column a step changes.")
			}
		default:
			n, err := name(sc.Name, "combined answer")
			if err != nil {
				return st, nil, err
			}
			sc.Name = n
		}
		sc.Rules = solutionRulesOf(c.GetRules())
		st.Combines = append(st.Combines, sc)
	}
	for _, j := range in.GetJoins() {
		sj := store.SolutionJoin{List: strings.TrimSpace(j.GetList()), Column: strings.TrimSpace(j.GetColumn()), ListColumn: strings.TrimSpace(j.GetListColumn()),
			Several: strings.TrimSpace(j.GetSeveral()), None: strings.TrimSpace(j.GetNone())}
		for _, b := range j.GetBring() {
			if b = strings.TrimSpace(b); b != "" {
				sj.Bring = append(sj.Bring, b)
			}
		}
		if sj.List == "" {
			return st, nil, invalid("Pick the list to add columns from.")
		}
		st.Joins = append(st.Joins, sj)
	}
	st.Result = resultOf(in.GetResult())
	return st, sent, nil
}

func solutionRulesOf(in []*mimirv1.SolutionRule) []store.SolutionRule {
	var out []store.SolutionRule
	for _, r := range in {
		out = append(out, store.SolutionRule{
			Label: strings.TrimSpace(r.GetLabel()), Column: strings.TrimSpace(r.GetColumn()), Op: r.GetOp(), Value: strings.TrimSpace(r.GetValue()),
			Math: strings.TrimSpace(r.GetMath()), When: conditionsOf(r.GetWhen()), Match: strings.TrimSpace(r.GetMatch()),
		})
	}
	return out
}

func conditionsOf(in []*mimirv1.SolutionCondition) []store.SolutionCondition {
	var out []store.SolutionCondition
	for _, c := range in {
		out = append(out, store.SolutionCondition{
			Column: strings.TrimSpace(c.GetColumn()), Op: strings.TrimSpace(c.GetOp()), Value: strings.TrimSpace(c.GetValue()),
			Value2: strings.TrimSpace(c.GetValue2()), ValueColumn: strings.TrimSpace(c.GetValueColumn()),
		})
	}
	return out
}

func conditionsProto(in []store.SolutionCondition) []*mimirv1.SolutionCondition {
	var out []*mimirv1.SolutionCondition
	for _, c := range in {
		out = append(out, &mimirv1.SolutionCondition{Column: c.Column, Op: c.Op, Value: c.Value, Value2: c.Value2, ValueColumn: c.ValueColumn})
	}
	return out
}

// resultOf reads a result's settings from a request.
func resultOf(in *mimirv1.SolutionResult) store.SolutionResult {
	if in == nil {
		return store.SolutionResult{}
	}
	trim := func(v []string) []string {
		var out []string
		for _, s := range v {
			if s = strings.TrimSpace(s); s != "" {
				out = append(out, s)
			}
		}
		return out
	}
	r := store.SolutionResult{
		Shape: strings.TrimSpace(in.GetShape()), Key: strings.TrimSpace(in.GetKey()), Main: strings.TrimSpace(in.GetMain()),
		Keep: trim(in.GetKeep()), By: strings.TrimSpace(in.GetBy()), Ascending: in.GetAscending(), Top: int(in.GetTop()),
		GroupBy: strings.TrimSpace(in.GetGroupBy()), Rules: solutionRulesOf(in.GetRules()), MatchColumn: strings.TrimSpace(in.GetMatchColumn()),
		Start: strings.TrimSpace(in.GetStart()), Days: int(in.GetDays()), PerDay: int(in.GetPerDay()), Item: strings.TrimSpace(in.GetItem()),
		Date: strings.TrimSpace(in.GetDate()), Every: strings.TrimSpace(in.GetEvery()), Ahead: int(in.GetAhead()),
		Value: strings.TrimSpace(in.GetValue()), Count: int(in.GetCount()), Using: trim(in.GetUsing()),
		PeopleList: strings.TrimSpace(in.GetPeopleList()), PeopleName: strings.TrimSpace(in.GetPeopleName()),
		PeopleMatch: strings.TrimSpace(in.GetPeopleMatch()), PeopleLat: strings.TrimSpace(in.GetPeopleLat()),
		PeopleLon: strings.TrimSpace(in.GetPeopleLon()), PeopleStart: strings.TrimSpace(in.GetPeopleStart()),
		PeopleEnd: strings.TrimSpace(in.GetPeopleEnd()), PeopleLimit: strings.TrimSpace(in.GetPeopleLimit()), PeopleFromRows: in.GetPeopleFromRows(), IgnoreCompanyDaysOff: in.GetIgnoreCompanyDaysOff(),
		DaysOffList: strings.TrimSpace(in.GetDaysOffList()), DaysOffPerson: strings.TrimSpace(in.GetDaysOffPerson()),
		DaysOffDate: strings.TrimSpace(in.GetDaysOffDate()), DaysOffEnd: strings.TrimSpace(in.GetDaysOffEnd()),
		Must: strings.TrimSpace(in.GetMust()), Route: in.GetRoute(), Lat: strings.TrimSpace(in.GetLat()), Lon: strings.TrimSpace(in.GetLon()),
		Minutes: int(in.GetMinutes()), MinutesColumn: strings.TrimSpace(in.GetMinutesColumn()),
		Opens: strings.TrimSpace(in.GetOpens()), Closes: strings.TrimSpace(in.GetCloses()),
		SpeedKmh: in.GetSpeedKmh(), RoadFactor: in.GetRoadFactor(),
		CapColumn: strings.TrimSpace(in.GetCapColumn()), CapValue: strings.TrimSpace(in.GetCapValue()), CapPerDay: int(in.GetCapPerDay()),
		FromList: strings.TrimSpace(in.GetFromList()), FromKey: strings.TrimSpace(in.GetFromKey()), FromAmount: strings.TrimSpace(in.GetFromAmount()),
		Same: strings.TrimSpace(in.GetSame()), NearKm: strings.TrimSpace(in.GetNearKm()), KeepOwned: in.GetKeepOwned(), MinShare: int(in.GetMinShare()), Say: sayStore(in.GetSay()),
		ReorderItem: strings.TrimSpace(in.GetReorderItem()), ReorderBy: strings.TrimSpace(in.GetReorderBy()), ReorderTop: int(in.GetReorderTop()),
		KeyName: strings.TrimSpace(in.GetKeyName()), ItemName: strings.TrimSpace(in.GetItemName()),
	}
	if r.Shape == store.ShapeTable {
		r.Shape = ""
	}
	for _, d := range in.GetWeekdays() {
		r.Weekdays = append(r.Weekdays, int(d))
	}
	for _, sm := range in.GetSums() {
		r.Sums = append(r.Sums, store.SolutionSum{Name: strings.TrimSpace(sm.GetName()), How: sm.GetHow(), Column: strings.TrimSpace(sm.GetColumn())})
	}
	for _, p := range in.GetPeople() {
		r.People = append(r.People, store.SolutionPerson{Name: strings.TrimSpace(p.GetName()), Match: strings.TrimSpace(p.GetMatch()), Limit: int(p.GetLimit()),
			Off: trim(p.GetOff()), Lat: p.GetLat(), Lon: p.GetLon(), Start: strings.TrimSpace(p.GetStart()), End: strings.TrimSpace(p.GetEnd())})
	}
	return r
}

// resultProto is a result's settings for a reply.
func resultProto(r store.SolutionResult) *mimirv1.SolutionResult {
	out := &mimirv1.SolutionResult{
		Shape: cmpOr(r.Shape, store.ShapeTable), Key: r.Key, Main: r.Main, Keep: r.Keep, By: r.By, Ascending: r.Ascending,
		Top: int32(r.Top), GroupBy: r.GroupBy, Rules: rulesProto(r.Rules), MatchColumn: r.MatchColumn, Start: r.Start,
		Days: int32(r.Days), PerDay: int32(r.PerDay), Item: r.Item, Date: r.Date, Every: r.Every, Ahead: int32(r.Ahead),
		Value: r.Value, Count: int32(r.Count), Using: r.Using,
		PeopleList: r.PeopleList, PeopleName: r.PeopleName, PeopleMatch: r.PeopleMatch, PeopleLat: r.PeopleLat, PeopleLon: r.PeopleLon,
		PeopleStart: r.PeopleStart, PeopleEnd: r.PeopleEnd, PeopleLimit: r.PeopleLimit, PeopleFromRows: r.PeopleFromRows, IgnoreCompanyDaysOff: r.IgnoreCompanyDaysOff,
		DaysOffList: r.DaysOffList, DaysOffPerson: r.DaysOffPerson, DaysOffDate: r.DaysOffDate, DaysOffEnd: r.DaysOffEnd,
		Must: r.Must, Route: r.Route, Lat: r.Lat, Lon: r.Lon, Minutes: int32(r.Minutes), MinutesColumn: r.MinutesColumn,
		Opens: r.Opens, Closes: r.Closes, SpeedKmh: r.SpeedKmh, RoadFactor: r.RoadFactor,
		CapColumn: r.CapColumn, CapValue: r.CapValue, CapPerDay: int32(r.CapPerDay),
		FromList: r.FromList, FromKey: r.FromKey, FromAmount: r.FromAmount, Same: r.Same, NearKm: r.NearKm, KeepOwned: r.KeepOwned, MinShare: int32(r.MinShare), Say: sayProto(r.Say),
		ReorderItem: r.ReorderItem, ReorderBy: r.ReorderBy, ReorderTop: int32(r.ReorderTop),
		KeyName: r.KeyName, ItemName: r.ItemName,
	}
	for _, d := range r.Weekdays {
		out.Weekdays = append(out.Weekdays, int32(d))
	}
	for _, sm := range r.Sums {
		out.Sums = append(out.Sums, &mimirv1.SolutionSum{Name: sm.Name, How: sm.How, Column: sm.Column})
	}
	for _, p := range r.People {
		out.People = append(out.People, &mimirv1.SolutionPerson{Name: p.Name, Match: p.Match, Limit: int32(p.Limit), Off: p.Off, Lat: p.Lat, Lon: p.Lon, Start: p.Start, End: p.End})
	}
	return out
}

func rulesProto(rs []store.SolutionRule) []*mimirv1.SolutionRule {
	var out []*mimirv1.SolutionRule
	for _, r := range rs {
		out = append(out, &mimirv1.SolutionRule{Label: r.Label, Column: r.Column, Op: r.Op, Value: r.Value, Math: r.Math, When: conditionsProto(r.When), Match: r.Match})
	}
	return out
}

// checkPlan checks steps against rows, as a run would, with the result's
// shape. self is the solution's id, "" for a new one.
func (s *Service) checkPlan(ctx context.Context, rows []byte, st store.SolutionSteps, self string, sent map[string][]byte) (*csv.Reader, solutionPlan, *shape, error) {
	p, _ := auth.From(ctx)
	lists, failure := s.loadLists(ctx, st.Lists, sent, self, p.Team())
	if failure != "" {
		return nil, solutionPlan{}, nil, invalid("%s", failure)
	}
	lists = s.withCompanyDaysOff(ctx, st.Result, lists)
	rows, err := unionRows(rows, st, lists)
	if err != nil {
		return nil, solutionPlan{}, nil, invalid("%v.", err)
	}
	cr, header, err := readHeader(rows)
	if err != nil {
		return nil, solutionPlan{}, nil, invalid("%v", err)
	}
	path := []string{}
	if self != "" {
		path = append(path, self)
	}
	src := s.sourceFor(ctx, p.Team())
	src.useLists(lists)
	plan, failure := s.planSolution(ctx, header, st, src, 1, path)
	if failure != "" {
		return nil, solutionPlan{}, nil, invalid("%s", failure)
	}
	sh, err := newShape(st.Result, plan, lists)
	if err != nil {
		return nil, solutionPlan{}, nil, invalid("%v.", err)
	}
	return cr, plan, sh, nil
}

func runProto(r store.SolutionRun) *mimirv1.SolutionRun {
	out := &mimirv1.SolutionRun{
		Id: r.ID, SolutionId: r.SolutionID, Source: r.Source, Status: mimirv1.JobStatus(r.Status), Error: r.Error,
		Rows: r.Rows, Done: r.Done, Failed: r.Failed, Columns: r.Columns, Results: r.Results, Keys: r.Keys,
		ResultBytes: r.ResultBytes, Notes: string(r.Notes), CreatedBy: r.CreatedBy, CreateTime: timestamppb.New(r.Created),
	}
	if !r.Started.IsZero() {
		out.StartTime = timestamppb.New(r.Started)
	}
	if !r.Ended.IsZero() {
		out.EndTime = timestamppb.New(r.Ended)
	}
	return out
}

// solutionProto is a solution for a reply, with its newest run and its
// newest result when they are known.
func (s *Service) solutionProto(ctx context.Context, sol store.Solution, latest, result *store.SolutionRun) *mimirv1.Solution {
	out := &mimirv1.Solution{
		Id: sol.ID, Name: sol.Name, About: sol.About, DatasetId: sol.DatasetID,
		CreatedBy: sol.CreatedBy, CreateTime: timestamppb.New(sol.Created), Steps: &mimirv1.SolutionSteps{},
	}
	if latest != nil {
		out.Latest = runProto(*latest)
	}
	if result != nil {
		out.Result = runProto(*result)
	}
	switch {
	case sol.FromQuery():
		out.Source, out.SourceDetail, out.ConnectionId, out.Query = "query", sol.Driver, sol.ConnectionID, sol.Query
		if c, err := s.store.GetConnection(ctx, sol.ConnectionID); err == nil {
			out.SourceDetail = c.Name
		}
	case sol.Upload():
		out.Source, out.SourceDetail = "upload", "an uploaded file"
	default:
		out.Source, out.SourceDetail = "dataset", "a deleted dataset"
		if d, err := s.store.GetDataset(ctx, sol.DatasetID); err == nil {
			out.SourceDetail = d.Name
		}
	}
	for _, q := range sol.Steps.Questions {
		pq := &mimirv1.SolutionQuestion{ModelId: q.ModelID, SolutionId: q.SolutionID, ForecastId: q.ForecastID, Label: q.Label, Matches: q.Matches,
			OnlyWhen: conditionsProto(q.OnlyWhen), Match: q.Match}
		switch {
		case q.SolutionID != "":
			pq.Answers = "solution"
			if sub, err := s.store.GetSolution(ctx, q.SolutionID); err == nil && sub.TeamID == sol.TeamID {
				pq.ModelName = sub.Name
			}
		case q.ForecastID != "":
			pq.Answers = "forecast"
			if fc, err := s.store.GetVisitForecast(ctx, q.ForecastID); err == nil && fc.TeamID == sol.TeamID {
				pq.ModelName = fc.Name
			}
		default:
			if m, err := s.store.Get(ctx, q.ModelID); err == nil && m.TeamID == sol.TeamID {
				pq.ModelName = m.Name
				if a, err := scorable(m); err == nil {
					pq.Answers = answersOf(a)
				}
			}
		}
		out.Steps.Questions = append(out.Steps.Questions, pq)
	}
	for _, c := range sol.Steps.Combines {
		out.Steps.Combines = append(out.Steps.Combines, &mimirv1.SolutionCombine{Name: c.Name, Math: c.Math, Otherwise: c.Otherwise, Rules: rulesProto(c.Rules),
			Kind: c.Kind, OtherwiseMath: c.OtherwiseMath, Replace: c.Replace, When: conditionsProto(c.When), Match: c.Match, Pick: c.Pick})
	}
	for _, j := range sol.Steps.Joins {
		out.Steps.Joins = append(out.Steps.Joins, &mimirv1.SolutionJoin{List: j.List, Column: j.Column, ListColumn: j.ListColumn, Bring: j.Bring, Several: j.Several, None: j.None})
	}
	out.Steps.Result = resultProto(sol.Steps.Result)
	out.Steps.Lists = s.listsProto(ctx, sol)
	out.Steps.Schedule = scheduleProto(sol.Steps.Schedule)
	out.Steps.MainKind = sol.Steps.MainKind
	for _, a := range sol.Steps.Adds {
		out.Steps.Adds = append(out.Steps.Adds, &mimirv1.SolutionAdd{List: a.List, Kind: a.Kind})
	}
	return out
}

// latestOf returns a solution's newest run, or nil.
func (s *Service) latestOf(ctx context.Context, id string) *store.SolutionRun {
	runs, err := s.store.LatestSolutionRuns(ctx, []string{id})
	if err != nil {
		return nil
	}
	if r, ok := runs[id]; ok {
		return &r
	}
	return nil
}

// resultOfRun returns a solution's newest finished run, or nil.
func (s *Service) resultRun(ctx context.Context, id string) *store.SolutionRun {
	r, err := s.store.LatestSolutionResult(ctx, id)
	if err != nil {
		return nil
	}
	return &r
}

func (s *Service) ListSolutions(ctx context.Context, _ *connect.Request[mimirv1.ListSolutionsRequest]) (*connect.Response[mimirv1.ListSolutionsResponse], error) {
	p, _ := auth.From(ctx)
	sols, err := s.store.ListSolutions(ctx, p.Team())
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	ids := make([]string, len(sols))
	for i, sol := range sols {
		ids[i] = sol.ID
	}
	latest, err := s.store.LatestSolutionRuns(ctx, ids)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.ListSolutionsResponse{}
	for _, sol := range sols {
		var l *store.SolutionRun
		if r, ok := latest[sol.ID]; ok {
			l = &r
		}
		res.Solutions = append(res.Solutions, s.solutionProto(ctx, sol, l, nil))
	}
	return connect.NewResponse(res), nil
}

func (s *Service) GetSolution(ctx context.Context, req *connect.Request[mimirv1.GetSolutionRequest]) (*connect.Response[mimirv1.GetSolutionResponse], error) {
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	// The newest run is read before the newest result, so a run that
	// finishes in between never shows as done next to an older result.
	latest := s.latestOf(ctx, sol.ID)
	result := s.resultRun(ctx, sol.ID)
	res := &mimirv1.GetSolutionResponse{Solution: s.solutionProto(ctx, sol, latest, result)}
	if result != nil {
		if f, _, next, err := openCSV(s.store.RunResultPath(*result)); err == nil {
			defer f.Close()
			for range solutionSample {
				row, err := next()
				if err != nil {
					break
				}
				res.Sample = append(res.Sample, &mimirv1.Row{Values: row})
			}
		}
	}
	return connect.NewResponse(res), nil
}

func (s *Service) CheckSolution(ctx context.Context, req *connect.Request[mimirv1.CheckSolutionRequest]) (*connect.Response[mimirv1.CheckSolutionResponse], error) {
	if len(req.Msg.GetModelIds())+len(req.Msg.GetSolutionIds())+len(req.Msg.GetForecastIds()) > 300 {
		return nil, invalid("Check up to 300 models, solutions and forecasts at once.")
	}
	rows, _, _, _, err := s.requestRows(ctx, req.Msg.GetRows(), req.Msg.GetSolutionId())
	if err != nil {
		return nil, err
	}
	cr, header, err := readHeader(rows)
	if err != nil {
		return nil, invalid("%v", err)
	}
	p, _ := auth.From(ctx)
	src := s.sourceFor(ctx, p.Team())
	res := &mimirv1.CheckSolutionResponse{Columns: header, Rows: int64(countRows(rows))}
	var sample [][]string
	for len(sample) < columnSample {
		row, err := cr.Read()
		var pe *csv.ParseError
		if errors.As(err, &pe) {
			continue
		}
		if err != nil {
			break
		}
		sample = append(sample, row)
	}
	if len(sample) > 0 {
		res.First = sample[0]
	}
	res.Kinds = profileColumns(header, sample)
	for _, row := range sample[:min(len(sample), solutionTryRows)] {
		res.Sample = append(res.Sample, &mimirv1.Row{Values: row})
	}
	for _, id := range req.Msg.GetModelIds() {
		m, err := s.get(ctx, id)
		if err != nil {
			continue
		}
		res.Fits = append(res.Fits, fitOf(m, header))
	}
	for _, id := range req.Msg.GetSolutionIds() {
		sol, err := src.solution(id)
		if err != nil {
			continue
		}
		res.Fits = append(res.Fits, s.fitOfSolution(sol, header, src, req.Msg.GetSolutionId()))
	}
	for _, id := range req.Msg.GetForecastIds() {
		fc, err := s.store.GetVisitForecast(ctx, id)
		if err != nil || fc.TeamID != p.Team() {
			continue
		}
		res.Fits = append(res.Fits, fitOfForecast(s.settleForecast(ctx, fc), header))
	}
	return connect.NewResponse(res), nil
}

// tryTimelineRows is how many list rows a try reads to make a timeline's.
const tryTimelineRows = 5000

func (s *Service) TrySolution(ctx context.Context, req *connect.Request[mimirv1.TrySolutionRequest]) (*connect.Response[mimirv1.TrySolutionResponse], error) {
	rows, _, _, _, err := s.requestRows(ctx, req.Msg.GetRows(), req.Msg.GetSolutionId())
	if err != nil {
		return nil, err
	}
	st, sent, err := s.stepsOf(ctx, req.Msg.GetSteps(), req.Msg.GetSolutionId())
	if err != nil {
		return nil, err
	}
	cr, plan, sh, err := s.checkPlan(ctx, rows, st, req.Msg.GetSolutionId(), sent)
	if err != nil {
		return nil, err
	}
	plan.checks = newStepChecks(plan)
	var out [][]string
	var read int
	if sh.expand != nil {
		var list [][]string
		next := csvRows(cr)
		for len(list) < tryTimelineRows {
			row, err := next()
			if err != nil {
				break
			}
			list = append(list, row)
		}
		made, err := sh.expand(list)
		if err != nil {
			return nil, invalid("%v.", err)
		}
		// A few ids, each with every period.
		made = made[:min(len(made), max(solutionTryRows, len(sh.periods)*5))]
		out, read = s.answerAll(ctx, plan, made), len(made)
	} else if out, read, err = s.tryRows(ctx, cr, plan, solutionTryRows); err != nil {
		return nil, err
	}
	if ctx.Err() != nil {
		return nil, connect.NewError(connect.CodeDeadlineExceeded, errors.New("It took too long."))
	}
	res := &mimirv1.TrySolutionResponse{Columns: plan.columns, Added: int32(plan.added()), Read: int32(read), Checks: plan.checks.proto(plan)}
	for _, r := range out {
		res.Rows = append(res.Rows, &mimirv1.Row{Values: r})
	}
	shaped, err := sh.apply(sliceRows(out))
	if err != nil {
		return nil, invalid("%v.", err)
	}
	res.ResultColumns = shaped.header
	for {
		row, err := shaped.rows()
		if err != nil {
			break
		}
		res.Result = append(res.Result, &mimirv1.Row{Values: row})
	}
	if shaped.notes != nil {
		b, _ := json.Marshal(shaped.notes)
		res.Notes = string(b)
	}
	return connect.NewResponse(res), nil
}

// solutionFields checks a solution's name and what each row is.
func solutionFields(name, about string) (string, string, error) {
	n, err := cleanName("solution", name)
	if err != nil {
		return "", "", err
	}
	about = strings.TrimSpace(about)
	if len([]rune(about)) > 80 {
		return "", "", invalid("Say what each row is in under 80 letters, such as \"a machine\".")
	}
	return n, about, nil
}

func (s *Service) CreateSolution(ctx context.Context, req *connect.Request[mimirv1.CreateSolutionRequest]) (*connect.Response[mimirv1.CreateSolutionResponse], error) {
	p, _ := auth.From(ctx)
	name, about, err := solutionFields(req.Msg.GetName(), req.Msg.GetAbout())
	if err != nil {
		return nil, err
	}
	if req.Msg.GetRows() == nil {
		return nil, invalid("Give the rows: a CSV or Excel file, a table dataset, or a query.")
	}
	rows, upload, datasetID, source, err := s.requestRows(ctx, req.Msg.GetRows(), "")
	if err != nil {
		return nil, err
	}
	st, sent, err := s.stepsOf(ctx, req.Msg.GetSteps(), "")
	if err != nil {
		return nil, err
	}
	if st.Empty() {
		return nil, invalid("Add a question, or a step that puts the columns together.")
	}
	if _, _, _, err := s.checkPlan(ctx, rows, st, "", sent); err != nil {
		return nil, err
	}
	sol := store.Solution{Name: name, About: about, DatasetID: datasetID, Steps: st, CreatedBy: p.Actor(), TeamID: p.Team()}
	if fromQuery(req.Msg.GetRows()) {
		if err := s.querySource(ctx, req.Msg.GetRows(), &sol); err != nil {
			return nil, err
		}
	}
	sol, run, err := s.store.CreateSolutionWithLists(ctx, sol, upload, sent)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "solution.created", sol.Name, fmt.Sprintf("%d questions on %s", len(st.Questions), source))
	s.KickSolutions()
	return connect.NewResponse(&mimirv1.CreateSolutionResponse{Solution: s.solutionProto(ctx, sol, &run, nil)}), nil
}

// errRunning is a change refused while the solution runs.
func errRunning() error {
	return connect.NewError(connect.CodeFailedPrecondition, errors.New("It's running. Stop it first, or wait until it's done."))
}

func (s *Service) UpdateSolution(ctx context.Context, req *connect.Request[mimirv1.UpdateSolutionRequest]) (*connect.Response[mimirv1.UpdateSolutionResponse], error) {
	p, _ := auth.From(ctx)
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	if sol.Name, sol.About, err = solutionFields(req.Msg.GetName(), req.Msg.GetAbout()); err != nil {
		return nil, err
	}
	in := req.Msg.GetRows()
	newRows := len(in.GetCsv()) > 0 || in.GetDatasetId() != "" || fromQuery(in)
	var rows, upload []byte
	if newRows {
		if rows, upload, sol.DatasetID, _, err = s.requestRows(ctx, in, ""); err != nil {
			return nil, err
		}
	} else {
		var failure string
		if rows, failure = s.storedRows(ctx, sol); failure != "" {
			return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(failure))
		}
	}
	var sent map[string][]byte
	if sol.Steps, sent, err = s.stepsOf(ctx, req.Msg.GetSteps(), sol.ID); err != nil {
		return nil, err
	}
	if sol.Steps.Empty() {
		return nil, invalid("Add a question, or a step that puts the columns together.")
	}
	if _, _, _, err := s.checkPlan(ctx, rows, sol.Steps, sol.ID, sent); err != nil {
		return nil, err
	}
	if err := s.keepLists(sol.ID, sent, sol.Steps.Lists); err != nil {
		return nil, s.internal(ctx, err)
	}
	if newRows {
		sol.Driver, sol.DSN, sol.ConnectionID, sol.Query = "", "", "", ""
		if fromQuery(in) {
			if err := s.querySource(ctx, in, &sol); err != nil {
				return nil, err
			}
		}
	}
	run, err := s.store.UpdateSolution(ctx, sol, newRows, upload, p.Actor())
	switch {
	case errors.Is(err, store.ErrSolutionRunning):
		return nil, errRunning()
	case errors.Is(err, store.ErrNotFound):
		return nil, noSolution()
	case err != nil:
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "solution.changed", sol.Name, "")
	s.KickSolutions()
	return connect.NewResponse(&mimirv1.UpdateSolutionResponse{Solution: s.solutionProto(ctx, sol, &run, s.resultRun(ctx, sol.ID))}), nil
}

// startRun queues a run of sol: over upload, or its saved rows when nil.
func (s *Service) startRun(ctx context.Context, sol store.Solution, upload []byte) (store.SolutionRun, error) {
	p, _ := auth.From(ctx)
	run, err := s.store.StartSolutionRun(ctx, sol.ID, upload, p.Actor())
	switch {
	case errors.Is(err, store.ErrSolutionRunning):
		return run, connect.NewError(connect.CodeFailedPrecondition, errors.New("It's already waiting to run."))
	case errors.Is(err, store.ErrTooManyRuns):
		return run, connect.NewError(connect.CodeResourceExhausted, errors.New("Ten runs are already waiting; send more once some are done."))
	case errors.Is(err, store.ErrNotFound):
		return run, noSolution()
	case err != nil:
		return run, s.internal(ctx, err)
	}
	what := "its saved rows"
	if upload != nil {
		what = "a list an app sent"
	}
	s.audit(ctx, p.Actor(), "solution.run", sol.Name, what)
	s.KickSolutions()
	return run, nil
}

func (s *Service) RunSolution(ctx context.Context, req *connect.Request[mimirv1.RunSolutionRequest]) (*connect.Response[mimirv1.RunSolutionResponse], error) {
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	run, err := s.startRun(ctx, sol, nil)
	if err != nil {
		return nil, err
	}
	return connect.NewResponse(&mimirv1.RunSolutionResponse{Solution: s.solutionProto(ctx, sol, &run, s.resultRun(ctx, sol.ID)), Run: runProto(run)}), nil
}

func (s *Service) CancelSolution(ctx context.Context, req *connect.Request[mimirv1.CancelSolutionRequest]) (*connect.Response[mimirv1.CancelSolutionResponse], error) {
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	ids, err := s.store.CancelSolutionRuns(ctx, sol.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	if len(ids) == 0 {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("It isn't running."))
	}
	s.solver.cancel(ids...)
	return connect.NewResponse(&mimirv1.CancelSolutionResponse{Solution: s.solutionProto(ctx, sol, s.latestOf(ctx, sol.ID), s.resultRun(ctx, sol.ID))}), nil
}

func (s *Service) DeleteSolution(ctx context.Context, req *connect.Request[mimirv1.DeleteSolutionRequest]) (*connect.Response[mimirv1.DeleteSolutionResponse], error) {
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	switch err := s.store.DeleteSolution(ctx, sol.ID); {
	case errors.Is(err, store.ErrSolutionRunning):
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("It's running. Stop it first."))
	case errors.Is(err, store.ErrNotFound):
		return nil, noSolution()
	case err != nil:
		return nil, s.internal(ctx, err)
	}
	p, _ := auth.From(ctx)
	s.audit(ctx, p.Actor(), "solution.deleted", sol.Name, "")
	return connect.NewResponse(&mimirv1.DeleteSolutionResponse{}), nil
}

func (s *Service) ListSolutionRuns(ctx context.Context, req *connect.Request[mimirv1.ListSolutionRunsRequest]) (*connect.Response[mimirv1.ListSolutionRunsResponse], error) {
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	runs, err := s.store.ListSolutionRuns(ctx, sol.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.ListSolutionRunsResponse{}
	for _, r := range runs {
		res.Runs = append(res.Runs, runProto(r))
	}
	return connect.NewResponse(res), nil
}

// sentList checks a whole list an app sent against a solution before it
// is queued, so a list missing a column fails at once.
func (s *Service) sentList(ctx context.Context, sol store.Solution, file []byte) ([]byte, error) {
	if len(file) == 0 {
		return nil, invalid("Send the list: a CSV file with a header row, or an Excel workbook.")
	}
	b, err := listFile(file)
	if err != nil {
		return nil, err
	}
	if _, _, _, err := s.checkPlan(ctx, b, sol.Steps, sol.ID, nil); err != nil {
		return nil, err
	}
	return b, nil
}

func (s *Service) StartSolutionRun(ctx context.Context, req *connect.Request[mimirv1.StartSolutionRunRequest]) (*connect.Response[mimirv1.StartSolutionRunResponse], error) {
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	b, err := s.sentList(ctx, sol, req.Msg.GetFile())
	if err != nil {
		return nil, err
	}
	run, err := s.startRun(ctx, sol, b)
	if err != nil {
		return nil, err
	}
	return connect.NewResponse(&mimirv1.StartSolutionRunResponse{Run: runProto(run)}), nil
}

func (s *Service) GetSolutionRun(ctx context.Context, req *connect.Request[mimirv1.GetSolutionRunRequest]) (*connect.Response[mimirv1.GetSolutionRunResponse], error) {
	_, run, err := s.getRun(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	return connect.NewResponse(&mimirv1.GetSolutionRunResponse{Run: runProto(run)}), nil
}

// lookupKeys finds keys in a solution's newest result.
func (s *Service) lookupKeys(ctx context.Context, sol store.Solution, keys []string) (*mimirv1.LookupSolutionResponse, error) {
	switch {
	case len(keys) == 0:
		return nil, invalid("Give at least one id.")
	case len(keys) > maxLookupKeys:
		return nil, invalid("Look up to %d ids at once.", maxLookupKeys)
	}
	run, err := s.store.LatestSolutionResult(ctx, sol.ID)
	if errors.Is(err, store.ErrNotFound) {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("This solution has no results yet."))
	} else if err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.LookupSolutionResponse{Columns: run.Columns, Run: runProto(run)}
	for _, k := range keys {
		k = strings.TrimSpace(k)
		rows, err := s.lookup(run, k, sol.Steps.Result.Key)
		if errors.Is(err, os.ErrNotExist) {
			return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("This result has no column of ids to look up. Pick the id column in step 4 of the solution, then run it."))
		}
		if err != nil {
			return nil, s.internal(ctx, err)
		}
		if len(rows) == 0 {
			res.Missing = append(res.Missing, k)
			continue
		}
		f := &mimirv1.SolutionLookup{Key: k}
		for _, row := range rows {
			in := &mimirv1.SolutionInput{Fields: map[string]string{}}
			for i, c := range run.Columns {
				in.Fields[c] = cell(row, i)
			}
			f.Rows = append(f.Rows, in)
		}
		res.Found = append(res.Found, f)
	}
	return res, nil
}

func (s *Service) LookupSolution(ctx context.Context, req *connect.Request[mimirv1.LookupSolutionRequest]) (*connect.Response[mimirv1.LookupSolutionResponse], error) {
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	res, err := s.lookupKeys(ctx, sol, req.Msg.GetKeys())
	if err != nil {
		return nil, err
	}
	return connect.NewResponse(res), nil
}

func (s *Service) AnswerSolution(ctx context.Context, req *connect.Request[mimirv1.AnswerSolutionRequest]) (*connect.Response[mimirv1.AnswerSolutionResponse], error) {
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	in := req.Msg.GetRows()
	switch {
	case len(in) == 0:
		return nil, invalid("Send at least one row.")
	case len(in) > maxAnswerRows:
		return nil, invalid("Send up to %d rows at once.", maxAnswerRows)
	}
	// The header is every column the rows send, in the order first seen.
	var header []string
	seen := map[string]bool{}
	for _, r := range in {
		keys := make([]string, 0, len(r.GetFields()))
		for k := range r.GetFields() {
			keys = append(keys, k)
		}
		slices.Sort(keys)
		for _, k := range keys {
			if k = strings.TrimSpace(k); k != "" && !seen[k] {
				seen[k] = true
				header = append(header, k)
			}
		}
	}
	plan, failure := s.planSolution(ctx, header, sol.Steps, s.sourceFor(ctx, sol.TeamID), 1, []string{sol.ID})
	if failure != "" {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(failure))
	}
	full := plan
	plan = plan.forRows()
	rows := make([][]string, len(in))
	for i, r := range in {
		rows[i] = make([]string, len(header))
		for j, h := range header {
			rows[i][j] = r.GetFields()[h]
		}
	}
	out := s.answerRows(ctx, plan, rows)
	if ctx.Err() != nil {
		return nil, connect.NewError(connect.CodeDeadlineExceeded, errors.New("It took too long. Send fewer rows at once."))
	}
	added := plan.columns[len(header):]
	res := &mimirv1.AnswerSolutionResponse{Columns: added, Main: plan.main}
	for _, row := range out {
		a := &mimirv1.SolutionAnswer{Values: map[string]string{}}
		if row == nil {
			// A step left it out; the answers stay in line with the rows sent.
			a.Problem = "Left out by a step that keeps only some rows."
			res.Answers = append(res.Answers, a)
			continue
		}
		for j, c := range added[:len(added)-1] {
			a.Values[c] = row[len(header)+j]
		}
		a.Problem = row[len(row)-1]
		if why := full.leftOut(row); why != "" && a.Problem == "" {
			a.Problem = why
		}
		res.Answers = append(res.Answers, a)
	}
	return connect.NewResponse(res), nil
}

// httpCaller signs an HTTP caller in as for proc.
func (s *Service) httpCaller(r *http.Request, proc string) (context.Context, error) {
	return auth.Check(r.Context(), s.store, s.MustEnroll, proc, r.Header, r.RemoteAddr)
}

// writeProtoJSON writes m as JSON.
func writeProtoJSON(w http.ResponseWriter, status int, m proto.Message) {
	b, err := protojson.MarshalOptions{EmitUnpopulated: false}.Marshal(m)
	if err != nil {
		uploadError(w, err)
		return
	}
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	w.Write(b)
}

// formatOf reads the format a download asks for: csv when none.
func formatOf(r *http.Request) (string, error) {
	f := strings.ToLower(cmpOr(r.URL.Query().Get("format"), "csv"))
	if _, ok := resultFormats[f]; !ok {
		return "", invalid("Ask for csv, json, xlsx or pdf.")
	}
	return f, nil
}

// download serves one run's result in the format r asks for.
func (s *Service) download(w http.ResponseWriter, r *http.Request, sol store.Solution, run store.SolutionRun) {
	format, err := formatOf(r)
	if err != nil {
		uploadError(w, err)
		return
	}
	all := r.URL.Query().Get("rows") == "all"
	started := false
	set := func(contentType, name string) {
		started = true
		w.Header().Set("Content-Type", contentType)
		w.Header().Set("Content-Disposition", `attachment; filename="`+name+`"`)
		w.Header().Set("Cache-Control", "no-store")
	}
	if err := s.serveResult(w, set, sol, run, all, format); err != nil && !started {
		uploadError(w, err)
	} else if err != nil {
		s.log.WarnContext(r.Context(), "solution: download", "run_id", run.ID, "error", err)
	}
}

// SolutionResultsHandler serves GET SolutionPath: the newest result of a
// solution the caller's team built, as ?format=csv (the default), json,
// xlsx or pdf; ?rows=all gives every row with all its answers.
func (s *Service) SolutionResultsHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := s.httpCaller(r, mimirv1connect.SolutionServiceGetSolutionRunProcedure)
		if err != nil {
			uploadError(w, err)
			return
		}
		sol, err := s.getSolution(ctx, r.PathValue("id"))
		if err != nil {
			uploadError(w, err)
			return
		}
		run, err := s.store.LatestSolutionResult(ctx, sol.ID)
		if err != nil {
			uploadError(w, connect.NewError(connect.CodeNotFound, errors.New("This solution has no results yet.")))
			return
		}
		s.download(w, r.WithContext(ctx), sol, run)
	})
}

// SolutionKeyHandler serves GET SolutionKeyPath: the newest result's rows
// for one id, as JSON.
func (s *Service) SolutionKeyHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := s.httpCaller(r, mimirv1connect.SolutionServiceLookupSolutionProcedure)
		if err != nil {
			uploadError(w, err)
			return
		}
		sol, err := s.getSolution(ctx, r.PathValue("id"))
		if err != nil {
			uploadError(w, err)
			return
		}
		res, err := s.lookupKeys(ctx, sol, []string{r.PathValue("key")})
		if err != nil {
			uploadError(w, err)
			return
		}
		if len(res.Found) == 0 {
			uploadError(w, connect.NewError(connect.CodeNotFound, fmt.Errorf("%q isn't in the latest result.", r.PathValue("key"))))
			return
		}
		rows := make([]orderedRow, 0, len(res.Found[0].Rows))
		for _, in := range res.Found[0].Rows {
			obj := make(orderedRow, 0, len(res.Columns))
			for _, c := range res.Columns {
				obj = append(obj, [2]any{c, jsonValue(in.Fields[c])})
			}
			rows = append(rows, obj)
		}
		out := map[string]any{"key": res.Found[0].Key, "rows": rows, "run": res.Run.GetId()}
		if t := res.Run.GetEndTime(); t != nil {
			out["finished"] = t.AsTime()
		}
		w.Header().Set("Content-Type", "application/json")
		w.Header().Set("Cache-Control", "no-store")
		json.NewEncoder(w).Encode(out)
	})
}

// SolutionRunsHandler serves POST SolutionRunsPath: a whole list (CSV or
// Excel, as the body or as the multipart field "file") to run the
// solution on. It answers 202 with the run.
func (s *Service) SolutionRunsHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := s.httpCaller(r, mimirv1connect.SolutionServiceStartSolutionRunProcedure)
		if err != nil {
			uploadError(w, err)
			return
		}
		sol, err := s.getSolution(ctx, r.PathValue("id"))
		if err != nil {
			uploadError(w, err)
			return
		}
		r.Body = http.MaxBytesReader(w, r.Body, maxCSVBytes+1<<20)
		var body []byte
		if strings.HasPrefix(r.Header.Get("Content-Type"), "multipart/") {
			f, _, ferr := r.FormFile("file")
			if ferr != nil {
				if _, big := errors.AsType[*http.MaxBytesError](ferr); big {
					uploadError(w, invalid("That file is too big. Lists up to %d MB work here.", maxCSVBytes>>20))
					return
				}
				uploadError(w, invalid("Send the list in a form field called file."))
				return
			}
			defer f.Close()
			body, err = io.ReadAll(f)
		} else {
			body, err = io.ReadAll(r.Body)
		}
		if err != nil {
			uploadError(w, invalid("That file is too big. Lists up to %d MB work here.", maxCSVBytes>>20))
			return
		}
		b, err := s.sentList(ctx, sol, body)
		if err != nil {
			uploadError(w, err)
			return
		}
		run, err := s.startRun(ctx, sol, b)
		if err != nil {
			uploadError(w, err)
			return
		}
		writeProtoJSON(w, http.StatusAccepted, runProto(run))
	})
}

// SolutionRunHandler serves GET SolutionRunPath: how far a run is, as
// JSON.
func (s *Service) SolutionRunHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := s.httpCaller(r, mimirv1connect.SolutionServiceGetSolutionRunProcedure)
		if err != nil {
			uploadError(w, err)
			return
		}
		sol, run, err := s.getRun(ctx, r.PathValue("run"))
		if err != nil || sol.ID != r.PathValue("id") {
			uploadError(w, noRun())
			return
		}
		writeProtoJSON(w, http.StatusOK, runProto(run))
	})
}

// SolutionRunResultsHandler serves GET SolutionRunResultsPath: one run's
// result, in a format as SolutionResultsHandler.
func (s *Service) SolutionRunResultsHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := s.httpCaller(r, mimirv1connect.SolutionServiceGetSolutionRunProcedure)
		if err != nil {
			uploadError(w, err)
			return
		}
		sol, run, err := s.getRun(ctx, r.PathValue("run"))
		if err != nil || sol.ID != r.PathValue("id") {
			uploadError(w, noRun())
			return
		}
		if run.Status != store.JobSucceeded {
			uploadError(w, connect.NewError(connect.CodeFailedPrecondition, errors.New("This run has no results; it hasn't finished.")))
			return
		}
		s.download(w, r.WithContext(ctx), sol, run)
	})
}

func sayStore(in []*mimirv1.SolutionSay) []store.SolutionSay {
	var out []store.SolutionSay
	for _, l := range in {
		if text := strings.TrimSpace(l.GetText()); text != "" {
			out = append(out, store.SolutionSay{What: strings.TrimSpace(l.GetWhat()), Op: strings.TrimSpace(l.GetOp()), Value: l.GetValue(), Text: text})
		}
	}
	return out
}

func sayProto(in []store.SolutionSay) []*mimirv1.SolutionSay {
	var out []*mimirv1.SolutionSay
	for _, l := range in {
		out = append(out, &mimirv1.SolutionSay{What: l.What, Op: l.Op, Value: l.Value, Text: l.Text})
	}
	return out
}
