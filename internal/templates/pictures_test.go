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

package templates

import (
	"fmt"
	"math"
	"math/rand/v2"
	"slices"
	"strings"
	"testing"

	"google.golang.org/protobuf/proto"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/training"
)

func table(t *testing.T, csv string) *training.Table {
	t.Helper()
	tab, err := training.ParseTable(strings.NewReader(csv), "", nil)
	if err != nil {
		t.Fatal(err)
	}
	return tab
}

// churn writes n rows where days says most about leaving, twin follows
// days, noise says nothing, plan says a little, id is different in every
// row and note is text.
func churn(n int) string {
	r := rand.New(rand.NewPCG(7, 7))
	var b strings.Builder
	b.WriteString("id,days,twin,noise,plan,note,churned\n")
	words := []string{"slow app today", "great support thanks", "price went up again", "fine"}
	for i := range n {
		days := r.IntN(60)
		left := days > 30 && r.Float64() < 0.85 || days <= 30 && r.Float64() < 0.1
		plan := []string{"basic", "pro", "team"}[r.IntN(3)]
		if left && r.Float64() < 0.3 {
			plan = "basic"
		}
		fmt.Fprintf(&b, "C%05d,%d,%d,%.3f,%s,%s,%s\n", i, days, days*2+r.IntN(3), r.Float64(), plan, words[r.IntN(len(words))], map[bool]string{true: "yes", false: "no"}[left])
	}
	return b.String()
}

func signal(p *mimirv1.DataPictures, name string) *mimirv1.ColumnSignal {
	for _, s := range p.Signals {
		if s.Column == name {
			return s
		}
	}
	return nil
}

func TestPicturesYesNo(t *testing.T) {
	tab := table(t, churn(1200))
	p := Pictures(tab)
	if p == nil {
		t.Fatal("no pictures")
	}
	if p.Rows != 1200 {
		t.Errorf("rows %d", p.Rows)
	}
	// What says most about the answer, and what says nothing.
	if s := p.Signals[0].Column; s != "days" && s != "twin" {
		t.Errorf("first signal %s, want days or twin: %v", s, p.Signals)
	}
	days, noise, plan := signal(p, "days"), signal(p, "noise"), signal(p, "plan")
	if days == nil || noise == nil || plan == nil {
		t.Fatalf("missing signals: %v", p.Signals)
	}
	if days.Score < 0.2 || noise.Score > 0.03 || plan.Score <= noise.Score || plan.Score >= days.Score {
		t.Errorf("scores days %.3f plan %.3f noise %.3f", days.Score, plan.Score, noise.Score)
	}
	if p.RisingAnswer != "yes" || days.WithAnswer == nil || *days.WithAnswer < 0.5 {
		t.Errorf("rising %q with %v", p.RisingAnswer, days.WithAnswer)
	}
	if plan.WithAnswer != nil {
		t.Error("a category column has no direction")
	}
	// Text and IDs aren't drawn.
	if !slices.Equal(p.LeftOut, []string{"id", "note"}) {
		t.Errorf("left out %v", p.LeftOut)
	}
	if signal(p, "id") != nil || signal(p, "note") != nil {
		t.Error("id or note scored")
	}
	// days and twin go together; noise goes with nothing.
	at := func(a, b string) float32 {
		i, j := slices.Index(p.Together, a), slices.Index(p.Together, b)
		if i < 0 || j < 0 {
			t.Fatalf("together %v lacks %s or %s", p.Together, a, b)
		}
		return p.Matrix[i*len(p.Together)+j]
	}
	if len(p.Matrix) != len(p.Together)*len(p.Together) || slices.Contains(p.Together, "plan") {
		t.Fatalf("together %v, matrix %d", p.Together, len(p.Matrix))
	}
	if at("days", "twin") < 0.95 || at("twin", "days") != at("days", "twin") || math.Abs(float64(at("days", "noise"))) > 0.1 || at("noise", "noise") != 1 {
		t.Errorf("matrix %v %v", p.Together, p.Matrix)
	}
	// The map: two colours, a sample of rows, near rows share answers.
	if !slices.Equal(p.MapAnswers, []string{"no", "yes"}) {
		t.Errorf("map answers %v", p.MapAnswers)
	}
	if len(p.Points) != 400 {
		t.Errorf("%d points", len(p.Points))
	}
	if p.MapKept <= 0 || p.MapKept > 1 {
		t.Errorf("kept %v", p.MapKept)
	}
	if p.MapNeighbours <= p.MapChance+0.1 {
		t.Errorf("neighbours %.2f, chance %.2f", p.MapNeighbours, p.MapChance)
	}
	if len(p.AnswerBins) != 0 {
		t.Error("label answers have no bins")
	}
	// The same table always draws the same pictures.
	if !proto.Equal(p, Pictures(table(t, churn(1200)))) {
		t.Error("pictures differ between two checks of the same table")
	}
}

func TestPicturesRareAnswerOnMap(t *testing.T) {
	var b strings.Builder
	b.WriteString("a,b,label\n")
	r := rand.New(rand.NewPCG(3, 3))
	for i := range 3000 {
		label := "common"
		if i%100 == 0 {
			label = "rare"
		}
		fmt.Fprintf(&b, "%.3f,%.3f,%s\n", r.Float64(), r.Float64(), label)
	}
	p := Pictures(table(t, b.String()))
	rare := 0
	for _, pt := range p.Points {
		if pt.Answer == 1 {
			rare++
		}
	}
	// 30 rare rows in all; at random 400 of 3,000 would show about 4.
	if rare < 25 {
		t.Errorf("only %d rare points on the map", rare)
	}
}

func TestPicturesNumberAnswer(t *testing.T) {
	r := rand.New(rand.NewPCG(5, 5))
	var b strings.Builder
	b.WriteString("size,rooms,age,price\n")
	for i := range 800 {
		size := 40 + r.Float64()*160
		price := size*3 + r.NormFloat64()*20
		if i == 10 {
			price = 1e6 // a typo
		}
		fmt.Fprintf(&b, "%.1f,%d,%d,%.1f\n", size, 1+int(size/40), r.IntN(80), price)
	}
	p := Pictures(table(t, b.String()))
	if p.Signals[0].Column != "size" || p.Signals[0].WithAnswer == nil || *p.Signals[0].WithAnswer < 0.9 {
		t.Errorf("signals %v", p.Signals)
	}
	if a := signal(p, "age"); a.Score > 0.03 {
		t.Errorf("age %.3f", a.Score)
	}
	if p.RisingAnswer != "" || len(p.MapAnswers) != 0 {
		t.Errorf("rising %q, map answers %v", p.RisingAnswer, p.MapAnswers)
	}
	if len(p.AnswerBins) != 20 || !p.AnswerClipped {
		t.Fatalf("bins %d clipped %v", len(p.AnswerBins), p.AnswerClipped)
	}
	total := int64(0)
	for i, bin := range p.AnswerBins {
		total += bin.Count
		if bin.To <= bin.From || i > 0 && bin.From != p.AnswerBins[i-1].To {
			t.Errorf("bin %d %v", i, bin)
		}
	}
	if total != 800 || p.AnswerBins[19].To > 1000 {
		t.Errorf("bins hold %d rows, end at %v", total, p.AnswerBins[19].To)
	}
	for _, pt := range p.Points {
		if pt.Answer != -1 {
			t.Fatal("number answers have no colour place")
		}
	}
	if p.MapNeighbours < 0.5 || p.MapChance != 0 {
		t.Errorf("neighbours %.2f chance %.2f", p.MapNeighbours, p.MapChance)
	}
}

func TestPicturesEdges(t *testing.T) {
	rows := func(n int, row func(i int) string, header string) string {
		var b strings.Builder
		b.WriteString(header + "\n")
		for i := range n {
			b.WriteString(row(i) + "\n")
		}
		return b.String()
	}
	t.Run("too few rows", func(t *testing.T) {
		if p := Pictures(table(t, rows(19, func(i int) string { return fmt.Sprintf("%d,%d", i, i%2) }, "a,b"))); p != nil {
			t.Errorf("pictures from 19 rows: %v", p)
		}
		if Pictures(nil) != nil {
			t.Error("pictures of nothing")
		}
	})
	t.Run("one answer", func(t *testing.T) {
		// An upload with one answer is refused; a table that says it
		// anyway draws no signals rather than failing.
		tab := table(t, rows(50, func(i int) string { return fmt.Sprintf("%d,%d,k%d", i%7, i%5, i%2) }, "a,b,y"))
		clear(tab.Y)
		p := Pictures(tab)
		if p == nil || len(p.Signals) != 0 || len(p.Points) == 0 || p.MapNeighbours != 0 {
			t.Errorf("one answer: %v", p)
		}
	})
	t.Run("one column", func(t *testing.T) {
		p := Pictures(table(t, rows(50, func(i int) string { return fmt.Sprintf("%d,%d", i%9, i%2) }, "a,y")))
		if len(p.Signals) != 1 || len(p.Together) != 0 || len(p.Points) != 0 {
			t.Errorf("one column: %v", p)
		}
	})
	t.Run("flat columns", func(t *testing.T) {
		p := Pictures(table(t, rows(50, func(i int) string { return fmt.Sprintf("1,,x,%d", i%2) }, "a,b,c,y")))
		if len(p.Together) != 0 || len(p.Points) != 0 {
			t.Errorf("flat columns drawn: %v", p)
		}
		for _, s := range p.Signals {
			if s.Score != 0 || s.WithAnswer != nil {
				t.Errorf("flat column %v", s)
			}
		}
	})
	t.Run("only text", func(t *testing.T) {
		p := Pictures(table(t, rows(40, func(i int) string {
			return fmt.Sprintf("this is a longer message number %d with many words in it,%d", i, i%2)
		}, "msg,y")))
		if len(p.Signals) != 0 || len(p.Points) != 0 || !slices.Equal(p.LeftOut, []string{"msg"}) {
			t.Errorf("text: %v", p)
		}
	})
	t.Run("many answers", func(t *testing.T) {
		p := Pictures(table(t, rows(900, func(i int) string { return fmt.Sprintf("%d,%d,k%d", i%13, i%7, i%9) }, "a,b,y")))
		if len(p.MapAnswers) != 6 || !slices.ContainsFunc(p.Points, func(pt *mimirv1.MapPoint) bool { return pt.Answer == -1 }) {
			t.Errorf("map answers %v", p.MapAnswers)
		}
	})
	t.Run("many rows", func(t *testing.T) {
		p := Pictures(table(t, rows(7000, func(i int) string { return fmt.Sprintf("%d,%d,%d", i%31, i%17, i%2) }, "a,b,y")))
		if p.Rows != pictureRows || len(p.Points) != mapPoints {
			t.Errorf("rows %d points %d", p.Rows, len(p.Points))
		}
	})
}

func TestStepsAndRanks(t *testing.T) {
	if got := steps([]float64{1, 1, 1, 1, 2, 2, 3, 4, 5, 6}, 5); !slices.Equal(got, []int{0, 0, 0, 0, 1, 1, 2, 2, 3, 3}) && got[0] != got[3] {
		t.Errorf("steps %v", got)
	}
	if got := rank([]float64{3, 1, 1, 2}); !slices.Equal(got, []float64{4, 1.5, 1.5, 3}) {
		t.Errorf("rank %v", got)
	}
	if spearman([]float64{1, 2, 3}, []float64{10, 100, 1000}) != 1 || pearson([]float64{1, 1}, []float64{1, 2}) != 0 {
		t.Error("spearman or pearson")
	}
	a, b := []int{0, 0, 1, 1}, []int{0, 0, 1, 1}
	if m := mutual(a, b); math.Abs(m-math.Log(2)) > 1e-9 || entropy(a) != m {
		t.Errorf("mutual %v entropy %v", m, entropy(a))
	}
}
