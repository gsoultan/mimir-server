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
	"bufio"
	"context"
	"encoding/json"
	"net/http"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/askdata"
)

// TestScoreDataset asks a model about the rows of a dataset through MCP,
// as an editor's key may and a viewer's may not.
func TestScoreDataset(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	c := owner(t, srv)
	fruit, _ := trainFruit(t, c)
	keyFor := func(role mimirv1.Role) string {
		created, err := c.keys.CreateApiKey(ctx, connect.NewRequest(&mimirv1.CreateApiKeyRequest{Name: role.String(), Access: &mimirv1.Access{Role: role, ModelIds: []string{fruit}}}))
		if err != nil {
			t.Fatal(err)
		}
		return created.Msg.GetSecret()
	}
	call := func(key, tool, args string) (bool, map[string]any) {
		t.Helper()
		body := `{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"` + tool + `","arguments":` + args + `}}`
		req, _ := http.NewRequest("POST", srv.URL+"/mcp", strings.NewReader(body))
		req.Header.Set("Authorization", "Bearer "+key)
		req.Header.Set("Content-Type", "application/json")
		req.Header.Set("Accept", "application/json, text/event-stream")
		res, err := srv.Client().Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		var out struct {
			Result struct {
				IsError           bool `json:"isError"`
				Content           []struct{ Text string }
				StructuredContent map[string]any `json:"structuredContent"`
			} `json:"result"`
		}
		if err := json.NewDecoder(res.Body).Decode(&out); err != nil {
			t.Fatal(err)
		}
		if out.Result.IsError {
			return false, map[string]any{"error": out.Result.Content[0].Text}
		}
		return true, out.Result.StructuredContent
	}
	editor := keyFor(mimirv1.Role_ROLE_EDITOR)

	ok, list := call(editor, "list_models", `{}`)
	if b, _ := json.Marshal(list); !ok || !strings.Contains(string(b), `"datasets":[{`) || !strings.Contains(string(b), `"kind"`) {
		t.Fatalf("list_models: %s", b)
	}
	ok, out := call(editor, "score_dataset", `{"model":"Fruit","dataset":"fruit","where":{"kind":"apple"},"answer":"apple","limit":5}`)
	if !ok {
		t.Fatalf("score_dataset: %v", out)
	}
	rows, _ := out["rows"].([]any)
	if out["matched"] != 100.0 || out["asked"] != 100.0 || len(rows) != 5 || out["kept"].(float64) < 80 {
		t.Fatalf("score_dataset: %v", out)
	}
	var last float64 = 2
	for _, r := range rows {
		r := r.(map[string]any)
		if r["label"] != "apple" || r["values"].(map[string]any)["kind"] != "apple" || r["chance"].(float64) > last {
			t.Errorf("row %v", r)
		}
		last = r["chance"].(float64)
	}
	if ok, out := call(editor, "score_dataset", `{"model":"Fruit","dataset":"Fruit","where":{"colour":"red"}}`); ok || !strings.Contains(out["error"].(string), "width, height, kind") {
		t.Errorf("an unknown column: %v", out)
	}
	if ok, out := call(keyFor(mimirv1.Role_ROLE_VIEWER), "score_dataset", `{"model":"`+fruit+`","dataset":"Fruit"}`); ok {
		t.Errorf("a viewer read a dataset: %v", out)
	}
}

// TestAskData asks a question about the data in plain words: the answer
// comes as steps and then an answer or a reason, whatever the tiny model
// writes, and only for someone signed in.
func TestAskData(t *testing.T) {
	srv := newServer(t)
	c := owner(t, srv)
	trainFruit(t, c)
	lm := longLanguageModel(t, c, "Tiny Llama")

	post := func(cookie, body string) *http.Response {
		t.Helper()
		req, _ := http.NewRequest("POST", srv.URL+"/api/ask-data", strings.NewReader(body))
		req.Header.Set("Content-Type", "application/json")
		if cookie != "" {
			req.Header.Set("Cookie", cookie)
		}
		res, err := srv.Client().Do(req)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { res.Body.Close() })
		return res
	}
	res := post(c.jar.cookie, `{"model":"`+lm.GetId()+`","question":"Which fruit in my data are apples?"}`)
	if res.StatusCode != 200 || res.Header.Get("Content-Type") != "application/x-ndjson" {
		t.Fatalf("ask: %d", res.StatusCode)
	}
	var events []askdata.Event
	sc := bufio.NewScanner(res.Body)
	sc.Buffer(nil, 1<<22)
	for sc.Scan() {
		var e askdata.Event
		if err := json.Unmarshal(sc.Bytes(), &e); err != nil {
			t.Fatalf("%q: %v", sc.Text(), err)
		}
		events = append(events, e)
	}
	if len(events) < 2 || events[0].Step == nil || events[0].Step.Tool != "list_models" || !strings.Contains(events[0].Step.Result, "Fruit") {
		t.Fatalf("events %+v", events)
	}
	last := events[len(events)-1]
	if !last.Done || (last.Answer == "" && last.Error == "") {
		t.Fatalf("last event %+v", last)
	}
	for _, e := range events[1 : len(events)-1] {
		if e.Step == nil || e.Done {
			t.Errorf("between the first and the last: %+v", e)
		}
	}
	t.Logf("%d steps, then %q %q", len(events)-1, last.Answer, last.Error)

	if res := post("", `{"model":"`+lm.GetId()+`","question":"Hi"}`); res.StatusCode != http.StatusUnauthorized {
		t.Errorf("signed out: %d", res.StatusCode)
	}
	if res := post(c.jar.cookie, `{"model":"`+lm.GetId()+`","question":"  "}`); res.StatusCode != http.StatusBadRequest {
		t.Errorf("no question: %d", res.StatusCode)
	}
}
