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

package arch

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"math/rand/v2"
	"slices"
	"strings"

	"github.com/gsoultan/mimir/io/mim"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/text"
	"github.com/gsoultan/mimir/text/embed"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// Limits on teaching a search model from scratch, which keep a run to a
// size the console can hold.
const (
	maxSearchExamples = 50_000
	maxHeldSearch     = 500 // examples kept aside to score on
	maxScoredPassages = 2_000
)

// searchExamples reads a table as question and passage pairs: the answer
// column holds the passages and the first text column beside it the
// questions. A table with no questions makes them from the passages, a
// run of each one's own words standing for the question it answers.
func searchExamples(c Cells) ([]embed.Example, bool, error) {
	p := slices.Index(c.Header, c.Target)
	if p < 0 {
		return nil, false, fmt.Errorf("pick the column of passages, like answers or articles")
	}
	q := -1
	for j, h := range c.Header {
		if j != p && c.Kinds[h] == schema.Text {
			q = j
			break
		}
	}
	var out []embed.Example
	seen := map[[2]string]bool{}
	if q < 0 {
		var passages []string
		for _, r := range c.Rows {
			if p < len(r) && strings.TrimSpace(r[p]) != "" {
				passages = append(passages, r[p])
			}
		}
		out = embed.SelfExamples(passages, 42)
	} else {
		for _, r := range c.Rows {
			if p >= len(r) || q >= len(r) {
				continue
			}
			e := embed.Example{Query: strings.TrimSpace(r[q]), Passage: strings.TrimSpace(r[p])}
			if e.Query == "" || e.Passage == "" || seen[[2]string{e.Query, e.Passage}] {
				continue
			}
			seen[[2]string{e.Query, e.Passage}] = true
			out = append(out, e)
		}
	}
	if len(out) < embed.MinExamples {
		if q < 0 {
			return nil, false, fmt.Errorf("it found %d passages of 8 words or more to learn from, and needs at least %d; a column of questions beside them helps most", len(out), embed.MinExamples)
		}
		return nil, true, fmt.Errorf("it found %d questions with a passage to learn from, and needs at least %d", len(out), embed.MinExamples)
	}
	if len(out) > maxSearchExamples {
		out = out[:maxSearchExamples]
	}
	return out, q >= 0, nil
}

// teachSearch returns a Teach that builds a document search model, or a
// re-ranker, from scratch from a table's text.
func teachSearch(rerank bool) func(ctx context.Context, c Cells, progress func(done, total int)) (Taught, error) {
	return func(ctx context.Context, c Cells, progress func(done, total int)) (Taught, error) {
		ex, _, err := searchExamples(c)
		if err != nil {
			return Taught{}, err
		}
		r := rand.New(rand.NewPCG(42, 0))
		r.Shuffle(len(ex), func(i, j int) { ex[i], ex[j] = ex[j], ex[i] })
		held := 0
		if len(ex) >= 40 {
			held = min(len(ex)/10, maxHeldSearch)
		}
		test, learn := ex[:held], ex[held:]
		o := embed.TeachOptions{Reranker: rerank, Seed: 42, Shape: text.BERTTiny}
		if len(learn) >= 2_000 {
			o.Shape = text.BERTMini
		}
		// About 3,000 steps in all, in 5 to 40 passes.
		steps := max(1, len(learn)/32)
		o.Epochs = min(40, max(5, 3_000/steps))
		for _, e := range ex {
			o.Texts = append(o.Texts, e.Passage)
		}
		progress(0, o.Epochs)
		o.Progress = func(epoch, epochs int, _ float64) { progress(epoch, epochs) }
		var buf bytes.Buffer
		if err := embed.Teach(ctx, &buf, learn, o); err != nil {
			if errors.Is(err, embed.ErrTooFew) {
				return Taught{}, fmt.Errorf("it needs at least %d questions with a passage to learn from", embed.MinExamples)
			}
			return Taught{}, err
		}
		got := Taught{File: buf.Bytes(), Examples: len(learn), Held: held}
		if held > 0 {
			if got.Accuracy, err = scoreSearch(ctx, got.File, test, ex, rerank, r); err != nil {
				return Taught{}, err
			}
		}
		return got, nil
	}
}

// scoreSearch returns the share of the questions kept aside whose own
// passage the model puts first: among all the table's passages for a
// search model, among it and nine others for a re-ranker.
func scoreSearch(ctx context.Context, file []byte, test, all []embed.Example, rerank bool, r *rand.Rand) (float64, error) {
	f, err := mim.Parse(file)
	if err != nil {
		return 0, err
	}
	defer f.Close()
	md, err := f.Metadata()
	if err != nil {
		return 0, err
	}
	m, err := embed.Load(f, md, tensor.DefaultDevice())
	if err != nil {
		return 0, err
	}
	var passages []string
	seen := map[string]bool{}
	for _, e := range append(slices.Clone(test), all...) {
		if !seen[e.Passage] && len(passages) < maxScoredPassages {
			seen[e.Passage] = true
			passages = append(passages, e.Passage)
		}
	}
	right := 0
	if rerank {
		for _, e := range test {
			list := []string{e.Passage}
			for len(list) < 10 && len(list) < len(passages) {
				if p := passages[r.IntN(len(passages))]; !slices.Contains(list, p) {
					list = append(list, p)
				}
			}
			sc, err := m.Rank(ctx, e.Query, list)
			if err != nil {
				return 0, err
			}
			if slices.Index(sc, slices.Max(sc)) == 0 {
				right++
			}
		}
		return float64(right) / float64(len(test)), nil
	}
	docs, err := m.EmbedDocuments(ctx, passages)
	if err != nil {
		return 0, err
	}
	qs := make([]string, len(test))
	for i, e := range test {
		qs[i] = e.Query
	}
	qv, err := m.EmbedQueries(ctx, qs)
	if err != nil {
		return 0, err
	}
	for i, e := range test {
		best, bestScore := "", float32(-2)
		for j, d := range docs {
			var s float32
			for k := range d {
				s += d[k] * qv[i][k]
			}
			if s > bestScore {
				best, bestScore = passages[j], s
			}
		}
		if best == e.Passage {
			right++
		}
	}
	return float64(right) / float64(len(test)), nil
}
