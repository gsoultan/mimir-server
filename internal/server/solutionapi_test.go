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
	"net/http"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

type v2Field struct {
	Column       string `json:"column"`
	Key          string `json:"key"`
	Label        string `json:"label"`
	From         string `json:"from"`
	Type         string `json:"type"`
	DetectedType string `json:"detected_type"`
	On           bool   `json:"on"`
	Main         bool   `json:"main"`
	Suggestion   *struct {
		Kind, Column, Type, Reason string
	} `json:"suggestion"`
}

type v2Rows struct {
	Data   []map[string]any `json:"data"`
	Fields []struct {
		Key, Label, From, Type string
		Main                   bool
	} `json:"fields"`
	Meta  map[string]any `json:"meta"`
	Error *struct {
		Code, Message string
		Status        int
	} `json:"error"`
}

func TestSolutionStandardAPI(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	sc := mimirv1connect.NewSolutionServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	modelID, _ := trainFruit(t, own)
	runSolutions(t)

	list := []byte("crate,crate_name,w,h,price,is_fresh,has_lid\nA,A,1.1,0.9,10,yes,1\nB,B,-1.2,-0.8,4,no,0\nC,C,oops,1,7,yes,1\n")
	steps := &mimirv1.SolutionSteps{
		Questions: []*mimirv1.SolutionQuestion{{ModelId: modelID, Label: "Fruit", Matches: map[string]string{"width": "w", "height": "h"}}},
		Combines: []*mimirv1.SolutionCombine{
			{Name: "Worth", Math: "[Fruit confidence] * price"},
			{Name: "Do next", Rules: []*mimirv1.SolutionRule{{Label: "Buy", Column: "Fruit", Op: "equal", Value: "apple"}, {Label: "Look", Column: "price", Op: "over", Value: "5"}}, Otherwise: "Skip"},
		},
		Result: &mimirv1.SolutionResult{Key: "crate", Main: "Do next", Keep: []string{"crate_name", "price", "is_fresh", "has_lid", "Worth"}},
	}
	cr, err := sc.CreateSolution(ctx, connect.NewRequest(&mimirv1.CreateSolutionRequest{Name: "Crates", Rows: &mimirv1.SolutionRows{Csv: list}, Steps: steps}))
	if err != nil {
		t.Fatal(err)
	}
	id := cr.Msg.GetSolution().GetId()
	waitSolution(t, sc, id)
	base := srv.URL + "/api/v2/solutions/" + id

	// Every column gets a snake_case key and a type; Mimir suggests, and
	// changes nothing.
	st, _, body := fetch(t, srv, "GET", base+"/fields", own.jar.cookie, "", nil)
	var fs struct{ Data []v2Field }
	if st != 200 || json.Unmarshal(body, &fs) != nil {
		t.Fatalf("fields %d %s", st, body)
	}
	by := map[string]v2Field{}
	for _, f := range fs.Data {
		by[f.Column] = f
		if !f.On {
			t.Fatalf("%s is off before anyone chose: %s", f.Column, body)
		}
	}
	if f := by["Do next"]; f.Key != "do_next" || !f.Main || f.From != "combined" || f.Type != "text" {
		t.Fatalf("Do next %+v", f)
	}
	if f := by["price"]; f.Type != "integer" || f.From != "list" {
		t.Fatalf("price %+v", f)
	}
	if f := by["Worth"]; f.Key != "worth" || (f.Type != "number" && f.Type != "integer") {
		t.Fatalf("Worth %+v", f)
	}
	if f := by["crate"]; f.Type != "text" || f.Suggestion != nil {
		t.Fatalf("crate %+v", f)
	}
	if f := by["crate_name"]; f.Suggestion == nil || f.Suggestion.Kind != "repeats" || f.Suggestion.Column != "crate" {
		t.Fatalf("crate_name %+v", f)
	}
	if f := by["is_fresh"]; f.Type != "text" || f.Suggestion == nil || f.Suggestion.Type != "boolean" || f.Suggestion.Reason != "only_yes_no" {
		t.Fatalf("is_fresh %+v", f)
	}
	if f := by["has_lid"]; f.Type != "integer" || f.Suggestion == nil || f.Suggestion.Reason != "only_0_1" {
		t.Fatalf("has_lid %+v", f)
	}

	// The person decides.
	bad := `{"fields":[{"column":"Worth","key":"Worth USD"}]}`
	st, _, body = fetch(t, srv, "PUT", base+"/fields", own.jar.cookie, "application/json", []byte(bad))
	var e v2Rows
	if st != http.StatusBadRequest || json.Unmarshal(body, &e) != nil || e.Error == nil || e.Error.Code != "invalid_argument" || e.Error.Status != 400 {
		t.Fatalf("bad key %d %s", st, body)
	}
	dup := `{"fields":[{"column":"Worth","key":"price"},{"column":"price","key":"price"}]}`
	if st, _, body := fetch(t, srv, "PUT", base+"/fields", own.jar.cookie, "application/json", []byte(dup)); st != http.StatusBadRequest {
		t.Fatalf("same key twice %d %s", st, body)
	}
	set := `{"fields":[{"column":"Worth","key":"worth_usd"},{"column":"is_fresh","type":"boolean"},{"column":"has_lid","kept":true},{"column":"crate_name","on":false}]}`
	st, _, body = fetch(t, srv, "PUT", base+"/fields", own.jar.cookie, "application/json", []byte(set))
	fs.Data = nil
	if st != 200 || json.Unmarshal(body, &fs) != nil {
		t.Fatalf("set fields %d %s", st, body)
	}
	for _, f := range fs.Data {
		if f.Suggestion != nil {
			t.Fatalf("%s still suggests after the choice: %s", f.Column, body)
		}
	}

	// One id, as standard JSON.
	st, _, body = fetch(t, srv, "GET", base+"/results/B", own.jar.cookie, "", nil)
	var one v2Rows
	if st != 200 || json.Unmarshal(body, &one) != nil || len(one.Data) != 1 || one.Meta["key"] != "B" || one.Meta["solution_id"] != id {
		t.Fatalf("lookup B %d %s", st, body)
	}
	b := one.Data[0]
	if b["crate"] != "B" || b["price"] != 4.0 || b["is_fresh"] != false || b["has_lid"] != 0.0 || b["do_next"] != "Skip" || b["worth_usd"] == nil {
		t.Fatalf("row B %v", b)
	}
	if _, ok := b["crate_name"]; ok {
		t.Fatalf("crate_name was switched off: %v", b)
	}
	for k := range b {
		if strings.ContainsAny(k, " ABCDEFGHIJKLMNOPQRSTUVWXYZ") {
			t.Fatalf("key %q isn't snake_case", k)
		}
	}
	// An id that isn't there.
	st, _, body = fetch(t, srv, "GET", base+"/results/Z", own.jar.cookie, "", nil)
	if json.Unmarshal(body, &e) != nil || st != 404 || e.Error == nil || e.Error.Code != "not_found" {
		t.Fatalf("lookup Z %d %s", st, body)
	}

	// The whole result; a cell with no answer is null.
	st, _, body = fetch(t, srv, "GET", base+"/results", own.jar.cookie, "", nil)
	var all v2Rows
	if st != 200 || json.Unmarshal(body, &all) != nil || len(all.Data) != 3 || len(all.Fields) != 6 || all.Meta["run_id"] == "" {
		t.Fatalf("results %d %s", st, body)
	}
	if c := all.Data[2]; c["crate"] != "C" || c["worth_usd"] != nil || c["is_fresh"] != true {
		t.Fatalf("row C %v", c)
	}

	// Rows answered now: the answers, by the same keys, and problem.
	st, _, body = fetch(t, srv, "POST", base+"/answers", own.jar.cookie, "application/json", []byte(`{"rows":[{"w":1.1,"h":0.9,"price":10},{"w":"oops","h":1,"price":7}]}`))
	var ans v2Rows
	if st != 200 || json.Unmarshal(body, &ans) != nil || len(ans.Data) != 2 {
		t.Fatalf("answers %d %s", st, body)
	}
	if a := ans.Data[0]; a["do_next"] != "Buy" || a["fruit"] != "apple" || a["problem"] != nil || a["worth_usd"] == nil {
		t.Fatalf("answer %v", a)
	}
	if a := ans.Data[1]; a["problem"] == nil || a["do_next"] != "Look" {
		t.Fatalf("answer with a problem %v", a)
	}

	// The first API stays as it was.
	st, _, body = fetch(t, srv, "GET", srv.URL+"/api/solutions/"+id+"/results/B", own.jar.cookie, "", nil)
	if st != 200 || !strings.Contains(string(body), `"Do next":"Skip"`) || !strings.Contains(string(body), `"crate_name":"B"`) {
		t.Fatalf("old lookup %d %s", st, body)
	}
}
