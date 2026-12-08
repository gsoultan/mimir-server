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
	"cmp"
	"context"
	"fmt"
	"math"
	"math/rand/v2"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/gsoultan/mimir/tensor"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/ask"
	"github.com/gsoultan/mimir-server/internal/picture"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// fitCells teaches architecture name from csv and returns what it made
// and a function that answers a question by column name, as the server
// does.
func fitCells(t *testing.T, name, target string, csv string) (Result, func(fields map[string]string) []float32) {
	t.Helper()
	return fitCellsWith(t, name, target, csv, store.Settings{Epochs: 1})
}

// fitCellsWith is fitCells with settings of the test's own.
func fitCellsWith(t *testing.T, name, target string, csv string, set store.Settings) (Result, func(fields map[string]string) []float32) {
	t.Helper()
	ctx := context.Background()
	a, ok := arch.Lookup(name)
	if !ok || a.Learner == nil || a.Learner.Cells == nil {
		t.Fatalf("no cells learner %q", name)
	}
	src := Source{Kind: store.DatasetTable, CSV: []byte(csv), Target: target}
	res, err := Fit(ctx, Task{Arch: a, Source: src, Settings: set}, nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(res.History) != 1 || len(res.Spec.InputShape) != 1 || res.Spec.InputShape[0] != len(res.Features) {
		t.Fatalf("history %v, input %v for features %v", res.History, res.Spec.InputShape, res.Features)
	}
	mod, err := runtime.Build(a, res.Spec, res.Weights)
	if err != nil {
		t.Fatal(err)
	}
	return res, func(fields map[string]string) []float32 {
		t.Helper()
		x, err := ask.Encode(a, res.Columns, res.Features, fields, nil, nil)
		if err != nil {
			t.Fatal(err)
		}
		out, err := mod.Forward(tensor.FromSlice(x, 1, len(x))).Data[float32](ctx)
		if err != nil {
			t.Fatal(err)
		}
		return out
	}
}

func TestFindGroups(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("spend,visits,plan\n")
	r := rand.New(rand.NewPCG(1, 2))
	centers := [][2]float64{{10, 1}, {200, 4}, {50, 20}}
	plans := []string{"basic", "pro", "basic"}
	for i := range 600 {
		c := centers[i%3]
		fmt.Fprintf(&csv, "%.2f,%.1f,%s\n", c[0]*(1+0.08*r.NormFloat64()), c[1]*(1+0.08*r.NormFloat64()), plans[i%3])
	}
	res, ask := fitCells(t, "find-groups", "plan", csv.String())
	if len(res.Spec.Labels) != 3 {
		t.Fatalf("groups %v, want 3", res.Spec.Labels)
	}
	if !strings.HasPrefix(res.Spec.Labels[0], "Group 1") {
		t.Errorf("labels %v", res.Spec.Labels)
	}
	seen := map[int]bool{}
	for i, c := range centers {
		g := argmax(ask(map[string]string{"spend": fmt.Sprint(c[0]), "visits": fmt.Sprint(c[1]), "plan": plans[i]}))
		seen[g] = true
	}
	if len(seen) != 3 {
		t.Errorf("the three centers fall in groups %v", seen)
	}

	// The report says how the groups came out, for the run's pictures.
	rep := res.Report
	if rep == nil || rep.Kind != "groups" || rep.Groups == nil || rep.Examples != 600 || !rep.OnTraining || rep.SizeBytes == 0 {
		t.Fatalf("report %+v", rep)
	}
	g := rep.Groups
	if g.Rows != 600 || g.Chosen != 3 || g.Forced || len(g.Fits) != 7 || g.Fits[0].K != 2 || g.Fits[6].K != 8 {
		t.Fatalf("grouping rows %d chosen %d forced %v fits %v", g.Rows, g.Chosen, g.Forced, g.Fits)
	}
	for _, f := range g.Fits {
		if f.K != 3 && f.Score >= g.Fits[1].Score || f.Method != "k-means" && f.Method != "ward" {
			t.Errorf("fit %+v beats or matches 3 groups (%v)", f, g.Fits[1])
		}
	}
	if len(g.Groups) != 3 || len(g.Points) != 400 || g.Kept < 0.6 {
		t.Fatalf("%d groups, %d points, kept %.2f", len(g.Groups), len(g.Points), g.Kept)
	}
	total := 0
	for a, gr := range g.Groups {
		total += gr.Rows
		if gr.Name != res.Spec.Labels[a] || gr.Rows != 200 || gr.Fit < 0.5 || len(gr.Traits) == 0 {
			t.Errorf("group %d: %+v", a, gr)
		}
	}
	if total != 600 {
		t.Errorf("groups hold %d rows", total)
	}
}

// A grouping told how many groups to make makes that many, and still
// scores every number it tried.
func TestFindGroupsForced(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("spend,visits\n")
	r := rand.New(rand.NewPCG(5, 6))
	for i := range 300 {
		c := [][2]float64{{10, 1}, {200, 4}, {50, 20}}[i%3]
		fmt.Fprintf(&csv, "%.2f,%.1f\n", c[0]*(1+0.08*r.NormFloat64()), c[1]*(1+0.08*r.NormFloat64()))
	}
	a, _ := arch.Lookup("find-groups")
	src := Source{Kind: store.DatasetTable, CSV: []byte(csv.String())}
	res, err := Fit(context.Background(), Task{Arch: a, Source: src, Settings: store.Settings{Epochs: 1, Groups: 5}}, nil)
	if err != nil {
		t.Fatal(err)
	}
	g := res.Report.Groups
	if len(res.Spec.Labels) != 5 || g.Chosen != 5 || !g.Forced || len(g.Groups) != 5 || len(g.Fits) != 7 {
		t.Fatalf("labels %v, grouping chosen %d forced %v, %d groups, fits %v", res.Spec.Labels, g.Chosen, g.Forced, len(g.Groups), g.Fits)
	}
	best := slices.MaxFunc(g.Fits, func(a, b picture.Fit) int { return cmp.Compare(a.Score, b.Score) })
	if best.K != 3 {
		t.Errorf("best fit %+v, want 3 groups", best)
	}

	// The fewest rows a table may have still make 8 groups.
	src.CSV = []byte("spend,visits\n1,2\n3,4\n5,6\n7,8\n9,10\n11,12\n13,14\n15,16\n17,18\n19,20\n")
	res, err = Fit(context.Background(), Task{Arch: a, Source: src, Settings: store.Settings{Epochs: 1, Groups: 8}}, nil)
	if err != nil || len(res.Spec.Labels) != 8 || len(res.Report.Groups.Points) != 10 {
		t.Errorf("8 groups of 10 rows: %v, %v", res.Spec.Labels, err)
	}
}

func TestOddOne(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("machine,temp_c,vibration\n")
	r := rand.New(rand.NewPCG(3, 4))
	for i := range 2000 {
		fmt.Fprintf(&csv, "press-%d,%.2f,%.3f\n", i%3, 60+r.NormFloat64(), 0.3+0.02*r.NormFloat64())
	}
	res, ask := fitCells(t, "odd-one", "", csv.String())
	if len(res.Spec.Labels) != 1 || len(res.Columns) != 3 {
		t.Fatalf("labels %v, columns %v", res.Spec.Labels, res.Columns)
	}
	usual := ask(map[string]string{"machine": "press-1", "temp_c": "60.2", "vibration": "0.31"})[0]
	odd := ask(map[string]string{"machine": "press-1", "temp_c": "95", "vibration": "1.4"})[0]
	if !(usual < 0.55 && odd > 0.65) {
		t.Errorf("usual reading %v, odd one %v", usual, odd)
	}
}

func TestRecommend(t *testing.T) {
	// Two kinds of customer: tea people buy tea, coffee people coffee.
	tea := []string{"earl-grey", "sencha", "assam", "rooibos", "chai", "oolong"}
	coffee := []string{"espresso", "latte-beans", "decaf", "robusta", "mocha", "arabica"}
	var csv strings.Builder
	csv.WriteString("customer,when,item\n")
	r := rand.New(rand.NewPCG(5, 6))
	for u := range 300 {
		items := tea
		if u%2 == 1 {
			items = coffee
		}
		for _, k := range r.Perm(len(items))[:4] {
			fmt.Fprintf(&csv, "c-%d,2026-09-%02d,%s\n", u, 1+r.IntN(28), items[k])
		}
	}
	// One tea person who has bought only two.
	csv.WriteString("c-new,2026-09-30,earl-grey\nc-new,2026-09-30,sencha\n")
	res, ask := fitCells(t, "recommend", "item", csv.String())
	if len(res.Columns) != 1 || res.Columns[0].Name != "customer" {
		t.Fatalf("columns %v, want the customer", res.Columns)
	}
	if len(res.Spec.Labels) != 12 {
		t.Fatalf("items %v", res.Spec.Labels)
	}
	if acc := res.History[0].Accuracy; acc < 0.6 {
		t.Errorf("the held-out item is in the top %d %v of the time", 10, acc)
	}
	top := func(scores []float32, n int) []string {
		idx := make([]int, len(scores))
		for i := range idx {
			idx[i] = i
		}
		slices.SortFunc(idx, func(a, b int) int { return int(math.Copysign(1, float64(scores[b]-scores[a]))) })
		var out []string
		for _, i := range idx[:n] {
			out = append(out, res.Spec.Labels[i])
		}
		return out
	}
	for _, got := range top(ask(map[string]string{"customer": "c-new"}), 6) {
		if !slices.Contains(tea, got) {
			t.Errorf("a tea person gets %v", got)
		}
	}
	// Someone it hasn't seen still gets a list.
	if out := ask(map[string]string{"customer": "nobody"}); len(out) != 12 || math.IsNaN(float64(out[0])) {
		t.Errorf("a stranger's scores %v", out)
	}
}

func TestForecast(t *testing.T) {
	// Two stores selling with a weekly pattern: weekends sell double.
	week := []float64{10, 10, 10, 10, 12, 20, 20}
	var csv strings.Builder
	csv.WriteString("day,store,price,units\n")
	start := time.Date(2026, 1, 5, 0, 0, 0, 0, time.UTC) // a Monday
	const days = 182
	for d := range days {
		day := start.AddDate(0, 0, d)
		for s, size := range []float64{1, 3} {
			fmt.Fprintf(&csv, "%s,shop-%c,4.50,%g\n", day.Format("2006-01-02"), 'a'+s, size*week[d%7])
		}
	}
	res, ask := fitCells(t, "forecast", "units", csv.String())
	if len(res.Columns) != 2 || res.Columns[0].Name != "store" || res.Columns[1].Name != "days ahead" {
		t.Fatalf("columns %v, want the store and the days ahead", res.Columns)
	}
	if mae := res.History[0].MAE; !(mae < 2) {
		t.Errorf("mean error %v on the held-out days", mae)
	}
	// The day after the last is a Monday.
	next := start.AddDate(0, 0, days)
	for ahead := 1; ahead <= 7; ahead++ {
		want := week[int(next.AddDate(0, 0, ahead-1).Sub(start).Hours()/24)%7]
		a := ask(map[string]string{"store": "shop-a", "days ahead": fmt.Sprint(ahead)})[0]
		b := ask(map[string]string{"store": "shop-b", "days ahead": fmt.Sprint(ahead)})[0]
		total := ask(map[string]string{"days ahead": fmt.Sprint(ahead)})[0]
		if math.Abs(float64(a)-want) > 2 || math.Abs(float64(b)-3*want) > 5 || math.Abs(float64(total-a-b)) > 0.01 {
			t.Errorf("%d days ahead: shop a %v, shop b %v, total %v; want %v and %v", ahead, a, b, total, want, 3*want)
		}
	}
	// Past the horizon it answers the last day it forecast.
	far := ask(map[string]string{"store": "shop-a", "days ahead": "400"})[0]
	last := ask(map[string]string{"store": "shop-a", "days ahead": "30"})[0]
	if far != last {
		t.Errorf("400 days ahead %v, 30 days ahead %v", far, last)
	}
}

func TestCellsArchitectures(t *testing.T) {
	got := Architectures(store.Dataset{Kind: store.DatasetTable, NumberTarget: true, Labels: []string{"a", "b"}})
	for _, name := range []string{"find-groups", "odd-one", "recommend", "forecast"} {
		if !slices.Contains(got, name) {
			t.Errorf("a table offers %v, without %s", got, name)
		}
	}
	// Too many answers to pick from: still a recommender.
	got = Architectures(store.Dataset{Kind: store.DatasetTable})
	if slices.Contains(got, "forecast") || !slices.Contains(got, "recommend") || slices.Contains(got, "table-boost") {
		t.Errorf("a table of many text answers offers %v", got)
	}
	// A range needs a number to answer; look-alike, answers to pick from.
	got = Architectures(store.Dataset{Kind: store.DatasetTable, Labels: []string{"no", "yes"}})
	if slices.Contains(got, "number-range") || !slices.Contains(got, "look-alike") || !slices.Contains(got, "discount-response") {
		t.Errorf("a yes or no table offers %v", got)
	}
	got = Architectures(store.Dataset{Kind: store.DatasetTable, NumberTarget: true})
	if !slices.Contains(got, "number-range") || slices.Contains(got, "look-alike") {
		t.Errorf("a table of numbers offers %v", got)
	}
}

func TestBestAction(t *testing.T) {
	// Offers shown at random: the young buy after a discount, the older
	// after free delivery, and hardly anyone after the newsletter.
	var csv strings.Builder
	csv.WriteString("age,city,offer,bought\n")
	r := rand.New(rand.NewPCG(7, 8))
	offers := []string{"discount", "free-delivery", "newsletter"}
	for range 1500 {
		age := 18 + r.IntN(60)
		offer := offers[r.IntN(3)]
		p := 0.05
		switch {
		case offer == "discount" && age < 40:
			p = 0.6
		case offer == "free-delivery" && age >= 40:
			p = 0.5
		case offer != "newsletter":
			p = 0.15
		}
		bought := "no"
		if r.Float64() < p {
			bought = "yes"
		}
		fmt.Fprintf(&csv, "%d,%s,%s,%s\n", age, []string{"Oslo", "Lima"}[r.IntN(2)], offer, bought)
	}
	res, ask := fitCells(t, "best-action", "offer", csv.String())
	if len(res.Spec.Labels) != 3 || len(res.Columns) != 2 {
		t.Fatalf("actions %v, columns %v", res.Spec.Labels, res.Columns)
	}
	for _, tc := range []struct{ age, want string }{{"25", "discount"}, {"60", "free-delivery"}} {
		out := ask(map[string]string{"age": tc.age, "city": "Oslo"})
		if got := res.Spec.Labels[argmax(out)]; got != tc.want {
			t.Errorf("age %s: best %q (expected rewards %v for %v), want %q", tc.age, got, out, res.Spec.Labels, tc.want)
		}
	}
	if mae := res.History[0].MAE; !(mae > 0 && mae < 0.5) {
		t.Errorf("held-out mean error %v", mae)
	}
	if _, err := Fit(context.Background(), Task{Arch: mustArch(t, "best-action"), Source: Source{Kind: store.DatasetTable, CSV: []byte("age,offer\n1,a\n2,b\n"), Target: "offer"}, Settings: store.Settings{Epochs: 1}}, nil); err == nil {
		t.Error("learned actions with no reward column")
	}
}

func mustArch(t *testing.T, name string) arch.Architecture {
	t.Helper()
	a, ok := arch.Lookup(name)
	if !ok {
		t.Fatalf("no architecture %q", name)
	}
	return a
}

func TestRecommendNearby(t *testing.T) {
	// Bakeries in two cities 660 km apart buy different flours; cafés
	// buy coffee wherever they are.
	cities := [][2]float64{{-6.2, 106.8}, {-7.25, 112.75}}
	kinds := map[string][][]string{
		"bakery": {{"flour-a", "yeast-a", "butter-a", "sugar-a", "salt-a"}, {"flour-b", "yeast-b", "butter-b", "sugar-b", "salt-b"}},
		"cafe":   {{"beans", "milk", "cups", "syrup", "lids"}, {"beans", "milk", "cups", "syrup", "lids"}},
	}
	var csv strings.Builder
	csv.WriteString("customer_id,customer_category,latitude,longitude,quantity,product\n")
	r := rand.New(rand.NewPCG(3, 4))
	for u := range 240 {
		city, kind := u%2, []string{"bakery", "cafe"}[u/2%2]
		lat, lon := cities[city][0]+0.1*r.NormFloat64(), cities[city][1]+0.1*r.NormFloat64()
		items := kinds[kind][city]
		for _, k := range r.Perm(len(items))[:3] {
			fmt.Fprintf(&csv, "c-%d,%s,%.5f,%.5f,%d,%s\n", u, kind, lat, lon, 1+r.IntN(20), items[k])
		}
	}
	res, ask := fitCells(t, "recommend-nearby", "product", csv.String())
	names := make([]string, len(res.Columns))
	for i, c := range res.Columns {
		names[i] = c.Name
	}
	if !slices.Equal(names, []string{"customer_id", "customer_category", "latitude", "longitude", arch.RadiusColumn}) {
		t.Fatalf("columns %v", names)
	}
	if acc := res.History[0].Accuracy; acc < 0.9 {
		t.Errorf("the hidden product is in the top 10 %v of the time", acc)
	}
	top := func(scores []float32, n int) []string {
		idx := make([]int, len(scores))
		for i := range idx {
			idx[i] = i
		}
		slices.SortStableFunc(idx, func(a, b int) int { return int(math.Copysign(1, float64(scores[b]-scores[a]))) })
		var out []string
		for _, i := range idx[:n] {
			out = append(out, res.Spec.Labels[i])
		}
		return out
	}
	// c-0 is a bakery in the first city: it is offered the first city's
	// bakery products it hasn't bought, and never what it already buys.
	got := top(ask(map[string]string{"customer_id": "c-0", RadiusKm: "50"}), 2)
	for _, p := range got {
		if !strings.HasSuffix(p, "-a") {
			t.Errorf("a bakery in the first city is offered %v", got)
		}
	}
	// A lead: a bakery in the second city, known only by its place.
	lead := map[string]string{"customer_category": "bakery", "latitude": "-7.3", "longitude": "112.7", RadiusKm: "50"}
	for _, p := range top(ask(lead), 5) {
		if !strings.HasSuffix(p, "-b") {
			t.Errorf("a bakery lead in the second city is offered %s", p)
		}
	}
	// With a radius that takes in both cities, both cities' flours count.
	lead[RadiusKm] = "2000"
	if got := top(ask(lead), 10); !slices.Contains(got, "flour-a") || !slices.Contains(got, "flour-b") {
		t.Errorf("a wide search offers %v", got)
	}
	// A café lead gets café products.
	if got := top(ask(map[string]string{"customer_category": "cafe", "latitude": "-6.2", "longitude": "106.8"}), 5); slices.ContainsFunc(got, func(p string) bool { return strings.Contains(p, "-") }) {
		t.Errorf("a café is offered %v", got)
	}
	if out := ask(map[string]string{"customer_id": "nobody"}); len(out) != len(res.Spec.Labels) || math.IsNaN(float64(out[0])) {
		t.Errorf("a stranger's scores %v", out)
	}
}

const RadiusKm = arch.RadiusColumn

func TestTimeToEvent(t *testing.T) {
	// Busy shops reorder in about 10 days, quiet ones in about 60; each
	// was watched for up to 90 days, so many quiet ones haven't yet.
	var csv strings.Builder
	csv.WriteString("segment,visits_last_90d,days_watched,reordered\n")
	r := rand.New(rand.NewPCG(8, 9))
	for i := range 1500 {
		busy := i%2 == 0
		mean, visits := 60.0, r.IntN(3)
		if busy {
			mean, visits = 10, 3+r.IntN(5)
		}
		when, watch := r.ExpFloat64()*mean, 5+r.Float64()*85
		seg := map[bool]string{true: "busy", false: "quiet"}[busy]
		if when <= watch {
			fmt.Fprintf(&csv, "%s,%d,%.1f,yes\n", seg, visits, when)
		} else {
			fmt.Fprintf(&csv, "%s,%d,%.1f,no\n", seg, visits, watch)
		}
	}
	res, ask := fitCells(t, "time-to-event", "reordered", csv.String())
	if last := res.Columns[len(res.Columns)-1]; last.Name != arch.WithinColumn {
		t.Fatalf("columns %v", res.Columns)
	}
	if c := res.History[0].Accuracy; c < 0.6 { // two kinds of shop allow about 0.68
		t.Errorf("concordance %v", c)
	}
	chance := func(seg, visits, days string) float64 {
		out := ask(map[string]string{"segment": seg, "visits_last_90d": visits, arch.WithinColumn: days})
		return math.Exp(float64(out[0]))
	}
	busy7, quiet7, quiet60 := chance("busy", "5", "7"), chance("quiet", "1", "7"), chance("quiet", "1", "60")
	t.Logf("busy within 7 days %.2f, quiet %.2f, quiet within 60 %.2f", busy7, quiet7, quiet60)
	// Exponential: 1-e^(-7/10) is 0.50, 1-e^(-7/60) 0.11, 1-e^(-1) 0.63.
	if !(busy7 > 0.35 && busy7 < 0.65 && quiet7 < 0.25 && quiet60 > 0.45 && quiet60 < 0.8) {
		t.Errorf("chances off")
	}
}

func TestGoesTogether(t *testing.T) {
	// Breakfast orders hold bread with butter and jam; dinner orders
	// pasta with sauce and cheese; milk goes in either.
	breakfast := []string{"bread", "butter", "jam", "tea"}
	dinner := []string{"pasta", "sauce", "cheese", "wine"}
	var csv strings.Builder
	csv.WriteString("order_id,product,qty\n")
	r := rand.New(rand.NewPCG(7, 8))
	for o := range 600 {
		items := breakfast
		if o%2 == 1 {
			items = dinner
		}
		for _, k := range r.Perm(len(items))[:2+r.IntN(3)] {
			fmt.Fprintf(&csv, "o-%d,%s,%d\n", o, items[k], 1+r.IntN(3))
		}
		if r.Float64() < 0.6 {
			fmt.Fprintf(&csv, "o-%d,milk,1\n", o)
		}
	}
	res, ask := fitCells(t, "goes-together", "product", csv.String())
	if len(res.Columns) != 1 || res.Columns[0].Name != "product" || len(res.Spec.Labels) != 9 {
		t.Fatalf("columns %v, labels %v", res.Columns, res.Spec.Labels)
	}
	if acc := res.History[0].Accuracy; acc < 0.8 {
		t.Errorf("the held-out item is in the top 10 only %v of the time", acc)
	}
	top := func(scores []float32, n int) []string {
		idx := make([]int, len(scores))
		for i := range idx {
			idx[i] = i
		}
		slices.SortFunc(idx, func(a, b int) int { return int(math.Copysign(1, float64(scores[b]-scores[a]))) })
		var out []string
		for _, i := range idx[:n] {
			out = append(out, res.Spec.Labels[i])
		}
		return out
	}
	got := top(ask(map[string]string{"product": "bread"}), 3)
	for _, g := range got {
		if !slices.Contains(breakfast[1:], g) {
			t.Errorf("with bread goes %v", got)
		}
	}
	scores := ask(map[string]string{"product": "pasta"})
	if scores[slices.Index(res.Spec.Labels, "pasta")] > 0 {
		t.Errorf("pasta goes with itself")
	}
	if got := top(scores, 1)[0]; !slices.Contains(dinner[1:], got) {
		t.Errorf("with pasta goes %v", got)
	}
	// An item it hasn't seen gets what most orders hold: milk is in 6
	// in 10, each other item in fewer than 4.
	if got := top(ask(map[string]string{"product": "caviar"}), 1)[0]; got != "milk" {
		t.Errorf("with something unseen goes %v", got)
	}
}

func TestForecastShortSeries(t *testing.T) {
	// Twenty weeks of steady growth: too short for the trees to learn a
	// season from, so smoothing carries the trend on.
	var csv strings.Builder
	csv.WriteString("week,sales\n")
	start := time.Date(2026, 1, 5, 0, 0, 0, 0, time.UTC)
	for w := range 20 {
		fmt.Fprintf(&csv, "%s,%d\n", start.AddDate(0, 0, 7*w).Format("2006-01-02"), 100+10*w)
	}
	res, ask := fitCells(t, "forecast", "sales", csv.String())
	if len(res.Columns) != 1 || res.Columns[0].Name != "weeks ahead" {
		t.Fatalf("columns %v", res.Columns)
	}
	one := ask(map[string]string{"weeks ahead": "1"})[0]
	four := ask(map[string]string{"weeks ahead": "4"})[0]
	if math.Abs(float64(one)-300) > 15 || four <= one || math.Abs(float64(four)-330) > 30 {
		t.Errorf("one week ahead %v, four %v; want about 300 and 330", one, four)
	}
}

func TestOddOneLocal(t *testing.T) {
	// Small shops order a little and alike; distributors a lot and very
	// differently. An order of 30 is odd for a shop, though nearer the
	// shops than many distributors are to one another.
	var csv strings.Builder
	csv.WriteString("kind,units,lines\n")
	r := rand.New(rand.NewPCG(11, 12))
	for i := range 1200 {
		if i%2 == 0 {
			fmt.Fprintf(&csv, "shop,%.1f,%d\n", 10+r.NormFloat64(), 3+r.IntN(2))
		} else {
			fmt.Fprintf(&csv, "distributor,%.0f,%d\n", 400+150*r.NormFloat64(), 10+r.IntN(30))
		}
	}
	res, ask := fitCells(t, "odd-one-local", "", csv.String())
	if len(res.Spec.Labels) != 1 || len(res.Columns) != 3 {
		t.Fatalf("labels %v, columns %v", res.Spec.Labels, res.Columns)
	}
	usual := ask(map[string]string{"kind": "shop", "units": "10", "lines": "3"})[0]
	big := ask(map[string]string{"kind": "distributor", "units": "450", "lines": "20"})[0]
	odd := ask(map[string]string{"kind": "shop", "units": "30", "lines": "4"})[0]
	if !(usual < 0.6 && big < 0.6 && odd > 0.7) {
		t.Errorf("usual shop %v, usual distributor %v, odd shop %v", usual, big, odd)
	}
}

func TestForecastPatchyDemand(t *testing.T) {
	// A spare part: sold on about one day in five, 5 at a time, so about
	// one a day on average.
	var csv strings.Builder
	csv.WriteString("day,sold\n")
	start := time.Date(2026, 1, 5, 0, 0, 0, 0, time.UTC)
	r := rand.New(rand.NewPCG(13, 14))
	for d := range 200 {
		sold := 0
		if r.Float64() < 0.2 {
			sold = 5
		}
		fmt.Fprintf(&csv, "%s,%d\n", start.AddDate(0, 0, d).Format("2006-01-02"), sold)
	}
	_, ask := fitCells(t, "forecast", "sold", csv.String())
	var sum float32
	for ahead := 1; ahead <= 14; ahead++ {
		v := ask(map[string]string{"days ahead": fmt.Sprint(ahead)})[0]
		if v < 0 {
			t.Fatalf("%d days ahead %v", ahead, v)
		}
		sum += v
	}
	if math.Abs(float64(sum)-14) > 5 {
		t.Errorf("14 days sum to %v, want about 14", sum)
	}
}

// A forecast told the days off learns that sales drop on them, and
// forecasts the drop on one to come; without them it can't know.
func TestForecastDaysOff(t *testing.T) {
	start := time.Date(2025, 1, 1, 0, 0, 0, 0, time.UTC)
	const days = 400
	var off []store.DayOff
	isOff := map[int]bool{}
	for d := 17; d < days+30; d += 23 + d%7 {
		isOff[d] = true
		off = append(off, store.DayOff{Date: start.AddDate(0, 0, d).Format(time.DateOnly), Name: "Holiday"})
	}
	var csv strings.Builder
	csv.WriteString("date,sales\n")
	r := rand.New(rand.NewPCG(5, 6))
	for d := range days {
		v := 100 + 5*r.NormFloat64()
		if isOff[d] {
			v = 10 + r.NormFloat64()
		}
		fmt.Fprintf(&csv, "%s,%.1f\n", start.AddDate(0, 0, d).Format(time.DateOnly), v)
	}
	ahead := 0
	for d := days; d < days+30; d++ {
		if isOff[d] {
			ahead = d - days + 1
			break
		}
	}
	if ahead == 0 {
		t.Fatal("no day off to come")
	}
	step := map[string]string{"days ahead": strconv.Itoa(ahead)}
	_, with := fitCellsWith(t, "forecast", "sales", csv.String(), store.Settings{Epochs: 1, DaysOff: off})
	_, without := fitCells(t, "forecast", "sales", csv.String())
	if got := with(step)[0]; got > 50 {
		t.Errorf("with days off, %d days ahead (a day off) forecasts %v; want under 50", ahead, got)
	}
	if got := without(step)[0]; got < 70 {
		t.Errorf("without days off, %d days ahead forecasts %v; want about 100", ahead, got)
	}
	if got := with(map[string]string{"days ahead": strconv.Itoa(ahead + 1)})[0]; got < 70 {
		t.Errorf("the day after the day off forecasts %v; want about 100", got)
	}
}
