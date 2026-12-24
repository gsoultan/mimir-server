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

package api

import (
	"fmt"
	"math"
	"slices"
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/store"
)

func TestGreatCircleKm(t *testing.T) {
	rad := func(d float64) float64 { return d * math.Pi / 180 }
	for _, c := range []struct {
		name                   string
		lat1, lon1, lat2, lon2 float64
		want                   float64
	}{
		{"London to Paris", 51.5074, -0.1278, 48.8566, 2.3522, 343.556},
		{"Monas to Bandung", -6.1754, 106.8272, -6.9175, 107.6191, 120.258},
		{"0.018 degrees of latitude", -6.1754, 106.8272, -6.1574, 106.8272, 2.0015},
		{"0.0723 degrees of longitude near the equator", -6.1754, 106.8272, -6.1754, 106.8995, 7.9927},
		{"across the date line", 0, 179.9, 0, -179.9, 22.239},
		{"the same place", -6.2, 106.8, -6.2, 106.8, 0},
	} {
		got := greatCircleKm(rad(c.lat1), rad(c.lon1), rad(c.lat2), rad(c.lon2))
		if math.Abs(got-c.want) > 0.001 {
			t.Errorf("%s: %.4f km, want %.4f", c.name, got, c.want)
		}
	}
}

func TestParseCoord(t *testing.T) {
	for in, want := range map[string]float64{
		"-6.2088": -6.2088, "-6,2088": -6.2088, "-6,208": -6.208, "106.8456": 106.8456, "106,845": 106.845,
		"6.2088° S": -6.2088, "6.2088S": -6.2088, "106.8456 E": 106.8456, "0.5 W": -0.5, "51.5 N": 51.5, " -6.2 ": -6.2,
		"-6.123456789": -6.123456789,
	} {
		got, ok := parseCoord(in)
		if !ok || got != want {
			t.Errorf("parseCoord(%q) = %v, %v; want %v", in, got, ok, want)
		}
	}
	for _, in := range []string{"", "abc", "1.000.000", "6,2,3", "-"} {
		if v, ok := parseCoord(in); ok {
			t.Errorf("parseCoord(%q) = %v, want no number", in, v)
		}
	}
	for _, c := range [][2]string{{"91", "10"}, {"10", "181"}, {"0", "0"}, {"", "106.8"}} {
		if _, _, ok := place(c[0], c[1]); ok {
			t.Errorf("place(%q, %q) is a place, want none", c[0], c[1])
		}
	}
}

// nearbyCase is customers around Monas in Jakarta, one in Bandung, and
// who bought what.
func nearbyCase(t *testing.T, r store.SolutionResult, rows [][]string) [][]string {
	t.Helper()
	header := []string{"customer_id", "customer_category", "latitude", "longitude", "radius_km"}
	plan := solutionPlan{header: header, columns: header}
	orders := extraList{name: "Orders", header: []string{"Customer_ID", "product", "qty"}, rows: [][]string{
		{"C1", "flour", "10"},
		{"C2", "flour", "5"}, {"C2", "yeast", "4"}, {"C2", "yeast", "8"}, {"C2", "butter", "2"},
		{"C3", "yeast", "6"}, {"C3", "sugar", "50"}, {"C3", "butter", "3"}, {"C3", "butter", "-3"},
		{"C4", "coffee", "3"},
		{"C5", "chocolate", "7"},
	}}
	r.Shape, r.Key, r.FromList, r.Item, r.Same = store.ShapeRecommend, "customer_id", "orders", "product", "customer_category"
	sh, err := newShape(r, plan, map[string]extraList{"orders": orders})
	if err != nil {
		t.Fatal(err)
	}
	out, err := sh.apply(rowsOf(rows))
	if err != nil {
		t.Fatal(err)
	}
	return append([][]string{out.header}, readAll(t, out.rows)...)
}

var nearbyRows = [][]string{
	{"C1", "bakery", "-6.1754", "106.8272", ""},
	{"C2", "Bakery", "-6,1574", "106,8272", ""}, // 2.0015 km north of C1, written with decimal commas
	{"C3", "bakery", "-6.1754", "106.8995", ""}, // 7.99 km east of C1
	{"C4", "cafe", "-6.1664", "106.8272", ""},   // 1 km from C1, but a cafe
	{"C5", "bakery", "-6.9175", "107.6191", ""}, // Bandung, 120 km away
}

func picks(rows [][]string, id string) []string {
	var out []string
	for _, r := range rows[1:] {
		if r[0] == id {
			out = append(out, strings.Join(r[2:], "|"))
		}
	}
	return out
}

func TestRecommendSimilarNearby(t *testing.T) {
	r := store.SolutionResult{NearKm: "5", FromAmount: "qty", Top: 5}
	got := nearbyCase(t, r, nearbyRows)
	if h := strings.Join(got[0], "|"); h != "customer_id|Rank|product|Similar that have it|Usual amount an order|Compared with|Within km" {
		t.Fatalf("header %s", h)
	}
	// Within 5 km C1 has only C2 of the same kind, who takes 4 and then 8
	// yeast: usually 6 an order: C4 is a cafe and C3
	// is 8 km away. Flour C1 has already.
	if p := strings.Join(picks(got, "C1"), "; "); p != "yeast|1|6|1|5; butter|1|2|1|5" {
		t.Fatalf("C1: %s", p)
	}
	// Nobody of its kind is near Bandung: it gets what every bakery has.
	// C3's butter all went back, so only C2 has butter.
	if p := strings.Join(picks(got, "C5"), "; "); p != "flour|2|7.5|3|; yeast|2|6|3|; sugar|1|50|3|; butter|1|2|3|" {
		t.Fatalf("C5: %s", p)
	}
	// Ranks count from 1 for each id.
	if got[1][1] != "1" || got[2][1] != "2" {
		t.Fatalf("ranks %v %v", got[1], got[2])
	}
}

func TestRecommendSimilarEdgeOfTheCircle(t *testing.T) {
	// C2 is 2.0015 km from C1: in at 2.01 km, out at 2 km.
	for km, want := range map[string]int{"2.01": 2, "2": 0, "1.99": 0} {
		got := nearbyCase(t, store.SolutionResult{NearKm: km, Top: 5}, nearbyRows[:2])
		n := 0
		for _, p := range picks(got, "C1") {
			if !strings.HasSuffix(p, "|") {
				n++
			}
		}
		if n != want {
			t.Errorf("within %s km: %d picks from C2, want %d (%v)", km, n, want, picks(got, "C1"))
		}
	}
}

func TestRecommendSimilarKmColumnAndLeads(t *testing.T) {
	rows := append([][]string{}, nearbyRows...)
	rows[0] = []string{"C1", "bakery", "-6.1754", "106.8272", "10"}
	// A lead with no orders yet, 300 m from C1.
	rows = append(rows, []string{"L1", "bakery", "-6.1754", "106.8300", "3"})
	got := nearbyCase(t, store.SolutionResult{NearKm: "radius_km", FromAmount: "qty", Top: 3}, rows)
	// Within 10 km: C2 and C3. Yeast both have; sugar and butter one each,
	// sugar in larger amounts.
	if p := strings.Join(picks(got, "C1"), "; "); p != "yeast|2|6|2|10; sugar|1|50|2|10; butter|1|2|2|10" {
		t.Fatalf("C1: %s", p)
	}
	// The lead has nothing, so it is offered all C1 and C2 have.
	if p := strings.Join(picks(got, "L1"), "; "); p != "flour|2|7.5|2|3; yeast|1|6|2|3; butter|1|2|2|3" {
		t.Fatalf("L1: %s", p)
	}
	// Rows without a km of their own look at any distance.
	if p := picks(got, "C4"); len(p) != 0 {
		t.Fatalf("C4, the only cafe: %v, want nothing to compare with", p)
	}
}

func TestRecommendSimilarKeepOwnedAndAnyDistance(t *testing.T) {
	// No km: C2 and C3 at any distance. Without an amount column every
	// row counts as having it, returns too. Flour, which C1 has, stays.
	got := nearbyCase(t, store.SolutionResult{KeepOwned: true, Top: 5}, nearbyRows[:3])
	if p := strings.Join(picks(got, "C1"), "; "); p != "butter|2|2|; yeast|2|2|; flour|1|2|; sugar|1|2|" {
		t.Fatalf("C1: %s", p)
	}
}

func TestRecommendSimilarMinShare(t *testing.T) {
	// C1 is compared with 2: butter and yeast are had by both (100%),
	// flour and sugar by one (50%).
	for share, want := range map[int]string{
		51:  "butter|2|2|; yeast|2|2|",
		100: "butter|2|2|; yeast|2|2|",
		50:  "butter|2|2|; yeast|2|2|; flour|1|2|; sugar|1|2|",
	} {
		got := nearbyCase(t, store.SolutionResult{KeepOwned: true, Top: 5, MinShare: share}, nearbyRows[:3])
		if p := strings.Join(picks(got, "C1"), "; "); p != want {
			t.Errorf("%d%%: C1 got %s, want %s", share, p, want)
		}
	}
}

func TestRecommendSimilarSay(t *testing.T) {
	say := []store.SolutionSay{
		{What: "share", Op: "at_least", Value: 80, Text: "Hampir semua ({share}) toko serupa membeli {item}"},
		{What: "usual", Op: "under", Value: 3, Text: "{have} dari {of} membeli sedikit {item}: {usual}"},
		{What: "always", Text: "{have} of {of} buy {item}"},
	}
	got := nearbyCase(t, store.SolutionResult{KeepOwned: true, Top: 5, FromAmount: "qty", Say: say}, nearbyRows[:3])
	if h := got[0][len(got[0])-1]; h != "Says" {
		t.Fatalf("last column %q, want Says", h)
	}
	var says []string
	for _, r := range got[1:] {
		if r[0] == "C1" {
			says = append(says, r[len(r)-1])
		}
	}
	// Butter: C3's went back, so 1 of 2 with 2 an order, last as the least.
	want := "Hampir semua (100%) toko serupa membeli yeast; 1 of 2 buy sugar; 1 of 2 buy flour; 1 dari 2 membeli sedikit butter: 2"
	if s := strings.Join(says, "; "); s != want {
		t.Fatalf("got  %s\nwant %s", s, want)
	}
	// The usual amount needs the amount column.
	plan := solutionPlan{header: []string{"customer_id"}, columns: []string{"customer_id"}}
	lists := map[string]extraList{"orders": {name: "Orders", header: []string{"customer_id", "product"}}}
	_, err := newShape(store.SolutionResult{Shape: store.ShapeRecommend, Key: "customer_id", FromList: "orders", Item: "product", Say: say}, plan, lists)
	if err == nil || !strings.Contains(err.Error(), "usual amount") {
		t.Fatalf("got %v, want the usual amount to need an amount column", err)
	}
}

func TestRecommendSimilarReorder(t *testing.T) {
	// Each row is one product a customer takes, with a forecast; a lead
	// has a row with no product.
	header := []string{"customer_id", "customer_category", "latitude", "longitude", "product", "units_next_month"}
	plan := solutionPlan{header: header, columns: header}
	orders := extraList{name: "Orders", header: []string{"customer_id", "product"}, rows: [][]string{
		{"C1", "flour"}, {"C1", "sugar"},
		{"C2", "flour"}, {"C2", "yeast"}, {"C2", "butter"},
		{"C3", "yeast"}, {"C3", "sugar"},
	}}
	r := store.SolutionResult{Shape: store.ShapeRecommend, Key: "customer_id", FromList: "orders", Item: "product", Same: "customer_category", Top: 5,
		ReorderItem: "product", ReorderBy: "units_next_month", ReorderTop: 1}
	sh, err := newShape(r, plan, map[string]extraList{"orders": orders})
	if err != nil {
		t.Fatal(err)
	}
	out, err := sh.apply(rowsOf([][]string{
		{"C1", "bakery", "-6.1754", "106.8272", "flour", "12"},
		{"C1", "bakery", "-6.1754", "106.8272", "sugar", "30"},
		{"C1", "bakery", "-6.1754", "106.8272", "salt", "0"},
		{"L1", "bakery", "-6.18", "106.83", "", ""},
		{"C2", "bakery", "-6.1574", "106.8272", "flour", "5"},
		{"C3", "bakery", "-6.1754", "106.8995", "yeast", "7"},
	}))
	if err != nil {
		t.Fatal(err)
	}
	got := append([][]string{out.header}, readAll(t, out.rows)...)
	if h := strings.Join(got[0], "|"); h != "customer_id|Rank|product|Similar that have it|Compared with|Within km|units_next_month|For" {
		t.Fatalf("header %s", h)
	}
	// C1: sugar to reorder (the top 1; salt at 0 isn't); flour, though
	// not reordered, it already has; then yeast and butter, new.
	if p := strings.Join(picks(got, "C1"), "; "); p != "sugar||||30|reorder; yeast|2|2|||new; butter|1|2|||new" {
		t.Fatalf("C1: %s", p)
	}
	// Each list ranks from 1: sugar first to reorder, yeast first new.
	for _, row := range got[1:] {
		if row[0] == "C1" && (row[2] == "sugar" || row[2] == "yeast") && row[1] != "1" {
			t.Fatalf("%s ranks %s, want 1", row[2], row[1])
		}
	}
	// The lead has nothing to reorder, only what the others have.
	if p := strings.Join(picks(got, "L1"), "; "); p != "flour|2|3|||new; sugar|2|3|||new; yeast|2|3|||new; butter|1|3|||new" {
		t.Fatalf("L1: %s", p)
	}
}

func TestRecommendSimilarSwapped(t *testing.T) {
	header := []string{"customer_id", "customer_category", "latitude", "longitude", "radius_km"}
	plan := solutionPlan{header: header, columns: header}
	orders := extraList{name: "Orders", header: []string{"customer_id", "product"}, rows: [][]string{{"C1", "flour"}}}
	sh, err := newShape(store.SolutionResult{Shape: store.ShapeRecommend, Key: "customer_id", FromList: "Orders", Item: "product", NearKm: "5"}, plan, map[string]extraList{"orders": orders})
	if err != nil {
		t.Fatal(err)
	}
	_, err = sh.apply(rowsOf([][]string{{"C1", "bakery", "106.8272", "-6.1754", ""}, {"C2", "bakery", "106.83", "-6.17", ""}}))
	if err == nil || !strings.Contains(err.Error(), "swapped") {
		t.Fatalf("got %v, want the latitude and longitude called swapped", err)
	}
}

func TestRecommendSimilarSettings(t *testing.T) {
	header := []string{"customer_id", "lat", "lng"}
	plan := solutionPlan{header: header, columns: header}
	lists := map[string]extraList{"orders": {name: "Orders", header: []string{"customer", "product"}}}
	for _, c := range []struct {
		r    store.SolutionResult
		want string
	}{
		{store.SolutionResult{FromList: "Sales", Item: "product"}, "no list called Sales"},
		{store.SolutionResult{FromList: "orders", Item: "product"}, "no column called customer_id"},
		{store.SolutionResult{FromList: "orders", FromKey: "customer", Item: "sku"}, "no column called sku"},
		{store.SolutionResult{FromList: "orders", FromKey: "customer", Item: "product", FromAmount: "qty"}, "no column called qty"},
		{store.SolutionResult{FromList: "orders", FromKey: "customer", Item: "product", NearKm: "-1"}, "between 0 and"},
		{store.SolutionResult{FromList: "orders", FromKey: "customer", Item: "product", NearKm: "radius"}, "no column called \"radius\""},
		{store.SolutionResult{FromList: "orders", FromKey: "customer", Item: "product", Same: "segment"}, "no column called \"segment\""},
		{store.SolutionResult{FromList: "orders", FromKey: "customer", Item: "product", MinShare: 101}, "between 0 and 100 percent"},
	} {
		c.r.Shape, c.r.Key = store.ShapeRecommend, "customer_id"
		if _, err := newShape(c.r, plan, lists); err == nil || !strings.Contains(err.Error(), c.want) {
			t.Errorf("%+v: got %v, want %q", c.r, err, c.want)
		}
	}
	// lat and lng are found by name.
	sh, err := newShape(store.SolutionResult{Shape: store.ShapeRecommend, Key: "customer_id", FromList: "orders", FromKey: "customer", Item: "product", NearKm: "5"}, plan, lists)
	if err != nil || sh.similar.lat != 1 || sh.similar.lon != 2 {
		t.Fatalf("got %v, %+v", err, sh)
	}
}

// BenchmarkRecommendSimilar is 20,000 customers around Jakarta, each with
// 10 order lines, looking 5 km around each.
func BenchmarkRecommendSimilar(b *testing.B) {
	header := []string{"customer_id", "customer_category", "latitude", "longitude"}
	plan := solutionPlan{header: header, columns: header}
	var rows, lines [][]string
	for i := range 20_000 {
		id := fmt.Sprintf("C%d", i)
		lat, lon := -6.4+0.6*float64(i%997)/997, 106.6+0.6*float64(i%991)/991
		rows = append(rows, []string{id, fmt.Sprintf("k%d", i%6), fmt.Sprint(lat), fmt.Sprint(lon)})
		for j := range 10 {
			lines = append(lines, []string{id, fmt.Sprintf("p%d", (i*7+j*13)%400), "3"})
		}
	}
	lists := map[string]extraList{"orders": {name: "Orders", header: []string{"customer_id", "product", "qty"}, rows: lines}}
	r := store.SolutionResult{Shape: store.ShapeRecommend, Key: "customer_id", FromList: "orders", Item: "product", FromAmount: "qty", Same: "customer_category", NearKm: "5", Top: 10}
	for b.Loop() {
		sh, err := newShape(r, plan, lists)
		if err != nil {
			b.Fatal(err)
		}
		if _, err := sh.apply(rowsOf(rows)); err != nil {
			b.Fatal(err)
		}
	}
}

func TestPlanWithOffers(t *testing.T) {
	// One row per customer and product it takes, with a forecast; a lead
	// with none. Each gets one visit, put first by its total forecast.
	header := []string{"customer_id", "customer_category", "latitude", "longitude", "product", "units_next_month"}
	plan := solutionPlan{header: header, columns: header}
	orders := extraList{name: "Orders", header: []string{"customer_id", "product", "qty"}, rows: [][]string{
		{"C1", "flour", "10"}, {"C1", "sugar", "5"},
		{"C2", "flour", "4"}, {"C2", "yeast", "2"}, {"C2", "yeast", "4"}, {"C2", "butter", "1"},
		{"C3", "yeast", "6"}, {"C3", "sugar", "3"},
	}}
	r := store.SolutionResult{
		Shape: store.ShapePlan, People: []store.SolutionPerson{{Name: "Andi"}}, Days: 1, PerDay: 8, Weekdays: []int{0, 1, 2, 3, 4, 5, 6}, Start: "2027-01-04",
		Key: "customer_id", By: "units_next_month", FromList: "orders", Item: "product", FromAmount: "qty", Same: "customer_category", Top: 2,
		ReorderItem: "product", ReorderBy: "units_next_month",
	}
	sh, err := newShape(r, plan, map[string]extraList{"orders": orders})
	if err != nil {
		t.Fatal(err)
	}
	out, err := sh.apply(rowsOf([][]string{
		{"C1", "bakery", "-6.1754", "106.8272", "flour", "12"},
		{"C1", "bakery", "-6.1754", "106.8272", "sugar", "30"},
		{"L1", "bakery", "-6.18", "106.83", "", ""},
		{"C2", "bakery", "-6.1574", "106.8272", "yeast", "50"},
		{"C3", "bakery", "-6.1754", "106.8995", "yeast", "7"},
	}))
	if err != nil {
		t.Fatal(err)
	}
	got := readAll(t, out.rows)
	h := out.header
	if strings.Join(h[len(h)-2:], "|") != "Reorder|Try too" {
		t.Fatalf("header %v", h)
	}
	// Planned as routes, the visits offer the same.
	r.Route, r.Lat, r.Lon = true, "latitude", "longitude"
	if sh, err = newShape(r, plan, map[string]extraList{"orders": orders}); err != nil {
		t.Fatal(err)
	}
	routed, err := sh.apply(rowsOf([][]string{{"C1", "bakery", "-6.1754", "106.8272", "flour", "12"}, {"C2", "bakery", "-6.1574", "106.8272", "yeast", "50"}}))
	if err != nil {
		t.Fatal(err)
	}
	if rh := routed.header; strings.Join(rh[len(rh)-2:], "|") != "Reorder|Try too" || len(readAll(t, routed.rows)[0]) != len(rh) {
		t.Fatalf("routed header %v", rh)
	}
	var visits []string
	for _, row := range got {
		visits = append(visits, cell(row, slices.Index(h, "customer_id"))+": "+strings.Join(row[len(row)-2:], " | "))
	}
	// C2 (50) before C1 (12 + 30), then C3, then the lead with no forecast.
	// The lead isn't in the orders, so it isn't one of the others; C2
	// already takes flour, so it isn't offered.
	want := []string{
		"C2: yeast (50) | sugar (2/2, ~4)",
		"C1: sugar (30); flour (12) | yeast (2/2, ~4.5); butter (1/2, ~1)",
		"C3: yeast (7) | flour (2/2, ~7); butter (1/2, ~1)",
		"L1:  | flour (2/3, ~7); yeast (2/3, ~4.5)",
	}
	if strings.Join(visits, "\n") != strings.Join(want, "\n") {
		t.Fatalf("got\n%s\nwant\n%s", strings.Join(visits, "\n"), strings.Join(want, "\n"))
	}
}

func TestRecommendSimilarNames(t *testing.T) {
	header := []string{"customer_id", "name", "customer_category", "product_id", "units"}
	plan := solutionPlan{header: header, columns: header}
	lists := map[string]extraList{"orders": {name: "Orders", header: []string{"customer_id", "product_id", "name"}, rows: [][]string{
		{"C1", "P1", "Flour"}, {"C2", "P1", "Flour"}, {"C2", "P2", ""}, {"C2", "P2", "Yeast"}, {"C2", "P3", ""},
	}}}
	r := store.SolutionResult{Shape: store.ShapeRecommend, Key: "customer_id", KeyName: "name", FromList: "orders", Item: "product_id", ItemName: "name", Top: 5,
		ReorderItem: "product_id", ReorderBy: "units", Say: []store.SolutionSay{{What: "always", Text: "Try {item}"}}}
	sh, err := newShape(r, plan, lists)
	if err != nil {
		t.Fatal(err)
	}
	out, err := sh.apply(rowsOf([][]string{{"C1", "", "bakery", "P1", "4"}, {"C1", "Toko Maju", "bakery", "", ""}, {"C9", "", "bakery", "", ""}}))
	if err != nil {
		t.Fatal(err)
	}
	got := append([][]string{out.header}, readAll(t, out.rows)...)
	// The names come last, and the second name column gets its own name.
	want := []string{
		"customer_id|Rank|product_id|Similar that have it|Compared with|Within km|Says|units|For|name|name name",
		"C1|1|P1|||||4|reorder|Toko Maju|Flour",
		"C1|1|P2|1|1||Try Yeast||new|Toko Maju|Yeast",
		"C1|2|P3|1|1||Try P3||new|Toko Maju|",
	}
	for i, w := range want {
		if g := strings.Join(got[i], "|"); g != w {
			t.Errorf("row %d: %s, want %s", i, g, w)
		}
	}
	if n, _ := out.notes.(map[string]any); n["key_name"] != "name" || n["item_name"] != "name name" {
		t.Errorf("notes %v", out.notes)
	}
	// A plan's offers go by name too.
	r.Shape, r.PeopleFromRows, r.MatchColumn = store.ShapePlan, true, "customer_category"
	if sh, err = newShape(r, plan, lists); err != nil {
		t.Fatal(err)
	}
	held, err := sh.withOffers([]held{{row: []string{"C1", "Toko Maju", "bakery", "P1", "4"}, cells: []string{"C1"}}})
	if err != nil {
		t.Fatal(err)
	}
	if g := strings.Join(held[0].cells, "|"); g != "C1|Flour (4)|Yeast (1/1); P3 (1/1)" {
		t.Errorf("offers %s", g)
	}
	r.Shape, r.ItemName = store.ShapeRecommend, "nope"
	if _, err := newShape(r, plan, lists); err == nil || !strings.Contains(err.Error(), "no column called nope") {
		t.Errorf("a name column that isn't there: %v", err)
	}
}

func TestResultNames(t *testing.T) {
	header := []string{"id", "customer", "product_id", "product", "score", "date"}
	plan := solutionPlan{header: header, columns: header}
	rows := [][]string{{"C1", "Toko Maju", "P1", "Flour", "3", "2026-01-01"}, {"C1", "Toko Maju", "P2", "Yeast", "9", "2026-01-02"}}
	r := store.SolutionResult{Shape: store.ShapeRecommend, Key: "id", KeyName: "customer", Item: "product_id", ItemName: "product", By: "score", Top: 1}
	sh, err := newShape(r, plan, nil)
	if err != nil {
		t.Fatal(err)
	}
	out, err := sh.apply(rowsOf(rows))
	if err != nil {
		t.Fatal(err)
	}
	if g := strings.Join(out.header, "|") + "/" + strings.Join(readAll(t, out.rows)[0], "|"); g != "id|Rank|product_id|score|customer|product/C1|1|P2|9|Toko Maju|Yeast" {
		t.Error(g)
	}
	// Without names the result is as it always was.
	r.KeyName, r.ItemName = "", ""
	if sh, err = newShape(r, plan, nil); err != nil {
		t.Fatal(err)
	}
	if out, err = sh.apply(rowsOf(rows)); err != nil || strings.Join(out.header, "|") != "id|Rank|product_id|score" || out.notes != nil {
		t.Errorf("%v %v %v", out.header, out.notes, err)
	}
	r = store.SolutionResult{Shape: store.ShapeTimeline, Key: "id", KeyName: "customer", Date: "date", Value: "score", Ahead: 2}
	if sh, err = newShape(r, plan, nil); err != nil {
		t.Fatal(err)
	}
	out, err = sh.apply(rowsOf([][]string{{"C1", "Toko Maju", "", "", "5", sh.periods[0]}}))
	if err != nil {
		t.Fatal(err)
	}
	if g := strings.Join(readAll(t, out.rows)[0], "|"); g != "C1|5||Toko Maju" || out.header[3] != "customer" {
		t.Errorf("%v %s", out.header, g)
	}
	// Keeping some columns keeps the name.
	r = store.SolutionResult{Key: "id", KeyName: "customer", Keep: []string{"score"}}
	if sh, err = newShape(r, plan, nil); err != nil {
		t.Fatal(err)
	}
	if g := strings.Join(sh.keptHeader(), "|"); !strings.Contains(g, "customer") {
		t.Error(g)
	}
}

// warningsOf runs a recommendation from similar ones and returns its rows
// and the warnings it notes.
func warningsOf(t *testing.T, r store.SolutionResult, header []string, rows [][]string, orders extraList) ([][]string, []string) {
	t.Helper()
	plan := solutionPlan{header: header, columns: header}
	r.Shape, r.Key, r.FromList, r.Item = store.ShapeRecommend, "customer_id", "orders", "product"
	sh, err := newShape(r, plan, map[string]extraList{"orders": orders})
	if err != nil {
		t.Fatal(err)
	}
	out, err := sh.apply(rowsOf(rows))
	if err != nil {
		t.Fatal(err)
	}
	got := readAll(t, out.rows)
	notes, _ := out.notes.(map[string]any)
	w, _ := notes["warnings"].([]string)
	return got, w
}

func hasWarning(w []string, part string) bool {
	return slices.ContainsFunc(w, func(s string) bool { return strings.Contains(s, part) })
}

func TestRecommendSimilarSaysWhyEmpty(t *testing.T) {
	orders := extraList{name: "Orders", header: []string{"customer_id", "product"}, rows: [][]string{
		{"C1", "flour"}, {"C2", "flour"}, {"C2", "yeast"}, {"C3", "flour"}, {"C3", "sugar"},
	}}
	header := []string{"customer_id", "country"}

	// Matching on a country the order lines don't have: C1, asked on its
	// own, is like nobody in them.
	got, w := warningsOf(t, store.SolutionResult{Same: "country", Top: 5}, header, [][]string{{"C1", "UK"}}, orders)
	if len(got) != 0 {
		t.Fatalf("got %v, want nothing", got)
	}
	for _, part := range []string{"Orders has no country column", "Nobody got a recommendation", "1 of 1 had no one with the same country in Orders"} {
		if !hasWarning(w, part) {
			t.Errorf("no warning with %q in %q", part, w)
		}
	}

	// With the country in the order lines, C1 is compared with C2 and C3.
	withCountry := extraList{name: "Orders", header: []string{"customer_id", "product", "country"}}
	for _, r := range orders.rows {
		withCountry.rows = append(withCountry.rows, append(slices.Clone(r), "UK"))
	}
	got, w = warningsOf(t, store.SolutionResult{Same: "country", Top: 5}, header, [][]string{{"C1", "UK"}}, withCountry)
	if len(got) != 2 || len(w) != 0 {
		t.Fatalf("got %v, warnings %q; want yeast and sugar and no warnings", got, w)
	}

	// Each of yeast and sugar is had by 1 of 2: none reaches 80%.
	got, w = warningsOf(t, store.SolutionResult{MinShare: 80, Top: 5}, header[:1], [][]string{{"C1"}}, orders)
	if len(got) != 0 || !hasWarning(w, "1 of 1 got nothing because no item is had by at least 80%") {
		t.Fatalf("got %v, warnings %q", got, w)
	}

	// C4 has all the others have, so it gets nothing new.
	all := extraList{name: "Orders", header: orders.header, rows: append(slices.Clone(orders.rows), []string{"C4", "flour"}, []string{"C4", "yeast"}, []string{"C4", "sugar"})}
	got, w = warningsOf(t, store.SolutionResult{Top: 5}, header[:1], [][]string{{"C4"}}, all)
	if len(got) != 0 || !hasWarning(w, "1 of 1 already have everything") {
		t.Fatalf("got %v, warnings %q", got, w)
	}

	// No ids at all.
	if _, w = warningsOf(t, store.SolutionResult{Top: 5}, header[:1], [][]string{{""}}, orders); !hasWarning(w, "No row has a customer_id") {
		t.Fatalf("warnings %q", w)
	}
}
