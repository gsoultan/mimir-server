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
	"io/fs"
	"os"
	"path/filepath"
	"time"

	"github.com/gsoultan/storm/v2"
	stormrt "github.com/gsoultan/storm/v2/runtime"

	"github.com/gsoultan/mimir-server/internal/store/db/solution"
)

// Solution is one a person built: it reads rows from an upload
// (InputPath) or a table dataset (DatasetID), asks each row its
// questions, works out its combined answers and writes one CSV file of
// results.
type Solution struct {
	ID        string
	Name      string
	About     string // what each row is, in the person's words
	DatasetID string
	Steps     SolutionSteps
	Status    JobStatus
	Error     string
	// Rows is how many rows the last run read; Done how many it has
	// answered so far, Failed how many of those had a question it
	// couldn't answer.
	Rows, Done, Failed int64
	Columns            []string // the result file's header
	ResultBytes        int64
	CreatedBy          string
	Created            time.Time
	Started            time.Time // zero until it runs
	Ended              time.Time // zero until it's done
	TeamID             string
	Runs               int64
}

// SolutionSteps are a solution's questions and combined answers, in the
// order they are worked out.
type SolutionSteps struct {
	Questions []SolutionQuestion `json:"questions,omitempty"`
	Combines  []SolutionCombine  `json:"combines,omitempty"`
}

// SolutionQuestion is one question, answered by one model. Its answer is
// a column named Label. Matches maps a column the model reads to the
// list's column with another name that holds it.
type SolutionQuestion struct {
	ModelID string            `json:"model_id"`
	Label   string            `json:"label"`
	Matches map[string]string `json:"matches,omitempty"`
}

// SolutionCombine is one combined answer, a column named Name: either
// Math over numbers (chance * amount) or Rules, the first that holds
// giving its label, else Otherwise.
type SolutionCombine struct {
	Name      string         `json:"name"`
	Math      string         `json:"math,omitempty"`
	Rules     []SolutionRule `json:"rules,omitempty"`
	Otherwise string         `json:"otherwise,omitempty"`
}

// SolutionRule gives Label when Column is over, under or equal to Value.
type SolutionRule struct {
	Label  string `json:"label"`
	Column string `json:"column"`
	Op     string `json:"op"` // "over", "under" or "equal"
	Value  string `json:"value"`
}

// Upload reports whether the solution's rows were uploaded.
func (s Solution) Upload() bool { return s.DatasetID == "" }

// SolutionDir is where solutions' uploads and results live.
func (s *Store) SolutionDir() string { return filepath.Join(s.Dir(), "solutions") }

// SolutionInputPath is where an uploaded solution's rows live.
func (s *Store) SolutionInputPath(id string) string {
	return filepath.Join(s.SolutionDir(), id+".in.csv")
}

// SolutionResultPath is where a solution's latest results live.
func (s *Store) SolutionResultPath(id string) string {
	return filepath.Join(s.SolutionDir(), id+".csv")
}

// SolutionTempPath is where a running solution writes its results until
// it finishes.
func (s *Store) SolutionTempPath(id string) string {
	return filepath.Join(s.SolutionDir(), id+".part")
}

func fromSolution(r solution.Row) Solution {
	var steps SolutionSteps
	json.Unmarshal(r.Steps, &steps)
	return Solution{
		ID: r.ID, Name: r.Name, About: r.About, DatasetID: r.DatasetID, Steps: steps,
		Status: JobStatus(r.Status), Error: r.Error, Rows: r.Rows, Done: r.Done, Failed: r.Failed,
		Columns: fromStrs(r.Columns), ResultBytes: r.ResultBytes, CreatedBy: r.CreatedBy,
		Created: r.CreateTime.UTC(), Started: timeOf(r.StartTime), Ended: timeOf(r.EndTime),
		TeamID: r.TeamID.V, Runs: r.Runs,
	}
}

func stepsJSON(st SolutionSteps) (stormrt.JSON, error) {
	b, err := json.Marshal(st)
	if err != nil {
		return nil, fmt.Errorf("store: solution steps: %w", err)
	}
	return stormrt.JSON(b), nil
}

// writeSolutionRows keeps an upload as the solution's rows.
func (s *Store) writeSolutionRows(id string, upload []byte) error {
	if err := os.MkdirAll(s.SolutionDir(), 0o700); err != nil {
		return fmt.Errorf("store: solution folder: %w", err)
	}
	if err := writeFileAtomic(s.SolutionInputPath(id), upload); err != nil {
		return fmt.Errorf("store: write solution rows: %w", err)
	}
	return nil
}

// CreateSolution saves a solution, filling in ID and Created, and queues
// its first run. upload, when set, is its rows.
func (s *Store) CreateSolution(ctx context.Context, sol Solution, upload []byte) (Solution, error) {
	id, err := newID()
	if err != nil {
		return Solution{}, err
	}
	sol.ID, sol.Created, sol.Status = id, now(), JobQueued
	if sol.TeamID == "" {
		sol.TeamID = DefaultTeam
	}
	if upload != nil {
		if err := s.writeSolutionRows(id, upload); err != nil {
			return Solution{}, err
		}
	}
	steps, err := stepsJSON(sol.Steps)
	if err != nil {
		return Solution{}, err
	}
	n := solution.Create()
	n.SetID(sol.ID)
	n.SetCreateTime(sol.Created)
	n.SetName(sol.Name)
	n.SetTeamID(sol.TeamID)
	n.SetAbout(sol.About)
	n.SetDatasetID(sol.DatasetID)
	n.SetSteps(steps)
	n.SetStatus(int32(sol.Status))
	n.SetCreatedBy(sol.CreatedBy)
	if _, err := n.Insert(ctx, s.ex); err != nil {
		os.Remove(s.SolutionInputPath(sol.ID))
		return Solution{}, fmt.Errorf("store: insert solution: %w", err)
	}
	return sol, nil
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
	return fromSolution(r), nil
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
		out[i] = fromSolution(r)
	}
	return out, nil
}

// UpdateSolution changes a solution's name, what each row is and its
// steps, and, when newRows, where its rows come from: upload (an upload)
// or datasetID. It is queued to run again with them. A running one can't
// change.
func (s *Store) UpdateSolution(ctx context.Context, sol Solution, newRows bool, upload []byte) error {
	steps, err := stepsJSON(sol.Steps)
	if err != nil {
		return err
	}
	if newRows && upload != nil {
		if err := s.writeSolutionRows(sol.ID, upload); err != nil {
			return err
		}
	}
	var m solution.Mut
	m.SetName(sol.Name)
	m.SetAbout(sol.About)
	m.SetSteps(steps)
	if newRows {
		m.SetDatasetID(sol.DatasetID)
	}
	m.SetStatus(int32(JobQueued))
	m.SetError("")
	m.SetEndTimeNull()
	n, err := solution.New().
		Where(solution.ID.Eq(sol.ID), solution.Status.NotEq(int32(JobRunning))).
		UpdateAll(ctx, s.ex, m)
	if err != nil {
		return fmt.Errorf("store: update solution: %w", err)
	}
	if n == 0 {
		return ErrNotFound
	}
	if newRows && upload == nil {
		os.Remove(s.SolutionInputPath(sol.ID)) // its rows are a dataset's now
	}
	return nil
}

// ClaimSolution takes the oldest queued solution not in skip and marks it
// running. It returns ErrNotFound when there is none.
func (s *Store) ClaimSolution(ctx context.Context, skip ...string) (Solution, error) {
	var sol Solution
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		r, ok, err := solution.New().
			Where(solution.Status.Eq(int32(JobQueued))).
			WhereIf(len(skip) > 0, solution.ID.NotIn(skip...)).
			Order(solution.CreateTime.Asc(), solution.ID.Asc()).
			ForUpdateSkipLocked().
			One(ctx, ex)
		if err != nil {
			return err
		}
		if !ok {
			return ErrNotFound
		}
		t := now()
		m := solution.Mutate(r)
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
		sol = fromSolution(r)
		sol.Status, sol.Started, sol.Ended, sol.Error = JobRunning, t, time.Time{}, ""
		sol.Rows, sol.Done, sol.Failed = 0, 0, 0
		return nil
	})
	if err != nil {
		return Solution{}, err
	}
	return sol, nil
}

// SolutionProgress records how far a running solution is. One that is
// gone is not an error.
func (s *Store) SolutionProgress(ctx context.Context, id string, rows, done, failed int64) error {
	m := solution.MutateKey(id)
	m.SetRows(rows)
	m.SetDone(done)
	m.SetFailed(failed)
	if err := m.Update(ctx, s.ex); err != nil && !errors.Is(err, stormrt.ErrNoRow) {
		return fmt.Errorf("store: solution progress: %w", err)
	}
	return nil
}

// FinishSolution ends a running solution: with its results, or failed
// with why. One cancelled meanwhile stays cancelled; it then reports
// false.
func (s *Store) FinishSolution(ctx context.Context, id string, res ScoringResult, failure string) (bool, error) {
	finished := false
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		r, ok, err := solution.New().
			Where(solution.ID.Eq(id), solution.Status.Eq(int32(JobRunning))).
			ForUpdate().
			One(ctx, ex)
		if err != nil || !ok {
			return err
		}
		m := solution.Mutate(r)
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
			m.SetResultBytes(res.Bytes)
			m.SetRuns(r.Runs + 1)
		}
		finished = true
		return m.Update(ctx, ex)
	})
	if err != nil {
		return false, fmt.Errorf("store: finish solution: %w", err)
	}
	return finished, nil
}

// SolutionStatus returns just a solution's status, for a runner polling
// for cancel.
func (s *Store) SolutionStatus(ctx context.Context, id string) (JobStatus, error) {
	r, ok, err := solution.New().Where(solution.ID.Eq(id)).One(ctx, s.ex)
	if err != nil {
		return 0, err
	}
	if !ok {
		return 0, ErrNotFound
	}
	return JobStatus(r.Status), nil
}

// CancelSolution stops a queued or running solution and reports whether
// it did.
func (s *Store) CancelSolution(ctx context.Context, id string) (bool, error) {
	var m solution.Mut
	m.SetStatus(int32(JobCancelled))
	m.SetEndTime(now())
	n, err := solution.New().
		Where(solution.ID.Eq(id), solution.Status.In(int32(JobQueued), int32(JobRunning))).
		UpdateAll(ctx, s.ex, m)
	if err != nil {
		return false, fmt.Errorf("store: cancel solution: %w", err)
	}
	return n > 0, nil
}

// RequeueSolution queues a solution that isn't queued or running, and
// reports whether it did.
func (s *Store) RequeueSolution(ctx context.Context, id string) (bool, error) {
	var m solution.Mut
	m.SetStatus(int32(JobQueued))
	m.SetError("")
	m.SetEndTimeNull()
	n, err := solution.New().
		Where(solution.ID.Eq(id), solution.Status.Gte(int32(JobSucceeded))).
		UpdateAll(ctx, s.ex, m)
	if err != nil {
		return false, fmt.Errorf("store: requeue solution: %w", err)
	}
	return n > 0, nil
}

// DeleteSolution removes a solution and its files. A running one can't
// go.
func (s *Store) DeleteSolution(ctx context.Context, id string) error {
	n, err := solution.New().
		Where(solution.ID.Eq(id), solution.Status.NotEq(int32(JobRunning))).
		DeleteAll(ctx, s.ex)
	if err != nil {
		return fmt.Errorf("store: delete solution: %w", err)
	}
	if n == 0 {
		return ErrNotFound
	}
	for _, p := range []string{s.SolutionInputPath(id), s.SolutionResultPath(id), s.SolutionTempPath(id)} {
		if err := os.Remove(p); err != nil && !errors.Is(err, fs.ErrNotExist) {
			return err
		}
	}
	return nil
}

// ResetRunningSolutions queues again the solutions a previous process
// left running. They start over.
func (s *Store) ResetRunningSolutions(ctx context.Context) error {
	var m solution.Mut
	m.SetStatus(int32(JobQueued))
	if _, err := solution.New().Where(solution.Status.Eq(int32(JobRunning))).UpdateAll(ctx, s.ex, m); err != nil {
		return fmt.Errorf("store: reset running solutions: %w", err)
	}
	return nil
}
