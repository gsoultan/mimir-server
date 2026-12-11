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
	"strings"
	"unicode/utf8"

	"connectrpc.com/connect"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/store"
)

// Models made for search: embedding models, which a collection's passages
// and questions are embedded with, and re-rankers, which put the passages
// a search found in order of how well they answer the question.

// MaxRankPassages bounds how many passages one request has a re-ranker
// score.
const MaxRankPassages = 100

func answers(m store.Model, want arch.Output) bool {
	a, ok := arch.Lookup(m.Architecture)
	return ok && a.Answers() == want
}

// isEmbedding reports whether m is an embedding model.
func isEmbedding(m store.Model) bool { return answers(m, arch.Embeddings) }

// isReranker reports whether m is a re-ranker.
func isReranker(m store.Model) bool { return answers(m, arch.Relevance) }

// searchModel finds the model ref, an id or the name apps send, among
// those the caller may use that answer as want says.
func (s *Service) searchModel(ctx context.Context, ref string, want func(store.Model) bool, what string) (store.Model, error) {
	var m store.Model
	var err error
	if store.ValidID(ref) {
		m, err = s.getForAnswer(ctx, ref)
	} else {
		p, _ := auth.From(ctx)
		var all []store.Model
		if all, err = s.store.List(ctx, p.Team()); err != nil {
			return store.Model{}, s.internal(ctx, err)
		}
		var found []store.Model
		for _, c := range all {
			if want(c) && p.Access.Allows(c.ID) && APIName(c.Name) == ref {
				found = append(found, c)
			}
		}
		switch len(found) {
		case 0:
			return store.Model{}, connect.NewError(connect.CodeNotFound, errors.New("There's no model called "+ref+" that this key may use for this; it must be "+what+"."))
		case 1:
			m = found[0]
		default:
			return store.Model{}, invalid("Several models are called %s; send the model's id instead.", ref)
		}
	}
	if err != nil {
		return store.Model{}, err
	}
	if !want(m) {
		return store.Model{}, invalid("%s isn't %s.", m.Name, what)
	}
	if !s.Local {
		return store.Model{}, connect.NewError(connect.CodeUnavailable, errors.New("Models that search documents run on the console itself, and this server leaves running models to workers. Start it as standalone to use them."))
	}
	return m, nil
}

// EmbeddingModel returns the model ref, an id or the name apps send,
// when it makes embeddings: an embedding model, or a language model.
func (s *Service) EmbeddingModel(ctx context.Context, ref string) (store.Model, error) {
	return s.searchModel(ctx, ref, func(m store.Model) bool { return isEmbedding(m) || isLanguage(m) }, "an embedding model or a language model")
}

// RerankModel returns the re-ranker ref, an id or the name apps send.
func (s *Service) RerankModel(ctx context.Context, ref string) (store.Model, error) {
	return s.searchModel(ctx, ref, isReranker, "a search re-ranker")
}

// Rank has re-ranker m score how likely each passage answers query, from
// 0 to 1.
func (s *Service) Rank(ctx context.Context, m store.Model, query string, passages []string) ([]float64, error) {
	switch {
	case strings.TrimSpace(query) == "" || !utf8.ValidString(query) || len(query) > maxPrompt:
		return nil, invalid("Write the question, up to %d KB.", maxPrompt>>10)
	case len(passages) == 0:
		return nil, invalid("Send at least one passage to score.")
	case len(passages) > MaxRankPassages:
		return nil, invalid("Send at most %d passages at once.", MaxRankPassages)
	}
	n := 0
	for _, p := range passages {
		if !utf8.ValidString(p) {
			return nil, invalid("Passages must be valid text.")
		}
		n += len(p)
	}
	if n > maxPrompt*4 {
		return nil, invalid("The passages can be at most %d KB together.", maxPrompt*4>>10)
	}
	if p, ok := auth.From(ctx); ok {
		if err := s.admit(ctx, p); err != nil {
			return nil, err
		}
	}
	sc, err := s.cache.Rank(ctx, m.ID, m.WeightsVersion(), s.weightsOf(m), query, passages)
	if err != nil {
		return nil, s.mediaError(ctx, err)
	}
	return sc, nil
}

// SearchModels lists the embedding models and re-rankers the caller may
// use.
func (s *Service) SearchModels(ctx context.Context) ([]store.Model, error) {
	p, _ := auth.From(ctx)
	all, err := s.store.List(ctx, p.Team())
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	var out []store.Model
	for _, m := range all {
		if (isEmbedding(m) || isReranker(m)) && p.Access.Allows(m.ID) {
			out = append(out, m)
		}
	}
	return out, nil
}
