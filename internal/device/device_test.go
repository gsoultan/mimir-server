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

package device_test

import (
	"bytes"
	"context"
	"errors"
	"fmt"
	"strings"
	"testing"

	"github.com/gsoultan/mimir/io/mim"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/device"
	"github.com/gsoultan/mimir-server/internal/runtime"
)

// TestRunner loads a table model the way the browser does and asks it by
// column name.
func TestRunner(t *testing.T) {
	a, _ := arch.Lookup("table-mlp")
	spec := arch.Spec{InputShape: []int{3}, Labels: []string{"stays", "leaves"}}
	var buf bytes.Buffer
	if err := mim.Save(context.Background(), &buf, a.New(spec), nil); err != nil {
		t.Fatal(err)
	}
	m, err := device.ParseModel(`{"id":"m1","version":"v1","architecture":"table-mlp","inputShape":[3],"labels":["stays","leaves"],
		"columns":[{"name":"age","kind":"number","fill":40},{"name":"plan","kind":"category","values":["basic","pro"]}]}`)
	if err != nil {
		t.Fatal(err)
	}
	r := device.New()
	ctx := context.Background()
	if _, err := r.Predict(ctx, "m1", device.Question{}); !errors.Is(err, device.ErrNotLoaded) {
		t.Fatalf("before load: %v", err)
	}
	if err := r.Load(m, []byte("not a model")); err == nil {
		t.Fatal("a bad file loaded")
	}
	if err := r.Load(m, buf.Bytes()); err != nil {
		t.Fatal(err)
	}
	ans, err := r.Predict(ctx, "m1", device.Question{Fields: map[string]string{"age": "31", "plan": "pro"}})
	if err != nil {
		t.Fatal(err)
	}
	if len(ans.Guesses) != 2 || ans.Number {
		t.Fatalf("answer = %+v", ans)
	}
	if sum := ans.Guesses[0].Probability + ans.Guesses[1].Probability; sum < 0.99 || sum > 1.01 {
		t.Fatalf("probabilities add to %v", sum)
	}
	if _, err := r.Predict(ctx, "m1", device.Question{Fields: map[string]string{"age": "old"}}); err == nil || !strings.Contains(err.Error(), "needs a number") {
		t.Fatalf("bad number: %v", err)
	}
	if _, err := r.Predict(ctx, "m1", device.Question{Fields: map[string]string{"colour": "red"}}); err == nil || !strings.Contains(err.Error(), "no column") {
		t.Fatalf("unknown column: %v", err)
	}
	// The same model with a cut-off answers the way the server does.
	for _, pc := range []int{1, 99} {
		cm := m
		cm.ID = fmt.Sprintf("cut%d", pc)
		cm.Cutoff = &device.Cutoff{Label: "leaves", Percent: pc}
		if err := r.Load(cm, buf.Bytes()); err != nil {
			t.Fatal(err)
		}
		got, err := r.Predict(ctx, cm.ID, device.Question{Fields: map[string]string{"age": "31", "plan": "pro"}})
		if err != nil {
			t.Fatal(err)
		}
		var leaves float32
		for _, g := range got.Guesses {
			if g.Label == "leaves" {
				leaves = g.Probability
			}
		}
		if want := (runtime.Cutoff{Label: "leaves", Percent: pc}).Says(leaves); (got.Guesses[0].Label == "leaves") != want {
			t.Errorf("cut-off %d%%: said %s with leaves at %v", pc, got.Guesses[0].Label, leaves)
		}
		r.Unload(cm.ID)
	}
	r.Unload("m1")
	if _, err := r.Predict(ctx, "m1", device.Question{Input: []float32{1, 0, 1}}); !errors.Is(err, device.ErrNotLoaded) {
		t.Fatalf("after unload: %v", err)
	}
}
