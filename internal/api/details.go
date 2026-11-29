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
	"strings"
	"time"
	"unicode/utf8"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// maxDetailText is the longest text a details model is asked about, in
// bytes; it reads the first 4,000 characters of it.
const maxDetailText = 64 << 10

// pullDetails answers a question to model m, which pulls details out of
// text: the extractor is all in the model's file, so it runs here, on
// the text itself, rather than on a worker. A version on trial isn't
// asked: details models can't be tried on part of their questions.
func (s *Service) pullDetails(ctx context.Context, m store.Model, msg *mimirv1.PredictRequest) (*connect.Response[mimirv1.PredictResponse], error) {
	start := time.Now()
	d, err := s.puller(ctx, m)
	if err != nil {
		return nil, err
	}
	text, ok := msg.GetFields()[d.Text]
	switch {
	case !ok || strings.TrimSpace(text) == "":
		return nil, invalid("Send the text to pull details out of in the %s field.", d.Text)
	case len(text) > maxDetailText:
		return nil, invalid("The text is %d KB; send at most %d KB.", len(text)>>10, maxDetailText>>10)
	case !utf8.ValidString(text):
		return nil, invalid("The text isn't valid UTF-8.")
	}
	if p, ok := auth.From(ctx); ok {
		if err := s.admit(ctx, p); err != nil {
			return nil, err
		}
	}
	res := &mimirv1.PredictResponse{}
	for _, got := range d.Pull(text) {
		res.Details = append(res.Details, &mimirv1.Detail{Label: got.Label, Text: got.Text, Start: int32(got.Start), End: int32(got.End), Probability: float32(got.Chance)})
	}
	res.DurationMicros = time.Since(start).Microseconds()
	if first := res.Details[0]; first.Text != "" {
		res.PredictionId = s.keepAnswer(store.Answer{ModelID: m.ID, VersionID: m.VersionID, Time: time.Now(), Fields: keptFields(msg.GetFields()), Label: first.Text, Confidence: float64(first.Probability)})
	}
	return connect.NewResponse(res), nil
}

// puller returns model m's extractor, read from its weights once for each
// version of them.
func (s *Service) puller(ctx context.Context, m store.Model) (*arch.DetailsShape, error) {
	key := m.ID + "@" + m.WeightsVersion()
	if d, ok := s.pullers.Load(key); ok {
		return d.(*arch.DetailsShape), nil
	}
	w, err := s.store.Weights(m.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	d, err := runtime.OpenDetails(w)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.forgetPuller(m.ID) // earlier versions'
	s.pullers.Store(key, d)
	return d, nil
}

// forgetPuller lets go of model id's extractors.
func (s *Service) forgetPuller(id string) {
	s.pullers.Range(func(k, _ any) bool {
		if strings.HasPrefix(k.(string), id+"@") {
			s.pullers.Delete(k)
		}
		return true
	})
}
