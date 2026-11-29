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
	"net/http"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
)

// TestAnswerByCutoff has a yes/no model say the rarer answer from a
// chance below a half, and checks every place it answers says the same.
func TestAnswerByCutoff(t *testing.T) {
	ctx := context.Background()
	srv := newServer(t)
	own := owner(t, srv)
	modelID, _ := trainFruit(t, own)
	runScorings(t)

	getModel := func() *mimirv1.Model {
		t.Helper()
		m, err := own.models.GetModel(ctx, connect.NewRequest(&mimirv1.GetModelRequest{Id: modelID}))
		if err != nil {
			t.Fatal(err)
		}
		return m.Msg.GetModel()
	}
	if c := getModel().GetCutoff(); c != nil {
		t.Fatalf("a new model has a cut-off: %v", c)
	}
	ask := func(width, height string) *mimirv1.PredictResponse {
		t.Helper()
		p, err := own.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: modelID, Fields: map[string]string{"width": width, "height": height}}))
		if err != nil || len(p.Msg.GetGuesses()) != 2 {
			t.Fatalf("Predict = %v, %v", p, err)
		}
		return p.Msg
	}
	chance := func(p *mimirv1.PredictResponse, label string) float32 {
		for _, g := range p.GetGuesses() {
			if g.GetLabel() == label {
				return g.GetProbability()
			}
		}
		t.Fatalf("no %s in %v", label, p.GetGuesses())
		return 0
	}

	// The row it is least sure about: what it says, and the other answer
	// and that answer's chance in whole percent.
	var w, h string
	var before *mimirv1.PredictResponse
	for _, xy := range [][2]string{{"0", "0"}, {"0.1", "-0.1"}, {"-0.1", "0.1"}, {"0.3", "0.2"}, {"-0.3", "-0.2"}} {
		p := ask(xy[0], xy[1])
		if before == nil || p.GetGuesses()[1].GetProbability() > before.GetGuesses()[1].GetProbability() {
			w, h, before = xy[0], xy[1], p
		}
	}
	said, other := before.GetGuesses()[0].GetLabel(), before.GetGuesses()[1].GetLabel()
	pct := int32(before.GetGuesses()[1].GetProbability() * 100)
	if pct < 1 {
		t.Skipf("the model is sure of every middle row (%v)", before.GetGuesses())
	}

	// Bad cut-offs are refused with a reason.
	set := func(c clients, label string, percent int32) (*mimirv1.Model, error) {
		res, err := c.models.SetModelCutoff(ctx, connect.NewRequest(&mimirv1.SetModelCutoffRequest{ModelId: modelID, Label: label, Percent: percent}))
		if err != nil {
			return nil, err
		}
		return res.Msg.GetModel(), nil
	}
	for _, bad := range []struct {
		label   string
		percent int32
	}{{other, 100}, {other, -1}, {"plum", 30}, {"", 30}} {
		if _, err := set(own, bad.label, bad.percent); code(err) != connect.CodeInvalidArgument {
			t.Errorf("%q at %d%%: %v", bad.label, bad.percent, err)
		}
	}
	digits := createModel(t, own, "Digits", "mnist-mlp")
	if _, err := own.models.SetModelCutoff(ctx, connect.NewRequest(&mimirv1.SetModelCutoffRequest{ModelId: digits.GetId(), Label: "7", Percent: 30})); code(err) != connect.CodeFailedPrecondition || !strings.Contains(err.Error(), "exactly two") {
		t.Errorf("ten answers: %v", err)
	}
	if _, err := own.models.SetModelCutoff(ctx, connect.NewRequest(&mimirv1.SetModelCutoffRequest{ModelId: "nope", Label: other, Percent: 30})); code(err) != connect.CodeNotFound {
		t.Errorf("no such model: %v", err)
	}
	// Someone who may only use the model can't change how it answers.
	if _, err := own.users.CreateUser(ctx, connect.NewRequest(&mimirv1.CreateUserRequest{Email: "v@example.com", Name: "V", Password: password, Access: &mimirv1.Access{Role: mimirv1.Role_ROLE_VIEWER, AllModels: true}})); err != nil {
		t.Fatal(err)
	}
	viewer := signIn(t, srv, "v@example.com")
	if _, err := set(viewer, other, pct); code(err) != connect.CodePermissionDenied {
		t.Errorf("viewer: %v", err)
	}
	if c := getModel().GetCutoff(); c != nil {
		t.Fatalf("a refused cut-off was kept: %v", c)
	}

	// At the other answer's own chance it says that one, with the same
	// chances as before.
	m, err := set(own, other, pct)
	if err != nil || m.GetCutoff().GetLabel() != other || m.GetCutoff().GetPercent() != pct {
		t.Fatalf("SetModelCutoff = %v, %v", m.GetCutoff(), err)
	}
	after := ask(w, h)
	if after.GetGuesses()[0].GetLabel() != other || chance(after, other) != chance(before, other) || chance(after, said) != chance(before, said) {
		t.Fatalf("at %d%% for %s: before %v, after %v", pct, other, before.GetGuesses(), after.GetGuesses())
	}
	// A row it is sure of still gets the likelier answer.
	sure := ask("1.2", "1")
	if sure.GetGuesses()[0].GetLabel() != "apple" && chance(sure, "pear")*100 < float32(pct) {
		t.Fatalf("sure row: %v", sure.GetGuesses())
	}
	// A viewer asking gets the same answer, and sees the cut-off.
	vp, err := viewer.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: modelID, Fields: map[string]string{"width": w, "height": h}}))
	if err != nil || vp.Msg.GetGuesses()[0].GetLabel() != other {
		t.Fatalf("viewer asks: %v, %v", vp, err)
	}
	// Asked why, it explains the answer it gave.
	why, err := own.predict.Explain(ctx, connect.NewRequest(&mimirv1.ExplainRequest{ModelId: modelID, Fields: map[string]string{"width": w, "height": h}}))
	if err != nil || why.Msg.GetLabel() != other {
		t.Fatalf("Explain = %v, %v", why, err)
	}
	// Scoring a table says the same.
	sc := mimirv1connect.NewScoringServiceClient(srv.Client(), srv.URL, connect.WithInterceptors(own.jar))
	c, err := sc.CreateScoring(ctx, connect.NewRequest(&mimirv1.CreateScoringRequest{ModelId: modelID, Csv: []byte("width,height\n" + w + "," + h + "\n")}))
	if err != nil {
		t.Fatal(err)
	}
	done := waitScoring(t, sc, c.Msg.GetScoring().GetId())
	status, rows := download(t, srv, srv.URL+"/api/scorings/"+done.GetScoring().GetId()+"/results", own.jar.cookie)
	if status != http.StatusOK || len(rows) != 2 || rows[1][2] != other {
		t.Fatalf("scoring %d: %v", status, rows)
	}

	// One step above its chance, it says the likelier again.
	if pct < 99 {
		if _, err := set(own, other, pct+1); err != nil {
			t.Fatal(err)
		}
		if got := ask(w, h).GetGuesses()[0].GetLabel(); got != said {
			t.Fatalf("at %d%%: said %s", pct+1, got)
		}
	}
	// Saving the same again changes nothing; 0 turns it off, whatever the
	// label sent.
	if _, err := set(own, other, pct); err != nil {
		t.Fatal(err)
	}
	if m, err := set(own, "plum", 0); err != nil || m.GetCutoff() != nil {
		t.Fatalf("off: %v, %v", m.GetCutoff(), err)
	}
	if getModel().GetCutoff() != nil || ask(w, h).GetGuesses()[0].GetLabel() != said {
		t.Fatal("off still answers by the cut-off")
	}
	// Turning off what is already off is fine.
	if _, err := set(own, "", 0); err != nil {
		t.Fatal(err)
	}
}
