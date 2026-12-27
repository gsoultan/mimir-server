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
	"strings"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/s3source"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// TeachAgain implements ModelService.TeachAgain: a model that reads its
// examples from a database or from storage fetches them again now and
// queues a pass that continues from it, as its keep-learning schedule
// would. A changed query or storage path is read into a dataset of its
// own, which later passes read too; fresh has the pass learn from
// scratch. A model taught from an uploaded file is pointed to a newer file.
func (s *Service) TeachAgain(ctx context.Context, req *connect.Request[mimirv1.TeachAgainRequest]) (*connect.Response[mimirv1.TeachAgainResponse], error) {
	res, err := s.teachAgain(ctx, req.Msg, "")
	if err != nil {
		return nil, err
	}
	return connect.NewResponse(res), nil
}

// teachAgain is TeachAgain; why, when set, says what had the model taught
// again, for the pass's note, in place of a person asking.
func (s *Service) teachAgain(ctx context.Context, req *mimirv1.TeachAgainRequest, why string) (*mimirv1.TeachAgainResponse, error) {
	p, _ := auth.From(ctx)
	m, err := s.get(ctx, req.GetModelId())
	if err != nil {
		return nil, err
	}
	src, err := s.renewable(ctx, m)
	if err == nil {
		return nil, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("%s learned from a file you uploaded. Upload a newer file to teach it again.", m.Name))
	}
	if connect.CodeOf(err) != connect.CodeFailedPrecondition || !src.data.FromQuery() {
		return nil, err
	}
	if err := s.checkTrainingLimit(ctx, p); err != nil {
		if connect.CodeOf(err) == connect.CodeResourceExhausted {
			return nil, err
		}
		return nil, s.internal(ctx, err)
	}
	mu := renewLock(m.ID)
	mu.Lock()
	defer mu.Unlock()

	passes, err := s.store.PassesOf(ctx, m.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	for _, j := range passes {
		if j.Status == store.JobQueued || j.Status == store.JobRunning {
			return nil, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("%s is learning already. Wait for that pass to finish, then teach it again if you need to.", m.Name))
		}
	}

	query := strings.TrimSpace(req.GetQuery())
	changed := query != "" && query != src.data.Query
	if changed && !p.Can(auth.DatabaseQuery) {
		return nil, connect.NewError(connect.CodePermissionDenied, errors.New("Only admins can change where a model's rows come from."))
	}
	var d store.Dataset
	if changed {
		// The rows the model learned from stay as they were, for the
		// versions taught from them; the new ones are a dataset of their
		// own, and the passes from now on read it.
		d, err = training.Requery(ctx, s.store, src.data, query, copyName(m.Name))
	} else {
		d, err = training.Refresh(ctx, s.store, src.data)
	}
	if err != nil {
		return nil, s.refreshError(ctx, err)
	}
	parent := src.job.ParentID
	if parent == "" {
		parent = src.job.ID
	}
	next := store.Job{
		Name: m.Name, Description: src.job.Description, Architecture: m.Architecture, DatasetID: d.ID,
		Settings: src.job.Settings, CreatedBy: p.Actor(), TeamID: m.TeamID, RunOn: src.job.RunOn,
		ParentID: parent, BaseModelID: m.ID, TrainedRows: d.Rows, Fresh: req.GetFresh(),
		Note: "Taught again by hand, from the rows fetched just now.",
	}
	if why != "" {
		next.Note = "Taught again on its own, from the rows fetched just now: " + why
	}
	if changed {
		next.Note = "Taught again by hand, from a changed query."
		if d.Driver == s3source.Driver {
			next.Note = "Taught again by hand, from a changed path in storage."
		}
	}
	// A keep-learning schedule moves to this pass, as a scheduled pass
	// takes it, so new rows are counted from here and the next pass
	// comes one interval after this one.
	var sched store.Job
	for _, j := range append([]store.Job{src.job, src.root}, passes...) {
		if j.RepeatSeconds > 0 {
			sched = j
			break
		}
	}
	var j store.Job
	if sched.ID != "" {
		next.RepeatSeconds, next.MinNewRows = sched.RepeatSeconds, sched.MinNewRows
		j, err = s.store.HandOver(ctx, sched, next)
	} else {
		j, err = s.store.CreateJob(ctx, next)
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	detail := fmt.Sprintf("%d rows", d.Rows)
	if changed {
		detail += ", changed where they come from"
	}
	if next.Fresh {
		detail += ", from scratch"
	}
	s.audit(ctx, p.Actor(), "model.teach_again", m.Name, detail)
	s.emitIn(ctx, m.TeamID, "training.queued", jobEvent(j, d.Name))
	if s.KickTraining != nil {
		s.KickTraining()
	}
	return &mimirv1.TeachAgainResponse{JobId: j.ID, Rows: d.Rows}, nil
}
