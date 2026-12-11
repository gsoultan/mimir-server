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

package server_test

import (
	"context"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// BenchmarkPredict measures whole predictions over HTTP, as an app with
// an API key sends them, four callers per CPU: the client, the server's
// middleware, sign-in by key, limits, the model's row and the model.
// Allocations count the client's too.
func BenchmarkPredict(b *testing.B) {
	ctx := context.Background()
	srv := newServer(b)
	own := owner(b, srv)
	key, err := own.keys.CreateApiKey(ctx, connect.NewRequest(&mimirv1.CreateApiKeyRequest{Name: "app", Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_VIEWER, AllModels: true}}))
	if err != nil {
		b.Fatal(err)
	}
	app := newClients(srv, connect.WithInterceptors(bearer(key.Msg.GetSecret())))
	fruit, _ := trainFruit(b, own)
	digits := createModel(b, own, "Digits", "mnist-mlp")

	run := func(b *testing.B, req *mimirv1.PredictRequest) {
		if _, err := app.predict.Predict(ctx, connect.NewRequest(req)); err != nil {
			b.Fatal(err)
		}
		b.ReportAllocs()
		b.SetParallelism(4) // four callers per CPU
		b.ResetTimer()
		b.RunParallel(func(pb *testing.PB) {
			for pb.Next() {
				if _, err := app.predict.Predict(ctx, connect.NewRequest(req)); err != nil {
					b.Error(err)
					return
				}
			}
		})
	}
	b.Run("fields", func(b *testing.B) {
		run(b, &mimirv1.PredictRequest{ModelId: fruit, Fields: map[string]string{"width": "3.1", "height": "4.2"}})
	})
	b.Run("numbers", func(b *testing.B) {
		run(b, &mimirv1.PredictRequest{ModelId: digits.GetId(), Input: &mimirv1.Tensor{Values: make([]float32, 784)}})
	})
}
