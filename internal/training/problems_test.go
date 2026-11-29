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
	"errors"
	"fmt"
	"math"
	"math/rand/v2"
	"slices"
	"strings"
	"testing"
	"time"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
)

// fitFails fits name to csv and returns the error it must give.
func fitFails(t *testing.T, name, target, csv string) error {
	t.Helper()
	a, _ := arch.Lookup(name)
	_, err := Fit(context.Background(), Task{Arch: a, Source: Source{Kind: store.DatasetTable, CSV: []byte(csv), Target: target}, Settings: store.Settings{Epochs: 1}}, nil)
	if err == nil {
		t.Fatalf("%s learned from a table it should refuse", name)
	}
	if !errors.Is(err, ErrBadTable) {
		t.Errorf("error %v is not a bad table", err)
	}
	return err
}

func TestFewAnswers(t *testing.T) {
	// Tickets are billing when the amount is high and about a refund,
	// delivery when there is a tracking number, otherwise account. Only
	// 1 in 25 has been sorted by hand.
	var csv strings.Builder
	csv.WriteString("ticket,amount,has_tracking,channel,topic\n")
	r := rand.New(rand.NewPCG(7, 8))
	for i := range 3000 {
		amount, track := r.Float64()*200, r.IntN(2) == 0
		topic := "account"
		switch {
		case track && amount < 120:
			topic = "delivery"
		case amount >= 120:
			topic = "billing"
		}
		if r.Float64() < 0.05 {
			topic = []string{"account", "billing", "delivery"}[r.IntN(3)]
		}
		if i%25 != 0 {
			topic = ""
		}
		fmt.Fprintf(&csv, "T%d,%.2f,%v,%s,%s\n", i, amount, track, []string{"email", "chat"}[r.IntN(2)], topic)
	}
	res, ask := fitCells(t, "few-answers", "topic", csv.String())
	if strings.Join(res.Spec.Labels, ",") != "account,billing,delivery" {
		t.Fatalf("labels %v", res.Spec.Labels)
	}
	if a := res.History[0].Accuracy; a < 0.75 {
		t.Errorf("accuracy on kept-aside answers %v", a)
	}
	for _, c := range []struct {
		fields map[string]string
		want   int
	}{
		{map[string]string{"amount": "180", "has_tracking": "no", "channel": "email"}, 1},
		{map[string]string{"amount": "30", "has_tracking": "yes", "channel": "chat"}, 2},
		{map[string]string{"amount": "40", "has_tracking": "no", "channel": "chat"}, 0},
	} {
		if out := ask(c.fields); argmax(out) != c.want {
			t.Errorf("%v: %v, want %s", c.fields, out, res.Spec.Labels[c.want])
		}
	}
}

func TestFewAnswersRefuses(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("amount,topic\n")
	for i := range 200 {
		topic := ""
		if i%10 == 0 {
			topic = "billing"
		}
		fmt.Fprintf(&csv, "%d,%s\n", i, topic)
	}
	if err := fitFails(t, "few-answers", "topic", csv.String()); !strings.Contains(err.Error(), "at least 2 answers") {
		t.Errorf("one answer: %v", err)
	}
}

func TestFewAnswersOffered(t *testing.T) {
	d := store.Dataset{Kind: store.DatasetTable, Labels: []string{"a", "b"}}
	if slices.Contains(Architectures(d), "few-answers") {
		t.Errorf("offered for a table where every row has an answer")
	}
	d.Skipped = 500
	if !slices.Contains(Architectures(d), "few-answers") {
		t.Errorf("not offered for a table with %d rows without an answer", d.Skipped)
	}
}

func TestWhoToTarget(t *testing.T) {
	// Students buy because of the coupon; retirees buy anyway; workers
	// rarely buy either way. Who got the coupon was picked at random.
	var csv strings.Builder
	csv.WriteString("customer,segment,visits,got_coupon,bought\n")
	r := rand.New(rand.NewPCG(9, 10))
	for i := range 4000 {
		seg := []string{"student", "retiree", "worker"}[r.IntN(3)]
		coupon := r.IntN(2) == 0
		p := map[string]float64{"student": 0.1, "retiree": 0.6, "worker": 0.1}[seg]
		if coupon && seg == "student" {
			p += 0.45
		}
		yn := map[bool]string{true: "yes", false: "no"}
		fmt.Fprintf(&csv, "C%d,%s,%d,%s,%s\n", i, seg, r.IntN(10), yn[coupon], yn[r.Float64() < p])
	}
	res, ask := fitCells(t, "who-to-target", "bought", csv.String())
	if res.Spec.Labels[0] != "extra chance of bought from got_coupon" || len(res.Spec.Labels) != 3 {
		t.Fatalf("labels %v", res.Spec.Labels)
	}
	if a := res.History[0].Accuracy; a < 0.55 {
		t.Errorf("uplift AUC %v", a)
	}
	student := ask(map[string]string{"segment": "student", "visits": "4"})
	retiree := ask(map[string]string{"segment": "retiree", "visits": "4"})
	t.Logf("student %v retiree %v", student, retiree)
	if math.Abs(float64(student[0])-0.45) > 0.12 || math.Abs(float64(retiree[0])) > 0.12 || retiree[2] < 0.45 {
		t.Errorf("uplift off: student %v, retiree %v", student, retiree)
	}
}

func TestWhoToTargetNumberAndControl(t *testing.T) {
	// Spend, with a test and control group column: the email adds 20
	// for big accounts only.
	var csv strings.Builder
	csv.WriteString("size,group,spend\n")
	r := rand.New(rand.NewPCG(11, 12))
	for range 3000 {
		size, g := r.Float64()*100, []string{"test", "control"}[r.IntN(2)]
		spend := 50 + r.NormFloat64()*5
		if g == "test" && size > 50 {
			spend += 20
		}
		fmt.Fprintf(&csv, "%.1f,%s,%.2f\n", size, g, spend)
	}
	res, ask := fitCells(t, "who-to-target", "spend", csv.String())
	if res.Spec.Labels[0] != "extra spend from group" {
		t.Fatalf("labels %v", res.Spec.Labels)
	}
	if big, small := ask(map[string]string{"size": "80"}), ask(map[string]string{"size": "20"}); math.Abs(float64(big[0])-20) > 5 || math.Abs(float64(small[0])) > 5 {
		t.Errorf("big %v small %v", big, small)
	}
}

func TestWhoToTargetRefuses(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("segment,visits,bought\n")
	for i := range 300 {
		fmt.Fprintf(&csv, "s%d,%d,%v\n", i%3, i%7, i%2 == 0)
	}
	if err := fitFails(t, "who-to-target", "bought", csv.String()); !strings.Contains(err.Error(), "who got the action") {
		t.Errorf("no action column: %v", err)
	}
	csv.Reset()
	csv.WriteString("segment,group,bought\n")
	for i := range 300 {
		fmt.Fprintf(&csv, "s%d,%s,%v\n", i%3, []string{"red", "blue"}[i%2], i%3 == 0)
	}
	if err := fitFails(t, "who-to-target", "bought", csv.String()); !strings.Contains(err.Error(), "naming it control") {
		t.Errorf("unclear control: %v", err)
	}
	csv.Reset()
	csv.WriteString("segment,got_coupon,bought\n")
	for i := range 300 {
		fmt.Fprintf(&csv, "s%d,%v,%v\n", i%3, i%50 == 0, i%3 == 0)
	}
	if err := fitFails(t, "who-to-target", "bought", csv.String()); !strings.Contains(err.Error(), "at least 30") {
		t.Errorf("too few treated: %v", err)
	}
}

func TestRatingScale(t *testing.T) {
	// Reviews rate higher the faster the delivery and the lower the
	// price; words on a scale, with a typo-free mix of case.
	var csv strings.Builder
	csv.WriteString("delivery_days,price,rating\n")
	r := rand.New(rand.NewPCG(13, 14))
	steps := []string{"Very poor", "Poor", "Fair", "Good", "Excellent"}
	for range 2500 {
		days, price := r.IntN(10), r.Float64()*100
		score := 4 - 0.3*float64(days) - 0.015*price + r.NormFloat64()*0.4
		k := int(math.Round(math.Max(0, math.Min(4, score))))
		fmt.Fprintf(&csv, "%d,%.2f,%s\n", days, price, steps[k])
	}
	res, ask := fitCells(t, "rating-scale", "rating", csv.String())
	if strings.Join(res.Spec.Labels, ",") != strings.Join(steps, ",") {
		t.Fatalf("labels %v, want lowest first", res.Spec.Labels)
	}
	if h := res.History[0]; h.Accuracy < 0.5 || h.MAE > 0.6 {
		t.Errorf("accuracy %v, off by %v steps", h.Accuracy, h.MAE)
	}
	fast := ask(map[string]string{"delivery_days": "0", "price": "5"})
	slow := ask(map[string]string{"delivery_days": "9", "price": "95"})
	if argmax(fast) != 4 || argmax(slow) > 1 {
		t.Errorf("fast %v, slow %v", fast, slow)
	}
	// The chances add up to 1, the near steps likelier than the far.
	var sum float64
	for _, v := range fast {
		sum += math.Exp(float64(v))
	}
	if math.Abs(sum-1) > 0.01 || fast[3] < fast[0] {
		t.Errorf("chances %v sum to %v", fast, sum)
	}
}

func TestRatingScaleRefuses(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("x,colour\n")
	for i := range 200 {
		fmt.Fprintf(&csv, "%d,%s\n", i, []string{"red", "green", "blue"}[i%3])
	}
	if err := fitFails(t, "rating-scale", "colour", csv.String()); !strings.Contains(err.Error(), "order it knows") {
		t.Errorf("no order: %v", err)
	}
	if arch.Ordered([]string{"high", "low", "medium"}) == nil || arch.Ordered([]string{"red", "green", "blue"}) != nil || arch.Ordered([]string{"1", "2"}) != nil {
		t.Errorf("Ordered")
	}
	if got := arch.Ordered([]string{"10", "2", "5"}); strings.Join(got, ",") != "2,5,10" {
		t.Errorf("numbers in order: %v", got)
	}
	if !slices.Contains(Architectures(store.Dataset{Kind: store.DatasetTable, Labels: []string{"1", "2", "3", "4", "5"}, NumberTarget: true}), "rating-scale") {
		t.Errorf("stars not offered a scale")
	}
}

func TestUnusualDays(t *testing.T) {
	// Sign-ups a day at two stores, higher at weekends, with one drop
	// at north and one spike at south.
	var csv strings.Builder
	csv.WriteString("day,store,signups\n")
	r := rand.New(rand.NewPCG(15, 16))
	start := time.Date(2026, 1, 1, 0, 0, 0, 0, time.UTC)
	for d := range 180 {
		day := start.AddDate(0, 0, d)
		for _, st := range []string{"north", "south"} {
			v := 100.0
			if st == "south" {
				v = 40
			}
			if wd := day.Weekday(); wd == time.Saturday || wd == time.Sunday {
				v *= 1.5
			}
			v += r.NormFloat64() * v * 0.04
			if st == "north" && d == 100 {
				v = 20
			}
			if st == "south" && d == 120 {
				v = 160
			}
			fmt.Fprintf(&csv, "%s,%s,%.0f\n", day.Format("2006-01-02"), st, v)
		}
	}
	res, ask := fitCells(t, "unusual-days", "signups", csv.String())
	if res.Spec.Labels[0] != "how unusual" || len(res.Columns) != 3 || res.Columns[1].Name != "day" {
		t.Fatalf("labels %v, columns %v", res.Spec.Labels, res.Columns)
	}
	day := func(d int) string { return start.AddDate(0, 0, d).Format("2006-01-02") }
	drop := ask(map[string]string{"store": "north", "day": day(100), "signups": "20"})
	spike := ask(map[string]string{"store": "south", "day": day(120), "signups": "160"})
	// Day 102 is a Monday.
	normal := ask(map[string]string{"store": "north", "day": day(102), "signups": "100"})
	weekend := ask(map[string]string{"store": "south", "day": day(115), "signups": "60"}) // a Sunday
	t.Logf("drop %v spike %v normal %v weekend %v", drop, spike, normal, weekend)
	if drop[0] < 0.9 || spike[0] < 0.9 || normal[0] > 0.4 || weekend[0] > 0.4 {
		t.Errorf("scores off")
	}
	if math.Abs(float64(normal[1])-100) > 15 || weekend[2] > 60 || weekend[3] < 60 {
		t.Errorf("usual values off")
	}
	// A Monday after the table, and a day and store it doesn't know.
	ahead := ask(map[string]string{"store": "north", "day": day(186), "signups": "100"})
	if ahead[0] > 0.6 || math.IsNaN(float64(ahead[1])) {
		t.Errorf("a day ahead %v", ahead)
	}
	if unknown := ask(map[string]string{"store": "east", "day": "someday", "signups": "70"}); math.IsNaN(float64(unknown[0])) {
		t.Errorf("an unknown store and day %v", unknown)
	}
}

func TestUnusualDaysRefuses(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("n,signups\n")
	for i := range 100 {
		fmt.Fprintf(&csv, "%d,%d\n", i, i)
	}
	if err := fitFails(t, "unusual-days", "signups", csv.String()); !strings.Contains(err.Error(), "no column holds dates") {
		t.Errorf("no dates: %v", err)
	}
	csv.Reset()
	csv.WriteString("day,signups\n")
	for i := range 10 {
		fmt.Fprintf(&csv, "2026-01-%02d,%d\n", i+1, i)
	}
	if err := fitFails(t, "unusual-days", "signups", csv.String()); !strings.Contains(err.Error(), "at least 14 steps") {
		t.Errorf("too short: %v", err)
	}
}

func TestSeveralNumbers(t *testing.T) {
	// A parcel's cost, weight and days on the road, from its size, the
	// distance and the service; some rows lack the days.
	var csv strings.Builder
	csv.WriteString("size_l,distance_km,service,cost,weight_kg,days\n")
	r := rand.New(rand.NewPCG(17, 18))
	for i := range 1500 {
		size, dist := 1+r.Float64()*60, 10+r.Float64()*900
		express := r.IntN(3) == 0
		weight := 0.2*size + r.NormFloat64()*0.5
		cost := 3 + 0.05*size + 0.01*dist
		days := 1 + dist/200
		service := "standard"
		if express {
			cost, days, service = cost*1.8, math.Max(1, days/2), "express"
		}
		cost += r.NormFloat64() * 0.3
		day := fmt.Sprintf("%.0f", math.Round(days+r.NormFloat64()*0.3))
		if i%10 == 0 {
			day = ""
		}
		fmt.Fprintf(&csv, "%.1f,%.0f,%s,%.2f,%.2f,%s\n", size, dist, service, cost, math.Max(0.1, weight), day)
	}
	res, ask := fitCellsWith(t, "several-numbers", "cost", csv.String(), store.Settings{Epochs: 1, Also: "weight_kg\ndays"})
	if strings.Join(res.Spec.Labels, ",") != "cost,weight_kg,days" {
		t.Fatalf("labels %v", res.Spec.Labels)
	}
	for _, c := range res.Columns {
		if c.Name == "weight_kg" || c.Name == "days" || c.Name == "cost" {
			t.Errorf("it reads its own answer %s", c.Name)
		}
	}
	t.Logf("close %v, cost off by %v", res.History[0].Accuracy, res.History[0].MAE)
	if h := res.History[0]; h.Accuracy < 0.6 || h.MAE > 1 {
		t.Errorf("close %v, cost off by %v", h.Accuracy, h.MAE)
	}
	near := ask(map[string]string{"size_l": "10", "distance_km": "100", "service": "standard"})
	far := ask(map[string]string{"size_l": "50", "distance_km": "800", "service": "express"})
	if len(near) != 3 {
		t.Fatalf("answers %v", near)
	}
	// cost 3+0.5+1 = 4.5 and 1.8*(3+2.5+8) = 24.3; weight 2 and 10;
	// days 1.5 and 2.5.
	if math.Abs(float64(near[0])-4.5) > 1 || math.Abs(float64(far[0])-24.3) > 3 {
		t.Errorf("costs %v and %v", near[0], far[0])
	}
	if math.Abs(float64(near[1])-2) > 1 || math.Abs(float64(far[1])-10) > 1.5 {
		t.Errorf("weights %v and %v", near[1], far[1])
	}
	if near[2] > 2.5 || far[2] < 1.8 || far[2] > 3.5 {
		t.Errorf("days %v and %v", near[2], far[2])
	}
}

func TestSeveralNumbersRefuses(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("x,colour,price,rent\n")
	for i := range 200 {
		fmt.Fprintf(&csv, "%d,%s,%d,%d\n", i, []string{"red", "green"}[i%2], 100+i, 10+i)
	}
	a, _ := arch.Lookup("several-numbers")
	fails := func(also string) error {
		_, err := Fit(context.Background(), Task{Arch: a, Source: Source{Kind: store.DatasetTable, CSV: []byte(csv.String()), Target: "price"}, Settings: store.Settings{Epochs: 1, Also: also}}, nil)
		if !errors.Is(err, ErrBadTable) {
			t.Fatalf("also %q: %v", also, err)
		}
		return err
	}
	if err := fails(""); !strings.Contains(err.Error(), "at least one more") {
		t.Errorf("nothing beside: %v", err)
	}
	if err := fails("colour"); !strings.Contains(err.Error(), "needs numbers") {
		t.Errorf("words: %v", err)
	}
	if err := fails("size"); !strings.Contains(err.Error(), "no column called") {
		t.Errorf("missing: %v", err)
	}
	if err := fails("rent\nrent"); !strings.Contains(err.Error(), "twice") {
		t.Errorf("twice: %v", err)
	}
	if got := arch.ParseAlso(arch.FormatAlso([]string{"a", "b c"})); strings.Join(got, "|") != "a|b c" || arch.ParseAlso("") != nil {
		t.Errorf("ParseAlso %v", got)
	}
	nums := store.Dataset{Kind: store.DatasetTable, NumberTarget: true, Columns: []schema.Column{{Name: "rent", Kind: schema.Number}}}
	if !slices.Contains(Architectures(nums), "several-numbers") {
		t.Errorf("not offered beside a number column")
	}
	nums.Columns[0].Kind = schema.Category
	if slices.Contains(Architectures(nums), "several-numbers") {
		t.Errorf("offered with no other number column")
	}
}

func TestPutInOrder(t *testing.T) {
	// Hotels shown for a search: guests click well-rated, near ones;
	// some searches are busier and get more clicks on every hotel.
	var csv strings.Builder
	csv.WriteString("search_id,rating,distance_km,price,sponsored,clicks\n")
	r := rand.New(rand.NewPCG(19, 20))
	for s := range 400 {
		busy := r.Float64() * 3
		for range 10 {
			rating, dist, price := 1+r.Float64()*4, r.Float64()*20, 40+r.Float64()*200
			good := 0.9*rating - 0.15*dist - 0.004*price + r.NormFloat64()*0.5
			clicks := math.Max(0, math.Round(busy+good))
			fmt.Fprintf(&csv, "s%d,%.1f,%.1f,%.0f,%s,%.0f\n", s, rating, dist, price, []string{"yes", "no"}[r.IntN(2)], clicks)
		}
	}
	res, ask := fitCells(t, "put-in-order", "clicks", csv.String())
	for _, c := range res.Columns {
		if c.Name == "search_id" || c.Name == "clicks" {
			t.Errorf("it reads %s", c.Name)
		}
	}
	t.Logf("ndcg@10 %.3f", res.History[0].Accuracy)
	if h := res.History[0]; h.Accuracy < 0.8 {
		t.Errorf("ndcg %v", h.Accuracy)
	}
	near := ask(map[string]string{"rating": "4.8", "distance_km": "1", "price": "120", "sponsored": "no"})
	far := ask(map[string]string{"rating": "2", "distance_km": "18", "price": "120", "sponsored": "no"})
	if len(near) != 1 || near[0] <= far[0] {
		t.Errorf("near %v, far %v", near, far)
	}
	if res.Spec.Labels[0] != "order score" {
		t.Errorf("labels %v", res.Spec.Labels)
	}
}

func TestPutInOrderRefuses(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("rating,price,bought\n")
	for i := range 200 {
		fmt.Fprintf(&csv, "%d,%d,%s\n", i%5, i, []string{"yes", "no"}[i%2])
	}
	if err := fitFails(t, "put-in-order", "bought", csv.String()); !strings.Contains(err.Error(), "which list") {
		t.Errorf("no list: %v", err)
	}
	// Every list alike: nothing to learn an order from.
	csv.Reset()
	csv.WriteString("session,rating,bought\n")
	for i := range 200 {
		fmt.Fprintf(&csv, "s%d,%d,no\n", i/4, i%5)
	}
	if err := fitFails(t, "put-in-order", "bought", csv.String()); !strings.Contains(err.Error(), "lists") {
		t.Errorf("alike: %v", err)
	}
	ds := store.Dataset{Kind: store.DatasetTable, NumberTarget: true, Columns: []schema.Column{{Name: "search_id", Kind: schema.Key}, {Name: "price", Kind: schema.Number}}}
	if !slices.Contains(Architectures(ds), "put-in-order") {
		t.Errorf("not offered with a search column")
	}
	ds.Columns = ds.Columns[1:]
	if slices.Contains(Architectures(ds), "put-in-order") {
		t.Errorf("offered with no list column")
	}
}

func TestMapRows(t *testing.T) {
	// Customers of two plans: pro spend more and visit more; age varies
	// on its own.
	var csv strings.Builder
	csv.WriteString("customer,spend,visits,age,plan\n")
	r := rand.New(rand.NewPCG(21, 22))
	for i := range 800 {
		pro := i%3 == 0
		spend, visits := 20+r.NormFloat64()*8, 2+r.NormFloat64()
		plan := "basic"
		if pro {
			spend, visits, plan = 180+r.NormFloat64()*20, 9+r.NormFloat64()*2, "pro"
		}
		fmt.Fprintf(&csv, "c-%04d,%.1f,%.1f,%d,%s\n", i, spend, visits, 20+r.IntN(50), plan)
	}
	res, ask := fitCells(t, "map-rows", "", csv.String())
	if strings.Join(res.Spec.Labels, ",") != "across,up" {
		t.Fatalf("labels %v", res.Spec.Labels)
	}
	m := res.Report
	if m == nil || m.Kind != "map" || len(m.Spots) != 600 || m.Tag != "plan" || m.Shown < 0.5 || m.Shown > 1 {
		t.Fatalf("report %+v", m)
	}
	t.Logf("across %v, up %v, shown %.2f", m.Across, m.Up, m.Shown)
	if res.History[0].Accuracy != m.Shown {
		t.Errorf("score %v, shown %v", res.History[0].Accuracy, m.Shown)
	}
	// Spend, visits and plan move a row the same way across.
	if !slices.ContainsFunc(m.Across, func(s string) bool { return strings.Contains(s, "spend") || strings.Contains(s, "visits") }) {
		t.Errorf("across %v", m.Across)
	}
	pro := ask(map[string]string{"spend": "180", "visits": "9", "age": "40", "plan": "pro"})
	basic := ask(map[string]string{"spend": "20", "visits": "2", "age": "40", "plan": "basic"})
	if len(pro) != 2 || math.Abs(float64(pro[0]-basic[0])) < 2 {
		t.Errorf("pro %v, basic %v: the plans should fall far apart", pro, basic)
	}
	// The spots of each plan fall on their own side.
	var sum = map[string]float64{}
	var n = map[string]float64{}
	for _, s := range m.Spots {
		sum[s.Tag] += s.X
		n[s.Tag]++
	}
	if math.Abs(sum["pro"]/n["pro"]-sum["basic"]/n["basic"]) < 2 {
		t.Errorf("plans across: pro %v, basic %v", sum["pro"]/n["pro"], sum["basic"]/n["basic"])
	}
}

func TestMapRowsRefuses(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("customer,spend\n")
	for i := range 100 {
		fmt.Fprintf(&csv, "c-%d,%d\n", i, i)
	}
	if err := fitFails(t, "map-rows", "", csv.String()); !strings.Contains(err.Error(), "at least 2 columns") {
		t.Errorf("one column: %v", err)
	}
}

// messages makes support messages about four themes, each a few of its
// own words among words any message may use.
func messages(n int, seed uint64) (string, [][]string) {
	themes := [][]string{
		{"delivery", "courier", "late", "parcel", "tracking", "shipped", "arrived", "address"},
		{"refund", "money", "charged", "twice", "payment", "card", "invoice", "bank"},
		{"password", "login", "account", "locked", "email", "reset", "code", "sign"},
		{"broken", "damaged", "screen", "crack", "defect", "replace", "faulty", "warranty"},
	}
	common := []string{"order", "help", "today", "please", "need", "customer", "service", "week", "still", "waiting"}
	r := rand.New(rand.NewPCG(seed, 23))
	var csv strings.Builder
	csv.WriteString("ticket,channel,message\n")
	for i := range n {
		th := themes[i%4]
		var ws []string
		for range 4 + r.IntN(4) {
			ws = append(ws, th[r.IntN(len(th))])
		}
		for range 2 + r.IntN(3) {
			ws = append(ws, common[r.IntN(len(common))])
		}
		r.Shuffle(len(ws), func(a, b int) { ws[a], ws[b] = ws[b], ws[a] })
		fmt.Fprintf(&csv, "t-%d,%s,\"I %s and the %s.\"\n", i, []string{"email", "chat"}[r.IntN(2)], strings.Join(ws[:len(ws)/2], " "), strings.Join(ws[len(ws)/2:], " "))
	}
	return csv.String(), themes
}

func TestTextTopics(t *testing.T) {
	csv, themes := messages(1200, 24)
	res, ask := fitCells(t, "text-topics", "", csv)
	t.Logf("topics %q, score %.3f", res.Spec.Labels, res.History[0].Accuracy)
	if len(res.Spec.Labels) != 4 {
		t.Fatalf("topics %q, want 4", res.Spec.Labels)
	}
	if len(res.Columns) != 1 || res.Columns[0].Name != "message" {
		t.Errorf("columns %v", res.Columns)
	}
	if res.History[0].Accuracy < 0.8 {
		t.Errorf("score %v", res.History[0].Accuracy)
	}
	// Each topic is named by one theme's words.
	for _, l := range res.Spec.Labels {
		hits := 0
		for _, th := range themes {
			if slices.ContainsFunc(th, func(w string) bool { return strings.Contains(l, w) }) {
				hits++
			}
		}
		if hits != 1 {
			t.Errorf("topic %q mixes themes", l)
		}
	}
	got := ask(map[string]string{"message": "My parcel is late, the courier tracking says it shipped last week"})
	t.Logf("delivery message: %v", got)
	top := slices.Index(got, slices.Max(got))
	if l := res.Spec.Labels[top]; !strings.Contains(l, "courier") && !strings.Contains(l, "parcel") && !strings.Contains(l, "late") && !strings.Contains(l, "tracking") && !strings.Contains(l, "delivery") {
		t.Errorf("a delivery message is about %q: %v", l, got)
	}
}

func TestTextTopicsRefuses(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("spend,plan\n")
	for i := range 200 {
		fmt.Fprintf(&csv, "%d,%s\n", i, []string{"basic", "pro"}[i%2])
	}
	if err := fitFails(t, "text-topics", "", csv.String()); !strings.Contains(err.Error(), "free text") {
		t.Errorf("no text: %v", err)
	}
	few, _ := messages(40, 1)
	if err := fitFails(t, "text-topics", "", few); !strings.Contains(err.Error(), "at least 100") {
		t.Errorf("few: %v", err)
	}
	if !slices.Contains(Architectures(store.Dataset{Kind: store.DatasetTable, Labels: []string{"a", "b"}, Columns: []schema.Column{{Name: "message", Kind: schema.Text}}}), "text-topics") {
		t.Errorf("not offered for text")
	}
	if slices.Contains(Architectures(store.Dataset{Kind: store.DatasetTable, Labels: []string{"a", "b"}, Columns: []schema.Column{{Name: "spend", Kind: schema.Number}}}), "text-topics") {
		t.Errorf("offered with no text")
	}
}

// orderMessages writes n customer messages, each with an order number,
// most with an email and an amount, among dates, phone numbers and other
// numbers that look alike, in English and Indonesian.
func orderMessages(n int) string {
	r := rand.New(rand.NewPCG(131, 137))
	var csv strings.Builder
	csv.WriteString("message,order_no,email,amount\n")
	names := []string{"budi", "sari", "john", "maria", "ahmad", "lina", "tom", "dewi", "rina", "agus"}
	hosts := []string{"gmail.com", "yahoo.co.id", "mail.com", "outlook.com"}
	for i := range n {
		order := fmt.Sprintf("INV-%05d", r.IntN(100000))
		if r.IntN(3) == 0 {
			order = fmt.Sprintf("SO%d", 100000+r.IntN(900000))
		}
		email := fmt.Sprintf("%s%d@%s", names[r.IntN(len(names))], r.IntN(100), hosts[r.IntN(len(hosts))])
		amount := fmt.Sprintf("Rp %d.%03d", 10+r.IntN(990), r.IntN(1000))
		phone := fmt.Sprintf("0812%08d", r.IntN(100000000))
		date := fmt.Sprintf("%d/%d/2026", 1+r.IntN(28), 1+r.IntN(12))
		hasEmail, hasAmount := r.IntN(5) != 0, r.IntN(4) != 0
		var parts []string
		switch r.IntN(4) {
		case 0:
			parts = append(parts, fmt.Sprintf("Hi, my order %s placed on %s hasn't arrived.", order, date))
		case 1:
			parts = append(parts, fmt.Sprintf("Halo, pesanan saya nomor %s belum sampai sejak %s.", order, date))
		case 2:
			parts = append(parts, fmt.Sprintf("Order #%s: the box came damaged, please call %s.", order, phone))
		default:
			parts = append(parts, fmt.Sprintf("Tolong cek invoice %s, saya bayar tanggal %s. HP %s", order, date, phone))
		}
		if hasAmount {
			parts = append(parts, []string{"I paid " + amount + " for it.", "Total " + amount + " sudah ditransfer.", "Refund of " + amount + " please."}[r.IntN(3)])
		}
		parts = append(parts, []string{"Thanks", "Terima kasih", "Waiting for 3 days now", "Ref 4471 from the call center"}[r.IntN(4)])
		if hasEmail {
			parts = append(parts, []string{"Reply to " + email, "Email saya: " + email, "You can reach me at " + email + "."}[r.IntN(3)])
		}
		e, a := "", ""
		if hasEmail {
			e = email
		}
		if hasAmount {
			a = amount
		}
		_ = i
		fmt.Fprintf(&csv, "%q,%s,%s,%s\n", strings.Join(parts, " "), order, e, a)
	}
	return csv.String()
}

func TestPullDetails(t *testing.T) {
	a, _ := arch.Lookup("pull-details")
	res, err := Fit(context.Background(), Task{Arch: a, Source: Source{Kind: store.DatasetTable, CSV: []byte(orderMessages(600)), Target: "order_no"}, Settings: store.Settings{Also: arch.FormatAlso([]string{"email", "amount"})}}, nil)
	if err != nil {
		t.Fatal(err)
	}
	t.Logf("labels %q, score %.3f", res.Spec.Labels, res.History[0].Accuracy)
	if !slices.Equal(res.Spec.Labels, []string{"order_no", "email", "amount"}) {
		t.Errorf("labels %q", res.Spec.Labels)
	}
	if len(res.Columns) != 1 || res.Columns[0].Name != "message" {
		t.Errorf("columns %v", res.Columns)
	}
	if res.History[0].Accuracy < 0.95 {
		t.Errorf("score %v", res.History[0].Accuracy)
	}
	d, err := runtime.OpenDetails(res.Weights)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := runtime.Build(a, res.Spec, res.Weights); err != nil {
		t.Fatal(err)
	}
	for _, c := range []struct {
		text  string
		want  []string
		start int
	}{
		{"Halo, pesanan saya nomor INV-77812 belum sampai sejak 3/4/2026. Total Rp 125.500 sudah ditransfer. Email saya: dewi7@gmail.com", []string{"INV-77812", "dewi7@gmail.com", "Rp 125.500"}, 25},
		{"Order #SO551234: the box came damaged, please call 081299887766. Thanks", []string{"SO551234", "", ""}, 7},
	} {
		got := d.Pull(c.text)
		for k, w := range c.want {
			if got[k].Text != w {
				t.Errorf("%s in %q: %q (%.2f), want %q", got[k].Label, c.text, got[k].Text, got[k].Chance, w)
			}
		}
		if got[0].Start != c.start || got[0].End != c.start+len([]rune(c.want[0])) {
			t.Errorf("order at %d-%d, want %d", got[0].Start, got[0].End, c.start)
		}
		t.Logf("%v", got)
	}
	// Characters past the ASCII ones count as one each.
	got := d.Pull("Pesanan “INV-00042” rusak. Total Rp 15.000")
	if got[0].Text != "INV-00042" || got[0].Start != 9 {
		t.Errorf("unicode: %+v", got[0])
	}
}

func TestPullDetailsRefuses(t *testing.T) {
	csv := orderMessages(200)
	set := func(also ...string) store.Settings { return store.Settings{Also: arch.FormatAlso(also)} }
	fails := func(target string, s store.Settings, csv string) error {
		t.Helper()
		a, _ := arch.Lookup("pull-details")
		_, err := Fit(context.Background(), Task{Arch: a, Source: Source{Kind: store.DatasetTable, CSV: []byte(csv), Target: target}, Settings: s}, nil)
		if err == nil {
			t.Fatal("no error")
		}
		return err
	}
	if err := fails("order_no", set("nope"), csv); !strings.Contains(err.Error(), `no column called "nope"`) {
		t.Errorf("missing column: %v", err)
	}
	if err := fails("order_no", set("order_no"), csv); !strings.Contains(err.Error(), "picked twice") {
		t.Errorf("twice: %v", err)
	}
	// Values not copied from the text.
	var bad strings.Builder
	bad.WriteString("message,order_no\n")
	for i := range 100 {
		fmt.Fprintf(&bad, "\"Please check my order, it is late and I am waiting at home today\",ORD%d\n", i)
	}
	if err := fails("order_no", set(), bad.String()); !strings.Contains(err.Error(), "as they are") {
		t.Errorf("not in text: %v", err)
	}
	// No text to read.
	var short strings.Builder
	short.WriteString("code,order_no\n")
	for i := range 100 {
		fmt.Fprintf(&short, "A%d,A%d\n", i, i)
	}
	if err := fails("order_no", set(), short.String()); !strings.Contains(err.Error(), "no column holds text") {
		t.Errorf("no text: %v", err)
	}
	// Too few texts that hold it.
	lines := strings.Split(strings.TrimSpace(orderMessages(15)), "\n")
	if err := fails("order_no", set(), strings.Join(lines, "\n")); !strings.Contains(err.Error(), "at least 20") {
		t.Errorf("few: %v", err)
	}
}
