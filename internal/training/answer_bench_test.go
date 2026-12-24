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
	"encoding/csv"
	"os"
	"testing"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/ask"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// BenchmarkAnswer measures one answer through the serving path, as the
// server gives it: the row's fields read into numbers (ask.Encode), then
// the cached model's answer. It trains on MIMIR_TRAIN with MIMIR_ARCH
// first, and is skipped without them.
func BenchmarkAnswer(b *testing.B) {
	path, name := os.Getenv("MIMIR_TRAIN"), os.Getenv("MIMIR_ARCH")
	if path == "" || name == "" {
		b.Skip("set MIMIR_TRAIN and MIMIR_ARCH")
	}
	a, ok := arch.Lookup(name)
	if !ok {
		b.Fatalf("no arch %q", name)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		b.Fatal(err)
	}
	rows := int64(bytes.Count(data, []byte("\n")))
	s := SettingsFor(store.Dataset{Kind: store.DatasetTable, Rows: rows})
	b.Run("fit", func(b *testing.B) {
		b.ReportAllocs()
		for b.Loop() {
			if _, err := Fit(context.Background(), Task{Arch: a, Source: Source{Kind: store.DatasetTable, CSV: data}, Settings: s}, nil); err != nil {
				b.Fatal(err)
			}
		}
	})
	res, err := Fit(context.Background(), Task{Arch: a, Source: Source{Kind: store.DatasetTable, CSV: data}, Settings: s}, nil)
	if err != nil {
		b.Fatal(err)
	}
	recs, err := csv.NewReader(bytes.NewReader(data)).ReadAll()
	if err != nil {
		b.Fatal(err)
	}
	fields := map[string]string{}
	for i, h := range recs[0][:len(recs[0])-1] {
		fields[h] = recs[1][i]
	}
	cache := runtime.NewCache(0)
	load := runtime.InMemory(func() ([]byte, error) { return res.Weights, nil })
	ctx := context.Background()
	input, err := ask.Encode(a, res.Columns, res.Features, fields, nil, nil)
	if err != nil {
		b.Fatal(err)
	}
	if _, err := cache.Predict(ctx, "m", "1", a, res.Spec, load, input); err != nil {
		b.Fatal(err)
	}
	b.Run("encode", func(b *testing.B) {
		b.ReportAllocs()
		for b.Loop() {
			ask.Encode(a, res.Columns, res.Features, fields, nil, nil)
		}
	})
	b.Run("predict", func(b *testing.B) {
		b.ReportAllocs()
		for b.Loop() {
			cache.Predict(ctx, "m", "1", a, res.Spec, load, input)
		}
	})
}
