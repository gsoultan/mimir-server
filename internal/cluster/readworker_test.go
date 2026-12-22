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

package cluster

import (
	"context"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"strconv"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/gsoultan/mimir-server/gen/mimir/v1/mimirv1connect"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/worker"
)

// fakeDB is a DataReader whose "database" makes up rows: n of them, each
// "i" and "i*2", unless the query says otherwise.
type fakeDB struct {
	n       int
	reads   atomic.Int32
	stopped atomic.Int32 // reads that ended because add said stop or ctx ended
	block   chan struct{}
}

func (f *fakeDB) Read(ctx context.Context, op, driver, dsn, query string, arg []byte, begin func([]string) error, add func([]string) bool) (string, []byte, error) {
	f.reads.Add(1)
	switch {
	case query == "bad":
		return "", nil, fmt.Errorf("%w: syntax error at or near \"bad\"", dbsource.ErrBadQuery)
	case query == "panic":
		panic("driver bug")
	case query == "block":
		select {
		case <-f.block:
		case <-ctx.Done():
			f.stopped.Add(1)
		}
		return "", nil, ctx.Err()
	case op == "tables":
		return "", []byte(`[{"Name":"orders","Rows":3}]`), nil
	}
	if err := begin([]string{"id", "double"}); err != nil {
		return "", nil, err
	}
	row := make([]string, 2) // reused, as dbsource does
	n := f.n
	if query == "endless" {
		n = 1 << 40 // a table far bigger than anyone reads whole
	}
	for i := range n {
		row[0], row[1] = strconv.Itoa(i), strconv.Itoa(i*2)
		if !add(row) {
			f.stopped.Add(1)
			return "", nil, nil
		}
	}
	return "found.here", nil, nil
}

func (f *fakeDB) BadQuery(err error) bool { return errors.Is(err, dbsource.ErrBadQuery) }

// realReader runs the worker SDK, reading with db, linked to p.
func realReader(t testing.TB, p *Pool, id string, db worker.DataReader) {
	t.Helper()
	realWorker(t, p, id, db, nil)
}

// realWorker is realReader with handlers too.
func realWorker(t testing.TB, p *Pool, id string, db worker.DataReader, handlers map[string]worker.Handler) {
	t.Helper()
	mux := http.NewServeMux()
	mux.Handle(mimirv1connect.NewWorkerServiceHandler(linkService{pool: p, worker: store.Worker{ID: id, Name: id, ReadData: true}}))
	srv := httptest.NewUnstartedServer(mux)
	srv.EnableHTTP2 = true
	srv.Config.Protocols = new(http.Protocols)
	srv.Config.Protocols.SetUnencryptedHTTP2(true)
	srv.Start()
	t.Cleanup(srv.Close)
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	go func() {
		defer close(done)
		worker.Run(ctx, worker.Config{Server: srv.URL, Token: "t", Capacity: 1, Version: "test", DataDir: t.TempDir(),
			Log: slog.New(slog.NewTextHandler(io.Discard, nil)), Reader: db, MemoryLimit: -1}, handlers)
	}()
	t.Cleanup(func() { cancel(); <-done })
	deadline := time.Now().Add(10 * time.Second)
	for !p.Online(id) {
		if time.Now().After(deadline) {
			t.Fatal("the worker never linked")
		}
		time.Sleep(10 * time.Millisecond)
	}
}

// Through the real worker, a big read arrives whole and in order, sent in
// chunks under the link's limit.
func TestWorkerReadsRows(t *testing.T) {
	p := testPool()
	db := &fakeDB{n: 25_000}
	realReader(t, p, "w1", db)
	dbsource.SetRemote(Reader{p})
	defer dbsource.SetRemote(nil)
	r, err := dbsource.Fetch(context.Background(), dbsource.Remote, src("w1").JSON(), "SELECT", 0, nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(r.Rows) != db.n || r.Found != "found.here" || strings.Join(r.Columns, ",") != "id,double" {
		t.Fatalf("%d rows, found %q, columns %v", len(r.Rows), r.Found, r.Columns)
	}
	for i, row := range r.Rows {
		if row[0] != strconv.Itoa(i) || row[1] != strconv.Itoa(i*2) {
			t.Fatalf("row %d = %v", i, row)
		}
	}
	// Fetch's limit stops the worker's query early.
	r, err = dbsource.Fetch(context.Background(), dbsource.Remote, src("w1").JSON(), "endless", 10, nil)
	if err != nil || len(r.Rows) != 10 {
		t.Fatalf("%d rows, %v", len(r.Rows), err)
	}
	deadline := time.Now().Add(5 * time.Second)
	for db.stopped.Load() == 0 {
		if time.Now().After(deadline) {
			t.Fatal("the worker kept reading after the console had its rows")
		}
		time.Sleep(10 * time.Millisecond)
	}
	var tables []dbsource.Table
	if tables, err = dbsource.Tables(context.Background(), dbsource.Remote, src("w1").JSON(), nil); err != nil || len(tables) != 1 || tables[0].Name != "orders" {
		t.Fatalf("Tables = %v, %v", tables, err)
	}
}

// Through the real worker: a bad query is the query's fault, a panic in
// the reader fails that read alone, a read the console gives up on stops
// on the worker, and the worker keeps serving after each.
func TestWorkerReadFailures(t *testing.T) {
	p := testPool()
	db := &fakeDB{n: 3, block: make(chan struct{})}
	realReader(t, p, "w1", db)
	dbsource.SetRemote(Reader{p})
	defer dbsource.SetRemote(nil)
	dsn := src("w1").JSON()
	ctx := context.Background()

	if _, err := dbsource.Fetch(ctx, dbsource.Remote, dsn, "bad", 0, nil); !errors.Is(err, dbsource.ErrBadQuery) || !strings.Contains(err.Error(), `syntax error at or near "bad"`) {
		t.Fatalf("bad query: %v", err)
	}
	if _, err := dbsource.Fetch(ctx, dbsource.Remote, dsn, "panic", 0, nil); !errors.Is(err, ErrWorkerFailed) || !strings.Contains(err.Error(), "driver bug") {
		t.Fatalf("panic: %v", err)
	}
	short, cancel := context.WithTimeout(ctx, 200*time.Millisecond)
	defer cancel()
	if _, err := dbsource.Fetch(short, dbsource.Remote, dsn, "block", 0, nil); !errors.Is(err, context.DeadlineExceeded) {
		t.Fatalf("given up: %v", err)
	}
	deadline := time.Now().Add(5 * time.Second)
	for db.stopped.Load() == 0 {
		if time.Now().After(deadline) {
			t.Fatal("the worker's query kept going after the console gave up")
		}
		time.Sleep(10 * time.Millisecond)
	}
	if r, err := dbsource.Fetch(ctx, dbsource.Remote, dsn, "SELECT", 0, nil); err != nil || len(r.Rows) != 3 {
		t.Fatalf("after the failures: %d rows, %v", len(r.Rows), err)
	}
}

// A worker without a reader says so rather than leave the read hanging,
// should a console ask it anyway.
func TestWorkerWithoutReader(t *testing.T) {
	p := testPool()
	realWorker(t, p, "w1", nil, map[string]worker.Handler{"none": nil})
	p.mu.Lock()
	for _, l := range p.links {
		l.hello.ReadsData = true // as a console that ignored the hello would
	}
	p.mu.Unlock()
	_, err := Reader{p}.Rows(context.Background(), src("w1"), "SELECT", func([]string) error { return nil }, func([]string) bool { return true })
	if !errors.Is(err, ErrWorkerFailed) || !strings.Contains(err.Error(), "can't read databases") {
		t.Fatalf("err = %v", err)
	}
}

// BenchmarkWorkerRead reads rows through the real worker and link, end
// to end: what one row costs the console and the worker together.
func BenchmarkWorkerRead(b *testing.B) {
	p := testPool()
	db := &fakeDB{n: 100_000}
	realReader(b, p, "w1", db)
	dsn := src("w1")
	b.ReportAllocs()
	b.ResetTimer()
	for range b.N {
		n := 0
		if _, err := (Reader{p}).Rows(context.Background(), dsn, "SELECT", func([]string) error { n = 0; return nil }, func([]string) bool { n++; return true }); err != nil || n != db.n {
			b.Fatal(n, err)
		}
	}
	b.ReportMetric(float64(b.Elapsed().Nanoseconds())/float64(b.N*db.n), "ns/row")
}
