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
	"math/rand/v2"
	"strings"
	"testing"

	"github.com/gsoultan/mimir/tensor"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// eitherTable has an answer y no less than 0: a sum of many columns when
// smooth, which a network learns well from few rows, and otherwise a step
// that changes with a category, which trees do.
func eitherTable(smooth bool) string {
	r := rand.New(rand.NewPCG(4, 4))
	var b strings.Builder
	b.WriteString("a,b,c,d,e,f,k,y\n")
	for range 1500 {
		x := make([]float64, 6)
		sum := 0.0
		for i := range x {
			x[i] = r.Float64()
			sum += x[i] * float64(i+1)
		}
		k := r.IntN(30)
		y := max(0, 10*(sum-8))
		if !smooth {
			y = float64((k*7)%11) * 10
			if x[0] > 0.5 && k%2 == 0 {
				y = 0
			}
		}
		fmt.Fprintf(&b, "%.4f,%.4f,%.4f,%.4f,%.4f,%.4f,k%d,%.3f\n", x[0], x[1], x[2], x[3], x[4], x[5], k, y)
	}
	return b.String()
}

func TestEitherKeepsTheBetter(t *testing.T) {
	ctx := context.Background()
	a, ok := arch.Lookup("number-either")
	if !ok {
		t.Fatal("no number-either")
	}
	for _, c := range []struct {
		smooth bool
		want   string
	}{{true, "network"}, {false, "boost"}} {
		src := Source{Kind: store.DatasetTable, CSV: []byte(eitherTable(c.smooth)), Target: "y"}
		set := TableDefaults
		set.Epochs = 1
		res, err := Fit(ctx, Task{Arch: a, Source: src, Settings: set}, nil)
		if err != nil {
			t.Fatal(err)
		}
		m := res.Report.Method
		if m == nil || m.Kind != c.want || len(m.Trials) != 2 {
			t.Fatalf("smooth %v: kept %+v, want the %s", c.smooth, m, c.want)
		}
		if m.Trials[0].Kind != c.want || !(m.Trials[0].Score < m.Trials[1].Score) {
			t.Errorf("smooth %v: trials %+v, want the one kept first", c.smooth, m.Trials)
		}
		if len(res.History) != 1 || res.History[0].Epoch != 1 {
			t.Errorf("smooth %v: history %+v, want one pass", c.smooth, res.History)
		}
		// What is saved loads by the model type's name, whichever was
		// kept, and never answers below 0.
		mod, err := runtime.Build(a, res.Spec, res.Weights)
		if err != nil {
			t.Fatal(err)
		}
		row := make([]float32, len(res.Features))
		out, err := mod.Forward(tensor.FromSlice(row, 1, len(row))).Data[float32](ctx)
		if err != nil {
			t.Fatal(err)
		}
		if !(out[0] >= 0) {
			t.Errorf("smooth %v: %v for a row whose real answer is 0", c.smooth, out[0])
		}
	}
}

func TestEitherWithRulesKeepsTrees(t *testing.T) {
	a, _ := arch.Lookup("number-either")
	src := Source{Kind: store.DatasetTable, CSV: []byte(eitherTable(true)), Target: "y"}
	set := TableDefaults
	set.Epochs, set.Rules = 1, arch.FormatRules(map[string]int{"a": arch.Up})
	res, err := Fit(context.Background(), Task{Arch: a, Source: src, Settings: set}, nil)
	if err != nil {
		t.Fatal(err)
	}
	if res.Report.Method != nil {
		t.Errorf("a network can't keep a rule, but one was tried: %+v", res.Report.Method)
	}
}
