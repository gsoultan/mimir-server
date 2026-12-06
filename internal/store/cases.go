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
	"strings"
	"time"

	"github.com/gsoultan/storm/v2/runtime"

	"github.com/gsoultan/mimir-server/internal/store/db/knownanswer"
	"github.com/gsoultan/mimir-server/internal/store/db/testquestion"
)

// MaxKnownAnswers and MaxTestQuestions bound how many one model keeps.
const (
	MaxKnownAnswers  = 1000
	MaxTestQuestions = 500
)

// ErrCaseNotFound reports a known answer or test question that isn't
// there, or belongs to another model.
var ErrCaseNotFound = errors.New("store: not found")

// ErrTooManyCases reports a model that already has as many known answers
// or test questions as it may.
var ErrTooManyCases = errors.New("store: too many")

// KnownAnswer is an answer a model gives without being asked, to every
// question whose fields hold each of Match's values.
type KnownAnswer struct {
	ID      string
	ModelID string
	Match   map[string]string
	// Label is the answer of a model that picks one; a number model's is
	// Value.
	Label     string
	Value     float64
	Note      string
	Hits      int64
	LastHit   time.Time
	Created   time.Time
	CreatedBy string
}

// TestQuestion is a question with the answer its people expect.
type TestQuestion struct {
	ID        string
	ModelID   string
	Fields    map[string]string
	Label     string
	Value     float64
	Note      string
	Created   time.Time
	CreatedBy string
}

// Expect is the answer a test question expects, judged as feedback is.
func (q TestQuestion) Expect(number bool) Answer {
	return Answer{Number: number, Label: q.Label, Value: q.Value}
}

// same compares two field values as people type them: without case or
// the spaces around them.
func same(a, b string) bool {
	return strings.EqualFold(strings.TrimSpace(a), strings.TrimSpace(b))
}

// Matches reports whether a question's fields hold every one of k's
// values. Column names are matched without case too. A known answer with
// nothing to match matches nothing.
func (k KnownAnswer) Matches(fields map[string]string) bool {
	if len(k.Match) == 0 {
		return false
	}
	for col, want := range k.Match {
		got, ok := fields[col]
		if !ok {
			for name, v := range fields {
				if strings.EqualFold(name, col) {
					got, ok = v, true
					break
				}
			}
		}
		if !ok || !same(got, want) {
			return false
		}
	}
	return true
}

// PickKnown returns the known answer for fields: of those that match, the
// one that names the most columns, then the oldest.
func PickKnown(ks []KnownAnswer, fields map[string]string) (KnownAnswer, bool) {
	var best KnownAnswer
	found := false
	for _, k := range ks {
		if k.Matches(fields) && (!found || len(k.Match) > len(best.Match)) {
			best, found = k, true
		}
	}
	return best, found
}

func jsonFields(m map[string]string) runtime.JSON {
	if len(m) == 0 {
		return runtime.JSON("{}")
	}
	b, err := json.Marshal(m)
	if err != nil {
		return runtime.JSON("{}")
	}
	return b
}

func fieldsOf(j runtime.JSON) map[string]string {
	var m map[string]string
	if err := j.Unmarshal(&m); err != nil {
		return nil
	}
	return m
}

func fromKnownAnswer(r knownanswer.Row) KnownAnswer {
	return KnownAnswer{
		ID: r.ID, ModelID: r.ModelID, Match: fieldsOf(r.Match), Label: r.Label, Value: r.Value,
		Note: r.Note, Hits: r.Hits, LastHit: timeOf(r.LastHitTime), Created: r.CreateTime.UTC(), CreatedBy: r.CreatedBy,
	}
}

// ListKnownAnswers returns a model's known answers, oldest first.
func (s *Store) ListKnownAnswers(ctx context.Context, modelID string) ([]KnownAnswer, error) {
	rows, err := knownanswer.New().
		Where(knownanswer.ModelID.Eq(modelID)).
		Order(knownanswer.CreateTime.Asc(), knownanswer.ID.Asc()).
		Limit(MaxKnownAnswers).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: list known answers: %w", err)
	}
	out := make([]KnownAnswer, 0, len(rows))
	for _, r := range rows {
		out = append(out, fromKnownAnswer(r))
	}
	return out, nil
}

// SaveKnownAnswer adds k to its model when k.ID is empty, and otherwise
// changes what it matches, says and notes, keeping its hits.
func (s *Store) SaveKnownAnswer(ctx context.Context, k KnownAnswer) (KnownAnswer, error) {
	if k.ID == "" {
		n, err := knownanswer.New().Where(knownanswer.ModelID.Eq(k.ModelID)).Count(ctx, s.ex)
		if err != nil {
			return KnownAnswer{}, fmt.Errorf("store: count known answers: %w", err)
		}
		if n >= MaxKnownAnswers {
			return KnownAnswer{}, ErrTooManyCases
		}
		id, err := newID()
		if err != nil {
			return KnownAnswer{}, err
		}
		k.ID, k.Created, k.Hits, k.LastHit = id, now(), 0, time.Time{}
		n2 := knownanswer.Create()
		n2.SetID(k.ID)
		n2.SetCreateTime(k.Created)
		n2.SetModelID(k.ModelID)
		n2.SetMatch(jsonFields(k.Match))
		n2.SetLabel(k.Label)
		n2.SetValue(k.Value)
		n2.SetNote(k.Note)
		n2.SetCreatedBy(k.CreatedBy)
		if _, err := n2.Insert(ctx, s.ex); err != nil {
			if errors.Is(err, runtime.ErrForeignKeyViolation) {
				return KnownAnswer{}, ErrNotFound
			}
			return KnownAnswer{}, fmt.Errorf("store: add known answer: %w", err)
		}
		return k, nil
	}
	was, err := s.knownAnswer(ctx, k.ModelID, k.ID)
	if err != nil {
		return KnownAnswer{}, err
	}
	m := knownanswer.MutateKey(k.ID)
	m.SetMatch(jsonFields(k.Match))
	m.SetLabel(k.Label)
	m.SetValue(k.Value)
	m.SetNote(k.Note)
	if err := m.Update(ctx, s.ex); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return KnownAnswer{}, ErrCaseNotFound
		}
		return KnownAnswer{}, fmt.Errorf("store: change known answer: %w", err)
	}
	was.Match, was.Label, was.Value, was.Note = k.Match, k.Label, k.Value, k.Note
	return was, nil
}

func (s *Store) knownAnswer(ctx context.Context, modelID, id string) (KnownAnswer, error) {
	r, ok, err := knownanswer.New().Where(knownanswer.ID.Eq(id)).One(ctx, s.ex)
	if err != nil {
		return KnownAnswer{}, fmt.Errorf("store: get known answer: %w", err)
	}
	if !ok || r.ModelID != modelID {
		return KnownAnswer{}, ErrCaseNotFound
	}
	return fromKnownAnswer(r), nil
}

// DeleteKnownAnswer removes one of a model's known answers.
func (s *Store) DeleteKnownAnswer(ctx context.Context, modelID, id string) error {
	if _, err := s.knownAnswer(ctx, modelID, id); err != nil {
		return err
	}
	if err := knownanswer.Delete(ctx, s.ex, id); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return ErrCaseNotFound
		}
		return fmt.Errorf("store: delete known answer: %w", err)
	}
	return nil
}

// CountKnownAnswerHits adds hits, by known answer id, to their counts,
// last hit at at. Ids no longer there are skipped.
func (s *Store) CountKnownAnswerHits(ctx context.Context, hits map[string]int64, at time.Time) error {
	ops := make([]runtime.BatchOp, 0, len(hits))
	for id, n := range hits {
		m := knownanswer.MutateKey(id)
		m.AddHits(n)
		m.SetLastHitTime(ms(at))
		if op, ok := m.UpdateOp(); ok {
			ops = append(ops, op)
		}
	}
	if len(ops) == 0 {
		return nil
	}
	err := s.ex.Batch(ctx, ops, func(int, runtime.Rows, int64, error) error { return nil })
	if err != nil {
		return fmt.Errorf("store: count known answer hits: %w", err)
	}
	return nil
}

func fromTestQuestion(r testquestion.Row) TestQuestion {
	return TestQuestion{
		ID: r.ID, ModelID: r.ModelID, Fields: fieldsOf(r.Fields), Label: r.Label, Value: r.Value,
		Note: r.Note, Created: r.CreateTime.UTC(), CreatedBy: r.CreatedBy,
	}
}

// ListTestQuestions returns a model's test questions, oldest first.
func (s *Store) ListTestQuestions(ctx context.Context, modelID string) ([]TestQuestion, error) {
	rows, err := testquestion.New().
		Where(testquestion.ModelID.Eq(modelID)).
		Order(testquestion.CreateTime.Asc(), testquestion.ID.Asc()).
		Limit(MaxTestQuestions).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: list test questions: %w", err)
	}
	out := make([]TestQuestion, 0, len(rows))
	for _, r := range rows {
		out = append(out, fromTestQuestion(r))
	}
	return out, nil
}

// SaveTestQuestion adds q to its model when q.ID is empty, and otherwise
// changes it.
func (s *Store) SaveTestQuestion(ctx context.Context, q TestQuestion) (TestQuestion, error) {
	if q.ID == "" {
		n, err := testquestion.New().Where(testquestion.ModelID.Eq(q.ModelID)).Count(ctx, s.ex)
		if err != nil {
			return TestQuestion{}, fmt.Errorf("store: count test questions: %w", err)
		}
		if n >= MaxTestQuestions {
			return TestQuestion{}, ErrTooManyCases
		}
		id, err := newID()
		if err != nil {
			return TestQuestion{}, err
		}
		q.ID, q.Created = id, now()
		n2 := testquestion.Create()
		n2.SetID(q.ID)
		n2.SetCreateTime(q.Created)
		n2.SetModelID(q.ModelID)
		n2.SetFields(jsonFields(q.Fields))
		n2.SetLabel(q.Label)
		n2.SetValue(q.Value)
		n2.SetNote(q.Note)
		n2.SetCreatedBy(q.CreatedBy)
		if _, err := n2.Insert(ctx, s.ex); err != nil {
			if errors.Is(err, runtime.ErrForeignKeyViolation) {
				return TestQuestion{}, ErrNotFound
			}
			return TestQuestion{}, fmt.Errorf("store: add test question: %w", err)
		}
		return q, nil
	}
	was, err := s.testQuestion(ctx, q.ModelID, q.ID)
	if err != nil {
		return TestQuestion{}, err
	}
	m := testquestion.MutateKey(q.ID)
	m.SetFields(jsonFields(q.Fields))
	m.SetLabel(q.Label)
	m.SetValue(q.Value)
	m.SetNote(q.Note)
	if err := m.Update(ctx, s.ex); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return TestQuestion{}, ErrCaseNotFound
		}
		return TestQuestion{}, fmt.Errorf("store: change test question: %w", err)
	}
	was.Fields, was.Label, was.Value, was.Note = q.Fields, q.Label, q.Value, q.Note
	return was, nil
}

func (s *Store) testQuestion(ctx context.Context, modelID, id string) (TestQuestion, error) {
	r, ok, err := testquestion.New().Where(testquestion.ID.Eq(id)).One(ctx, s.ex)
	if err != nil {
		return TestQuestion{}, fmt.Errorf("store: get test question: %w", err)
	}
	if !ok || r.ModelID != modelID {
		return TestQuestion{}, ErrCaseNotFound
	}
	return fromTestQuestion(r), nil
}

// DeleteTestQuestion removes one of a model's test questions.
func (s *Store) DeleteTestQuestion(ctx context.Context, modelID, id string) error {
	if _, err := s.testQuestion(ctx, modelID, id); err != nil {
		return err
	}
	if err := testquestion.Delete(ctx, s.ex, id); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return ErrCaseNotFound
		}
		return fmt.Errorf("store: delete test question: %w", err)
	}
	return nil
}
