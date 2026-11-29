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

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// StartStudy queues a study of a finished run (see training.study), or
// returns the one already waiting or running.
func (s *Service) StartStudy(ctx context.Context, req *connect.Request[mimirv1.StartStudyRequest]) (*connect.Response[mimirv1.StartStudyResponse], error) {
	p, _ := auth.From(ctx)
	j, err := s.getJob(ctx, req.Msg.GetJobId())
	if err != nil {
		return nil, err
	}
	d, why := s.studyable(ctx, j)
	if why != "" {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
	}
	if st, err := s.store.LatestStudy(ctx, j.ID); err == nil && (st.Status == store.JobQueued || st.Status == store.JobRunning) {
		return connect.NewResponse(&mimirv1.StartStudyResponse{Study: jobProto(st, d.Name)}), nil
	} else if err != nil && !errors.Is(err, store.ErrNotFound) {
		return nil, s.internal(ctx, err)
	}
	if err := s.checkTrainingLimit(ctx, p); err != nil {
		if connect.CodeOf(err) == connect.CodeResourceExhausted {
			return nil, err
		}
		return nil, s.internal(ctx, err)
	}
	st, err := s.store.CreateJob(ctx, store.Job{Name: j.Name, Architecture: j.Architecture, DatasetID: d.ID, Settings: j.Settings, CreatedBy: p.Actor(), TeamID: p.Team(), RunOn: j.RunOn, StudyOf: j.ID})
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "training.study", j.Name, "whether more examples would help")
	if s.KickTraining != nil {
		s.KickTraining()
	}
	return connect.NewResponse(&mimirv1.StartStudyResponse{Study: jobProto(st, d.Name)}), nil
}

// GetStudy returns a run's newest study, and whether one can be made.
func (s *Service) GetStudy(ctx context.Context, req *connect.Request[mimirv1.GetStudyRequest]) (*connect.Response[mimirv1.GetStudyResponse], error) {
	j, err := s.getJob(ctx, req.Msg.GetJobId())
	if err != nil {
		return nil, err
	}
	d, why := s.studyable(ctx, j)
	out := &mimirv1.GetStudyResponse{CanStudy: why == "", WhyNot: why}
	if a, ok := arch.Lookup(j.Architecture); ok {
		out.Fits = int32(training.StudyFits(a))
	}
	st, err := s.store.LatestStudy(ctx, j.ID)
	switch {
	case err == nil:
		out.Study = jobProto(st, d.Name)
		out.Study.Report = reportProto(st.Report)
	case !errors.Is(err, store.ErrNotFound):
		return nil, s.internal(ctx, err)
	}
	return connect.NewResponse(out), nil
}

// studyable returns the dataset run j learned from, and why a study of it
// can't be made, in words; "" when it can.
func (s *Service) studyable(ctx context.Context, j store.Job) (store.Dataset, string) {
	if j.StudyOf != "" {
		return store.Dataset{}, "This is already a study of a run."
	}
	if j.Status != store.JobSucceeded {
		return store.Dataset{}, "Only a run that finished can be studied."
	}
	a, ok := arch.Lookup(j.Architecture)
	if !ok {
		return store.Dataset{}, "This model type isn't on the server any more."
	}
	d, err := s.store.GetDataset(ctx, j.DatasetID)
	if err != nil {
		return store.Dataset{}, "The examples this run learned from are gone."
	}
	if !training.Studyable(a, d.Kind) {
		return d, "This kind of model can't be taught on part of its examples."
	}
	if d.Kind == store.DatasetTable && d.Rows > 0 && d.Rows < training.StudyMinRows {
		return d, "Finding out needs at least 25 examples."
	}
	return d, ""
}
