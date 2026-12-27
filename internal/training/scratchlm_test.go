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
	"context"
	"fmt"
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

func TestTeachLanguageFromScratch(t *testing.T) {
	a, ok := arch.Lookup(arch.LanguageModel)
	if !ok {
		t.Fatal("no language model type")
	}
	var b strings.Builder
	items := []string{"rice", "coffee", "sugar", "soap", "tea", "milk"}
	for i := range 200 {
		fmt.Fprintf(&b, "Order %d: two bags of %s, paid in cash. Thank you for shopping with us.\n\n", i, items[i%len(items)])
	}
	task := Task{Arch: a, Source: Source{Kind: store.DatasetText, CSV: []byte(b.String())}, Settings: store.Settings{Epochs: 1, HoldOut: 0.1}}
	res, err := Fit(context.Background(), task, nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(res.History) != 1 || res.Report == nil || res.Report.Kind != "text" || res.Report.SizeBytes == 0 {
		t.Errorf("history %+v, report %+v", res.History, res.Report)
	}
	lm, err := runtime.OpenLanguageModel(res.Weights)
	if err != nil {
		t.Fatal(err)
	}
	defer lm.Close()
	g, err := lm.Generate(context.Background(), "Order 7:", runtime.Sampling{MaxTokens: 8})
	if err != nil {
		t.Fatal(err)
	}
	if strings.TrimSpace(g.Text) == "" {
		t.Errorf("wrote nothing after the prompt: %+v", g)
	}
	if lm.ChatFormat() != "plain" {
		t.Errorf("chat format %q", lm.ChatFormat())
	}
}
