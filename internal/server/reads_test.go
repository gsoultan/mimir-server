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
	"fmt"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// indoShop is a file as Excel in Indonesian saves it: semicolons, dots
// between thousands and an unknown price here and there. kind follows the
// price.
func indoShop(n, from int) string {
	var b strings.Builder
	b.WriteString("harga;tanggal;lunas;kind\n")
	for i := from; i < from+n; i++ {
		v := 100 + i%100*50
		price, kind := fmt.Sprint(v), "murah"
		if v >= 1000 {
			price = fmt.Sprintf("%d.%03d", v/1000, v%1000)
		}
		if v >= 2500 {
			kind = "mahal"
		}
		if i%20 == 7 {
			price, kind = "N/A", "murah"
		}
		fmt.Fprintf(&b, "%s;%02d/%02d/2026;%s;%s\n", price, 1+i%28, 1+i%12, []string{"Ya", "tidak", "TIDAK"}[i%3], kind)
	}
	return b.String()
}

// An Indonesian file is read as people mean it, from the upload through
// teaching and asking to new rows.
func TestIndonesianFile(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	modelID, _ := teachFromFile(t, own, "Toko", indoShop(300, 0))
	columns := func() map[string]*mimirv1.Column {
		m, err := own.models.GetModel(ctx, connect.NewRequest(&mimirv1.GetModelRequest{Id: modelID}))
		if err != nil {
			t.Fatal(err)
		}
		out := map[string]*mimirv1.Column{}
		for _, c := range m.Msg.GetModel().GetColumns() {
			out[c.GetName()] = c
		}
		return out
	}
	cols := columns()
	if c := cols["harga"]; c.GetKind() != "number" || c.GetReads() != "comma" || !c.GetBlank() || c.GetMin() != 100 || c.GetMax() != 5050 {
		t.Fatalf("harga is %v", c)
	}
	if c := cols["lunas"]; c.GetKind() != "yesno" {
		t.Fatalf("lunas is %v", c)
	}
	ask := func(price string) map[string]float64 {
		r, err := own.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: modelID, TopK: 2, Fields: map[string]string{"harga": price, "tanggal": "14/05/2026", "lunas": "Ya"}}))
		if err != nil {
			t.Fatalf("asking with %q: %v", price, err)
		}
		out := map[string]float64{}
		for _, g := range r.Msg.GetGuesses() {
			out[g.GetLabel()] = float64(g.GetProbability())
		}
		return out
	}
	if low, high := ask("1.000"), ask("Rp 4.500"); low["murah"] < 0.5 || high["mahal"] < 0.5 {
		t.Fatalf("1.000 is %v and Rp 4.500 is %v", low, high)
	}
	if a, b := ask("4.500"), ask("4500"); a["mahal"] != b["mahal"] {
		t.Fatalf("4.500 is %v but 4500 is %v", a, b)
	}
	if a, b := ask("NULL"), ask(""); a["mahal"] != b["mahal"] {
		t.Fatalf("NULL is %v but empty is %v", a, b)
	}

	// New rows add on, read the way the first ones were: 4.500 and 4500
	// in one column would leave the dots unclear on their own.
	more := "harga;tanggal;lunas;kind\n" + strings.Repeat("950;01/11/2026;ya;murah\n4500;02/11/2026;tidak;mahal\n3.750;03/11/2026;ya;mahal\n", 5)
	r, err := own.datasets.RenewExamples(ctx, connect.NewRequest(&mimirv1.RenewExamplesRequest{ModelId: modelID, File: []byte(more), FileName: "baru.csv", Use: mimirv1.FileUse_FILE_USE_ADD}))
	if err != nil || r.Msg.GetCheck().GetLearnRows() != 315 {
		t.Fatalf("adding rows: %v, %v", r, err)
	}
	runner.Tick(ctx)
	if c := columns()["harga"]; c.GetReads() != "comma" || c.GetMax() != 5050 {
		t.Fatalf("after new rows harga is %v", c)
	}
}
