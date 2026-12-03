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
	"errors"
	"fmt"
	"net/http"
	"os"

	"connectrpc.com/connect"

	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/device"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/standalone"
	"github.com/gsoultan/mimir-server/internal/store"
)

// StandalonePath downloads a model packed to run on its own, with
// cmd/mimir-one, as a zip; ?for= names a standalone.Target.
const StandalonePath = "/api/models/{id}/standalone"

// OneDirEnv names a folder holding builds of mimir-one to pack, besides
// the server program's own folder.
const OneDirEnv = "MIMIR_ONE_DIR"

// standaloneRefusal says why model m can't run on its own, or "" if it
// can: mimir-one answers as a browser does, without the size limit.
func standaloneRefusal(m store.Model) string {
	a, ok := arch.Lookup(m.Architecture)
	switch {
	case !ok:
		return fmt.Sprintf("This model's type (%s) isn't available on this server anymore.", m.Architecture)
	case a.Answers() == arch.Written || a.Answers() == arch.Transcript || a.Answers() == arch.Matches:
		return "Language, speech and photo-search models run on the server only for now."
	case a.Answers() == arch.Outline:
		return "Models that outline things in photos run on the server only for now."
	case a.Answers() == arch.Details:
		return "Models that pull details out of text run on the server only for now."
	case a.OnConsole():
		return a.Title + " models run on the server only for now."
	case a.Custom:
		return "Models in your own code run on the workers that have it, not on their own."
	}
	return ""
}

// deviceModel is model m as device.Runner reads it.
func deviceModel(m store.Model) device.Model {
	p := toProto(m)
	out := device.Model{ID: m.ID, Version: p.GetVersion(), Architecture: m.Architecture, Labels: p.GetLabels(), Features: m.Features, Columns: m.Columns}
	for _, d := range p.GetInputShape() {
		out.InputShape = append(out.InputShape, int(d))
	}
	if c := p.GetCutoff(); c != nil {
		out.Cutoff = &device.Cutoff{Label: c.GetLabel(), Percent: int(c.GetPercent())}
	}
	if out.Columns == nil {
		out.Columns = []schema.Column{}
	}
	return out
}

// StandaloneHandler serves StandalonePath to people who may change models.
func (s *Service) StandaloneHandler() http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		ctx, err := auth.Check(r.Context(), s.store, s.MustEnroll, mimirv1connect.ModelServiceUpdateModelProcedure, r.Header, r.RemoteAddr)
		if err != nil {
			uploadError(w, err)
			return
		}
		t, ok := standalone.TargetByID(r.URL.Query().Get("for"))
		if !ok {
			uploadError(w, invalid("Pick where it will run: docker, linux-amd64, linux-arm64, windows-amd64, darwin-arm64 or darwin-amd64."))
			return
		}
		m, err := s.get(ctx, r.PathValue("id"))
		if err != nil {
			uploadError(w, err)
			return
		}
		if why := standaloneRefusal(m); why != "" {
			uploadError(w, connect.NewError(connect.CodeFailedPrecondition, errors.New(why)))
			return
		}
		weights, err := s.store.Weights(m.ID)
		if err != nil {
			uploadError(w, s.internal(ctx, err))
			return
		}
		p := standalone.Pack{
			Info:    standalone.Info{Name: m.Name, Description: m.Description, Model: deviceModel(m)},
			Weights: weights,
			Target:  t,
			Program: standalone.FindProgram(t, os.Getenv(OneDirEnv)),
			Version: s.Version,
		}
		w.Header().Set("Content-Type", "application/zip")
		w.Header().Set("Content-Disposition", `attachment; filename="`+p.Folder()+"-"+t.ID+`.zip"`)
		w.Header().Set("Cache-Control", "no-store")
		if err := standalone.Write(w, p); err != nil {
			s.log.ErrorContext(ctx, "packing a model to run on its own", "model", m.ID, "error", err)
		}
	})
}
