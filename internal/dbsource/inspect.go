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
	"fmt"
	"sort"
	"strconv"
	"strings"
)

// The most tables and columns Tables lists.
const (
	maxTables  = 500
	maxCatalog = 20_000
)

// Table is one table (or view) a connection can read, as the query
// builder shows it.
type Table struct {
	// Name is how a query names it: "orders", or "sales.orders" outside
	// PostgreSQL's public schema.
	Name string
	// Rows is the database's own estimate; -1 when it has none.
	Rows    int64
	Columns []Column
}

// Column is one column of a Table.
type Column struct {
	Name string
	// Type is the database's own name for it, Kind one of "number",
	// "text", "time", "bool" or "other".
	Type     string
	Kind     string
	Nullable bool
	// Key: the column is (the start of) the primary key. Indexed: some
	// index starts with it, so filtering or sorting on it is quick.
	Key     bool
	Indexed bool
	// Large is long text or JSON, slow to send and rarely worth learning.
	Large bool
	// RefTable and RefColumn name what a foreign key points at.
	RefTable  string
	RefColumn string
}

// Column returns the named column, ignoring case.
func (t Table) Column(name string) (Column, bool) {
	for _, c := range t.Columns {
		if strings.EqualFold(c.Name, name) {
			return c, true
		}
	}
	return Column{}, false
}

// Tables lists what the connection can read, with each table's columns,
// keys, indexes and size.
func Tables(ctx context.Context, driver, dsn string, guard Guard) ([]Table, error) {
	if driver == Remote {
		var t []Table
		return t, describe(ctx, dsn, "tables", "", nil, &t)
	}
	ctx, cancel := context.WithTimeout(ctx, Timeout)
	defer cancel()
	q, ok := catalog[driver]
	if !ok {
		return nil, fmt.Errorf("%w: only databases have tables", ErrBadQuery)
	}
	get := func(sql string) ([][]string, error) {
		r, err := run(ctx, driver, dsn, sql, maxCatalog, guard, 1)
		return r.Rows, err
	}
	tabs, err := get(q.tables)
	if err != nil {
		return nil, err
	}
	byName := map[string]*Table{}
	var out []*Table
	for _, r := range tabs {
		t := &Table{Name: tableName(r[0], r[1]), Rows: -1}
		if n, err := strconv.ParseFloat(r[2], 64); err == nil && n >= 0 {
			t.Rows = int64(n)
		}
		byName[t.Name] = t
		out = append(out, t)
	}
	cols, err := get(q.columns)
	if err != nil {
		return nil, err
	}
	for _, r := range cols {
		t := byName[tableName(r[0], r[1])]
		if t == nil {
			continue
		}
		kind, large := kindOf(r[3])
		t.Columns = append(t.Columns, Column{Name: r[2], Type: strings.ToLower(r[3]), Kind: kind, Large: large,
			Nullable: r[4] == "YES" || r[4] == "1" || r[4] == "true", Key: r[5] == "1" || r[5] == "true"})
		// A primary key is always indexed.
		t.Columns[len(t.Columns)-1].Indexed = t.Columns[len(t.Columns)-1].Key
	}
	col := func(table, name string) *Column {
		t := byName[table]
		if t == nil {
			return nil
		}
		for i := range t.Columns {
			if t.Columns[i].Name == name {
				return &t.Columns[i]
			}
		}
		return nil
	}
	idx, err := get(q.indexes)
	if err != nil {
		return nil, err
	}
	for _, r := range idx {
		if c := col(tableName(r[0], r[1]), r[2]); c != nil {
			c.Indexed = true
			if r[3] == "1" || r[3] == "true" {
				c.Key = true
			}
		}
	}
	fks, err := get(q.foreign)
	if err != nil {
		return nil, err
	}
	for _, r := range fks {
		if c := col(tableName(r[0], r[1]), r[2]); c != nil {
			c.RefTable, c.RefColumn = tableName(r[3], r[4]), r[5]
		}
	}
	if driver == "sqlite" {
		// SQLite keeps no estimate; its files are local, so count.
		for _, t := range out[:min(len(out), 50)] {
			r, err := run(ctx, driver, dsn, "SELECT count(*) FROM "+Quote(driver, t.Name), 1, guard, 1)
			if err == nil && len(r.Rows) == 1 {
				t.Rows, _ = strconv.ParseInt(r.Rows[0][0], 10, 64)
			}
		}
	}
	res := make([]Table, len(out))
	for i, t := range out {
		res[i] = *t
	}
	sort.SliceStable(res, func(i, j int) bool { return res[i].Name < res[j].Name })
	return res, nil
}

// tableName is how a query names schema.table: the bare name in
// PostgreSQL's public schema and wherever there is no schema.
func tableName(schema, name string) string {
	if schema == "" || schema == "public" {
		return name
	}
	return schema + "." + name
}

// kindOf sorts a database type into the kinds the builder knows.
func kindOf(t string) (kind string, large bool) {
	t = strings.ToLower(t)
	switch {
	case strings.Contains(t, "int") || strings.Contains(t, "numeric") || strings.Contains(t, "decimal") ||
		strings.Contains(t, "real") || strings.Contains(t, "double") || strings.Contains(t, "float") ||
		strings.Contains(t, "money") || t == "serial" || t == "bigserial":
		return "number", false
	case strings.Contains(t, "bool") || t == "bit":
		return "bool", false
	case strings.Contains(t, "date") || strings.Contains(t, "time"):
		return "time", false
	case strings.Contains(t, "longtext") || strings.Contains(t, "mediumtext") || strings.Contains(t, "json") || strings.Contains(t, "blob") || t == "bytea" || t == "xml":
		return "text", true
	case strings.Contains(t, "char") || strings.Contains(t, "text") || t == "uuid" || strings.Contains(t, "enum") || t == "":
		return "text", false
	}
	return "other", false
}

// catalogQueries are the queries Tables runs, each giving rows of
// (schema, table, ...) as text.
type catalogQueries struct {
	tables  string // schema, table, estimated rows
	columns string // schema, table, column, type, nullable, primary key
	indexes string // schema, table, leading column, primary
	foreign string // schema, table, column, ref schema, ref table, ref column
}

var catalog = map[string]catalogQueries{
	"postgres": {
		tables: `SELECT n.nspname, c.relname, c.reltuples::bigint::text
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE c.relkind IN ('r', 'p', 'v', 'm') AND n.nspname NOT IN ('pg_catalog', 'information_schema')
  AND n.nspname NOT LIKE 'pg\_%' AND has_table_privilege(c.oid, 'SELECT')
ORDER BY 1, 2 LIMIT ` + strconv.Itoa(maxTables),
		columns: `SELECT c.table_schema, c.table_name, c.column_name, c.data_type, c.is_nullable,
  (EXISTS (SELECT 1 FROM information_schema.table_constraints k JOIN information_schema.key_column_usage u
    ON u.constraint_name = k.constraint_name AND u.table_schema = k.table_schema AND u.table_name = k.table_name
    WHERE k.constraint_type = 'PRIMARY KEY' AND k.table_schema = c.table_schema AND k.table_name = c.table_name
      AND u.column_name = c.column_name))::text
FROM information_schema.columns c
WHERE c.table_schema NOT IN ('pg_catalog', 'information_schema') AND c.table_schema NOT LIKE 'pg\_%'
ORDER BY c.table_schema, c.table_name, c.ordinal_position`,
		indexes: `SELECT n.nspname, t.relname, a.attname, i.indisprimary::text
FROM pg_index i JOIN pg_class t ON t.oid = i.indrelid JOIN pg_namespace n ON n.oid = t.relnamespace
JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = i.indkey[0]
WHERE n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\_%'`,
		foreign: `SELECT n.nspname, t.relname, a.attname, rn.nspname, rt.relname, ra.attname
FROM pg_constraint c JOIN pg_class t ON t.oid = c.conrelid JOIN pg_namespace n ON n.oid = t.relnamespace
JOIN pg_class rt ON rt.oid = c.confrelid JOIN pg_namespace rn ON rn.oid = rt.relnamespace
JOIN pg_attribute a ON a.attrelid = t.oid AND a.attnum = c.conkey[1]
JOIN pg_attribute ra ON ra.attrelid = rt.oid AND ra.attnum = c.confkey[1]
WHERE c.contype = 'f' AND array_length(c.conkey, 1) = 1`,
	},
	"mysql": {
		tables: `SELECT '', table_name, CAST(COALESCE(table_rows, -1) AS CHAR)
FROM information_schema.tables WHERE table_schema = DATABASE() ORDER BY 2 LIMIT ` + strconv.Itoa(maxTables),
		columns: `SELECT '', table_name, column_name, data_type, is_nullable, IF(column_key = 'PRI', '1', '0')
FROM information_schema.columns WHERE table_schema = DATABASE() ORDER BY table_name, ordinal_position`,
		indexes: `SELECT '', table_name, column_name, IF(index_name = 'PRIMARY', '1', '0')
FROM information_schema.statistics WHERE table_schema = DATABASE() AND seq_in_index = 1`,
		foreign: `SELECT '', table_name, column_name, '', referenced_table_name, referenced_column_name
FROM information_schema.key_column_usage
WHERE table_schema = DATABASE() AND referenced_table_name IS NOT NULL AND ordinal_position = 1`,
	},
	"sqlite": {
		tables: `SELECT '', name, '-1' FROM sqlite_master
WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite\_%' ESCAPE '\' ORDER BY name LIMIT ` + strconv.Itoa(maxTables),
		columns: `SELECT '', m.name, p.name, p.type, CASE WHEN p."notnull" = 0 AND p.pk = 0 THEN 'YES' ELSE 'NO' END,
  CASE WHEN p.pk = 1 THEN '1' ELSE '0' END
FROM sqlite_master m JOIN pragma_table_info(m.name) p
WHERE m.type IN ('table', 'view') AND m.name NOT LIKE 'sqlite\_%' ESCAPE '\' ORDER BY m.name, p.cid`,
		indexes: `SELECT '', m.name, ii.name, CASE WHEN il.origin = 'pk' THEN '1' ELSE '0' END
FROM sqlite_master m JOIN pragma_index_list(m.name) il JOIN pragma_index_info(il.name) ii
WHERE m.type = 'table' AND ii.seqno = 0`,
		foreign: `SELECT '', m.name, f."from", '', f."table", f."to"
FROM sqlite_master m JOIN pragma_foreign_key_list(m.name) f WHERE m.type = 'table' AND f.seq = 0`,
	},
}

func sortStrings(s []string) { sort.Strings(s) }
