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
	"errors"
	"fmt"

	"github.com/gsoultan/storm/v2/runtime"

	"github.com/gsoultan/mimir-server/internal/store/db/answer"
	"github.com/gsoultan/mimir-server/internal/store/db/model"
)

// SetReviewBelow sets the percent sure under which a model's answers wait
// for review; 0 turns the review queue off.
func (s *Store) SetReviewBelow(ctx context.Context, modelID string, percent int) (Model, error) {
	defer s.models.forget()
	u := model.MutateKey(modelID)
	u.SetReviewBelow(int32(percent))
	if err := u.Update(ctx, s.ex); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return Model{}, ErrNotFound
		}
		return Model{}, fmt.Errorf("store: set review: %w", err)
	}
	return s.Get(ctx, modelID)
}

// unsure is a model's kept answers that picked a label with a confidence
// under below and have no feedback yet: its review queue.
func unsure(modelID string, below float64) answer.Query {
	return answer.New().
		Where(answer.ModelID.Eq(modelID)).
		Where(answer.ShadowOf.Eq("")).
		Where(answer.Label.NotEq("")).
		Where(answer.FeedbackTime.IsNull()).
		Where(answer.Confidence.Lt(below))
}

// ReviewQueue returns up to limit of a model's answers waiting for
// review, those it was less than below sure of (0 to 1) with no feedback
// yet, newest first, and how many wait in all.
func (s *Store) ReviewQueue(ctx context.Context, modelID string, below float64, limit int) ([]Answer, int64, error) {
	rows, err := unsure(modelID, below).
		Order(answer.CreateTime.Desc(), answer.ID.Desc()).
		Limit(int64(limit)).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, 0, fmt.Errorf("store: review queue: %w", err)
	}
	out := make([]Answer, len(rows))
	for i, r := range rows {
		out[i] = fromAnswer(r)
	}
	n := int64(len(rows))
	if len(rows) == limit {
		if n, err = unsure(modelID, below).Count(ctx, s.ex); err != nil {
			return nil, 0, fmt.Errorf("store: review queue: %w", err)
		}
	}
	return out, n, nil
}

// CheckedAnswers returns up to limit of a model's kept answers that have
// feedback and the question by column, newest first: rows it can learn
// from.
func (s *Store) CheckedAnswers(ctx context.Context, modelID string, limit int) ([]Answer, error) {
	rows, err := answer.New().
		Where(answer.ModelID.Eq(modelID)).
		Where(answer.ShadowOf.Eq("")).
		Where(answer.FeedbackTime.IsNotNull()).
		Order(answer.CreateTime.Desc(), answer.ID.Desc()).
		Limit(int64(limit)).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: checked answers: %w", err)
	}
	var out []Answer
	for _, r := range rows {
		if a := fromAnswer(r); len(a.Fields) > 0 {
			out = append(out, a)
		}
	}
	return out, nil
}

// SetRetrainOnAlert sets whether a model is taught again on its own when
// it gets fewer answers right in use, or its questions change a lot.
func (s *Store) SetRetrainOnAlert(ctx context.Context, modelID string, on bool) (Model, error) {
	defer s.models.forget()
	u := model.MutateKey(modelID)
	u.SetRetrainOnAlert(on)
	if err := u.Update(ctx, s.ex); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return Model{}, ErrNotFound
		}
		return Model{}, fmt.Errorf("store: set retrain on alert: %w", err)
	}
	return s.Get(ctx, modelID)
}
