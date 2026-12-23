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

package sample

import (
	"context"
	"database/sql"
	"fmt"
	"math"
	"path/filepath"
	"slices"
	"strconv"
	"testing"
	"time"

	_ "modernc.org/sqlite"

	"github.com/gsoultan/mimir-server/internal/dbsource"
)

func run(cols []string, p Plan, rows [][]string) ([][]string, Report) {
	s := New(cols, p)
	for _, r := range rows {
		s.Add(r)
	}
	return s.Done()
}

// TestFewRows keeps every row of a table under the limit.
func TestFewRows(t *testing.T) {
	var rows [][]string
	for i := range 500 {
		rows = append(rows, []string{strconv.Itoa(i), "x"})
	}
	got, r := run([]string{"n", "v"}, Plan{Max: 1000}, rows)
	if len(got) != 500 || r.Method != All || r.Seen != 500 || len(r.Checks) != 0 {
		t.Fatalf("kept %d, report %+v", len(got), r)
	}
}

// loans makes n applications: about 3% no and 100 "review" in all.
func loans(n int) [][]string {
	var rows [][]string
	for i := range n {
		ans := "yes"
		switch {
		case i%2000 == 7:
			ans = "review"
		case i%33 == 0:
			ans = "no"
		}
		rows = append(rows, []string{fmt.Sprintf("A%07d", i), strconv.Itoa(20 + i%50), []string{"Jakarta", "Bandung", "Medan"}[i%3], ans})
	}
	return rows
}

// TestStratified keeps each answer's share, even a rare one, matches all
// rows, and picks the same rows every time.
func TestStratified(t *testing.T) {
	rows := loans(200_000)
	cols := []string{"application_id", "age", "city", "approved"}
	got, r := run(cols, Plan{Max: 20_000, Answer: "approved", Seed: 7}, rows)
	if r.Method != Stratified || len(got) != 20_000 || r.Seen != 200_000 {
		t.Fatalf("method %s, kept %d, seen %d", r.Method, len(got), r.Seen)
	}
	count := map[string]int{}
	for _, row := range got {
		count[row[3]]++
	}
	all := map[string]int{}
	for _, row := range rows {
		all[row[3]]++
	}
	for v, n := range all {
		want := float64(n) * 20_000 / 200_000
		if math.Abs(float64(count[v])-want) > 1 {
			t.Errorf("%s: kept %d, want %.1f", v, count[v], want)
		}
	}
	if !r.Matches || len(r.Checks) == 0 || r.Checks[0].Column != "approved" {
		t.Errorf("checks %+v, matches %v", r.Checks, r.Matches)
	}
	again, _ := run(cols, Plan{Max: 20_000, Answer: "approved", Seed: 7}, rows)
	if !slices.EqualFunc(got, again, slices.Equal) {
		t.Error("the same rows and seed picked different rows")
	}
}

// TestRandom samples a table whose answer is a number at random.
func TestRandom(t *testing.T) {
	var rows [][]string
	for i := range 50_000 {
		rows = append(rows, []string{strconv.Itoa(i % 97), strconv.FormatFloat(float64(i%1000)/7, 'f', 2, 64)})
	}
	got, r := run([]string{"a", "amount"}, Plan{Max: 5_000, Answer: "amount"}, rows)
	if r.Method != Random || len(got) != 5_000 || !r.Matches {
		t.Fatalf("method %s, kept %d, report %+v", r.Method, len(got), r)
	}
}

// orders makes interleaved histories of n customers, 40 rows each.
func orders(n int) [][]string {
	var rows [][]string
	start := time.Date(2025, 1, 1, 0, 0, 0, 0, time.UTC)
	for d := range 40 {
		for c := range n {
			rows = append(rows, []string{fmt.Sprintf("C%05d", c), start.AddDate(0, 0, d*7+c%7).Format(time.DateOnly), strconv.Itoa(10 + (c*31+d)%90)})
		}
	}
	return rows
}

// TestWhole keeps the whole history of customers picked at random.
func TestWhole(t *testing.T) {
	rows := orders(5000)
	got, r := run([]string{"customer_id", "order_date", "amount"}, Plan{Max: 20_000, Who: "customer_id", When: "order_date", Seed: 3}, rows)
	if r.Method != Whole || len(got) > 20_000 || len(got) < 19_000 {
		t.Fatalf("method %s, kept %d", r.Method, len(got))
	}
	per := map[string]int{}
	for _, row := range got {
		per[row[0]]++
	}
	for c, n := range per {
		if n != 40 {
			t.Fatalf("%s kept %d of its 40 rows", c, n)
		}
	}
	if int(r.GroupsKept) != len(per) || math.Abs(float64(r.Groups)-5000) > 750 {
		t.Errorf("groups kept %d (%d), estimated %d of 5000", r.GroupsKept, len(per), r.Groups)
	}
	if !r.Matches {
		t.Errorf("checks %+v", r.Checks)
	}
	// Another table with the same seed and threshold keeps the same ids.
	th := s0(t, rows)
	for c := range per {
		if GroupKey(3, c) >= th {
			t.Fatalf("%s kept with a key over the threshold", c)
		}
	}
}

func s0(t *testing.T, rows [][]string) float64 {
	t.Helper()
	s := New([]string{"customer_id", "order_date", "amount"}, Plan{Max: 20_000, Who: "customer_id", When: "order_date", Seed: 3})
	for _, r := range rows {
		s.Add(r)
	}
	return s.Threshold()
}

// TestRecent keeps every machine's most recent readings when there are
// only a few machines.
func TestRecent(t *testing.T) {
	var rows [][]string
	start := time.Date(2024, 1, 1, 0, 0, 0, 0, time.UTC)
	for d := range 1000 {
		for m := range 10 {
			rows = append(rows, []string{fmt.Sprintf("M%02d", m), start.AddDate(0, 0, d).Format(time.DateOnly), strconv.Itoa(60 + d%9)})
		}
	}
	got, r := run([]string{"machine_id", "read_at", "temp"}, Plan{Max: 2_000, Who: "machine_id", When: "read_at"}, rows)
	if r.Method != Recent || len(got) != 2_000 {
		t.Fatalf("method %s, kept %d", r.Method, len(got))
	}
	from := start.AddDate(0, 0, 800).Format(time.DateOnly)
	if r.From != from {
		t.Errorf("from %s, want %s", r.From, from)
	}
	machines := map[string]bool{}
	for _, row := range got {
		machines[row[0]] = true
		if row[1] < from {
			t.Fatalf("kept an old reading %v", row)
		}
	}
	if len(machines) != 10 || len(r.Checks) != 0 {
		t.Errorf("%d machines, checks %+v", len(machines), r.Checks)
	}
}

// TestDecide asks for the columns once the rows pass the limit.
func TestDecide(t *testing.T) {
	asked := 0
	p := Plan{Max: 20_000, Decide: func(cols []string, rows [][]string) (string, string, string) {
		asked++
		return "", "customer_id", "order_date"
	}}
	_, r := run([]string{"customer_id", "order_date", "amount"}, p, orders(5000))
	if asked != 1 || r.Method != Whole || r.Who != "customer_id" {
		t.Errorf("asked %d times, report %+v", asked, r)
	}
}

// TestCopies drops exact copies when there's an id column, and keeps them
// when there isn't.
func TestCopies(t *testing.T) {
	rows := loans(3000)
	rows = append(rows, rows[10], rows[20], rows[2500])
	got, r := run([]string{"application_id", "age", "city", "approved"}, Plan{Max: 10_000}, rows)
	if len(got) != 3000 || r.Copies != 3 || r.IDColumn != "application_id" {
		t.Errorf("with an id: kept %d, copies %d, id %q", len(got), r.Copies, r.IDColumn)
	}
	var plain [][]string
	for _, row := range rows {
		plain = append(plain, row[1:])
	}
	got, r = run([]string{"age", "city", "approved"}, Plan{Max: 10_000}, plain)
	if len(got) != 3003 || r.Copies != 0 {
		t.Errorf("without an id: kept %d, copies %d", len(got), r.Copies)
	}
	// Copies after the limit is passed are dropped too.
	rows = loans(30_000)
	rows = append(rows, rows[5], rows[29_999])
	_, r = run([]string{"application_id", "age", "city", "approved"}, Plan{Max: 10_000, Answer: "approved"}, rows)
	if r.Copies != 2 || r.Seen != 30_000 {
		t.Errorf("past the limit: copies %d, seen %d", r.Copies, r.Seen)
	}
}

// TestMemory keeps fewer rows when they don't fit in the memory for
// training, and says so.
func TestMemory(t *testing.T) {
	rows := loans(60_000)
	got, r := run([]string{"application_id", "age", "city", "approved"}, Plan{Max: 1_000_000, Memory: 16 << 20, Answer: "approved"}, rows)
	if r.LimitBy != ByMemory || r.Fits <= 0 || r.RowBytes <= 0 || int64(len(got)) != r.Limit || r.Limit >= 60_000 {
		t.Fatalf("kept %d, report %+v", len(got), r)
	}
	if want := max(int64(float64(16<<20)*memoryShare)/r.RowBytes, minKeep); r.Limit != want {
		t.Errorf("limit %d, want %d", r.Limit, want)
	}
	_, r = run([]string{"application_id", "age", "city", "approved"}, Plan{Max: 1_000_000, Memory: 64 << 30}, rows)
	if r.LimitBy != ByTraining || r.Method != All {
		t.Errorf("plenty of memory: %+v", r)
	}
}

// TestCompareFails flags a column whose average moved.
func TestCompareFails(t *testing.T) {
	all, some := newStats(2), newStats(2)
	for i := range 1000 {
		row := []string{strconv.Itoa(i % 100), []string{"a", "b"}[i%2]}
		all.add(row)
		if i%100 < 50 {
			some.add(row)
		}
	}
	checks, ok := compare([]string{"amount", "kind"}, -1, all, some)
	if ok || len(checks) != 2 || checks[0].Column != "amount" || checks[0].OK {
		t.Errorf("checks %+v, ok %v", checks, ok)
	}
}

// TestFetch samples a query's rows as they are read, past what it keeps.
func TestFetch(t *testing.T) {
	path := filepath.Join(t.TempDir(), "loans.db")
	db, err := sql.Open("sqlite", path)
	if err != nil {
		t.Fatal(err)
	}
	for _, q := range []string{
		"CREATE TABLE loans (application_id TEXT, age INTEGER, approved TEXT)",
		"WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x < 30000) INSERT INTO loans SELECT 'A'||x, 20 + x % 50, CASE WHEN x % 10 = 0 THEN 'no' ELSE 'yes' END FROM n",
	} {
		if _, err := db.Exec(q); err != nil {
			t.Fatal(err)
		}
	}
	db.Close()
	r, rep, err := Fetch(context.Background(), "sqlite", path, "SELECT application_id, age, approved FROM loans", nil, Plan{Max: 5000, Answer: "approved"})
	if err != nil {
		t.Fatal(err)
	}
	no := 0
	for _, row := range r.Rows {
		if row[2] == "no" {
			no++
		}
	}
	if rep.Method != Stratified || rep.Seen != 30000 || len(r.Rows) != 5000 || no != 500 || !rep.Matches {
		t.Errorf("method %s, seen %d, kept %d, %d no, report %+v", rep.Method, rep.Seen, len(r.Rows), no, rep)
	}
}

// TestAlign keeps the same customers in every table of a history.
func TestAlign(t *testing.T) {
	cols := []string{"customer_id", "order_date", "amount"}
	orders := orders(3000)
	visits := orders[:len(orders)/2]
	sample := func(rows [][]string, max int) Part {
		got, rep := run(cols, Plan{Max: max, Who: "customer_id", When: "order_date", Seed: Seed}, rows)
		return Part{Result: &dbsource.Result{Columns: cols, Rows: got}, Report: &rep, Who: "customer_id", When: "order_date"}
	}
	a, b := sample(orders, 20_000), sample(visits, 30_000)
	Align([]Part{a, b}, Seed)
	inA := map[string]bool{}
	for _, row := range a.Result.Rows {
		inA[row[0]] = true
	}
	for _, row := range b.Result.Rows {
		if !inA[row[0]] {
			t.Fatalf("visits kept %s, which the orders didn't", row[0])
		}
	}
	if a.Report.Kept != int64(len(a.Result.Rows)) || len(b.Result.Rows) == 0 {
		t.Errorf("kept %d/%d and %d", a.Report.Kept, len(a.Result.Rows), len(b.Result.Rows))
	}
}

// TestNewest keeps the newest rows of every id when asked, however many
// ids there are, where Whole would keep some ids' whole histories.
func TestNewest(t *testing.T) {
	rows := orders(5000)
	got, r := run([]string{"customer_id", "order_date", "amount"}, Plan{Max: 20_000, Who: "customer_id", When: "order_date", Newest: true}, rows)
	if r.Method != Recent || len(got) != 20_000 || r.From == "" {
		t.Fatalf("method %s, kept %d, from %q", r.Method, len(got), r.From)
	}
	for _, row := range got {
		if d, _ := time.Parse(time.DateOnly, row[1]); d.Format(time.DateOnly) < r.From {
			t.Fatalf("kept %s, before %s", row[1], r.From)
		}
	}
}
