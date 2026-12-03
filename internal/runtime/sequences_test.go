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
	"bytes"
	"context"
	"fmt"
	"os"
	"sync"
	"testing"

	mimfile "github.com/gsoultan/mimir-model"
	"github.com/gsoultan/mimir-model/importer"
)

// tinyFile converts the tiny GGUF language model with a cache of the
// given slots, as a Mimir Model file.
func tinyFile(t *testing.T, slots int) []byte {
	t.Helper()
	b, err := os.ReadFile("../convert/testdata/tiny-llama.gguf")
	if err != nil {
		t.Fatal(err)
	}
	src, err := importer.ParseGGUF(b)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := importer.BuildLlama(src, importer.LlamaOptions{A8: true, Cache: mimfile.F16, Slots: slots}); err != nil {
		t.Fatal(err)
	}
	w := mimfile.NewWriter()
	if err := src.AddTo(w); err != nil {
		t.Fatal(err)
	}
	var buf bytes.Buffer
	if _, err := w.WriteTo(&buf); err != nil {
		t.Fatal(err)
	}
	return buf.Bytes()
}

// tinyModel converts the tiny GGUF language model with a cache of the
// given slots.
func tinyModel(t *testing.T, slots int) *LanguageModel {
	t.Helper()
	lm, err := OpenLanguageModel(tinyFile(t, slots))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { lm.Close() })
	return lm
}

// TestManyAnswersAtOnce checks that answers written together, with a
// batched cache or in turns, and answers whose prompt the cache already
// holds part of, are the answers each prompt gets alone.
func TestManyAnswersAtOnce(t *testing.T) {
	ctx := context.Background()
	prompts := []string{"Once upon a time", "Once upon a time there", "The cat", "Once upon", "A dog ran", "The cat sat on", "Hello", "Once upon a time there was"}
	s := Sampling{MaxTokens: 12}
	alone := map[string]Generation{}
	for _, p := range prompts {
		g, err := tinyModel(t, 1).Generate(ctx, p, s)
		if err != nil {
			t.Fatal(err)
		}
		if g.CachedTokens != 0 {
			t.Fatalf("a fresh model had %d tokens of %q", g.CachedTokens, p)
		}
		alone[p] = g
	}
	for _, slots := range []int{1, 4} {
		t.Run(fmt.Sprint(slots, " slots"), func(t *testing.T) {
			lm := tinyModel(t, slots)
			if lm.Batched() != (slots > 1) {
				t.Fatalf("batched %v", lm.Batched())
			}
			for round := range 3 {
				var wg sync.WaitGroup
				got := make([]Generation, len(prompts))
				errs := make([]error, len(prompts))
				for i, p := range prompts {
					wg.Go(func() { got[i], errs[i] = lm.Generate(ctx, p, s) })
				}
				wg.Wait()
				cached := 0
				for i, p := range prompts {
					if errs[i] != nil {
						t.Fatal(errs[i])
					}
					cached += got[i].CachedTokens
					got[i].CachedTokens = 0
					if got[i] != alone[p] {
						t.Errorf("round %d: %q wrote %+v, alone %+v", round, p, got[i], alone[p])
					}
				}
				if round > 0 && cached == 0 {
					t.Errorf("round %d read every prompt afresh", round)
				}
			}
			if slots > 1 && lm.seqs.widest.Load() < 2 {
				t.Errorf("no run read more than one answer's tokens")
			}
		})
	}
}

// TestChatTurnReadsOnlyTheNewMessage checks that a chat's next turn reads
// only what came after the last.
func TestChatTurnReadsOnlyTheNewMessage(t *testing.T) {
	ctx := context.Background()
	lm := tinyModel(t, 4)
	msgs := []Message{{Role: RoleUser, Content: "Hi"}}
	g, err := lm.Chat(ctx, msgs, Sampling{MaxTokens: 3})
	if err != nil {
		t.Fatal(err)
	}
	msgs = append(msgs, Message{Role: RoleAssistant, Content: g.Text}, Message{Role: RoleUser, Content: "Go on"})
	next, err := lm.Chat(ctx, msgs, Sampling{MaxTokens: 3})
	if err != nil {
		t.Fatal(err)
	}
	if next.CachedTokens < g.PromptTokens {
		t.Errorf("the second turn read %d of %d tokens again; the first turn's prompt was %d", next.PromptTokens-next.CachedTokens, next.PromptTokens, g.PromptTokens)
	}
}

// TestCancelWhileWaiting checks that an answer given up while it waits
// for a slot leaves the others be.
func TestCancelWhileWaiting(t *testing.T) {
	lm := tinyModel(t, 2)
	ctx, cancel := context.WithCancel(context.Background())
	cancel()
	if _, err := lm.Generate(ctx, "Once upon a time", Sampling{MaxTokens: 4}); err == nil {
		t.Fatal("a cancelled answer was written")
	}
	if _, err := lm.Generate(context.Background(), "Once upon a time", Sampling{MaxTokens: 4}); err != nil {
		t.Fatal(err)
	}
}

// TestJSONAnswers checks that answers in a JSON shape are JSON of that
// shape, however the model would write otherwise.
func TestJSONAnswers(t *testing.T) {
	ctx := context.Background()
	lm := tinyModel(t, 1)
	sh, err := NewJSONShape([]byte(`{"type":"object","properties":{"ok":{"type":"boolean"},"n":{"type":"integer"}},"required":["ok","n"],"additionalProperties":false}`))
	if err != nil {
		t.Fatal(err)
	}
	for _, c := range []struct {
		shape *JSONShape
		temp  float64
	}{{sh, 0}, {sh, 0.9}, {AnyJSONObject, 0}, {AnyJSONObject, 1.2}} {
		g, err := lm.Generate(ctx, "Once upon a time", Sampling{MaxTokens: 60, JSON: c.shape, Temperature: c.temp, Seed: 7})
		if err != nil {
			t.Fatal(err)
		}
		st := c.shape.start()
		if !st.feed([]byte(g.Text)) {
			t.Fatalf("wrote %q, not of the shape", g.Text)
		}
		if g.Finished != st.complete() {
			t.Errorf("%q: finished %v, complete %v", g.Text, g.Finished, st.complete())
		}
		if c.shape == sh && c.temp == 0 && !g.Finished {
			t.Errorf("%q: a small object didn't end in 60 tokens", g.Text)
		}
		t.Logf("%q", g.Text)
	}
}

// TestHelperGuesses checks that a helper model's guesses change nothing
// in an answer but how it is computed.
func TestHelperGuesses(t *testing.T) {
	ctx := context.Background()
	lm, helper := tinyModel(t, 4), tinyModel(t, 1)
	for _, temp := range []float64{0, 0.8} {
		for _, p := range []string{"Once upon a time", "The cat"} {
			s := Sampling{MaxTokens: 20, Temperature: temp, Seed: 11}
			want, err := tinyModel(t, 1).Generate(ctx, p, s)
			if err != nil {
				t.Fatal(err)
			}
			s.Helper, s.Guesses = helper, 4
			got, err := lm.Generate(ctx, p, s)
			if err != nil {
				t.Fatal(err)
			}
			if got.Text != want.Text || got.GeneratedTokens != want.GeneratedTokens || got.Finished != want.Finished {
				t.Errorf("temperature %v, %q: with a helper %+v, without %+v", temp, p, got, want)
			}
			if got.GuessedTokens == 0 || (temp == 0 && got.AcceptedTokens != got.GuessedTokens) {
				t.Errorf("temperature %v: %d of %d guesses taken", temp, got.AcceptedTokens, got.GuessedTokens)
			}
			t.Logf("temperature %v: %d of %d guesses taken", temp, got.AcceptedTokens, got.GuessedTokens)
		}
	}
}

// TestCacheHelper checks that the cache loads a helper that writes with
// the model's tokens, and skips one that is the model itself.
func TestCacheHelper(t *testing.T) {
	ctx := context.Background()
	c := NewCache(0)
	files := LanguageFiles{Model: InMemory(func() ([]byte, error) { return tinyFile(t, 4), nil })}
	helper := &Helper{ID: "small", Version: "1", Files: LanguageFiles{Model: InMemory(func() ([]byte, error) { return tinyFile(t, 1), nil })}}
	msgs := []Message{{Role: RoleUser, Content: "Hi"}}
	alone, err := c.Chat(ctx, "big", "1", files, msgs, Sampling{MaxTokens: 12})
	if err != nil {
		t.Fatal(err)
	}
	helped, err := c.Chat(ctx, "big", "1", files, msgs, Sampling{MaxTokens: 12, HelperModel: helper})
	if err != nil {
		t.Fatal(err)
	}
	if helped.Text != alone.Text || helped.GuessedTokens == 0 {
		t.Errorf("helped %+v, alone %+v", helped, alone)
	}
	self := &Helper{ID: "big", Version: "1", Files: files}
	if g, err := c.Chat(ctx, "big", "1", files, msgs, Sampling{MaxTokens: 12, HelperModel: self}); err != nil || g.GuessedTokens != 0 {
		t.Errorf("the model helped itself: %+v, %v", g, err)
	}
}
