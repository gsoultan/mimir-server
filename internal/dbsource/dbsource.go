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

// Package dbsource fetches a table of examples from a database query, so
// a model can learn from live data and keep learning as it changes.
package dbsource

import (
	"bytes"
	"context"
	"database/sql"
	"encoding/csv"
	"errors"
	"fmt"
	"math"
	"strconv"
	"strings"
	"time"

	"github.com/go-sql-driver/mysql"
	"modernc.org/sqlite"
	sqlite3 "modernc.org/sqlite/lib"
)

// ErrBadQuery reports a query or connection the caller can fix.
var ErrBadQuery = errors.New("dbsource: bad query")

// Limits on one fetch.
const (
	MaxRows    = 1_000_000
	MaxColumns = 1001
	Timeout    = 5 * time.Minute
)

// Drivers lists what can be connected to, by the name used in the API.
var Drivers = map[string]string{"postgres": "postgres", "mysql": "mysql", "sqlite": "sqlite"}

// Result is a query's rows as text, ready to be written as CSV.
type Result struct {
	Columns []string
	Rows    [][]string
	// Found says where in a web API's JSON answer the rows were, like
	// "data.orders"; "" when the answer was the list itself, or CSV.
	Found string
}

// fewColumns refuses a query that gives too little to learn from.
var fewColumns = fmt.Errorf("%w: the query should return at least two columns: the answer and something to learn from", ErrBadQuery)

// CSV returns the result with a header row.
func (r Result) CSV() []byte {
	var buf bytes.Buffer
	w := csv.NewWriter(&buf)
	w.Write(r.Columns)
	w.WriteAll(r.Rows)
	return buf.Bytes()
}

// Guard is asked about every address a PostgreSQL connection dials, after
// names are resolved and for each fallback host, with the database it
// opens; an error refuses the connection.
type Guard func(network, address, database string) error

// Fetch runs query read-only and returns up to limit rows. Nothing is
// written to the database: the query runs in a read-only transaction
// where the driver supports one, and sqlite files are opened read-only
// with ATTACH turned off.
// A PostgreSQL connection goes only where guard, when set, allows. A
// MySQL server never gets to read files from this machine.
func Fetch(ctx context.Context, driver, dsn, query string, limit int, guard Guard) (Result, error) {
	switch driver {
	case WebAPI:
		return fetchAPI(ctx, dsn, query, limit, 2)
	case Remote:
		return remoteFetch(ctx, dsn, query, limit)
	}
	return run(ctx, driver, dsn, query, limit, guard, 2)
}

// run is Fetch for a database, wanting at least need columns back.
func run(ctx context.Context, driver, dsn, query string, limit int, guard Guard, need int) (Result, error) {
	if limit <= 0 || limit > MaxRows {
		limit = MaxRows
	}
	var res Result
	err := stream(ctx, driver, dsn, query, guard, need, sink{
		begin: func(cols []string) error { res.Columns = cols; return nil },
		add: func(row []string) bool {
			if len(res.Rows) >= limit {
				return false
			}
			res.Rows = append(res.Rows, row)
			return true
		},
	})
	if err != nil {
		return Result{}, err
	}
	return res, nil
}

// sink takes a fetch's rows as they come: begin the columns, then add
// each row until it says to stop.
type sink struct {
	begin func(columns []string) error
	add   func(row []string) bool
	// reuse hands add the same row slice every time, for an add that
	// copies what it keeps, so reading allocates nothing per row past the
	// values themselves.
	reuse bool
}

// Each runs query read-only, as Fetch does, and hands every row to add
// as it is read, the columns to begin first; add returns false to stop.
// Nothing bounds the rows but add and Timeout, so a caller can look at
// more rows than it keeps. found is as in Result.
//
// A database read through workers (Remote) may call begin more than
// once: when the worker reading drops part way, another starts over, and
// whatever add was given before is to be dropped.
func Each(ctx context.Context, driver, dsn, query string, guard Guard, begin func(columns []string) error, add func(row []string) bool) (found string, err error) {
	if driver == Remote {
		return remoteEach(ctx, dsn, query, begin, add)
	}
	if driver == WebAPI {
		res, err := fetchAPI(ctx, dsn, query, math.MaxInt, 2)
		if err != nil {
			return "", err
		}
		if err := begin(res.Columns); err != nil {
			return "", err
		}
		for _, row := range res.Rows {
			if !add(row) {
				break
			}
		}
		return res.Found, nil
	}
	return "", stream(ctx, driver, dsn, query, guard, 2, sink{begin: begin, add: add})
}

// stream runs query on a database and hands its rows to out, wanting at
// least need columns back.
func stream(ctx context.Context, driver, dsn, query string, guard Guard, need int, out sink) error {
	name, ok := Drivers[driver]
	if !ok {
		return fmt.Errorf("%w: choose postgres, mysql or sqlite", ErrBadQuery)
	}
	if strings.TrimSpace(dsn) == "" {
		return fmt.Errorf("%w: the connection is empty", ErrBadQuery)
	}
	if strings.TrimSpace(query) == "" {
		return fmt.Errorf("%w: the query is empty", ErrBadQuery)
	}
	if driver == "sqlite" {
		if !strings.HasPrefix(dsn, "file:") {
			dsn = "file:" + dsn
		}
		sep := "?"
		if strings.Contains(dsn, "?") {
			sep = "&"
		}
		dsn += sep + "mode=ro&_pragma=query_only(1)"
	}
	ctx, cancel := context.WithTimeout(ctx, Timeout)
	defer cancel()
	if driver == "postgres" {
		return fetchPostgres(ctx, dsn, query, guard, need, out)
	}

	db, err := open(name, dsn)
	if err != nil {
		return fmt.Errorf("%w: %v", ErrBadQuery, err)
	}
	defer db.Close()
	db.SetMaxOpenConns(1)
	conn, err := db.Conn(ctx)
	if err != nil {
		return fmt.Errorf("%w: couldn't connect: %v", ErrBadQuery, err)
	}
	defer conn.Close()
	if driver == "sqlite" {
		// ATTACH would let a query read any other SQLite file the server
		// can, past the check on the file the connection names.
		if _, err := sqlite.Limit(conn, sqlite3.SQLITE_LIMIT_ATTACHED, 0); err != nil {
			return err
		}
	}
	tx, err := conn.BeginTx(ctx, &sql.TxOptions{ReadOnly: driver != "sqlite"})
	if err != nil {
		return fmt.Errorf("%w: couldn't connect: %v", ErrBadQuery, err)
	}
	defer tx.Rollback()
	rows, err := tx.QueryContext(ctx, query)
	if err != nil {
		return fmt.Errorf("%w: %v", ErrBadQuery, err)
	}
	defer rows.Close()
	cols, err := rows.Columns()
	if err != nil {
		return err
	}
	if len(cols) < need {
		return fewColumns
	}
	if len(cols) > MaxColumns {
		return fmt.Errorf("%w: at most %d columns", ErrBadQuery, MaxColumns)
	}
	if err := out.begin(cols); err != nil {
		return err
	}
	vals := make([]any, len(cols))
	ptrs := make([]any, len(cols))
	for i := range vals {
		ptrs[i] = &vals[i]
	}
	var row []string
	if out.reuse {
		row = make([]string, len(cols))
	}
	for rows.Next() {
		if err := rows.Scan(ptrs...); err != nil {
			return fmt.Errorf("%w: %v", ErrBadQuery, err)
		}
		if !out.reuse {
			row = make([]string, len(cols))
		}
		for i, v := range vals {
			row[i] = text(v)
		}
		if !out.add(row) {
			break
		}
	}
	if err := rows.Err(); err != nil {
		return fmt.Errorf("%w: %v", ErrBadQuery, err)
	}
	return nil
}

// open opens a MySQL or SQLite database for one fetch.
func open(name, dsn string) (*sql.DB, error) {
	if name == "mysql" {
		cfg, err := mysql.ParseDSN(dsn)
		if err != nil {
			return nil, err
		}
		// LOAD DATA LOCAL INFILE lets the server ask for any file the
		// client can read; whoever chose this server may run it.
		cfg.AllowAllFiles = false
		c, err := mysql.NewConnector(cfg)
		if err != nil {
			return nil, err
		}
		return sql.OpenDB(c), nil
	}
	return sql.Open(name, dsn)
}

// text renders a database value the way a CSV cell would hold it.
func text(v any) string {
	switch x := v.(type) {
	case nil:
		return ""
	case []byte:
		return string(x)
	case string:
		return x
	case float64:
		return float(x, 64)
	case float32:
		return float(float64(x), 32)
	case bool:
		if x {
			return "1"
		}
		return "0"
	case time.Time:
		return x.Format(time.RFC3339)
	default:
		return fmt.Sprint(x)
	}
}

// float writes a number without an exponent when it's of an everyday
// size, so a total of 45178500 reads as that and not 4.51785e+07.
func float(x float64, bits int) string {
	if a := math.Abs(x); a == 0 || (a >= 1e-6 && a < 1e21) {
		return strconv.FormatFloat(x, 'f', -1, bits)
	}
	return strconv.FormatFloat(x, 'g', -1, bits)
}
