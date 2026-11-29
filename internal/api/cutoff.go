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
	"slices"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// cutoffFor is the cut-off model m answers by with labels, the labels of
// the weights answering: its saved one when m is a yes/no model and the
// saved label is still one of the two, else off, so it says whichever
// is likelier. A version with other labels put live leaves a saved
// cut-off asleep rather than wrong.
func cutoffFor(m store.Model, a arch.Architecture, labels []string) runtime.Cutoff {
	c := runtime.Cutoff(m.Cutoff)
	if a.Answers() != arch.Class || !c.Fits(labels) {
		return runtime.Cutoff{}
	}
	return c
}

// cutoffable says why model m can't answer by a cut-off, or "" when it
// can: only a model that picks one of exactly two answers can.
func cutoffable(m store.Model, a arch.Architecture, labels []string) string {
	switch {
	case a.Answers() != arch.Class:
		return "Only a model that picks one of two answers, such as yes or no, can answer by a cut-off."
	case len(labels) != 2:
		return fmt.Sprintf("%s picks one of %d answers; a cut-off needs exactly two, such as yes or no.", m.Name, len(labels))
	}
	return ""
}

func (s *Service) SetModelCutoff(ctx context.Context, req *connect.Request[mimirv1.SetModelCutoffRequest]) (*connect.Response[mimirv1.SetModelCutoffResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	percent, label := int(req.Msg.GetPercent()), req.Msg.GetLabel()
	if percent < 0 || percent > 99 {
		return nil, invalid("Send a percent from 1 to 99, or 0 to have it say whichever answer is likelier.")
	}
	c := store.Cutoff{Label: label, Percent: percent}
	if percent > 0 {
		a, ok := arch.Lookup(m.Architecture)
		if !ok {
			return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("This model's type isn't known to this server."))
		}
		labels := arch.Resolve(a, arch.Spec{InputShape: m.InputShape, Labels: m.Labels}).Labels
		if why := cutoffable(m, a, labels); why != "" {
			return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
		}
		if !slices.Contains(labels, label) {
			return nil, invalid("%s answers %s or %s; say which one the cut-off is for.", m.Name, labels[0], labels[1])
		}
	} else {
		c = store.Cutoff{}
	}
	if c == m.Cutoff {
		return connect.NewResponse(&mimirv1.SetModelCutoffResponse{Model: toProto(m)}), nil
	}
	m, err = s.store.SetCutoff(ctx, m.ID, c)
	if errors.Is(err, store.ErrNotFound) {
		return nil, notFound(req.Msg.GetModelId())
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	p, _ := auth.From(ctx)
	how := "says whichever answer is likelier"
	if c.Percent > 0 {
		how = fmt.Sprintf("says %s from a %d%% chance", c.Label, c.Percent)
	}
	s.audit(ctx, p.Actor(), "model.update", m.Name, how)
	s.emit(ctx, "model.updated", modelEvent(m, p))
	return connect.NewResponse(&mimirv1.SetModelCutoffResponse{Model: toProto(m)}), nil
}
