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
	"fmt"
	"sync"
	"sync/atomic"
	"time"

	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir/tensor"
)

// A language model answers faster with a helper: a much smaller language
// model of the same team that writes with the same tokens, such as Qwen
// 2.5 0.5B for Qwen 2.5 7B. The helper guesses the next few tokens and the
// model checks them all in one run, so each run can write several tokens.
// The answers are the same as without it.
//
// Checking several tokens costs a GPU about as much as one, so there
// helpers are used by default. On processors it costs about as much as
// writing them one at a time, and a helper made a 1.5B model slower
// (19.5 tokens a second alone, 15.3 with Qwen 2.5 0.5B), so there they
// are used only when the server is told to.

// HelperModels says when language models use a helper.
type HelperModels string

const (
	HelpersAuto HelperModels = "auto" // on a GPU
	HelpersOn   HelperModels = "on"
	HelpersOff  HelperModels = "off"
)

var helperModels atomic.Value // HelperModels

// SetHelperModels sets when language models use a helper, from the
// server's flags.
func SetHelperModels(h HelperModels) error {
	switch h {
	case HelpersAuto, HelpersOn, HelpersOff:
		helperModels.Store(h)
		return nil
	}
	return fmt.Errorf("helper models are auto, on or off, not %q", h)
}

func helpersOn() bool {
	h, _ := helperModels.Load().(HelperModels)
	switch h {
	case HelpersOn:
		return true
	case HelpersOff:
		return false
	}
	return tensor.DefaultDevice().Name() != "cpu"
}

// helperSize is how many times smaller than the model a helper must be,
// for its guesses to cost little beside the model's runs.
const helperSize = 4

// helperTTL is how long the choice of a model's helper is kept before it
// is made again, so new models are found.
const helperTTL = time.Minute

type helperChoice struct {
	m    *store.Model
	when time.Time
}

var helperChoices sync.Map // model id → helperChoice

// helperFor returns the helper for model m to answer with, or nil: the
// largest language model of its team that isn't a fine-tune and is at
// least helperSize times smaller. The cache checks it writes with the
// same tokens before using it.
func (s *Service) helperFor(ctx context.Context, m store.Model) *runtime.Helper {
	if !helpersOn() || m.FineTune() || m.SizeBytes <= 0 {
		return nil
	}
	var h *store.Model
	if c, ok := helperChoices.Load(m.ID); ok && time.Since(c.(helperChoice).when) < helperTTL {
		h = c.(helperChoice).m
	} else {
		models, err := s.store.List(ctx, m.TeamID)
		if err != nil {
			return nil
		}
		for i := range models {
			o := &models[i]
			if o.ID == m.ID || o.FineTune() || !isLanguage(*o) || o.SizeBytes <= 0 || o.SizeBytes*helperSize > m.SizeBytes {
				continue
			}
			if h == nil || o.SizeBytes > h.SizeBytes {
				h = o
			}
		}
		helperChoices.Store(m.ID, helperChoice{m: h, when: time.Now()})
	}
	if h == nil {
		return nil
	}
	id := h.ID
	return &runtime.Helper{
		ID: id, Version: h.WeightsVersion(),
		Files: runtime.LanguageFiles{Model: func() (runtime.Weights, error) { return s.store.OpenWeights(id) }},
	}
}
