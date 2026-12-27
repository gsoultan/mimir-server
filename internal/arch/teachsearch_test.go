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
	"context"
	"fmt"
	"strings"
	"testing"

	"github.com/gsoultan/mimir/io/mim"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/text/embed"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// helpDesk is a table of questions and the answers they get, eight topics
// asked six ways each.
func helpDesk() Cells {
	answers := []string{
		"Refunds reach your card within five working days after we receive the returned parcel.",
		"Parcels ship the next morning by courier and arrive in two to four days.",
		"Reset your password from the sign in page; a locked account opens again after an hour.",
		"Each order's tax invoice is in your account under orders, ready to download.",
		"Faulty items are repaired or replaced free for a year under the warranty.",
		"Type the voucher code at checkout; one code works per order.",
		"Our size guide lists chest and waist measurements; most items fit true to size.",
		"Every branch opens nine to nine, seven days a week, holidays included.",
	}
	asks := []string{"refund money back return", "delivery shipping courier late", "password login account locked", "invoice tax receipt company", "warranty broken repair faulty", "discount voucher promo code", "size fit measurements small", "store branch opening hours"}
	c := Cells{Header: []string{"question", "answer"}, Target: "answer", Kinds: map[string]schema.Kind{"question": schema.Text, "answer": schema.Text}}
	for i, a := range answers {
		for k := range 6 {
			c.Rows = append(c.Rows, []string{fmt.Sprintf("customer %d asks about %s", k, asks[i]), a})
		}
	}
	return c
}

func TestTeachSearchFromScratch(t *testing.T) {
	ctx := context.Background()
	for _, name := range []string{TextEmbedding, Reranker} {
		t.Run(name, func(t *testing.T) {
			a, ok := Lookup(name)
			if !ok || a.Teach == nil || !a.Trainable() {
				t.Fatalf("%s can't be taught", name)
			}
			calls := 0
			got, err := a.Teach(ctx, helpDesk(), func(done, total int) { calls++ })
			if err != nil {
				t.Fatal(err)
			}
			if got.Examples+got.Held != 48 || got.Held == 0 || calls < 2 {
				t.Errorf("learned from %d, kept %d aside, told progress %d times", got.Examples, got.Held, calls)
			}
			if got.Accuracy < 0.5 {
				t.Errorf("put the right passage first for %.0f%% of the questions kept aside", 100*got.Accuracy)
			}
			f, err := mim.Parse(got.File)
			if err != nil {
				t.Fatal(err)
			}
			defer f.Close()
			md, _ := f.Metadata()
			m, err := embed.Load(f, md, tensor.DefaultDevice())
			if err != nil {
				t.Fatal(err)
			}
			if m.Reranker() != (name == Reranker) {
				t.Errorf("a %s file loads as a re-ranker: %v", name, m.Reranker())
			}
		})
	}
}

func TestTeachSearchFromPassagesAlone(t *testing.T) {
	c := helpDesk()
	c.Header, c.Kinds = []string{"id", "answer"}, map[string]schema.Kind{"id": schema.Number, "answer": schema.Text}
	ex, asked, err := searchExamples(c)
	if err != nil || asked || len(ex) != len(c.Rows) {
		t.Fatalf("%d examples, asked %v, %v", len(ex), asked, err)
	}
	c.Rows = c.Rows[:3]
	if _, _, err := searchExamples(c); err == nil || !strings.Contains(err.Error(), "needs at least") {
		t.Errorf("three passages: %v", err)
	}
}
