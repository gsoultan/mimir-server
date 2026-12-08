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
	"math"
	"testing"

	"github.com/gsoultan/mimir/tensor"

	"github.com/gsoultan/mimir-server/internal/arch"
)

func near(a, b float64) bool { return math.Abs(a-b) < 1e-9 }

func TestScorerClasses(t *testing.T) {
	ctx := context.Background()
	s := &scorer{kind: string(arch.Class), labels: []string{"no", "yes"}, confusion: [][]int64{{0, 0}, {0, 0}}}
	// Four examples: no→no, no→yes, yes→yes, yes→yes.
	pred := tensor.FromSlice([]float32{2, 0, 0, 1, 0, 3, 1, 2}, 4, 2)
	target := tensor.FromSlice([]int32{0, 0, 1, 1}, 4)
	if err := s.Update(ctx, pred, target); err != nil {
		t.Fatal(err)
	}
	r := s.report()
	if r.Examples != 4 || !near(r.Accuracy, 0.75) || r.Confusion[0][1] != 1 || r.Confusion[1][1] != 2 {
		t.Fatalf("report %+v", r)
	}
	no, yes := r.Classes[0], r.Classes[1]
	if !near(no.Precision, 1) || !near(no.Recall, 0.5) || !near(yes.Precision, 2.0/3) || !near(yes.Recall, 1) || yes.Support != 2 {
		t.Fatalf("classes %+v", r.Classes)
	}
	if !near(r.MacroF1, (2.0/3+0.8)/2) || r.LogLoss <= 0 {
		t.Fatalf("macro F1 %v, log loss %v", r.MacroF1, r.LogLoss)
	}
}

func TestScorerRanked(t *testing.T) {
	ctx := context.Background()
	s := &scorer{kind: string(arch.Ranked), labels: []string{"a", "b", "c"}, confusion: make([][]int64, 3), k: 2, hits: make([]float64, 2)}
	for i := range s.confusion {
		s.confusion[i] = make([]int64, 3)
	}
	// The right answer ranks 1st, then 2nd, then 3rd.
	pred := tensor.FromSlice([]float32{3, 2, 1, 3, 2, 1, 3, 2, 1}, 3, 3)
	target := tensor.FromSlice([]int32{0, 1, 2}, 3)
	if err := s.Update(ctx, pred, target); err != nil {
		t.Fatal(err)
	}
	r := s.report()
	if r.K != 2 || !near(r.HitAt[0], 1.0/3) || !near(r.HitAt[1], 2.0/3) || !near(r.MRR, (1+0.5+1.0/3)/3) {
		t.Fatalf("report %+v", r)
	}
	if !near(r.NDCG, (1+1/math.Log2(3))/3) {
		t.Fatalf("NDCG %v", r.NDCG)
	}
}

func TestScorerNumbers(t *testing.T) {
	ctx := context.Background()
	s := &scorer{kind: string(arch.Number)}
	pred := tensor.FromSlice([]float32{10, 22, 30}, 3, 1)
	target := tensor.FromSlice([]float32{10, 20, 36}, 3, 1)
	if err := s.Update(ctx, pred, target); err != nil {
		t.Fatal(err)
	}
	r := s.report()
	if !near(r.MAE, 8.0/3) || !near(r.RMSE, math.Sqrt(40.0/3)) || !near(r.Within10, 2.0/3) || len(r.Points) != 3 {
		t.Fatalf("report %+v", r)
	}
	// Mean 22: spread 144+4+196 = 344.
	if !near(r.R2, 1-40.0/344) {
		t.Fatalf("R2 %v", r.R2)
	}
}

// scoreLabels scores examples of labels whose chance of label 1 is
// given, against their real answer, with a fresh scorer.
func scoreLabels(t *testing.T, labels []string, rows [][]float32, real []int32) *scorer {
	t.Helper()
	s, err := newScorer(arch.Architecture{Output: arch.Class}, labels)
	if err != nil {
		t.Fatal(err)
	}
	flat := make([]float32, 0, len(rows)*len(labels))
	for _, r := range rows {
		flat = append(flat, r...)
	}
	if err := s.Update(context.Background(), tensor.FromSlice(flat, len(rows), len(labels)), tensor.FromSlice(real, len(real))); err != nil {
		t.Fatal(err)
	}
	return s
}

func TestScorerCurves(t *testing.T) {
	// Every "yes" gets a higher chance of yes than every "no".
	s := scoreLabels(t, []string{"no", "yes"}, [][]float32{{3, 0}, {1, 0}, {0, 1}, {0, 3}}, []int32{0, 0, 1, 1})
	r := s.report()
	if len(r.Curves) != 2 || r.Curves[1].Label != "yes" || len(r.Curves[1].Real) != 100 {
		t.Fatalf("curves %+v", r.Curves)
	}
	var real, other int64
	for i := range r.Curves[1].Real {
		real += r.Curves[1].Real[i]
		other += r.Curves[1].Other[i]
	}
	if real != 2 || other != 2 {
		t.Fatalf("yes curve counts %d real, %d other; want 2 and 2", real, other)
	}
	// e^3/(1+e^3) ≈ 95.3%: the surest "yes" sits in step 95.
	if r.Curves[1].Real[95] != 1 {
		t.Fatalf("yes real steps %v", r.Curves[1].Real)
	}
	if !near(r.Classes[0].AUC, 1) || !near(r.Classes[1].AUC, 1) {
		t.Fatalf("AUC %v, %v; want 1", r.Classes[0].AUC, r.Classes[1].AUC)
	}

	// Backwards, it's always wrong.
	r = scoreLabels(t, []string{"no", "yes"}, [][]float32{{0, 3}, {0, 1}, {1, 0}, {3, 0}}, []int32{0, 0, 1, 1}).report()
	if !near(r.Classes[1].AUC, 0) {
		t.Fatalf("backwards AUC %v; want 0", r.Classes[1].AUC)
	}

	// The same chance for every example tells nothing: a half.
	r = scoreLabels(t, []string{"no", "yes"}, [][]float32{{0, 0}, {0, 0}, {0, 0}}, []int32{0, 1, 1}).report()
	if !near(r.Classes[1].AUC, 0.5) {
		t.Fatalf("tied AUC %v; want 0.5", r.Classes[1].AUC)
	}
}

func TestScorerCurvesOneSided(t *testing.T) {
	// Only "no" was scored: nothing to tell apart, so no AUC, but the
	// counts are still there to draw.
	r := scoreLabels(t, []string{"no", "yes"}, [][]float32{{2, 0}, {1, 0}}, []int32{0, 0}).report()
	if r.Classes[0].AUC != 0 || r.Classes[1].AUC != 0 || len(r.Curves) != 2 {
		t.Fatalf("one-sided %+v", r)
	}
}

func TestScorerCurvesManyLabels(t *testing.T) {
	labels := make([]string, maxConfusion+1)
	for i := range labels {
		labels[i] = string(rune('a'+i%26)) + string(rune('0'+i/26))
	}
	row := make([]float32, len(labels))
	r := scoreLabels(t, labels, [][]float32{row}, []int32{3}).report()
	if r.Curves != nil || r.Classes[3].AUC != 0 {
		t.Fatalf("with %d labels it kept curves: %d", len(labels), len(r.Curves))
	}
}

func TestScorerPointsSample(t *testing.T) {
	s, err := newScorer(arch.Architecture{Output: arch.Number}, nil)
	if err != nil {
		t.Fatal(err)
	}
	n := 5 * maxPoints
	guess, real := make([]float32, n), make([]float32, n)
	for i := range n {
		guess[i], real[i] = float32(i), float32(i)
	}
	if err := s.Update(context.Background(), tensor.FromSlice(guess, n, 1), tensor.FromSlice(real, n, 1)); err != nil {
		t.Fatal(err)
	}
	r := s.report()
	if len(r.Points) != maxPoints {
		t.Fatalf("%d points; want %d", len(r.Points), maxPoints)
	}
	late := 0
	for _, p := range r.Points {
		if p.Real >= maxPoints {
			late++
		}
	}
	// A fair sample keeps about four in five from after the first 200.
	if late < maxPoints/2 {
		t.Fatalf("only %d of %d points came after the first %d answers", late, maxPoints, maxPoints)
	}
}

func TestLabelCounts(t *testing.T) {
	// Five source rows; four picked, the last of them made up.
	e := &examples{rows: []int{0, 1, 3, 4}, cls: []int32{0, 1, 1, 0, 1}, made: 1}
	got := labelCounts(e, 2)
	if len(got) != 2 || got[0] != 2 || got[1] != 1 {
		t.Fatalf("counts %v; want [2 1]", got)
	}
	if labelCounts(&examples{rows: []int{0}, num: []float32{1}}, 2) != nil {
		t.Fatal("a number set has no label counts")
	}
}

func TestScorerBases(t *testing.T) {
	ctx := context.Background()
	s := &scorer{kind: string(arch.Number)}
	// Real 10, 20, 30; guesses 11, 18, 30. The average is 20.
	pred := tensor.FromSlice([]float32{11, 18, 30}, 3, 1)
	target := tensor.FromSlice([]float32{10, 20, 30}, 3, 1)
	if err := s.Update(ctx, pred, target); err != nil {
		t.Fatal(err)
	}
	r := s.report()
	if !near(r.MAPE, (0.1+0.1+0)/3) {
		t.Errorf("MAPE %v", r.MAPE)
	}
	if !near(r.BaseMAE, 20.0/3) || !near(r.BaseRMSE, math.Sqrt(200.0/3)) {
		t.Errorf("base MAE %v, base RMSE %v", r.BaseMAE, r.BaseRMSE)
	}
	if !near(r.BaseMAPE, (1+0+1.0/3)/3) || !near(r.BaseWithin10, 1.0/3) {
		t.Errorf("base MAPE %v, base within 10%% %v", r.BaseMAPE, r.BaseWithin10)
	}
	// R² and the base RMSE agree, as the API works one from the other.
	if got := r.RMSE / math.Sqrt(1-r.R2); !near(got, r.BaseRMSE) {
		t.Errorf("RMSE/√(1−R²) %v, base RMSE %v", got, r.BaseRMSE)
	}

	// A real answer of 0 has no share to miss by.
	z := &scorer{kind: string(arch.Number)}
	if err := z.Update(ctx, tensor.FromSlice([]float32{1, 2}, 2, 1), tensor.FromSlice([]float32{0, 2}, 2, 1)); err != nil {
		t.Fatal(err)
	}
	if r := z.report(); r.MAPE != 0 || r.BaseMAPE != 0 {
		t.Errorf("MAPE %v, base MAPE %v with a real 0", r.MAPE, r.BaseMAPE)
	}
}

func TestScorerClassBases(t *testing.T) {
	ctx := context.Background()
	c := &scorer{kind: string(arch.Class), labels: []string{"stays", "leaves"}, confusion: [][]int64{{0, 0}, {0, 0}}}
	// Three stay and one leaves; it gets every stayer and misses the leaver.
	pred := tensor.FromSlice([]float32{2, 0, 2, 0, 2, 0, 2, 0}, 4, 2)
	target := tensor.FromSlice([]int32{0, 0, 0, 1}, 4)
	if err := c.Update(ctx, pred, target); err != nil {
		t.Fatal(err)
	}
	r := c.report()
	if !near(r.Accuracy, 0.75) || !near(r.BalancedAccuracy, 0.5) {
		t.Errorf("accuracy %v, balanced %v", r.Accuracy, r.BalancedAccuracy)
	}
	want := -(0.75*math.Log(0.75) + 0.25*math.Log(0.25))
	if !near(r.BaseLogLoss, want) {
		t.Errorf("base log loss %v, want %v", r.BaseLogLoss, want)
	}
}
