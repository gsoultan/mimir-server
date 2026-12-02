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
// an order and how many.
type Spec struct {
	Table   string
	Columns []string
	Join    *Join
	Filters []Filter
	// OrderBy sorts the rows, newest or largest first when Desc.
	OrderBy string
	Desc    bool
	Limit   int64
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
	if len(s.Columns) == 0 && (s.Join == nil || len(s.Join.Columns) == 0) {
		return "", fmt.Errorf("%w: pick at least one column", ErrBadQuery)
	}
	q := func(name string) string { return Quote(driver, name) }
	from, alias := s.Table, ""
	col := func(c string) string { return q(c) }
	if s.Join != nil {
		alias = "t"
		col = func(c string) string { return "t." + q(c) }
	}
	var cols []string
	for _, c := range s.Columns {
		cols = append(cols, col(c))
	}
	if s.Join != nil {
		for _, c := range s.Join.Columns {
			cols = append(cols, "j."+q(c))
		}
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
	if s.OrderBy != "" {
		sb.WriteString("\nORDER BY " + col(s.OrderBy))
		if s.Desc {
			sb.WriteString(" DESC")
		}
	}
	if s.Limit > 0 {
		sb.WriteString("\nLIMIT " + strconv.FormatInt(s.Limit, 10))
	}
	return sb.String(), nil
}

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
}

// Quote writes a table or column name for the driver, quoting only when
// it needs it. "schema.table" is quoted part by part.
func Quote(driver, name string) string {
	parts := strings.Split(name, ".")
	for i, p := range parts {
		if plainName.MatchString(p) && !reserved[p] {
			continue
		}
		if driver == "mysql" {
			parts[i] = "`" + strings.ReplaceAll(p, "`", "``") + "`"
		} else {
			parts[i] = `"` + strings.ReplaceAll(p, `"`, `""`) + `"`
		}
	}
	return strings.Join(parts, ".")
}
