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
	"encoding/json"
	"math"
	"net/http"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// TestSearchModels uploads an embedding model and a re-ranker, makes a
// collection that reads its documents with the one and orders what it
// finds with the other, and calls both over the OpenAI-style API. The
// models are tiny and random, so this checks the plumbing, not how well
// they find: mimir's text/embed checks the numbers.
func TestSearchModels(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	c := owner(t, srv)
	docs := mimirv1connect.NewDocumentServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(c.jar))
	runDocuments(t)
	upload := func(name, file string) *mimirv1.Model {
		t.Helper()
		res, err := c.models.CreateModel(ctx, connect.NewRequest(&mimirv1.CreateModelRequest{Name: name, Architecture: "mim", Weights: fixture(t, file)}))
		if err != nil {
			t.Fatal(err)
		}
		return res.Msg.GetModel()
	}
	emb := upload("Tiny Embed", "tiny-embed.mim")
	rr := upload("Tiny Rerank", "tiny-rerank.mim")
	lm := longLanguageModel(t, c, "Tiny Llama")
	if emb.GetArchitecture() != "text-embedding" || rr.GetArchitecture() != "reranker" {
		t.Fatalf("uploaded as %s and %s", emb.GetArchitecture(), rr.GetArchitecture())
	}
	if _, err := c.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: emb.GetId()})); code(err) != connect.CodeInvalidArgument {
		t.Errorf("Predict with an embedding model: %v", err)
	}

	for _, bad := range []*mimirv1.CreateCollectionRequest{
		{Name: "No writer", EmbeddingModelId: emb.GetId()},                                                            // an embedding model writes nothing
		{Name: "Rerank reads", EmbeddingModelId: rr.GetId(), LanguageModelId: lm.GetId()},                             // a re-ranker embeds nothing
		{Name: "Embed ranks", EmbeddingModelId: emb.GetId(), LanguageModelId: lm.GetId(), RerankModelId: emb.GetId()}, // nor the other way
		{Name: "Embed writes", EmbeddingModelId: emb.GetId(), LanguageModelId: emb.GetId()},
	} {
		if _, err := docs.CreateCollection(ctx, connect.NewRequest(bad)); code(err) != connect.CodeInvalidArgument {
			t.Errorf("%s: %v", bad.GetName(), err)
		}
	}
	created, err := docs.CreateCollection(ctx, connect.NewRequest(&mimirv1.CreateCollectionRequest{
		Name: "Shop help", EmbeddingModelId: emb.GetId(), LanguageModelId: lm.GetId(), RerankModelId: rr.GetId(),
	}))
	if err != nil {
		t.Fatal(err)
	}
	col := created.Msg.GetCollection()
	if col.GetRerankModelId() != rr.GetId() || col.GetRerankModelName() != "Tiny Rerank" || col.GetEmbeddingModelName() != "Tiny Embed" {
		t.Fatalf("collection %v", col)
	}
	added, err := docs.AddDocument(ctx, connect.NewRequest(&mimirv1.AddDocumentRequest{CollectionId: col.GetId(), Name: "guide.md", Data: []byte(shopGuide)}))
	if err != nil {
		t.Fatal(err)
	}
	if d := waitDocument(t, docs, added.Msg.GetDocument().GetId()); d.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || d.GetPassages() == 0 {
		t.Fatalf("document %v: %s", d.GetStatus(), d.GetError())
	}

	// With the re-ranker, scores are chances, best first, and none is
	// below the least kept.
	found, err := docs.Search(ctx, connect.NewRequest(&mimirv1.SearchRequest{CollectionId: col.GetId(), Query: "where is my order?", Limit: 3}))
	if err != nil {
		t.Fatal(err)
	}
	ps := found.Msg.GetPassages()
	if len(ps) > 3 {
		t.Errorf("%d passages for a limit of 3", len(ps))
	}
	for i, p := range ps {
		if p.GetScore() < 0.1 || p.GetScore() > 1 || i > 0 && p.GetScore() > ps[i-1].GetScore() {
			t.Errorf("passage %d scores %v after %v", i, p.GetScore(), ps)
		}
	}

	// Without it, the passages found are as many as asked for.
	none := ""
	if _, err := docs.UpdateCollection(ctx, connect.NewRequest(&mimirv1.UpdateCollectionRequest{Id: col.GetId(), Name: col.GetName(), RerankModelId: &none})); err != nil {
		t.Fatal(err)
	}
	got, err := docs.GetCollection(ctx, connect.NewRequest(&mimirv1.GetCollectionRequest{Id: col.GetId()}))
	if err != nil || got.Msg.GetCollection().GetRerankModelId() != "" {
		t.Fatalf("re-ranker still %q: %v", got.Msg.GetCollection().GetRerankModelId(), err)
	}
	found, err = docs.Search(ctx, connect.NewRequest(&mimirv1.SearchRequest{CollectionId: col.GetId(), Query: "where is my order?", Limit: 2}))
	if err != nil || len(found.Msg.GetPassages()) != 2 {
		t.Fatalf("%d passages: %v", len(found.Msg.GetPassages()), err)
	}
	bad := emb.GetId()
	if _, err := docs.UpdateCollection(ctx, connect.NewRequest(&mimirv1.UpdateCollectionRequest{Id: col.GetId(), Name: col.GetName(), RerankModelId: &bad})); code(err) != connect.CodeInvalidArgument {
		t.Errorf("an embedding model as re-ranker: %v", err)
	}

	created2, err := c.keys.CreateApiKey(ctx, connect.NewRequest(&mimirv1.CreateApiKeyRequest{
		Name: "app", Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_VIEWER, ModelIds: []string{emb.GetId(), rr.GetId()}},
	}))
	if err != nil {
		t.Fatal(err)
	}
	key := created2.Msg.GetSecret()
	call := func(path, body string) (int, map[string]any) {
		t.Helper()
		req, _ := http.NewRequest("POST", srv.URL+path, strings.NewReader(body))
		req.Header.Set("Authorization", "Bearer "+key)
		req.Header.Set("Content-Type", "application/json")
		res, err := srv.Client().Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		var v map[string]any
		json.NewDecoder(res.Body).Decode(&v)
		return res.StatusCode, v
	}
	status, v := call("/v1/embeddings", `{"model":"tiny-embed","input":["where is my order?","how long does shipping take?"]}`)
	if status != 200 {
		t.Fatalf("/v1/embeddings: %d %v", status, v)
	}
	data, _ := v["data"].([]any)
	if len(data) != 2 {
		t.Fatalf("/v1/embeddings: %v", v)
	}
	vec, _ := data[0].(map[string]any)["embedding"].([]any)
	var sq float64
	for _, x := range vec {
		sq += x.(float64) * x.(float64)
	}
	if len(vec) != 32 || math.Abs(sq-1) > 1e-4 {
		t.Errorf("an embedding of %d numbers and length² %v", len(vec), sq)
	}
	status, v = call("/v1/rerank", `{"model":"tiny-rerank","query":"where is my order?","documents":["your package ships in 2 days",{"text":"hello world"},"refund"],"top_n":2}`)
	if status != 200 {
		t.Fatalf("/v1/rerank: %d %v", status, v)
	}
	results, _ := v["results"].([]any)
	if len(results) != 2 {
		t.Fatalf("/v1/rerank: %v", v)
	}
	first, second := results[0].(map[string]any), results[1].(map[string]any)
	if first["relevance_score"].(float64) < second["relevance_score"].(float64) || first["document"] == nil {
		t.Errorf("/v1/rerank: %v", v)
	}
	for _, c := range []struct{ path, body string }{
		{"/v1/rerank", `{"model":"tiny-embed","query":"q","documents":["a"]}`},
		{"/v1/rerank", `{"model":"tiny-rerank","query":"","documents":["a"]}`},
		{"/v1/rerank", `{"model":"tiny-rerank","query":"q","documents":[]}`},
		{"/v1/rerank", `{"model":"tiny-rerank","query":"q","documents":[1]}`},
		{"/v1/embeddings", `{"model":"tiny-rerank","input":"a"}`},
	} {
		// The wrong kind of model is not found under that name, as for a
		// language model.
		if status, v := call(c.path, c.body); status != 400 && status != 404 {
			t.Errorf("%s %s: %d %v", c.path, c.body, status, v)
		}
	}
	// The models list holds them, for clients that look there first.
	req, _ := http.NewRequest("GET", srv.URL+"/v1/models", nil)
	req.Header.Set("Authorization", "Bearer "+key)
	res, err := srv.Client().Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer res.Body.Close()
	var list struct {
		Data []struct{ ID string } `json:"data"`
	}
	json.NewDecoder(res.Body).Decode(&list)
	ids := map[string]bool{}
	for _, m := range list.Data {
		ids[m.ID] = true
	}
	if !ids["tiny-embed"] || !ids["tiny-rerank"] {
		t.Errorf("/v1/models: %v", list.Data)
	}
}
