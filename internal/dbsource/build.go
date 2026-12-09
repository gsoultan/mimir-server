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
	"strconv"
	"strings"
)

// Spec is a query made by picking rather than writing SQL: one table, its
// columns, optionally details from one linked table, conditions on rows,
// an order and how many. With Measures the rows are added up: one row
// for each different set of values in the picked columns.
type Spec struct {
	Table   string
	Columns []string
	Join    *Join
	Filters []Filter
	// OrderBy sorts the rows, newest or largest first when Desc. It names
	// a column of the table, or a measure.
	OrderBy string
	Desc    bool
	Limit   int64
	// Renames return picked columns under other names.
	Renames  []Rename
	Measures []Measure
}

// Join adds columns from another table, linked by Column = Ref.
type Join struct {
	Table string
	// Column is in the first table, Ref in the joined one.
	Column  string
	Ref     string
	Columns []string
}

// Filter keeps the rows where Column passes Op. Ops: "eq", "ne", "gt",
// "ge", "lt", "le", "contains", "empty", "not_empty", and "last" for
// time columns, with Value a whole number and Unit "days", "months" or
// "years".
type Filter struct {
	Column string
	Op     string
	Value  string
	Unit   string
}

// Rename returns Column, of the linked table when Joined, as Name.
type Rename struct {
	Column string
	Joined bool
	Name   string
}

// Measure adds up Column over each group's rows. Fn is "count" (Column
// may be empty to count rows), "count_distinct", "sum", "avg", "min" or
// "max". Name is what the result is called; empty picks one.
type Measure struct {
	Fn     string
	Column string
	Joined bool
	Name   string
}

// MaxName is the longest name a rename or measure can give.
const MaxName = 63

// Build writes the SQL for a spec in the driver's dialect. Names are
// quoted where they need it and values are always written as literals,
// so nothing a person types can change the query's shape.
func Build(driver string, s Spec) (string, error) {
	if _, ok := Drivers[driver]; !ok {
		return "", fmt.Errorf("%w: only databases take a query", ErrBadQuery)
	}
	if strings.TrimSpace(s.Table) == "" {
		return "", fmt.Errorf("%w: pick a table", ErrBadQuery)
	}
	if len(s.Columns) == 0 && (s.Join == nil || len(s.Join.Columns) == 0) && len(s.Measures) == 0 {
		return "", fmt.Errorf("%w: pick at least one column", ErrBadQuery)
	}
	q := func(name string) string { return Quote(driver, name) }
	from, alias := s.Table, ""
	col := func(c string) string { return q(c) }
	joinCol := func(c string) string { return "j." + q(c) }
	if s.Join != nil {
		alias = "t"
		col = func(c string) string { return "t." + q(c) }
	}
	ref := func(c string, joined bool) (string, error) {
		if joined {
			if s.Join == nil {
				return "", fmt.Errorf("%w: %s is from a linked table, but there isn't one", ErrBadQuery, c)
			}
			return joinCol(c), nil
		}
		return col(c), nil
	}
	renamed := map[string]string{}
	for _, r := range s.Renames {
		name := strings.TrimSpace(r.Name)
		if name == "" || name == r.Column {
			continue
		}
		if len(name) > MaxName {
			return "", fmt.Errorf("%w: %q is too long for a name; keep it to %d letters", ErrBadQuery, name, MaxName)
		}
		key := r.Column
		if r.Joined {
			key = "j." + key
		}
		renamed[key] = name
	}
	// out names what the query gives back, so no two come out the same.
	out := map[string]bool{}
	claim := func(name string) error {
		k := strings.ToLower(name)
		if out[k] {
			return fmt.Errorf("%w: two columns would both be called %q; rename one", ErrBadQuery, name)
		}
		out[k] = true
		return nil
	}
	var cols, groups []string
	pick := func(expr, key, plain string) error {
		groups = append(groups, expr)
		if name, ok := renamed[key]; ok {
			cols = append(cols, expr+" AS "+QuoteName(driver, name))
			return claim(name)
		}
		cols = append(cols, expr)
		return claim(plain)
	}
	for _, c := range s.Columns {
		if err := pick(col(c), c, c); err != nil {
			return "", err
		}
	}
	if s.Join != nil {
		for _, c := range s.Join.Columns {
			if err := pick(joinCol(c), "j."+c, c); err != nil {
				return "", err
			}
		}
	}
	measures := map[string]bool{}
	for _, m := range s.Measures {
		expr, err := measure(m, ref)
		if err != nil {
			return "", err
		}
		name := strings.TrimSpace(m.Name)
		if name == "" {
			name = measureName(m)
		}
		if len(name) > MaxName {
			return "", fmt.Errorf("%w: %q is too long for a name; keep it to %d letters", ErrBadQuery, name, MaxName)
		}
		if err := claim(name); err != nil {
			return "", err
		}
		measures[name] = true
		cols = append(cols, expr+" AS "+QuoteName(driver, name))
	}
	var sb strings.Builder
	sb.WriteString("SELECT " + strings.Join(cols, ", "))
	sb.WriteString("\nFROM " + q(from))
	if alias != "" {
		sb.WriteString(" " + alias)
	}
	if j := s.Join; j != nil {
		if j.Table == "" || j.Column == "" || j.Ref == "" {
			return "", fmt.Errorf("%w: say how the tables link", ErrBadQuery)
		}
		sb.WriteString("\nJOIN " + q(j.Table) + " j ON j." + q(j.Ref) + " = t." + q(j.Column))
	}
	for i, f := range s.Filters {
		cond, err := condition(driver, col(f.Column), f)
		if err != nil {
			return "", err
		}
		if i == 0 {
			sb.WriteString("\nWHERE ")
		} else {
			sb.WriteString("\n  AND ")
		}
		sb.WriteString(cond)
	}
	if len(s.Measures) > 0 && len(groups) > 0 {
		sb.WriteString("\nGROUP BY " + strings.Join(groups, ", "))
	}
	if s.OrderBy != "" {
		switch {
		case measures[s.OrderBy]:
			sb.WriteString("\nORDER BY " + QuoteName(driver, s.OrderBy))
		default:
			sb.WriteString("\nORDER BY " + col(s.OrderBy))
		}
		if s.Desc {
			sb.WriteString(" DESC")
		}
	}
	if s.Limit > 0 {
		sb.WriteString("\nLIMIT " + strconv.FormatInt(s.Limit, 10))
	}
	return sb.String(), nil
}

// measure writes the SQL that adds a column up.
func measure(m Measure, ref func(string, bool) (string, error)) (string, error) {
	fns := map[string]string{"count": "COUNT", "count_distinct": "COUNT", "sum": "SUM", "avg": "AVG", "min": "MIN", "max": "MAX"}
	fn, ok := fns[m.Fn]
	if !ok {
		return "", fmt.Errorf("%w: pick how to add the rows up", ErrBadQuery)
	}
	if strings.TrimSpace(m.Column) == "" {
		if m.Fn == "count" {
			return "COUNT(*)", nil
		}
		return "", fmt.Errorf("%w: pick a column to add up", ErrBadQuery)
	}
	c, err := ref(m.Column, m.Joined)
	if err != nil {
		return "", err
	}
	if m.Fn == "count_distinct" {
		return "COUNT(DISTINCT " + c + ")", nil
	}
	return fn + "(" + c + ")", nil
}

// measureName is what a measure is called when nobody named it, like
// "sum_amount" or "row_count".
func measureName(m Measure) string {
	c := strings.ToLower(plainOnly.ReplaceAllString(m.Column, "_"))
	if c == "" {
		return "row_count"
	}
	return m.Fn + "_" + c
}

var plainOnly = regexp.MustCompile(`[^A-Za-z0-9_]+`)

func condition(driver, col string, f Filter) (string, error) {
	if strings.TrimSpace(f.Column) == "" {
		return "", fmt.Errorf("%w: a condition needs a column", ErrBadQuery)
	}
	ops := map[string]string{"eq": "=", "ne": "<>", "gt": ">", "ge": ">=", "lt": "<", "le": "<="}
	switch f.Op {
	case "empty":
		return col + " IS NULL", nil
	case "not_empty":
		return col + " IS NOT NULL", nil
	case "contains":
		return col + " LIKE " + literal(driver, "%"+likeEscape(f.Value)+"%") + " ESCAPE " + literal(driver, `\`), nil
	case "last":
		n, err := strconv.Atoi(strings.TrimSpace(f.Value))
		if err != nil || n <= 0 || n > 100_000 {
			return "", fmt.Errorf("%w: give a whole number for how far back", ErrBadQuery)
		}
		since, err := ago(driver, n, f.Unit)
		if err != nil {
			return "", err
		}
		return col + " > " + since, nil
	}
	op, ok := ops[f.Op]
	if !ok {
		return "", fmt.Errorf("%w: pick what the condition checks", ErrBadQuery)
	}
	return col + " " + op + " " + value(driver, f.Value), nil
}

// ago is the moment n units before now, in the driver's dialect.
func ago(driver string, n int, unit string) (string, error) {
	units := map[string]string{"days": "day", "months": "month", "years": "year"}
	u, ok := units[unit]
	if !ok {
		return "", fmt.Errorf("%w: pick days, months or years", ErrBadQuery)
	}
	switch driver {
	case "mysql":
		return fmt.Sprintf("NOW() - INTERVAL %d %s", n, strings.ToUpper(u)), nil
	case "sqlite":
		return fmt.Sprintf("datetime('now', '-%d %ss')", n, u), nil
	}
	return fmt.Sprintf("now() - interval '%d %ss'", n, u), nil
}

var number = regexp.MustCompile(`^-?[0-9]+(\.[0-9]+)?$`)

// value writes what a person typed as a literal: a number stays one,
// anything else is a quoted string.
func value(driver, v string) string {
	v = strings.TrimSpace(v)
	if number.MatchString(v) {
		return v
	}
	return literal(driver, v)
}

// literal quotes a string for SQL. MySQL reads backslashes in a string
// as escapes by default, so there they are doubled too.
func literal(driver, s string) string {
	if driver == "mysql" {
		s = strings.ReplaceAll(s, `\`, `\\`)
	}
	return "'" + strings.ReplaceAll(s, "'", "''") + "'"
}

func likeEscape(s string) string {
	return strings.NewReplacer(`\`, `\\`, "%", `\%`, "_", `\_`).Replace(s)
}

var plainName = regexp.MustCompile(`^[a-z_][a-z0-9_]*$`)

// reserved are words that can't be a bare name in a query.
var reserved = map[string]bool{
	"all": true, "and": true, "as": true, "asc": true, "between": true, "by": true, "case": true, "check": true,
	"column": true, "create": true, "default": true, "desc": true, "distinct": true, "else": true, "end": true,
	"from": true, "group": true, "having": true, "in": true, "index": true, "inner": true, "is": true, "join": true,
	"key": true, "left": true, "like": true, "limit": true, "not": true, "null": true, "offset": true, "on": true,
	"or": true, "order": true, "outer": true, "primary": true, "right": true, "select": true, "table": true,
	"then": true, "to": true, "union": true, "user": true, "using": true, "when": true, "where": true, "with": true,
	"rows": true, "row": true, "rank": true, "range": true, "groups": true, "window": true, "over": true,
	"partition": true, "values": true, "current": true, "interval": true, "natural": true, "cross": true,
}

// Quote writes a table or column name for the driver, quoting only when
// it needs it. "schema.table" is quoted part by part.
func Quote(driver, name string) string {
	parts := strings.Split(name, ".")
	for i, p := range parts {
		parts[i] = QuoteName(driver, p)
	}
	return strings.Join(parts, ".")
}

// QuoteName writes one name, such as a column's new name, for the driver,
// quoting it when it needs it. A dot in it stays part of the name.
func QuoteName(driver, name string) string {
	if plainName.MatchString(name) && !reserved[name] {
		return name
	}
	if driver == "mysql" {
		return "`" + strings.ReplaceAll(name, "`", "``") + "`"
	}
	return `"` + strings.ReplaceAll(name, `"`, `""`) + `"`
}
