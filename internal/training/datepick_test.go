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
	"fmt"
	"slices"
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// datedRows writes a table whose dates sit in a column not named like a
// time, beside one that is but holds no dates.
func datedRows(n int) string {
	var csv strings.Builder
	csv.WriteString("signup,period_code,segment,units\n")
	for i := range n {
		day := (i * 37) % n
		fmt.Fprintf(&csv, "2025-%02d-%02d,P%d,%s,%d\n", 1+day/28, 1+day%28, i%7, []string{"a", "b"}[i%2], i)
	}
	return csv.String()
}

func TestOnlyDateColumnSaysWhen(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("signup,segment,units\n")
	for i := range 100 {
		fmt.Fprintf(&csv, "2025-%02d-%02d,%s,%d\n", 1+i/28, 1+i%28, []string{"a", "b"}[i%2], i)
	}
	tab, err := ParseTable(strings.NewReader(csv.String()), "units", nil)
	if err != nil {
		t.Fatal(err)
	}
	if tab.DateColumn != "signup" || len(tab.When) != tab.Rows {
		t.Fatalf("the table's only date column isn't used: date column %q", tab.DateColumn)
	}
	if !slices.Equal(tab.DateColumns, []string{"signup"}) {
		t.Errorf("columns to pick from: %v", tab.DateColumns)
	}
}

func TestPickedDateColumn(t *testing.T) {
	rows := datedRows(100)
	auto, err := ParseTable(strings.NewReader(rows), "units", nil)
	if err != nil {
		t.Fatal(err)
	}
	// period_code is named like a time but holds none, so nothing is
	// used; both may be picked.
	if auto.DateColumn != "" || auto.DatePicked != "" {
		t.Fatalf("date column %q, picked %q", auto.DateColumn, auto.DatePicked)
	}
	if !slices.Contains(auto.DateColumns, "signup") || !slices.Contains(auto.DateColumns, "period_code") {
		t.Fatalf("columns to pick from: %v", auto.DateColumns)
	}

	known := []schema.Column{{Name: "signup", When: true}}
	picked, err := ParseTable(strings.NewReader(rows), "units", nil, known...)
	if err != nil {
		t.Fatal(err)
	}
	if picked.DateColumn != "signup" || picked.DatePicked != "signup" || len(picked.When) != picked.Rows {
		t.Fatalf("picked signup: date column %q, picked %q", picked.DateColumn, picked.DatePicked)
	}
	i := slices.IndexFunc(picked.Columns, func(c schema.Column) bool { return c.Name == "signup" })
	if !picked.Columns[i].When {
		t.Error("the pick isn't kept on the columns, so the dataset would lose it")
	}

	// A column picked that holds no dates is said, and nothing is used.
	wrong, err := ParseTable(strings.NewReader(rows), "units", nil, schema.Column{Name: "segment", When: true})
	if err != nil {
		t.Fatal(err)
	}
	if wrong.DateColumn != "" || wrong.When != nil || wrong.DatePicked != "segment" {
		t.Errorf("picked segment: date column %q, picked %q", wrong.DateColumn, wrong.DatePicked)
	}

	// A fresh read keeps the pick.
	d := keepPicks([]schema.Column{{Name: "signup"}, {Name: "segment"}}, picked.Columns)
	if !d[0].When || d[1].When {
		t.Errorf("keepPicks: %+v", d)
	}
}

func TestNumberColumnGivesAnswerAway(t *testing.T) {
	var csv strings.Builder
	csv.WriteString("tickets,days_to_close,price,closed\n")
	for i := range 600 {
		closed := i%3 == 0
		days := -1
		if closed {
			days = 1 + i%20
		}
		fmt.Fprintf(&csv, "%d,%d,%d,%v\n", i%9, days, (i*7)%50, closed)
	}
	tab, err := ParseTable(strings.NewReader(csv.String()), "closed", nil)
	if err != nil {
		t.Fatal(err)
	}
	for j, c := range tab.Columns {
		want := c.Name == "days_to_close"
		if tab.Profile[j].TellsAnswer != want {
			t.Errorf("%s gives the answer away: %v, want %v", c.Name, tab.Profile[j].TellsAnswer, want)
		}
	}

	// A number answer and the same number under another name.
	var nums strings.Builder
	nums.WriteString("rooms,price_ex_tax,price\n")
	for i := range 200 {
		p := 100 + (i*13)%400
		fmt.Fprintf(&nums, "%d,%.2f,%d\n", 1+i%5, float64(p)/1.1, p)
	}
	tab, err = ParseTable(strings.NewReader(nums.String()), "price", nil)
	if err != nil {
		t.Fatal(err)
	}
	for j, c := range tab.Columns {
		want := c.Name == "price_ex_tax"
		if tab.Profile[j].TellsAnswer != want {
			t.Errorf("%s gives the price away: %v, want %v", c.Name, tab.Profile[j].TellsAnswer, want)
		}
	}

	// Of several answers, one told apart by a single number is real: the
	// shortest petals are one kind of iris.
	var iris strings.Builder
	iris.WriteString("petal,sepal,kind\n")
	for i := range 600 {
		kind := []string{"setosa", "versicolor", "virginica"}[i%3]
		petal := 1 + float64(i%7)/10
		if kind != "setosa" {
			petal = 3 + float64(i%23)/10
		}
		fmt.Fprintf(&iris, "%.1f,%d,%s\n", petal, i%11, kind)
	}
	tab, err = ParseTable(strings.NewReader(iris.String()), "kind", nil)
	if err != nil {
		t.Fatal(err)
	}
	for j, c := range tab.Columns {
		if tab.Profile[j].TellsAnswer {
			t.Errorf("%s gives away one of three kinds of iris", c.Name)
		}
	}
}
