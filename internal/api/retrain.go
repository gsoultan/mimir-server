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
	"errors"
	"fmt"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/store"
)

// retrainEvery is the least time between two passes a model's alerts
// start, so a change that lasts doesn't start one each hour.
const retrainEvery = 7 * 24 * time.Hour

// retrainActor names mimir in the audit log and on the runs it starts on
// its own.
const retrainActor = "mimir"

// SetRetrainOnAlert implements ModelService.SetRetrainOnAlert.
func (s *Service) SetRetrainOnAlert(ctx context.Context, req *connect.Request[mimirv1.SetRetrainOnAlertRequest]) (*connect.Response[mimirv1.SetRetrainOnAlertResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	on := req.Msg.GetOn()
	if on == m.RetrainOnAlert {
		return connect.NewResponse(&mimirv1.SetRetrainOnAlertResponse{Model: toProto(m)}), nil
	}
	if on {
		if why := s.retrainable(ctx, m); why != "" {
			return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
		}
	}
	m, err = s.store.SetRetrainOnAlert(ctx, m.ID, on)
	if errors.Is(err, store.ErrNotFound) {
		return nil, notFound(req.Msg.GetModelId())
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	p, _ := auth.From(ctx)
	how := "is no longer taught again on its own when an alert fires"
	if on {
		how = "is taught again on its own when an alert fires"
	}
	s.audit(ctx, p.Actor(), "model.update", m.Name, how)
	s.emit(ctx, "model.updated", modelEvent(m, p))
	return connect.NewResponse(&mimirv1.SetRetrainOnAlertResponse{Model: toProto(m)}), nil
}

// retrainable says why model m can't be taught again on its own, or ""
// when it can: it must read its examples from a database or storage, or
// have learned from an uploaded table its checked answers can join.
func (s *Service) retrainable(ctx context.Context, m store.Model) string {
	src, err := s.renewable(ctx, m)
	switch {
	case err == nil && src.data.Kind == store.DatasetTable:
		return ""
	case err == nil:
		return fmt.Sprintf("%s learned from %s, so only a newer file can teach it again. Upload one when it's ready.", m.Name, kindWord(src.data.Kind))
	case connect.CodeOf(err) == connect.CodeFailedPrecondition && src.data.FromQuery():
		return ""
	}
	var ce *connect.Error
	if errors.As(err, &ce) {
		return ce.Message()
	}
	return "This model can't be taught again on its own."
}

// retrainOnAlert teaches model m again on its own, when it is set to and
// hasn't been in the last week, after an alert about it: why says what
// the alert found, for the pass's note. It returns a sentence for the
// alert saying what it did, and the run it started, or "" and "" when the
// model isn't set to. A model reading a database or storage fetches its
// rows again; one taught from an uploaded table adds its checked answers
// to its examples. The pass goes live only if it does at least as well,
// as every pass that continues a model.
func (s *Service) retrainOnAlert(ctx context.Context, m store.Model, why string, now time.Time) (said, jobID string) {
	if !m.RetrainOnAlert {
		return "", ""
	}
	key := "auto_retrain:" + m.ID
	if last, _ := s.store.GetSetting(ctx, key); last != "" {
		if at, err := time.Parse(time.RFC3339, last); err == nil && now.Sub(at) < retrainEvery {
			return fmt.Sprintf("It was taught again on its own on %s, so it waits a week from then before it is again.", at.Format("2 January")), ""
		}
	}
	// It acts for the model's team, as an editor would.
	ctx = auth.WithPrincipal(ctx, auth.Principal{
		User:   store.User{Email: retrainActor, TeamID: m.TeamID},
		Access: store.Access{Role: store.Editor, AllModels: true},
	})
	src, err := s.renewable(ctx, m)
	switch {
	case connect.CodeOf(err) == connect.CodeFailedPrecondition && src.data.FromQuery():
		var res *mimirv1.TeachAgainResponse
		if res, err = s.teachAgain(ctx, &mimirv1.TeachAgainRequest{ModelId: m.ID}, why); err == nil {
			jobID = res.GetJobId()
			said = fmt.Sprintf("It is being taught again on its own, from its %d rows fetched just now. The new version goes live only if it does at least as well.", res.GetRows())
		}
	case err == nil && src.data.Kind == store.DatasetTable:
		var res *connect.Response[mimirv1.TeachCheckedAnswersResponse]
		if res, err = s.TeachCheckedAnswers(ctx, connect.NewRequest(&mimirv1.TeachCheckedAnswersRequest{ModelId: m.ID})); err == nil {
			jobID = res.Msg.GetJob().GetId()
			said = fmt.Sprintf("It is being taught again on its own, with %d checked answers added to its examples. The new version goes live only if it does at least as well.", res.Msg.GetAddedRows())
		}
	case err == nil:
		err = connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("It learned from %s, so only a newer file can teach it again.", kindWord(src.data.Kind)))
	}
	if err != nil {
		var ce *connect.Error
		msg := "it couldn't start"
		if errors.As(err, &ce) && ce.Code() != connect.CodeInternal && ce.Code() != connect.CodeUnknown {
			msg = ce.Message()
		}
		s.log.WarnContext(ctx, "retrain on alert", "model_id", m.ID, "error", err)
		return "It is set to be taught again on its own, but couldn't be: " + msg, ""
	}
	if err := s.store.SetSetting(ctx, key, now.UTC().Format(time.RFC3339)); err != nil {
		s.log.WarnContext(ctx, "retrain on alert: keep when", "model_id", m.ID, "error", err)
	}
	return said, jobID
}
