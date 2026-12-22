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
	"context"
	"encoding/json"
	"fmt"
	"math"
	"regexp"
	"strconv"
	"strings"
)

// Plan is how a database means to run a query, from its own EXPLAIN,
// in steps people can read. Nothing runs: EXPLAIN only plans.
type Plan struct {
	// RowsRead is about how many rows the database reads, RowsOut how
	// many it gives back; -1 when it doesn't say.
	RowsRead int64
	RowsOut  int64
	Steps    []Step
}

// Step is one part of a plan.
type Step struct {
	// Kind is "scan" (reads the whole table), "index" (finds rows by an
	// index), "join", "sort", "group" or "other".
	Kind  string
	Table string
	// Rows is about how many rows the step reads.
	Rows int64
	// Columns are what the step filters, links or sorts on.
	Columns []string
}

// Explain plans the query without running it.
func Explain(ctx context.Context, driver, dsn, query string, tables []Table, guard Guard) (Plan, error) {
	if driver == Remote {
		var p Plan
		return p, describe(ctx, dsn, "explain", query, tables, &p)
	}
	query = strings.TrimRight(strings.TrimSpace(query), "; \n\t")
	if query == "" {
		return Plan{}, fmt.Errorf("%w: the query is empty", ErrBadQuery)
	}
	if first := strings.ToLower(strings.TrimLeft(word.FindString(query), " (")); first != "select" && first != "with" && first != "values" {
		return Plan{}, fmt.Errorf("%w: only a SELECT can be checked", ErrBadQuery)
	}
	var stmt string
	switch driver {
	case "postgres":
		stmt = "EXPLAIN (FORMAT JSON) " + query
	case "mysql":
		stmt = "EXPLAIN FORMAT=JSON " + query
	case "sqlite":
		stmt = "EXPLAIN QUERY PLAN " + query
	default:
		return Plan{}, fmt.Errorf("%w: only database queries have a plan", ErrBadQuery)
	}
	r, err := run(ctx, driver, dsn, stmt, 10_000, guard, 1)
	if err != nil {
		return Plan{}, err
	}
	var p Plan
	switch driver {
	case "postgres":
		p, err = postgresPlan(r)
	case "mysql":
		p, err = mysqlPlan(r)
	default:
		p = sqlitePlan(r)
	}
	if err != nil {
		return Plan{}, err
	}
	fill(&p, tables)
	return p, nil
}

// fill sets what the plan leaves out from what the catalog knows: a full
// scan reads the whole table, and filters name the table's columns.
func fill(p *Plan, tables []Table) {
	byName := map[string]Table{}
	for _, t := range tables {
		byName[strings.ToLower(t.Name)] = t
		if _, n, ok := strings.Cut(t.Name, "."); ok {
			byName[strings.ToLower(n)] = t
		}
	}
	read := int64(0)
	known := false
	for i := range p.Steps {
		s := &p.Steps[i]
		t, ok := byName[strings.ToLower(s.Table)]
		if ok {
			s.Table = t.Name
			if s.Kind == "scan" && t.Rows >= 0 {
				s.Rows = t.Rows
			}
			s.Columns = columnsIn(s.Columns, t)
		}
		if s.Table != "" && s.Rows >= 0 {
			read += s.Rows
			known = true
		}
	}
	if p.RowsRead < 0 && known {
		p.RowsRead = read
	}
}

var word = regexp.MustCompile(`[A-Za-z_][A-Za-z0-9_]*`)

// columnsIn picks the names in conditions that are columns of t, once
// each, in order.
func columnsIn(conds []string, t Table) []string {
	var out []string
	seen := map[string]bool{}
	for _, cond := range conds {
		for _, w := range word.FindAllString(cond, -1) {
			if c, ok := t.Column(w); ok && !seen[c.Name] {
				seen[c.Name] = true
				out = append(out, c.Name)
			}
		}
	}
	return out
}

func postgresPlan(r Result) (Plan, error) {
	if len(r.Rows) == 0 || len(r.Rows[0]) == 0 {
		return Plan{}, fmt.Errorf("%w: the database gave no plan", ErrBadQuery)
	}
	var doc []struct {
		Plan map[string]any `json:"Plan"`
	}
	if err := json.Unmarshal([]byte(r.Rows[0][0]), &doc); err != nil || len(doc) == 0 {
		return Plan{}, fmt.Errorf("%w: couldn't read the plan", ErrBadQuery)
	}
	p := Plan{RowsRead: -1, RowsOut: num(doc[0].Plan["Plan Rows"])}
	var walk func(n map[string]any)
	walk = func(n map[string]any) {
		typ, _ := n["Node Type"].(string)
		rel, _ := n["Relation Name"].(string)
		if schema, _ := n["Schema"].(string); schema != "" && schema != "public" && rel != "" {
			rel = schema + "." + rel
		}
		conds := strs(n, "Filter", "Index Cond", "Recheck Cond", "Hash Cond", "Merge Cond", "Join Filter")
		rows := num(n["Plan Rows"])
		switch {
		case typ == "Seq Scan":
			p.Steps = append(p.Steps, Step{Kind: "scan", Table: rel, Rows: rows, Columns: conds})
		case strings.Contains(typ, "Index") || typ == "Bitmap Heap Scan":
			if rel != "" {
				p.Steps = append(p.Steps, Step{Kind: "index", Table: rel, Rows: rows, Columns: conds})
			}
		case typ == "Hash Join" || typ == "Merge Join" || typ == "Nested Loop":
			p.Steps = append(p.Steps, Step{Kind: "join", Rows: rows, Columns: conds})
		case typ == "Sort" || typ == "Incremental Sort":
			keys, _ := n["Sort Key"].([]any)
			var ks []string
			for _, k := range keys {
				if s, ok := k.(string); ok {
					ks = append(ks, s)
				}
			}
			p.Steps = append(p.Steps, Step{Kind: "sort", Rows: rows, Columns: ks})
		case typ == "Aggregate" || typ == "HashAggregate" || typ == "GroupAggregate":
			p.Steps = append(p.Steps, Step{Kind: "group", Rows: rows})
		}
		kids, _ := n["Plans"].([]any)
		for _, k := range kids {
			if m, ok := k.(map[string]any); ok {
				walk(m)
			}
		}
	}
	walk(doc[0].Plan)
	tableOf(&p)
	return p, nil
}

func mysqlPlan(r Result) (Plan, error) {
	if len(r.Rows) == 0 || len(r.Rows[0]) == 0 {
		return Plan{}, fmt.Errorf("%w: the database gave no plan", ErrBadQuery)
	}
	var doc map[string]any
	if err := json.Unmarshal([]byte(r.Rows[0][0]), &doc); err != nil {
		return Plan{}, fmt.Errorf("%w: couldn't read the plan", ErrBadQuery)
	}
	p := Plan{RowsRead: -1, RowsOut: -1}
	var walk func(v any)
	walk = func(v any) {
		switch x := v.(type) {
		case map[string]any:
			if name, ok := x["table_name"].(string); ok {
				access, _ := x["access_type"].(string)
				kind := "index"
				if access == "ALL" || access == "index" {
					kind = "scan"
				}
				rows := num(x["rows_examined_per_scan"])
				p.Steps = append(p.Steps, Step{Kind: kind, Table: name, Rows: rows, Columns: strs(x, "attached_condition", "ref")})
				p.RowsOut = num(x["rows_produced_per_join"])
			}
			if b, _ := x["using_filesort"].(bool); b {
				p.Steps = append(p.Steps, Step{Kind: "sort", Rows: -1})
			}
			for _, k := range sortedKeys(x) {
				walk(x[k])
			}
		case []any:
			for _, it := range x {
				walk(it)
			}
		}
	}
	walk(doc)
	return p, nil
}

func sqlitePlan(r Result) Plan {
	p := Plan{RowsRead: -1, RowsOut: -1}
	for _, row := range r.Rows {
		d := row[len(row)-1]
		f := strings.Fields(d)
		switch {
		case len(f) >= 2 && f[0] == "SCAN" && f[1] != "CONSTANT":
			p.Steps = append(p.Steps, Step{Kind: "scan", Table: f[1], Rows: -1})
		case len(f) >= 2 && f[0] == "SEARCH":
			s := Step{Kind: "index", Table: f[1], Rows: -1}
			if i := strings.Index(d, "("); i > 0 {
				s.Columns = []string{d[i:]}
			}
			p.Steps = append(p.Steps, s)
		case strings.Contains(d, "TEMP B-TREE FOR ORDER BY"):
			p.Steps = append(p.Steps, Step{Kind: "sort", Rows: -1})
		case strings.Contains(d, "TEMP B-TREE FOR GROUP BY"):
			p.Steps = append(p.Steps, Step{Kind: "group", Rows: -1})
		}
	}
	return p
}

// tableOf gives a join or sort step the table its columns belong to, when
// they name one, as "t.col" does.
func tableOf(p *Plan) {
	for i := range p.Steps {
		s := &p.Steps[i]
		if s.Table != "" || len(s.Columns) == 0 {
			continue
		}
		if m := regexp.MustCompile(`\b([A-Za-z_][A-Za-z0-9_]*)\.[A-Za-z_]`).FindStringSubmatch(s.Columns[0]); m != nil {
			s.Table = m[1]
		}
	}
}

func strs(n map[string]any, keys ...string) []string {
	var out []string
	for _, k := range keys {
		switch v := n[k].(type) {
		case string:
			out = append(out, v)
		case []any:
			for _, x := range v {
				if s, ok := x.(string); ok {
					out = append(out, s)
				}
			}
		}
	}
	return out
}

func num(v any) int64 {
	switch x := v.(type) {
	case float64:
		return int64(math.Round(x))
	case string:
		f, err := strconv.ParseFloat(x, 64)
		if err == nil {
			return int64(math.Round(f))
		}
	}
	return -1
}

func sortedKeys(m map[string]any) []string {
	keys := make([]string, 0, len(m))
	for k := range m {
		keys = append(keys, k)
	}
	sortStrings(keys)
	return keys
}
