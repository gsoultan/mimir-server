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
	"slices"
	"sync/atomic"
)

// Remote is the driver of a database read through workers: one only
// they can reach, on their own network. Its DSN is a RemoteSource's
// JSON. Whatever takes a driver and DSN takes these too, and the read
// goes to the first of the workers connected.
const Remote = "worker"

// RemoteSource is a database read through workers: the workers, in the
// order to try them, and the driver and DSN each of them opens.
type RemoteSource struct {
	Workers []string `json:"workers"`
	Driver  string   `json:"driver"`
	DSN     string   `json:"dsn"`
}

// JSON is the source as Remote's DSN.
func (r RemoteSource) JSON() string {
	b, _ := json.Marshal(r) // strings only: always encodes
	return string(b)
}

// ParseRemote reads Remote's DSN.
func ParseRemote(dsn string) (RemoteSource, error) {
	var r RemoteSource
	if err := json.Unmarshal([]byte(dsn), &r); err != nil {
		return RemoteSource{}, fmt.Errorf("%w: that isn't a connection read through workers", ErrBadQuery)
	}
	if len(r.Workers) == 0 {
		return RemoteSource{}, fmt.Errorf("%w: pick a worker to read this database", ErrBadQuery)
	}
	if !RemoteDriver(r.Driver) {
		return RemoteSource{}, fmt.Errorf("%w: workers read PostgreSQL and MySQL databases only", ErrBadQuery)
	}
	return r, nil
}

// RemoteDriver reports whether workers can read a database of driver.
// SQLite isn't one: its file would be one on the worker's own disk.
func RemoteDriver(driver string) bool { return driver == "postgres" || driver == "mysql" }

// Dialect is the SQL a driver and DSN speak: the database's own driver,
// also for one read through workers.
func Dialect(driver, dsn string) string {
	if driver != Remote {
		return driver
	}
	r, err := ParseRemote(dsn)
	if err != nil {
		return ""
	}
	return r.Driver
}

// Reader reads databases through workers. The console sets one with
// SetRemote; a worker that reads data runs the other side, Serve.
type Reader interface {
	// Rows runs query on src read-only, as Each does: begin gets the
	// columns, then add each row until it returns false. When the
	// worker reading drops before the end, Rows starts over on another
	// of src's workers, calling begin again: whatever add was given
	// before is to be dropped.
	Rows(ctx context.Context, src RemoteSource, query string, begin func(columns []string) error, add func(row []string) bool) (found string, err error)
	// Describe runs one of the other ops ("tables", "explain" or
	// "preview") on a worker and returns its answer's JSON. arg is the
	// JSON of the tables, for explain.
	Describe(ctx context.Context, src RemoteSource, op, query string, arg []byte) ([]byte, error)
}

// ErrNoReader means nothing reads through workers here: a worker can't
// pass a read on, and a console without workers has none.
var ErrNoReader = fmt.Errorf("%w: this server doesn't read databases through workers", ErrBadQuery)

var remote atomic.Pointer[Reader]

// SetRemote sets what reads databases through workers; nil turns it off.
func SetRemote(r Reader) {
	if r == nil {
		remote.Store(nil)
		return
	}
	remote.Store(&r)
}

func reader(dsn string) (Reader, RemoteSource, error) {
	src, err := ParseRemote(dsn)
	if err != nil {
		return nil, src, err
	}
	r := remote.Load()
	if r == nil {
		return nil, src, ErrNoReader
	}
	return *r, src, nil
}

// remoteEach is Each for Remote.
func remoteEach(ctx context.Context, dsn, query string, begin func([]string) error, add func([]string) bool) (string, error) {
	r, src, err := reader(dsn)
	if err != nil {
		return "", err
	}
	return r.Rows(ctx, src, query, begin, add)
}

// remoteFetch is Fetch for Remote: up to limit rows, kept whole across a
// worker that drops part way.
func remoteFetch(ctx context.Context, dsn, query string, limit int) (Result, error) {
	if limit <= 0 || limit > MaxRows {
		limit = MaxRows
	}
	var res Result
	found, err := remoteEach(ctx, dsn, query,
		func(cols []string) error {
			res.Columns = cols
			clear(res.Rows) // a worker dropped: start over
			res.Rows = res.Rows[:0]
			return nil
		},
		func(row []string) bool {
			if len(res.Rows) >= limit {
				return false
			}
			res.Rows = append(res.Rows, row)
			return true
		})
	if err != nil {
		return Result{}, err
	}
	res.Found = found
	return res, nil
}

// describe runs op through a worker and reads its answer into out.
func describe(ctx context.Context, dsn, op, query string, arg any, out any) error {
	r, src, err := reader(dsn)
	if err != nil {
		return err
	}
	var a []byte
	if arg != nil {
		if a, err = json.Marshal(arg); err != nil {
			return err
		}
	}
	b, err := r.Describe(ctx, src, op, query, a)
	if err != nil {
		return err
	}
	if err := json.Unmarshal(b, out); err != nil {
		return fmt.Errorf("dbsource: the worker's %s answer: %w", op, err)
	}
	return nil
}

// Serve runs a read a worker was asked for, on a database it reaches:
// op and its arguments as a ReadTask carries them. rows gets a "rows"
// read's columns and rows as they come; the other ops return their
// answer's JSON. A read never goes on through another worker. The row
// add gets is reused once it returns: copy what is kept.
func Serve(ctx context.Context, op, driver, dsn, query string, arg []byte, begin func([]string) error, add func([]string) bool) (found string, result []byte, err error) {
	if !RemoteDriver(driver) {
		return "", nil, fmt.Errorf("%w: workers read PostgreSQL and MySQL databases only", ErrBadQuery)
	}
	var v any
	switch op {
	case "rows":
		// No guard: the console's own database isn't on this network,
		// and reaching the worker's network is what the worker is for.
		err = stream(ctx, driver, dsn, query, nil, 2, sink{begin: begin, add: add, reuse: true})
		return "", nil, err
	case "tables":
		v, err = Tables(ctx, driver, dsn, nil)
	case "explain":
		var tables []Table
		if len(arg) > 0 {
			if err := json.Unmarshal(arg, &tables); err != nil {
				return "", nil, fmt.Errorf("%w: the tables to plan with: %v", ErrBadQuery, err)
			}
		}
		v, err = Explain(ctx, driver, dsn, query, tables, nil)
	case "preview":
		v, err = PreviewQuery(ctx, driver, dsn, query, nil)
	default:
		return "", nil, fmt.Errorf("%w: a worker can't %q", ErrBadQuery, op)
	}
	if err != nil {
		return "", nil, err
	}
	result, err = json.Marshal(v)
	return "", result, err
}

// Ops are the reads Serve takes.
var Ops = []string{"rows", "tables", "explain", "preview"}

// IsOp reports whether op is one of Ops.
func IsOp(op string) bool { return slices.Contains(Ops, op) }

// BadQuery wraps msg, a worker's report of a query or connection at
// fault, as ErrBadQuery so it reads like the console's own.
func BadQuery(msg string) error {
	return fmt.Errorf("%w: %s", ErrBadQuery, trimBad(msg))
}

func trimBad(msg string) string {
	const p = "dbsource: bad query: "
	for len(msg) >= len(p) && msg[:len(p)] == p {
		msg = msg[len(p):]
	}
	return msg
}
