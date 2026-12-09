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
	"errors"
	"fmt"
	"net/http"
	"os"
	"strings"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/store"
)

// SolutionPath is where a built solution's results are downloaded, with
// {id} for the solution's id.
const SolutionPath = "/api/solutions/{id}/results"

// solutionSample is how many result rows GetSolution returns.
const solutionSample = 20

func noSolution() error {
	return connect.NewError(connect.CodeNotFound, errors.New("No such solution."))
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

// stepsOf reads steps from a request, checking their shape; the models
// are checked against the rows by planSolution.
func (s *Service) stepsOf(ctx context.Context, in *mimirv1.SolutionSteps) (store.SolutionSteps, error) {
	var st store.SolutionSteps
	if len(in.GetQuestions()) > maxSolutionQuestions {
		return st, invalid("A solution can ask up to %d questions.", maxSolutionQuestions)
	}
	if len(in.GetCombines()) > maxSolutionCombines {
		return st, invalid("A solution can put answers together up to %d ways.", maxSolutionCombines)
	}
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
			return st, err
		}
		m, err := s.get(ctx, q.GetModelId())
		if err != nil {
			return st, invalid("The model for %q isn't there. Pick another one.", label)
		}
		if _, err := scorable(m); err != nil {
			return st, invalid("%s can't answer %q: %v.", m.Name, label, err)
		}
		matches := map[string]string{}
		for k, v := range q.GetMatches() {
			if k, v = strings.TrimSpace(k), strings.TrimSpace(v); k != "" && v != "" {
				matches[k] = v
			}
		}
		st.Questions = append(st.Questions, store.SolutionQuestion{ModelID: m.ID, Label: label, Matches: matches})
	}
	for _, c := range in.GetCombines() {
		n, err := name(c.GetName(), "combined answer")
		if err != nil {
			return st, err
		}
		sc := store.SolutionCombine{Name: n, Math: strings.TrimSpace(c.GetMath()), Otherwise: strings.TrimSpace(c.GetOtherwise())}
		for _, r := range c.GetRules() {
			sc.Rules = append(sc.Rules, store.SolutionRule{Label: strings.TrimSpace(r.GetLabel()), Column: strings.TrimSpace(r.GetColumn()), Op: r.GetOp(), Value: strings.TrimSpace(r.GetValue())})
		}
		st.Combines = append(st.Combines, sc)
	}
	return st, nil
}

// checkPlan checks steps against rows, as a run would.
func (s *Service) checkPlan(ctx context.Context, rows []byte, st store.SolutionSteps) (*csv.Reader, solutionPlan, error) {
	cr, header, err := readHeader(rows)
	if err != nil {
		return nil, solutionPlan{}, invalid("%v", err)
	}
	plan, failure := s.planSolution(ctx, header, st, func(id string) (store.Model, error) { return s.get(ctx, id) })
	if failure != "" {
		return nil, solutionPlan{}, invalid("%s", failure)
	}
	return cr, plan, nil
}

func (s *Service) solutionProto(ctx context.Context, sol store.Solution) *mimirv1.Solution {
	out := &mimirv1.Solution{
		Id: sol.ID, Name: sol.Name, About: sol.About, DatasetId: sol.DatasetID,
		Status: mimirv1.JobStatus(sol.Status), Error: sol.Error, Rows: sol.Rows, Done: sol.Done, Failed: sol.Failed,
		Columns: sol.Columns, ResultBytes: sol.ResultBytes, CreatedBy: sol.CreatedBy,
		CreateTime: timestamppb.New(sol.Created), Runs: int32(sol.Runs), Steps: &mimirv1.SolutionSteps{},
	}
	if sol.Upload() {
		out.Source, out.SourceDetail = "upload", "an uploaded file"
	} else {
		out.Source, out.SourceDetail = "dataset", "a deleted dataset"
		if d, err := s.store.GetDataset(ctx, sol.DatasetID); err == nil {
			out.SourceDetail = d.Name
		}
	}
	for _, q := range sol.Steps.Questions {
		pq := &mimirv1.SolutionQuestion{ModelId: q.ModelID, Label: q.Label, Matches: q.Matches}
		if m, err := s.store.Get(ctx, q.ModelID); err == nil && m.TeamID == sol.TeamID {
			pq.ModelName = m.Name
			if a, err := scorable(m); err == nil {
				pq.Answers = answersOf(a)
			}
		}
		out.Steps.Questions = append(out.Steps.Questions, pq)
	}
	for _, c := range sol.Steps.Combines {
		pc := &mimirv1.SolutionCombine{Name: c.Name, Math: c.Math, Otherwise: c.Otherwise}
		for _, r := range c.Rules {
			pc.Rules = append(pc.Rules, &mimirv1.SolutionRule{Label: r.Label, Column: r.Column, Op: r.Op, Value: r.Value})
		}
		out.Steps.Combines = append(out.Steps.Combines, pc)
	}
	if !sol.Started.IsZero() {
		out.StartTime = timestamppb.New(sol.Started)
	}
	if !sol.Ended.IsZero() {
		out.EndTime = timestamppb.New(sol.Ended)
	}
	return out
}

func (s *Service) ListSolutions(ctx context.Context, _ *connect.Request[mimirv1.ListSolutionsRequest]) (*connect.Response[mimirv1.ListSolutionsResponse], error) {
	p, _ := auth.From(ctx)
	sols, err := s.store.ListSolutions(ctx, p.Team())
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.ListSolutionsResponse{}
	for _, sol := range sols {
		res.Solutions = append(res.Solutions, s.solutionProto(ctx, sol))
	}
	return connect.NewResponse(res), nil
}

func (s *Service) GetSolution(ctx context.Context, req *connect.Request[mimirv1.GetSolutionRequest]) (*connect.Response[mimirv1.GetSolutionResponse], error) {
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	res := &mimirv1.GetSolutionResponse{Solution: s.solutionProto(ctx, sol)}
	if f, err := os.Open(s.store.SolutionResultPath(sol.ID)); err == nil {
		defer f.Close()
		cr := csv.NewReader(f)
		cr.FieldsPerRecord, cr.LazyQuotes = -1, true
		if _, err := cr.Read(); err == nil {
			for range solutionSample {
				row, err := cr.Read()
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
	if len(req.Msg.GetModelIds()) > 200 {
		return nil, invalid("Check up to 200 models at once.")
	}
	rows, _, _, _, err := s.requestRows(ctx, req.Msg.GetRows(), req.Msg.GetSolutionId())
	if err != nil {
		return nil, err
	}
	_, header, err := readHeader(rows)
	if err != nil {
		return nil, invalid("%v", err)
	}
	res := &mimirv1.CheckSolutionResponse{Columns: header, Rows: int64(countRows(rows))}
	for _, id := range req.Msg.GetModelIds() {
		m, err := s.get(ctx, id)
		if err != nil {
			continue
		}
		res.Fits = append(res.Fits, fitOf(m, header))
	}
	return connect.NewResponse(res), nil
}

func (s *Service) TrySolution(ctx context.Context, req *connect.Request[mimirv1.TrySolutionRequest]) (*connect.Response[mimirv1.TrySolutionResponse], error) {
	rows, _, _, _, err := s.requestRows(ctx, req.Msg.GetRows(), req.Msg.GetSolutionId())
	if err != nil {
		return nil, err
	}
	st, err := s.stepsOf(ctx, req.Msg.GetSteps())
	if err != nil {
		return nil, err
	}
	cr, plan, err := s.checkPlan(ctx, rows, st)
	if err != nil {
		return nil, err
	}
	out, err := s.tryRows(ctx, cr, plan, solutionTryRows)
	if err != nil {
		return nil, err
	}
	res := &mimirv1.TrySolutionResponse{Columns: plan.columns, Added: int32(plan.added())}
	for _, r := range out {
		res.Rows = append(res.Rows, &mimirv1.Row{Values: r})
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
		return nil, invalid("Give the rows: a CSV file or a table dataset.")
	}
	rows, upload, datasetID, source, err := s.requestRows(ctx, req.Msg.GetRows(), "")
	if err != nil {
		return nil, err
	}
	st, err := s.stepsOf(ctx, req.Msg.GetSteps())
	if err != nil {
		return nil, err
	}
	if len(st.Questions) == 0 {
		return nil, invalid("Add at least one question.")
	}
	if _, _, err := s.checkPlan(ctx, rows, st); err != nil {
		return nil, err
	}
	sol, err := s.store.CreateSolution(ctx, store.Solution{Name: name, About: about, DatasetID: datasetID, Steps: st, CreatedBy: p.Actor(), TeamID: p.Team()}, upload)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "solution.created", sol.Name, fmt.Sprintf("%d questions on %s", len(st.Questions), source))
	s.KickSolutions()
	return connect.NewResponse(&mimirv1.CreateSolutionResponse{Solution: s.solutionProto(ctx, sol)}), nil
}

func (s *Service) UpdateSolution(ctx context.Context, req *connect.Request[mimirv1.UpdateSolutionRequest]) (*connect.Response[mimirv1.UpdateSolutionResponse], error) {
	p, _ := auth.From(ctx)
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	if sol.Status == store.JobRunning {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("It's running. Stop it first, or wait until it's done."))
	}
	if sol.Name, sol.About, err = solutionFields(req.Msg.GetName(), req.Msg.GetAbout()); err != nil {
		return nil, err
	}
	newRows := req.Msg.GetRows() != nil && (len(req.Msg.GetRows().GetCsv()) > 0 || req.Msg.GetRows().GetDatasetId() != "")
	var rows, upload []byte
	if newRows {
		if rows, upload, sol.DatasetID, _, err = s.requestRows(ctx, req.Msg.GetRows(), ""); err != nil {
			return nil, err
		}
	} else {
		var failure string
		if rows, failure = s.storedRows(sol); failure != "" {
			return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(failure))
		}
	}
	if sol.Steps, err = s.stepsOf(ctx, req.Msg.GetSteps()); err != nil {
		return nil, err
	}
	if len(sol.Steps.Questions) == 0 {
		return nil, invalid("Add at least one question.")
	}
	if _, _, err := s.checkPlan(ctx, rows, sol.Steps); err != nil {
		return nil, err
	}
	if err := s.store.UpdateSolution(ctx, sol, newRows, upload); errors.Is(err, store.ErrNotFound) {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("It's running. Stop it first, or wait until it's done."))
	} else if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "solution.changed", sol.Name, "")
	s.KickSolutions()
	if sol, err = s.getSolution(ctx, sol.ID); err != nil {
		return nil, err
	}
	return connect.NewResponse(&mimirv1.UpdateSolutionResponse{Solution: s.solutionProto(ctx, sol)}), nil
}

func (s *Service) RunSolution(ctx context.Context, req *connect.Request[mimirv1.RunSolutionRequest]) (*connect.Response[mimirv1.RunSolutionResponse], error) {
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	ok, err := s.store.RequeueSolution(ctx, sol.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	if !ok {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("It's already waiting to run or running."))
	}
	p, _ := auth.From(ctx)
	s.audit(ctx, p.Actor(), "solution.run", sol.Name, "")
	s.KickSolutions()
	if sol, err = s.getSolution(ctx, sol.ID); err != nil {
		return nil, err
	}
	return connect.NewResponse(&mimirv1.RunSolutionResponse{Solution: s.solutionProto(ctx, sol)}), nil
}

func (s *Service) CancelSolution(ctx context.Context, req *connect.Request[mimirv1.CancelSolutionRequest]) (*connect.Response[mimirv1.CancelSolutionResponse], error) {
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	ok, err := s.store.CancelSolution(ctx, sol.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	if !ok {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("It isn't running."))
	}
	s.solver.cancel(sol.ID)
	if sol, err = s.getSolution(ctx, sol.ID); err != nil {
		return nil, err
	}
	return connect.NewResponse(&mimirv1.CancelSolutionResponse{Solution: s.solutionProto(ctx, sol)}), nil
}

func (s *Service) DeleteSolution(ctx context.Context, req *connect.Request[mimirv1.DeleteSolutionRequest]) (*connect.Response[mimirv1.DeleteSolutionResponse], error) {
	sol, err := s.getSolution(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	if err := s.store.DeleteSolution(ctx, sol.ID); errors.Is(err, store.ErrNotFound) {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("It's running. Stop it first."))
	} else if err != nil {
		return nil, s.internal(ctx, err)
	}
	p, _ := auth.From(ctx)
	s.audit(ctx, p.Actor(), "solution.deleted", sol.Name, "")
	return connect.NewResponse(&mimirv1.DeleteSolutionResponse{}), nil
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
		for k := range r.GetFields() {
			if k = strings.TrimSpace(k); k != "" && !seen[k] {
				seen[k] = true
				header = append(header, k)
			}
		}
	}
	plan, failure := s.planSolution(ctx, header, sol.Steps, func(id string) (store.Model, error) { return s.get(ctx, id) })
	if failure != "" {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(failure))
	}
	rows := make([][]string, len(in))
	for i, r := range in {
		rows[i] = make([]string, len(header))
		for j, h := range header {
			rows[i][j] = r.GetFields()[h]
		}
	}
	out := s.answerAll(ctx, plan, rows)
	if ctx.Err() != nil {
		return nil, connect.NewError(connect.CodeDeadlineExceeded, errors.New("It took too long. Send fewer rows at once."))
	}
	added := plan.columns[len(header):]
	res := &mimirv1.AnswerSolutionResponse{Columns: added}
	for _, row := range out {
		a := &mimirv1.SolutionAnswer{Values: map[string]string{}}
		for j, c := range added[:len(added)-1] {
			a.Values[c] = row[len(header)+j]
		}
		a.Problem = row[len(row)-1]
		res.Answers = append(res.Answers, a)
	}
	return connect.NewResponse(res), nil
}

// SolutionResultsHandler serves GET SolutionPath: the latest results of a
// solution the caller's team built, as a CSV file.
func (s *Service) SolutionResultsHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := auth.Check(r.Context(), s.store, s.MustEnroll, mimirv1connect.SolutionServiceGetSolutionProcedure, r.Header, r.RemoteAddr)
		if err != nil {
			uploadError(w, err)
			return
		}
		sol, err := s.getSolution(ctx, r.PathValue("id"))
		if err != nil {
			uploadError(w, err)
			return
		}
		f, err := os.Open(s.store.SolutionResultPath(sol.ID))
		if err != nil {
			uploadError(w, connect.NewError(connect.CodeNotFound, errors.New("This solution has no results yet.")))
			return
		}
		defer f.Close()
		st, err := f.Stat()
		if err != nil {
			uploadError(w, s.internal(ctx, err))
			return
		}
		w.Header().Set("Content-Type", "text/csv; charset=utf-8")
		w.Header().Set("Content-Disposition", `attachment; filename="`+downloadName(sol.Name)+`.csv"`)
		w.Header().Set("Cache-Control", "no-store")
		http.ServeContent(w, r, "", st.ModTime(), f)
	})
}
