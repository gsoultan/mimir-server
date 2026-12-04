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
	"bytes"
	"context"
	"encoding/csv"
	"errors"
	"fmt"
	"strconv"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// The review queue.
const (
	// reviewList is the most waiting answers listed at once.
	reviewList = 50
	// checkedRows is the most checked answers added to the examples at
	// once, newest first.
	checkedRows = 5000
)

// reviewable says why model m's answers can't wait for review, or ""
// when they can: it picks a label, and so says how sure it is.
func reviewable(m store.Model) string {
	a, ok := arch.Lookup(m.Architecture)
	switch {
	case !ok:
		return "This model's type isn't known to this server."
	case a.Answers() != arch.Class && a.Answers() != arch.Ranked:
		return fmt.Sprintf("%s doesn't pick a label, so it doesn't say how sure it is, and none of its answers can be sent for review.", m.Name)
	}
	return ""
}

// SetReviewBelow implements ModelService.SetReviewBelow.
func (s *Service) SetReviewBelow(ctx context.Context, req *connect.Request[mimirv1.SetReviewBelowRequest]) (*connect.Response[mimirv1.SetReviewBelowResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	percent := int(req.Msg.GetPercent())
	if percent < 0 || percent > 99 {
		return nil, invalid("Send a percent from 1 to 99, or 0 to send no answers for review.")
	}
	if why := reviewable(m); why != "" && percent > 0 {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
	}
	if percent == m.ReviewBelow {
		return connect.NewResponse(&mimirv1.SetReviewBelowResponse{Model: toProto(m)}), nil
	}
	m, err = s.store.SetReviewBelow(ctx, m.ID, percent)
	if errors.Is(err, store.ErrNotFound) {
		return nil, notFound(req.Msg.GetModelId())
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	p, _ := auth.From(ctx)
	how := "sends no answers for review"
	if percent > 0 {
		how = fmt.Sprintf("sends answers under %d%% sure for review", percent)
	}
	s.audit(ctx, p.Actor(), "model.update", m.Name, how)
	s.emit(ctx, "model.updated", modelEvent(m, p))
	return connect.NewResponse(&mimirv1.SetReviewBelowResponse{Model: toProto(m)}), nil
}

// ListReviews implements ModelService.ListReviews.
func (s *Service) ListReviews(ctx context.Context, req *connect.Request[mimirv1.ListReviewsRequest]) (*connect.Response[mimirv1.ListReviewsResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	// Answers still on their way to the database would be missed.
	if err := s.FlushAnswers(ctx); err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.ListReviewsResponse{}
	if m.ReviewBelow > 0 {
		as, n, err := s.store.ReviewQueue(ctx, m.ID, float64(m.ReviewBelow)/100, reviewList)
		if err != nil {
			return nil, s.internal(ctx, err)
		}
		res.Waiting = n
		for _, a := range as {
			res.Answers = append(res.Answers, &mimirv1.ReviewAnswer{Id: a.ID, Time: timestamppb.New(a.Time), Label: a.Label, Confidence: a.Confidence, Fields: a.Fields})
		}
	}
	checked, err := s.store.CheckedAnswers(ctx, m.ID, checkedRows)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	res.Checked = int64(len(checked))
	return connect.NewResponse(res), nil
}

// TeachCheckedAnswers implements DatasetService.TeachCheckedAnswers.
func (s *Service) TeachCheckedAnswers(ctx context.Context, req *connect.Request[mimirv1.TeachCheckedAnswersRequest]) (*connect.Response[mimirv1.TeachCheckedAnswersResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	src, err := s.renewable(ctx, m)
	if err != nil {
		if connect.CodeOf(err) == connect.CodeFailedPrecondition && src.data.FromQuery() {
			return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("This model reads its examples from a database, so checked answers can't be added to them here. Add the right answers to that database and it learns them on its next pass."))
		}
		return nil, err
	}
	if src.data.Kind != store.DatasetTable {
		return nil, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("%s learned from %s, not from rows of a table, so checked answers can't be added to its examples.", m.Name, kindWord(src.data.Kind)))
	}
	old, err := s.store.DatasetFile(src.data)
	if err != nil {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("The examples this model learned from can't be read."))
	}
	cols, _ := header(old)
	if len(cols) == 0 {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("The examples this model learned from can't be read."))
	}
	answers, err := s.store.CheckedAnswers(ctx, m.ID, checkedRows)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	if len(answers) == 0 {
		return nil, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("None of %s's answers from the last 30 days has been checked yet. Confirm or correct some in its review queue, or have your app send the right answers.", m.Name))
	}
	// The examples with the checked answers after them: a few rows alone
	// are too few to read as a table, and the rows already in the
	// examples are added once.
	merged, added, _, err := training.AddRows(old, checkedRowsCSV(cols, src.data.Target, answers))
	if err != nil {
		return nil, badTable(err)
	}
	if added == 0 {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("Every checked answer is already in its examples, so there's nothing new to learn yet."))
	}
	r, err := s.renew(ctx, &mimirv1.RenewExamplesRequest{ModelId: m.ID, File: merged, FileName: "checked answers.csv", Use: mimirv1.FileUse_FILE_USE_ADD})
	if err != nil {
		return nil, err
	}
	out := &mimirv1.TeachCheckedAnswersResponse{Job: r.GetJob(), Answers: int64(len(answers)), AfterRunning: r.GetAfterRunning(), OwnCopy: r.GetOwnCopy()}
	out.AddedRows = r.GetJob().GetFile().GetAddedRows()
	return connect.NewResponse(out), nil
}

// checkedRowsCSV writes checked answers as rows with the examples'
// columns cols: each question's cells, and the right answer in target.
func checkedRowsCSV(cols []string, target string, answers []store.Answer) []byte {
	var b bytes.Buffer
	w := csv.NewWriter(&b)
	w.Write(cols)
	row := make([]string, len(cols))
	for _, a := range answers {
		for i, c := range cols {
			switch {
			case c != target:
				row[i] = a.Fields[c]
			case a.Number:
				row[i] = strconv.FormatFloat(a.TruthValue, 'g', -1, 64)
			default:
				row[i] = a.TruthLabel
			}
		}
		w.Write(row)
	}
	w.Flush()
	return b.Bytes()
}
