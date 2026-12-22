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

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/store"
)

func (s *Service) ListModelVersions(ctx context.Context, req *connect.Request[mimirv1.ListModelVersionsRequest]) (*connect.Response[mimirv1.ListModelVersionsResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	vs, err := s.store.ListVersions(ctx, m.ID)
	if errors.Is(err, store.ErrNotFound) {
		return nil, notFound(m.ID)
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	out := make([]*mimirv1.ModelVersion, len(vs))
	for i, v := range vs {
		out[i] = versionProto(v)
	}
	return connect.NewResponse(&mimirv1.ListModelVersionsResponse{Versions: out}), nil
}

func (s *Service) UseModelVersion(ctx context.Context, req *connect.Request[mimirv1.UseModelVersionRequest]) (*connect.Response[mimirv1.UseModelVersionResponse], error) {
	old, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	vid := req.Msg.GetVersionId()
	if !store.ValidID(vid) {
		return nil, versionNotFound(vid)
	}
	v, err := s.store.GetVersion(ctx, old.ID, vid)
	if errors.Is(err, store.ErrVersionNotFound) {
		return nil, versionNotFound(vid)
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	if v.ID == old.VersionID {
		return connect.NewResponse(&mimirv1.UseModelVersionResponse{Model: toProto(old)}), nil
	}
	m, err := s.store.UseVersion(ctx, old.ID, v.ID)
	if errors.Is(err, store.ErrNotFound) {
		return nil, notFound(old.ID)
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	if old.Trial.On() {
		s.forgetTrial(old.ID) // putting a version live ended the trial
	}
	// Workers and the cache load weights by version, so the next question
	// gets these; warming them now spares it the wait.
	s.WarmModel(m.ID)
	p, _ := auth.From(ctx)
	s.audit(ctx, p.Actor(), "model.version", m.Name, fmt.Sprintf("now answers with version %d", v.Number))
	ev := modelEvent(m, p)
	ev["version"] = map[string]any{"id": v.ID, "number": v.Number}
	s.emit(ctx, "model.updated", ev)
	s.log.InfoContext(ctx, "model version put live", "model_id", m.ID, "version", v.Number)
	return connect.NewResponse(&mimirv1.UseModelVersionResponse{Model: toProto(m)}), nil
}

// DeleteModelVersion deletes a version the model doesn't answer with,
// such as one taught from wrong examples.
func (s *Service) DeleteModelVersion(ctx context.Context, req *connect.Request[mimirv1.DeleteModelVersionRequest]) (*connect.Response[mimirv1.DeleteModelVersionResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	vid := req.Msg.GetVersionId()
	if !store.ValidID(vid) {
		return nil, versionNotFound(vid)
	}
	v, err := s.store.DeleteVersion(ctx, m.ID, vid)
	switch {
	case errors.Is(err, store.ErrVersionNotFound):
		return nil, versionNotFound(vid)
	case errors.Is(err, store.ErrNotFound):
		return nil, notFound(m.ID)
	case errors.Is(err, store.ErrVersionInUse):
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("The model answers with this version now, or is trying it on part of its questions. Put another version live, or stop the trial, before deleting it."))
	case err != nil:
		return nil, s.internal(ctx, err)
	}
	p, _ := auth.From(ctx)
	s.audit(ctx, p.Actor(), "model.version_delete", m.Name, fmt.Sprintf("deleted version %d", v.Number))
	s.log.InfoContext(ctx, "model version deleted", "model_id", m.ID, "version", v.Number)
	return connect.NewResponse(&mimirv1.DeleteModelVersionResponse{}), nil
}

func versionNotFound(id string) error {
	return connect.NewError(connect.CodeNotFound, fmt.Errorf("No version with id %q.", id))
}

func versionProto(v store.Version) *mimirv1.ModelVersion {
	return &mimirv1.ModelVersion{
		Id:         v.ID,
		Number:     int32(v.Number),
		Source:     mimirv1.ModelVersionSource(v.Source),
		CreateTime: timestamppb.New(v.Created),
		SizeBytes:  v.SizeBytes,
		Sha256:     v.SHA256,
		Accuracy:   v.Accuracy,
		JobId:      v.JobID,
		Note:       v.Note,
		Live:       v.Live,
	}
}
