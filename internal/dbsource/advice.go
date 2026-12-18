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

package dbsource

import (
	"fmt"
	"regexp"
	"strings"
)

// Tip is one way to make a query faster or its rows more useful.
type Tip struct {
	// Level is "big" (worth doing now), "small" or "ok" (already fine).
	Level string
	// Kind is "index", "columns", "limit", "answer" or "recent".
	Kind  string
	Title string
	Why   string
	// SQL is a statement to hand to whoever runs the database, such as a
	// CREATE INDEX; mimir only reads and never runs it.
	SQL string
	// Query is the query rewritten with the tip applied, when the tip
	// can be applied for you.
	Query string
}

// Advice is what Advise looks at.
type Advice struct {
	Driver string
	Query  string
	Plan   Plan
	Tables []Table
	// Target is the answer column, if known.
	Target string
	// KeepLearning: the rows are read again on a schedule.
	KeepLearning bool
}

// The sizes where reading a whole table starts to matter.
const (
	bigTable  = 100_000
	someTable = 10_000
)

var (
	selectStar = regexp.MustCompile(`(?is)^\s*select\s+(distinct\s+)?\*\s+from\s`)
	hasLimit   = regexp.MustCompile(`(?i)\blimit\s+\d+`)
	hasWhere   = regexp.MustCompile(`(?i)\bwhere\b`)
	tailClause = regexp.MustCompile(`(?i)\b(group\s+by|order\s+by|limit|having|union)\b`)
	orderBy    = regexp.MustCompile(`(?i)\border\s+by\b`)
)

// Advise looks at a query, its plan and the tables it reads, and says
// how to make it faster: indexes for whole-table reads and sorts, naming
// columns instead of *, reading fewer rows, and leaving out rows with no
// answer. The biggest wins come first.
func Advise(a Advice) []Tip {
	var big, small []Tip
	add := func(t Tip) {
		if t.Level == "big" {
			big = append(big, t)
		} else {
			small = append(small, t)
		}
	}
	used := tablesIn(a.Query, a.Tables)
	indexed := map[string]bool{}
	tipFor := func(t Table, c Column, why string) {
		key := t.Name + "." + c.Name
		if indexed[key] || c.Indexed {
			return
		}
		indexed[key] = true
		level := "small"
		if t.Rows >= bigTable {
			level = "big"
		}
		add(Tip{Level: level, Kind: "index", Title: fmt.Sprintf("Add an index on %s", c.Name), Why: why,
			SQL: indexSQL(a.Driver, t.Name, c.Name)})
	}

	// Whole-table reads to find a few rows. A plan that doesn't say what
	// a scan filters on (SQLite's) leaves it to the query's own WHERE.
	for _, s := range a.Plan.Steps {
		if s.Kind != "scan" || s.Rows < someTable {
			continue
		}
		t, ok := find(a.Tables, s.Table)
		if !ok {
			continue
		}
		cols := s.Columns
		if len(cols) == 0 {
			cols = columnsIn([]string{whereOf(a.Query)}, t)
		}
		for _, name := range cols {
			if c, ok := t.Column(name); ok && !c.Indexed {
				why := fmt.Sprintf("To find the rows it needs, the database reads all %s rows of %s. With an index on %s it reads only those.", count(t.Rows), t.Name, c.Name)
				tipFor(t, c, why)
				break
			}
		}
	}
	// Sorting many rows.
	for _, s := range a.Plan.Steps {
		if s.Kind != "sort" {
			continue
		}
		keys := s.Columns
		if len(keys) == 0 {
			if loc := orderBy.FindStringIndex(a.Query); loc != nil {
				keys = strings.Split(a.Query[loc[1]:], ",")
			}
		}
		for _, key := range keys {
			t, c, ok := columnOf(key, used)
			if ok && t.Rows >= bigTable {
				tipFor(t, c, fmt.Sprintf("Sorting %s rows by %s takes a while. An index keeps them in order already.", count(t.Rows), c.Name))
				break
			}
		}
	}
	// Links between tables with no index on the linking column.
	for _, t := range used {
		for _, c := range t.Columns {
			if c.RefTable == "" || c.Indexed || t.Rows < someTable {
				continue
			}
			if _, ok := find(used, c.RefTable); !ok {
				continue
			}
			level := "small"
			if t.Rows >= bigTable {
				level = "big"
			}
			key := t.Name + "." + c.Name
			if indexed[key] {
				continue
			}
			indexed[key] = true
			add(Tip{Level: level, Kind: "index", Title: fmt.Sprintf("Index the link to %s", c.RefTable),
				Why: fmt.Sprintf("%s links to %s by %s, which has no index, so each link is looked up the slow way.", t.Name, c.RefTable, c.Name),
				SQL: indexSQL(a.Driver, t.Name, c.Name)})
		}
	}
	// SELECT *.
	if selectStar.MatchString(a.Query) && len(used) == 1 {
		t := used[0]
		var large []string
		for _, c := range t.Columns {
			if c.Large {
				large = append(large, c.Name)
			}
		}
		tip := Tip{Level: "small", Kind: "columns", Title: fmt.Sprintf("SELECT * reads all %d columns", len(t.Columns)),
			Why: "Name only the columns the model learns from, plus the answer."}
		if len(large) > 0 {
			tip.Level = "big"
			tip.Why += fmt.Sprintf(" %s %s long text, slow to send and rarely useful.", strings.Join(large, ", "), map[bool]string{true: "is", false: "are"}[len(large) == 1])
			var keep []string
			for _, c := range t.Columns {
				if !c.Large {
					keep = append(keep, Quote(a.Driver, c.Name))
				}
			}
			if len(keep) >= 2 {
				tip.Query = selectStar.ReplaceAllString(a.Query, "SELECT "+strings.Join(keep, ", ")+" FROM ")
			}
		}
		add(tip)
	}
	// More rows than a model learns from at once.
	if !hasLimit.MatchString(a.Query) && a.Plan.RowsOut > MaxRows {
		add(Tip{Level: "small", Kind: "limit", Title: "mimir learns from a sample of these rows",
			Why: fmt.Sprintf("The query gives about %s rows, more than a model learns from at once. mimir reads them all and keeps up to a million that stand for the rest: each answer in its share, or whole histories. Leave out columns the model doesn't need, so more rows fit.", count(a.Plan.RowsOut))})
	}
	// Rows with no answer.
	if a.Target != "" {
		if _, c, ok := columnOf(a.Target, used); ok && c.Nullable &&
			!regexp.MustCompile(`(?i)\b`+regexp.QuoteMeta(c.Name)+`\b\s+is\s+not\s+null`).MatchString(a.Query) {
			tip := Tip{Level: "small", Kind: "answer", Title: "Your answer column can be empty",
				Why: fmt.Sprintf("Rows where %s is empty can't teach anything. Leave them out.", c.Name)}
			tip.Query = addCondition(a.Query, Quote(a.Driver, c.Name)+" IS NOT NULL")
			add(tip)
		}
	}
	// Keep learning reads every row each time.
	if a.KeepLearning && len(used) > 0 {
		t := used[0]
		for _, c := range t.Columns {
			if c.Kind != "time" || t.Rows < bigTable {
				continue
			}
			if regexp.MustCompile(`(?i)\b` + regexp.QuoteMeta(c.Name) + `\b`).MatchString(tailOf(a.Query)) {
				break
			}
			since, _ := ago(a.Driver, 12, "months")
			cond := Quote(a.Driver, c.Name) + " > " + since
			add(Tip{Level: "big", Kind: "recent", Title: "Keep learning can read only recent rows",
				Why:   fmt.Sprintf("Each time it keeps learning, it reads all %s rows again. Keeping to the last 12 months by %s reads far fewer.", count(t.Rows), c.Name),
				Query: addCondition(a.Query, cond)})
			break
		}
	}
	tips := append(big, small...)
	if len(tips) == 0 {
		tips = append(tips, Tip{Level: "ok", Title: "Nothing slow found", Why: "The database finds these rows without reading more than it needs."})
	}
	return tips
}

// tailOf is the query from its WHERE on, where conditions live.
func tailOf(q string) string {
	if loc := hasWhere.FindStringIndex(q); loc != nil {
		return q[loc[0]:]
	}
	return ""
}

// whereOf is the query's WHERE clause alone.
func whereOf(q string) string {
	t := tailOf(q)
	if loc := tailClause.FindStringIndex(t); loc != nil {
		t = t[:loc[0]]
	}
	return t
}

// addCondition adds cond to a query's WHERE, before any GROUP BY, ORDER
// BY or LIMIT; "" when the query is too involved to change safely.
func addCondition(q, cond string) string {
	q = strings.TrimRight(strings.TrimSpace(q), ";")
	if strings.Contains(strings.ToLower(q), " union ") || strings.Count(strings.ToLower(q), "select") > 1 {
		return ""
	}
	head, tail := q, ""
	if loc := tailClause.FindStringIndex(q); loc != nil {
		head, tail = strings.TrimRight(q[:loc[0]], " \n\t"), "\n"+q[loc[0]:]
	}
	if hasWhere.MatchString(head) {
		return head + "\n  AND " + cond + tail
	}
	return head + "\nWHERE " + cond + tail
}

// tablesIn returns the tables a query names, in catalog order.
func tablesIn(q string, tables []Table) []Table {
	words := map[string]bool{}
	for _, w := range regexp.MustCompile(`[A-Za-z_][A-Za-z0-9_.]*`).FindAllString(q, -1) {
		words[strings.ToLower(w)] = true
	}
	var out []Table
	for _, t := range tables {
		name := strings.ToLower(t.Name)
		_, bare, _ := strings.Cut(name, ".")
		if words[name] || (bare != "" && words[bare]) {
			out = append(out, t)
		}
	}
	return out
}

// columnOf finds "col" or "alias.col DESC" among the tables.
func columnOf(ref string, tables []Table) (Table, Column, bool) {
	ref = strings.Fields(strings.Trim(ref, "() "))[0]
	if i := strings.LastIndex(ref, "."); i >= 0 {
		ref = ref[i+1:]
	}
	ref = strings.Trim(ref, "\"`")
	for _, t := range tables {
		if c, ok := t.Column(ref); ok {
			return t, c, true
		}
	}
	return Table{}, Column{}, false
}

func find(tables []Table, name string) (Table, bool) {
	for _, t := range tables {
		if strings.EqualFold(t.Name, name) {
			return t, true
		}
		if _, bare, ok := strings.Cut(t.Name, "."); ok && strings.EqualFold(bare, name) {
			return t, true
		}
	}
	return Table{}, false
}

// indexSQL writes a CREATE INDEX for the driver.
func indexSQL(driver, table, column string) string {
	base := table
	if _, bare, ok := strings.Cut(table, "."); ok {
		base = bare
	}
	name := strings.ToLower(regexp.MustCompile(`[^A-Za-z0-9_]+`).ReplaceAllString(base+"_"+column, "_"))
	if len(name) > 60 {
		name = name[:60]
	}
	s := "CREATE INDEX "
	if driver == "postgres" {
		// Builds without locking the table against writes.
		s += "CONCURRENTLY "
	}
	return s + name + " ON " + Quote(driver, table) + " (" + Quote(driver, column) + ");"
}

// count writes a row count the way people say it.
func count(n int64) string {
	switch {
	case n >= 1_000_000:
		return trimZero(fmt.Sprintf("%.1f", float64(n)/1e6)) + " million"
	case n >= 10_000:
		return fmt.Sprintf("%d,%03d", n/1000, n%1000)
	}
	return fmt.Sprint(n)
}

func trimZero(s string) string { return strings.TrimSuffix(s, ".0") }
