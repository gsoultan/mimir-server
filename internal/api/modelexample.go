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
	"math/rand/v2"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// GetModelExample picks a random row of the examples a table model
// learned from. A model whose examples can't be read answers with no
// fields, not an error: the page then makes an example up itself.
func (s *Service) GetModelExample(ctx context.Context, req *connect.Request[mimirv1.GetModelExampleRequest]) (*connect.Response[mimirv1.GetModelExampleResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	res := &mimirv1.GetModelExampleResponse{}
	d, ok, err := s.examplesOf(ctx, m)
	if err != nil {
		return nil, err
	}
	if !ok {
		return connect.NewResponse(res), nil
	}
	b, err := s.store.ReadDataset(d.ID)
	if errors.Is(err, store.ErrNotFound) {
		return connect.NewResponse(res), nil
	}
	if err == nil && d.Kind == store.DatasetPhotoTable {
		var arc *training.Archive
		if arc, err = training.OpenArchive(b); err == nil {
			_, b, err = arc.Table()
		}
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	header, row := training.RandomRow(b, d.Target, rand.IntN)
	if row == nil {
		return connect.NewResponse(res), nil
	}
	reads := map[string]bool{}
	for _, c := range m.Columns {
		if c.Kind != schema.Photo {
			reads[c.Name] = true
		}
	}
	if len(m.Columns) == 0 {
		for _, f := range m.Features {
			reads[f] = true
		}
	}
	res.Fields = map[string]string{}
	for i, name := range header {
		if i >= len(row) {
			break
		}
		switch {
		case name == d.Target:
			res.Answer = row[i]
		case reads[name]:
			res.Fields[name] = row[i]
		}
	}
	return connect.NewResponse(res), nil
}

// examplesOf finds the table a model learned from: the newest file of
// its examples, else the dataset of the run that taught it. ok is false
// when it has none to read: the model was uploaded, or the run or the
// examples were deleted.
func (s *Service) examplesOf(ctx context.Context, m store.Model) (store.Dataset, bool, error) {
	if m.JobID == "" {
		return store.Dataset{}, false, nil
	}
	j, err := s.store.GetJob(ctx, m.JobID)
	if errors.Is(err, store.ErrNotFound) {
		return store.Dataset{}, false, nil
	}
	if err != nil {
		return store.Dataset{}, false, s.internal(ctx, err)
	}
	ids := []string{j.DatasetID}
	if files, err := s.store.ExampleFiles(ctx, m.ID, 1); err == nil && len(files) > 0 && files[0].DatasetID != j.DatasetID {
		ids = append([]string{files[0].DatasetID}, ids...)
	}
	for _, id := range ids {
		if id == "" {
			continue
		}
		d, err := s.store.GetDataset(ctx, id)
		if errors.Is(err, store.ErrNotFound) {
			continue
		}
		if err != nil {
			return store.Dataset{}, false, s.internal(ctx, err)
		}
		// Another team's dataset reads as missing, as it does everywhere.
		if d.TeamID != m.TeamID {
			continue
		}
		if d.Kind == store.DatasetTable || d.Kind == store.DatasetPhotoTable {
			return d, true, nil
		}
		return store.Dataset{}, false, nil
	}
	return store.Dataset{}, false, nil
}
