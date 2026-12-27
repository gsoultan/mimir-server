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

package training

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"math/rand/v2"
	"time"

	"github.com/gsoultan/mimir/llm"

	"github.com/gsoultan/mimir-server/internal/convert"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// Steps a language model taught from scratch takes, at most, for each
// pass the run's settings ask for: the presets of one, three and six
// passes become about 1,500, 4,500 and 9,000 steps.
const scratchStepsPerEpoch = 1_500

// smallWriting is the size of writing, in bytes, below which a smaller
// model is taught from scratch.
const smallWriting = 1 << 20

// teachLanguage builds a language model from scratch, with no model to
// start from: a small Llama-shaped decoder with a vocabulary learned from
// the writing itself (llm.Teach), then the forward pass a GGUF model gets,
// so it runs, and fine-tunes, as an uploaded one does. A chat is learned
// as the plain chat format the model will be written to in.
func teachLanguage(ctx context.Context, t Task, progress Progress) (Result, error) {
	w, err := ParseText(t.Source.CSV)
	if err != nil {
		return Result{}, err
	}
	var texts []string
	for _, e := range w.Examples {
		switch {
		case e.Messages != nil:
			texts = append(texts, runtime.PlainChat(e.Messages))
		case e.Completion != "":
			texts = append(texts, e.Prompt+e.Completion)
		default:
			texts = append(texts, e.Prompt)
		}
	}
	r := rand.New(rand.NewPCG(42, 0))
	r.Shuffle(len(texts), func(i, j int) { texts[i], texts[j] = texts[j], texts[i] })
	held := 0
	if len(texts) >= MinRows && t.Settings.HoldOut > 0 {
		held = min(max(len(texts)/10, 1), len(texts)-1)
	}
	// Each pass the settings ask for is ten over the writing, up to
	// scratchStepsPerEpoch steps.
	passes := max(t.Settings.Epochs, 1)
	o := llm.TeachOptions{Held: texts[:held], Seed: 42, Steps: scratchStepsPerEpoch * passes, Epochs: 10 * passes}
	size := 0
	for _, s := range texts {
		size += len(s)
	}
	if size < smallWriting {
		// Less writing teaches a smaller model, which it can fill.
		o.Embed, o.Layers, o.Heads, o.Hidden, o.Context, o.Vocab = 128, 2, 4, 344, 128, 2000
	}
	start := time.Now()
	progress(0, 0, 1, nil)
	var last time.Time
	o.Progress = func(epoch, epochs int, loss float64) {
		if time.Since(last) > time.Second || epoch == epochs {
			last = time.Now()
			progress(0, epoch, epochs, nil)
		}
	}
	var buf bytes.Buffer
	got, err := llm.Teach(ctx, &buf, texts[held:], o)
	if err != nil {
		if ctx.Err() != nil {
			return Result{}, ctx.Err()
		}
		if errors.Is(err, llm.ErrTooLittle) {
			return Result{}, fmt.Errorf("%w: there is too little writing to teach a language model from scratch; a few megabytes make a start", ErrBadTable)
		}
		return Result{}, err
	}
	file, err := convert.Language(buf.Bytes())
	if err != nil {
		return Result{}, fmt.Errorf("couldn't build the language model: %w", err)
	}
	ep := store.Epoch{Epoch: 1, Loss: got.Loss, Millis: time.Since(start).Milliseconds()}
	after := scored{loss: got.Loss}
	if held > 0 {
		ep.ValLoss, ep.Accuracy = got.HeldLoss, got.HeldRight
		after.loss = got.HeldLoss
	}
	history := []store.Epoch{ep}
	progress(1, 0, 1, history)
	report := textReport(after, nil, held, len(texts)-held)
	if held > 0 {
		report.Accuracy = got.HeldRight
	}
	report.SizeBytes = int64(len(file))
	return Result{Weights: file, History: history, Report: report}, nil
}
