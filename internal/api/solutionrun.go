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
	"bufio"
	"bytes"
	"context"
	"encoding/csv"
	"errors"
	"fmt"
	"io"
	"os"
	"strings"
	"sync"
	"time"
	"unicode"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
)

// A solution built by a person reads a list of rows, asks each row its
// questions in order (each answered by one model, through the same
// rowAsker scorings use), works out its combined answers and writes one
// CSV of the rows with every answer next to them.

const (
	// maxSolutionQuestions and maxSolutionCombines bound one solution.
	maxSolutionQuestions = 12
	maxSolutionCombines  = 12
	// solutionTryRows is how many rows TrySolution answers.
	solutionTryRows = 20
	// maxAnswerRows is how many rows one AnswerSolution call may send.
	maxAnswerRows = 100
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

// planQuestion is one question ready to ask: its rowAsker and the names
// of the columns its answers fill (without its problem column).
type planQuestion struct {
	label string
	q     rowAsker
	names []string
}

// solutionPlan is a solution's steps made ready for a list with header.
type solutionPlan struct {
	header    []string
	questions []planQuestion
	combines  []combiner
	// columns is the result's header: the list's columns, every answer's,
	// every combined answer's, then colProblem.
	columns []string
}

// added is how many columns the plan adds after the list's own.
func (p solutionPlan) added() int { return len(p.columns) - len(p.header) }

// planSolution makes steps ready for a list with header. model returns a
// question's model; failure says, for people, what's wrong.
func (s *Service) planSolution(ctx context.Context, header []string, st store.SolutionSteps, model func(id string) (store.Model, error)) (solutionPlan, string) {
	p := solutionPlan{header: header}
	known := append([]string(nil), header...)
	for _, q := range st.Questions {
		m, err := model(q.ModelID)
		if err != nil {
			return p, fmt.Sprintf("The model for %q was deleted. Pick another one.", q.Label)
		}
		// A later question reads the list and every earlier answer.
		ra, failure := s.newRowAsker(ctx, m, known, q.Matches)
		if failure != "" {
			return p, fmt.Sprintf("%s: %s", q.Label, failure)
		}
		pq := planQuestion{label: q.Label, q: ra}
		for i, c := range ra.added[:len(ra.added)-1] {
			// The answer takes the question's name; the rest add theirs:
			// "Will it fail? confidence".
			name := q.Label
			if i > 0 {
				name = q.Label + " " + c
			}
			name = unique(known, name)
			pq.names = append(pq.names, name)
			known = append(known, name)
		}
		p.questions = append(p.questions, pq)
	}
	for _, c := range st.Combines {
		cb, err := newCombiner(c, known)
		if err != nil {
			return p, err.Error() + "."
		}
		cb.name = unique(known, c.Name)
		known = append(known, cb.name)
		p.combines = append(p.combines, cb)
	}
	p.columns = append(known, unique(known, colProblem))
	return p, ""
}

// answer answers one row: the row as long as the list's header, then
// every answer, combined answer and the problem cell. bad says a question
// couldn't be answered.
func (p solutionPlan) answer(row []string) (out []string, bad bool) {
	out = make([]string, len(p.header), len(p.columns))
	copy(out, row)
	var problems []string
	for _, q := range p.questions {
		got := q.q.ask(out)
		n := len(got.cells) - 1
		out = append(out, got.cells[:n]...)
		if got.bad || got.cells[n] != "" {
			problems = append(problems, q.label+": "+got.cells[n])
			bad = true
		}
	}
	if len(p.combines) > 0 {
		at := make(map[string]int, len(out)+len(p.combines))
		for i, c := range p.columns[:len(p.columns)-1] {
			at[strings.ToLower(c)] = i
		}
		get := func(col string) string {
			if i, ok := at[strings.ToLower(col)]; ok && i < len(out) {
				return out[i]
			}
			return ""
		}
		for _, c := range p.combines {
			out = append(out, c.work(get))
		}
	}
	return append(out, strings.Join(problems, "; ")), bad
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

// storedRows reads a saved solution's rows: its upload or its dataset's.
func (s *Service) storedRows(sol store.Solution) ([]byte, string) {
	if sol.Upload() {
		b, err := os.ReadFile(s.store.SolutionInputPath(sol.ID))
		if err != nil {
			return nil, "The uploaded rows are gone. Upload the file again in Settings."
		}
		return b, ""
	}
	b, err := s.store.ReadDataset(sol.DatasetID)
	if err != nil {
		return nil, "The dataset these rows came from was deleted. Pick other rows in Settings."
	}
	return b, ""
}

// requestRows reads the rows a request names: rows sent, a dataset, or a
// saved solution's. upload is set for rows sent; source says where they
// came from, in words.
func (s *Service) requestRows(ctx context.Context, in *mimirv1.SolutionRows, solutionID string) (rows, upload []byte, datasetID, source string, err error) {
	switch {
	case in != nil && len(in.GetCsv()) > 0:
		if in.GetDatasetId() != "" {
			return nil, nil, "", "", invalid("Give the rows one way: a CSV file or a dataset.")
		}
		if len(in.GetCsv()) > maxCSVBytes {
			return nil, nil, "", "", invalid("That file is too big. Tables up to %d MB work here.", maxCSVBytes>>20)
		}
		return in.GetCsv(), in.GetCsv(), "", "an uploaded file", nil
	case in != nil && in.GetDatasetId() != "":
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
	case solutionID != "":
		sol, err := s.getSolution(ctx, solutionID)
		if err != nil {
			return nil, nil, "", "", err
		}
		b, failure := s.storedRows(sol)
		if failure != "" {
			return nil, nil, "", "", connect.NewError(connect.CodeFailedPrecondition, errors.New(failure))
		}
		return b, nil, sol.DatasetID, "", nil
	}
	return nil, nil, "", "", invalid("Give the rows: a CSV file or a table dataset.")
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
	f := &mimirv1.ModelFit{ModelId: m.ID, ModelName: m.Name}
	a, err := scorable(m)
	if err != nil {
		f.Why = fmt.Sprintf("It %v.", err)
		if strings.HasPrefix(err.Error(), "its ") {
			f.Why = strings.ToUpper(err.Error()[:1]) + err.Error()[1:] + "."
		}
		return f
	}
	f.Answers = answersOf(a)
	var names []string
	for _, c := range m.Columns {
		names = append(names, c.Name)
	}
	if len(names) == 0 {
		names = m.Features
	}
	f.Reads = names
	for _, n := range names {
		if reads(m, n) && containsString(header, n) {
			f.Found = append(f.Found, n)
		} else {
			f.Missing = append(f.Missing, n)
			f.Suggestions = append(f.Suggestions, suggest(header, n))
		}
	}
	f.Fits = true
	return f
}

func containsString(list []string, s string) bool {
	for _, v := range list {
		if v == s {
			return true
		}
	}
	return false
}

// tryRows answers up to n rows of a list with a plan, a few at a time.
func (s *Service) tryRows(ctx context.Context, cr *csv.Reader, p solutionPlan, n int) ([][]string, error) {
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
			return nil, invalid("The rows can't be read.")
		}
		rows = append(rows, row)
	}
	return s.answerAll(ctx, p, rows), nil
}

// answerAll answers rows with plan p, scoringAsk at a time, in order.
func (s *Service) answerAll(ctx context.Context, p solutionPlan, rows [][]string) [][]string {
	out := make([][]string, len(rows))
	next := make(chan int)
	var wg sync.WaitGroup
	for range min(scoringAsk, len(rows)) {
		wg.Go(func() {
			for i := range next {
				out[i], _ = p.answer(rows[i])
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
	return out
}

// solver runs queued solutions in the background, one at a time.
type solver struct {
	kick    chan struct{}
	mu      sync.Mutex
	running map[string]context.CancelFunc
}

func (sv *solver) init() {
	sv.mu.Lock()
	defer sv.mu.Unlock()
	if sv.kick == nil {
		sv.kick = make(chan struct{}, 1)
		sv.running = map[string]context.CancelFunc{}
	}
}

func (sv *solver) cancel(id string) {
	sv.mu.Lock()
	defer sv.mu.Unlock()
	if c, ok := sv.running[id]; ok {
		c()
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

// RunSolutions runs queued solutions, one at a time, until ctx ends.
func (s *Service) RunSolutions(ctx context.Context, every time.Duration) {
	s.solver.init()
	t := time.NewTicker(every)
	defer t.Stop()
	for {
		for ctx.Err() == nil {
			sol, err := s.store.ClaimSolution(ctx)
			if err != nil {
				if !errors.Is(err, store.ErrNotFound) && ctx.Err() == nil {
					s.log.ErrorContext(ctx, "solution: claim", "error", err)
				}
				break
			}
			rctx, cancel := context.WithCancel(ctx)
			s.solver.mu.Lock()
			s.solver.running[sol.ID] = cancel
			s.solver.mu.Unlock()
			s.runSolution(rctx, sol)
			s.solver.mu.Lock()
			delete(s.solver.running, sol.ID)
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

// runSolution runs one claimed solution to its end and records how it
// went.
func (s *Service) runSolution(ctx context.Context, sol store.Solution) {
	start := time.Now()
	res, failure := s.solve(ctx, sol)
	temp, result := s.store.SolutionTempPath(sol.ID), s.store.SolutionResultPath(sol.ID)
	if ctx.Err() != nil && failure != "" {
		os.Remove(temp)
		return
	}
	done := context.WithoutCancel(ctx)
	prev := result + ".prev"
	placed := false
	if failure == "" {
		hadPrev := os.Rename(result, prev) == nil
		if err := os.Rename(temp, result); err != nil {
			s.log.ErrorContext(done, "solution: keep results", "solution_id", sol.ID, "error", err)
			if hadPrev {
				os.Rename(prev, result)
			}
		} else {
			placed = true
		}
	}
	finished, err := s.store.FinishSolution(done, sol.ID, res, failure)
	if err != nil || !finished {
		if err != nil {
			s.log.ErrorContext(done, "solution: finish", "solution_id", sol.ID, "error", err)
		}
		if placed {
			os.Remove(result)
			os.Rename(prev, result)
		}
		os.Remove(temp)
		return
	}
	os.Remove(prev)
	os.Remove(temp)
	event := map[string]any{"id": sol.ID, "name": sol.Name, "rows": res.Rows, "failed": res.Failed, "error": failure}
	if failure == "" {
		s.log.InfoContext(done, "solution finished", "solution_id", sol.ID, "rows", res.Rows, "took", time.Since(start).Round(time.Millisecond))
		s.auditIn(done, sol.TeamID, "server", "solution.finished", sol.Name, fmt.Sprintf("%d rows, %d with a question not answered", res.Done, res.Failed))
		s.emitIn(done, sol.TeamID, "solution.finished", event)
		return
	}
	s.log.WarnContext(done, "solution failed", "solution_id", sol.ID, "error", failure)
	s.auditIn(done, sol.TeamID, "server", "solution.failed", sol.Name, failure)
	s.emitIn(done, sol.TeamID, "solution.failed", event)
	s.Notifier.Notify(done, "Solution failed: "+sol.Name, failure)
}

// solve answers every row of a solution into its temporary results file.
func (s *Service) solve(ctx context.Context, sol store.Solution) (store.ScoringResult, string) {
	if len(sol.Steps.Questions) == 0 && len(sol.Steps.Combines) == 0 {
		return store.ScoringResult{}, "Add a question first."
	}
	rows, failure := s.storedRows(sol)
	if failure != "" {
		return store.ScoringResult{}, failure
	}
	total := int64(countRows(rows))
	cr, header, err := readHeader(rows)
	if err != nil {
		return store.ScoringResult{}, err.Error()
	}
	model := func(id string) (store.Model, error) {
		m, err := s.store.Get(ctx, id)
		if err == nil && m.TeamID != sol.TeamID {
			err = store.ErrNotFound
		}
		return m, err
	}
	plan, failure := s.planSolution(ctx, header, sol.Steps, model)
	if failure != "" {
		return store.ScoringResult{}, failure
	}
	if err := os.MkdirAll(s.store.SolutionDir(), 0o700); err != nil {
		return store.ScoringResult{}, "The results couldn't be written."
	}
	f, err := os.Create(s.store.SolutionTempPath(sol.ID))
	if err != nil {
		s.log.ErrorContext(ctx, "solution: results file", "error", err)
		return store.ScoringResult{}, "The results couldn't be written."
	}
	defer f.Close()
	bw := bufio.NewWriterSize(f, 1<<16)
	cw := csv.NewWriter(bw)
	cw.Write(plan.columns)

	var read, done, failed int64
	last := time.Now()
	chunk := make([][]string, 0, scoringChunk)
	flush := func() string {
		out := s.answerAll(ctx, plan, chunk)
		if ctx.Err() != nil {
			return "stopped"
		}
		for _, row := range out {
			cw.Write(row)
			done++
			if row[len(row)-1] != "" {
				failed++
			}
		}
		chunk = chunk[:0]
		if time.Since(last) >= scoringCheck {
			last = time.Now()
			if st, err := s.store.SolutionStatus(ctx, sol.ID); err == nil && st != store.JobRunning {
				return "stopped"
			}
			if err := s.store.SolutionProgress(ctx, sol.ID, total, done, failed); err != nil && ctx.Err() == nil {
				s.log.WarnContext(ctx, "solution: progress", "solution_id", sol.ID, "error", err)
			}
		}
		return ""
	}
	for {
		row, err := cr.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			var pe *csv.ParseError
			if errors.As(err, &pe) {
				continue
			}
			return store.ScoringResult{}, "The rows can't be read."
		}
		read++
		chunk = append(chunk, row)
		if len(chunk) == scoringChunk {
			if f := flush(); f != "" {
				return store.ScoringResult{}, f
			}
		}
	}
	if len(chunk) > 0 {
		if f := flush(); f != "" {
			return store.ScoringResult{}, f
		}
	}
	cw.Flush()
	if cw.Error() != nil || bw.Flush() != nil {
		return store.ScoringResult{}, "The results couldn't be written."
	}
	size, _ := f.Seek(0, io.SeekCurrent)
	if err := f.Sync(); err != nil {
		return store.ScoringResult{}, "The results couldn't be written."
	}
	if read == 0 {
		return store.ScoringResult{}, "There were no rows to answer."
	}
	return store.ScoringResult{Rows: read, Done: done, Failed: failed, Columns: plan.columns, Bytes: size}, ""
}
