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

package runtime

import (
	"context"
	"fmt"
	"time"

	"github.com/gsoultan/mimir/io/mim"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/text/embed"
)

// EncoderKind returns what a Mimir Model file of a text encoder holds:
// "embedding" for an embedding model (BGE, E5, Nomic Embed), "reranker"
// for a re-ranker (a cross-encoder), or "" for anything else.
func EncoderKind(b []byte) string {
	m, err := mim.Parse(b)
	if err != nil {
		return ""
	}
	defer m.Close()
	md, err := m.Metadata()
	if err != nil || !embed.IsEncoder(md) {
		return ""
	}
	c, err := embed.ReadConfig(md)
	switch {
	case err != nil:
		return ""
	case c.Pooling == embed.Rank:
		return "reranker"
	}
	return "embedding"
}

// Purpose says what texts are embedded for, which picks the prompt an
// embedding model puts before them, such as E5's "query: " and
// "passage: ".
type Purpose int

const (
	AsIs     Purpose = iota // no prompt
	Query                   // a question searched with
	Document                // a passage searched for
)

// TextEncoder is a loaded embedding model or re-ranker.
type TextEncoder struct {
	m    *mim.Model
	e    *embed.Model
	turn one
}

// OpenTextEncoder loads a Mimir Model file of an embedding model or a
// re-ranker. It fails with ErrBadWeights for a file that is not one or
// that mimir cannot run.
func OpenTextEncoder(b []byte) (*TextEncoder, error) {
	m, md, err := open(b)
	if err != nil {
		return nil, err
	}
	e, err := embed.Load(m, md, tensor.DefaultDevice())
	if err != nil {
		m.Close()
		return nil, fmt.Errorf("%w: %v", ErrBadWeights, err)
	}
	return &TextEncoder{m: m, e: e, turn: make(one, 1)}, nil
}

// Close releases the model's file.
func (t *TextEncoder) Close() error { return t.m.Close() }

// Reranker reports whether the model scores pairs rather than embedding
// texts.
func (t *TextEncoder) Reranker() bool { return t.e.Reranker() }

// Embed returns a unit-length embedding of each text, for purpose, and
// how many tokens it read. Each text counts up to the model's context;
// the rest is left out.
func (t *TextEncoder) Embed(ctx context.Context, texts []string, purpose Purpose) ([][]float32, int, error) {
	if t.e.Reranker() {
		return nil, 0, fmt.Errorf("%w: a re-ranker scores passages rather than making embeddings", ErrBadInput)
	}
	if err := t.turn.take(ctx); err != nil {
		return nil, 0, err
	}
	defer t.turn.give()
	prompt := ""
	switch purpose {
	case Query:
		prompt = t.e.Config.QueryPrompt
	case Document:
		prompt = t.e.Config.DocumentPrompt
	}
	tokens := 0
	for _, s := range texts {
		tokens += min(t.e.Tokens(prompt+s), t.e.MaxTokens()-2)
	}
	vecs, err := t.e.Embed(ctx, texts, prompt)
	return vecs, tokens, err
}

// Rank returns how well each passage answers query, from 0 to 1, best
// highest.
func (t *TextEncoder) Rank(ctx context.Context, query string, passages []string) ([]float64, error) {
	if !t.e.Reranker() {
		return nil, fmt.Errorf("%w: only a re-ranker scores passages", ErrBadInput)
	}
	if err := t.turn.take(ctx); err != nil {
		return nil, err
	}
	defer t.turn.give()
	sc, err := t.e.Rank(ctx, query, passages)
	if err != nil {
		return nil, err
	}
	for i, s := range sc {
		sc[i] = embed.Sigmoid(s)
	}
	return sc, nil
}

// EmbedTexts returns embeddings of texts for purpose from version ver of
// the embedding model with id, loading it with load on first use, and
// how many tokens it read.
func (c *Cache) EmbedTexts(ctx context.Context, id, ver string, load Loader, texts []string, purpose Purpose) ([][]float32, int, error) {
	e, err := c.encoder(id, ver, load)
	if err != nil {
		return nil, 0, err
	}
	defer c.release(e)
	return e.text.Embed(ctx, texts, purpose)
}

// Rank scores passages against query, from 0 to 1, with version ver of
// the re-ranker with id, loading it with load on first use.
func (c *Cache) Rank(ctx context.Context, id, ver string, load Loader, query string, passages []string) ([]float64, error) {
	e, err := c.encoder(id, ver, load)
	if err != nil {
		return nil, err
	}
	defer c.release(e)
	return e.text.Rank(ctx, query, passages)
}

// encoder returns version ver of the embedding model or re-ranker with
// id, held for the caller, loading it on first use.
func (c *Cache) encoder(id, ver string, load Loader) (*entry, error) {
	e, err := c.get(id, ver, load, func(e *entry, w []byte) {
		start := time.Now()
		e.kind = "text"
		if e.text, e.err = OpenTextEncoder(w); e.err == nil {
			e.closer = e.text
		}
		if o := c.observerNow(); o != nil {
			o.ObserveLoad(e.kind, time.Since(start), e.err != nil)
		}
	})
	if err == nil && e.text == nil {
		c.release(e)
		return nil, fmt.Errorf("%w: not an embedding model or a re-ranker", ErrBadWeights)
	}
	return e, err
}
