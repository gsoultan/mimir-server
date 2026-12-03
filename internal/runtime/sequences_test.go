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

// tinyModel converts the tiny GGUF language model with a cache of the
// given slots.
func tinyModel(t *testing.T, slots int) *LanguageModel {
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
	lm, err := OpenLanguageModel(buf.Bytes())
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
