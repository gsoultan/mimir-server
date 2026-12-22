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
	"slices"
	"strings"
	"sync"
	"testing"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/store"
)

type clientStream = *connect.BidiStreamForClient[mimirv1.LinkRequest, mimirv1.LinkResponse]

// reader joins p as a worker that reads data, for the test to answer.
func reader(t *testing.T, p *Pool, id string) (clientStream, <-chan *mimirv1.LinkResponse) {
	t.Helper()
	return scriptedWorker(t, p, store.Worker{ID: id, Name: id, ReadData: true}, &mimirv1.Hello{Capacity: 1, ReadsData: true})
}

// nextRead waits for the read the pool sends down a link.
func nextRead(t *testing.T, got <-chan *mimirv1.LinkResponse) *mimirv1.ReadTask {
	t.Helper()
	for {
		select {
		case m, ok := <-got:
			if !ok {
				t.Fatal("the link closed before a read came")
			}
			if r := m.GetRead(); r != nil {
				return r
			}
		case <-time.After(5 * time.Second):
			t.Fatal("no read came")
		}
	}
}

// nextCancel waits for a cancel of task id.
func nextCancel(t *testing.T, got <-chan *mimirv1.LinkResponse, id string) {
	t.Helper()
	for {
		select {
		case m, ok := <-got:
			if !ok {
				t.Fatal("the link closed before the cancel came")
			}
			if c := m.GetCancel(); c != nil && c.TaskId == id {
				return
			}
		case <-time.After(5 * time.Second):
			t.Fatalf("no cancel of %s came", id)
		}
	}
}

func reply(t *testing.T, s clientStream, r *mimirv1.ReadReply) {
	t.Helper()
	if err := s.Send(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_ReadReply{ReadReply: r}}); err != nil {
		t.Fatal(err)
	}
}

// collect reads src's rows through r, keeping what the last begin
// started, and counts the begins.
type collect struct {
	mu     sync.Mutex
	begins int
	cols   []string
	rows   [][]string
}

func (c *collect) begin(cols []string) error {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.begins++
	c.cols, c.rows = cols, nil
	return nil
}

func (c *collect) add(row []string) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	c.rows = append(c.rows, row)
	return true
}

func src(workers ...string) dbsource.RemoteSource {
	return dbsource.RemoteSource{Workers: workers, Driver: "postgres", DSN: "postgres://u:p@db.internal/shop"}
}

type rowsResult struct {
	found string
	err   error
}

func readRows(p *Pool, ctx context.Context, s dbsource.RemoteSource, c *collect) <-chan rowsResult {
	out := make(chan rowsResult, 1)
	go func() {
		found, err := Reader{p}.Rows(ctx, s, "SELECT a, b FROM t", c.begin, c.add)
		out <- rowsResult{found, err}
	}()
	return out
}

func within[T any](t *testing.T, ch <-chan T) T {
	t.Helper()
	select {
	case v := <-ch:
		return v
	case <-time.After(10 * time.Second):
		t.Fatal("the read hung")
		panic("unreachable")
	}
}

// Rows arrive in chunks, in order, with the columns first, and the read
// carries what the worker needs to open the database.
func TestReadRows(t *testing.T) {
	p := testPool()
	w, got := reader(t, p, "w1")
	var c collect
	res := readRows(p, context.Background(), src("w1"), &c)
	task := nextRead(t, got)
	if task.Op != "rows" || task.Driver != "postgres" || task.Dsn != src().DSN || task.Query != "SELECT a, b FROM t" {
		t.Fatalf("read = %v", task)
	}
	reply(t, w, &mimirv1.ReadReply{TaskId: task.TaskId, Columns: []string{"a", "b"}, Cells: []string{"1", "x", "2", "y"}})
	reply(t, w, &mimirv1.ReadReply{TaskId: task.TaskId, Cells: []string{"3", "z"}})
	reply(t, w, &mimirv1.ReadReply{TaskId: task.TaskId, Done: true, Found: "data"})
	r := within(t, res)
	if r.err != nil || r.found != "data" {
		t.Fatalf("Rows = %q, %v", r.found, r.err)
	}
	want := [][]string{{"1", "x"}, {"2", "y"}, {"3", "z"}}
	if c.begins != 1 || !slices.Equal(c.cols, []string{"a", "b"}) || fmt.Sprint(c.rows) != fmt.Sprint(want) {
		t.Fatalf("begins %d, columns %v, rows %v", c.begins, c.cols, c.rows)
	}
	// A row can't grow into the next one.
	if cap(c.rows[0]) != 2 {
		t.Fatalf("row cap = %d, want 2", cap(c.rows[0]))
	}
}

// A worker that drops part way hands the read to the next one, which
// starts over: begin comes again and only its rows are kept.
func TestReadFailsOver(t *testing.T) {
	p := testPool()
	w1, got1 := reader(t, p, "w1")
	var c collect
	res := readRows(p, context.Background(), src("w1", "w2"), &c)
	t1 := nextRead(t, got1)
	reply(t, w1, &mimirv1.ReadReply{TaskId: t1.TaskId, Columns: []string{"a", "b"}, Cells: []string{"1", "x"}})
	time.Sleep(50 * time.Millisecond)
	w2, got2 := reader(t, p, "w2") // the second worker comes while the first reads
	w1.CloseRequest()              // ... and then the first drops
	w1.CloseResponse()
	t2 := nextRead(t, got2)
	reply(t, w2, &mimirv1.ReadReply{TaskId: t2.TaskId, Columns: []string{"a", "b"}, Cells: []string{"1", "x", "2", "y"}, Done: true})
	r := within(t, res)
	if r.err != nil {
		t.Fatal(r.err)
	}
	if c.begins != 2 || len(c.rows) != 2 {
		t.Fatalf("begins %d, rows %v; want a fresh start on the second worker", c.begins, c.rows)
	}
}

// A query the worker's database refuses fails the read with the
// database's words, as a mistake a person can fix, and goes to no other
// worker.
func TestReadBadQuery(t *testing.T) {
	p := testPool()
	w1, got1 := reader(t, p, "w1")
	_, got2 := reader(t, p, "w2")
	var c collect
	res := readRows(p, context.Background(), src("w1", "w2"), &c)
	task := nextRead(t, got1)
	reply(t, w1, &mimirv1.ReadReply{TaskId: task.TaskId, Done: true, Error: `dbsource: bad query: relation "t" does not exist`, BadQuery: true})
	r := within(t, res)
	if !errors.Is(r.err, dbsource.ErrBadQuery) || !strings.HasSuffix(r.err.Error(), `: relation "t" does not exist`) || strings.Count(r.err.Error(), "bad query") != 1 {
		t.Fatalf("err = %v", r.err)
	}
	select {
	case m := <-got2:
		if m.GetRead() != nil {
			t.Fatal("a bad query went on to another worker")
		}
	case <-time.After(100 * time.Millisecond):
	}
	// A worker's own failure is not the query's.
	res = readRows(p, context.Background(), src("w1"), &c)
	task = nextRead(t, got1)
	reply(t, w1, &mimirv1.ReadReply{TaskId: task.TaskId, Done: true, Error: "out of disk"})
	if r := within(t, res); !errors.Is(r.err, ErrWorkerFailed) || errors.Is(r.err, dbsource.ErrBadQuery) {
		t.Fatalf("err = %v", r.err)
	}
}

// With none of its workers connected, a read waits a little for one and
// then says so; one that connects in time takes it.
func TestReadWaitsForAWorker(t *testing.T) {
	p := testPool()
	p.ReadWait = 100 * time.Millisecond
	var c collect
	start := time.Now()
	r := within(t, readRows(p, context.Background(), src("w1"), &c))
	if !errors.Is(r.err, ErrNoReader) || !errors.Is(r.err, dbsource.ErrBadQuery) || time.Since(start) < p.ReadWait {
		t.Fatalf("err = %v after %v", r.err, time.Since(start))
	}

	p.ReadWait = 5 * time.Second
	res := readRows(p, context.Background(), src("w1"), &c)
	time.Sleep(50 * time.Millisecond)
	w, got := reader(t, p, "w1")
	task := nextRead(t, got)
	reply(t, w, &mimirv1.ReadReply{TaskId: task.TaskId, Columns: []string{"a", "b"}, Done: true})
	if r := within(t, res); r.err != nil {
		t.Fatal(r.err)
	}
}

// Only workers that read data, and that the connection names, are asked.
func TestReadPicksReaders(t *testing.T) {
	p := testPool()
	p.ReadWait = 100 * time.Millisecond
	_, gotPlain := scriptedWorker(t, p, store.Worker{ID: "plain", Name: "plain"}, &mimirv1.Hello{Capacity: 1})
	_, gotOther := reader(t, p, "other")
	var c collect
	if r := within(t, readRows(p, context.Background(), src("plain"), &c)); !errors.Is(r.err, ErrNoReader) {
		t.Fatalf("a worker that doesn't read data was asked: %v", r.err)
	}
	for _, got := range []<-chan *mimirv1.LinkResponse{gotPlain, gotOther} {
		select {
		case m := <-got:
			if m.GetRead() != nil {
				t.Fatal("a read went to a worker the connection doesn't name or that doesn't read")
			}
		default:
		}
	}
}

// A worker that can read but has reading off on its page isn't asked;
// turned on, it reads at once, and a read waiting for it gets it.
func TestReadOffOnPage(t *testing.T) {
	p := testPool()
	p.ReadWait = 100 * time.Millisecond
	w, got := scriptedWorker(t, p, store.Worker{ID: "off", Name: "off"}, &mimirv1.Hello{Capacity: 1, ReadsData: true})
	var c collect
	if r := within(t, readRows(p, context.Background(), src("off"), &c)); !errors.Is(r.err, ErrNoReader) {
		t.Fatalf("a worker with reading off was asked: %v", r.err)
	}
	select {
	case m := <-got:
		if m.GetRead() != nil {
			t.Fatal("a read went to a worker with reading off")
		}
	default:
	}
	p.ReadWait = 5 * time.Second
	res := readRows(p, context.Background(), src("off"), &c)
	time.Sleep(20 * time.Millisecond) // the read is waiting for a reader
	p.SetReadData("off", true)
	task := nextRead(t, got)
	reply(t, w, &mimirv1.ReadReply{TaskId: task.TaskId, Columns: []string{"a"}, Cells: []string{"1"}, Done: true})
	if r := within(t, res); r.err != nil || len(c.rows) != 1 {
		t.Fatalf("turned on: %v, %d rows", r.err, len(c.rows))
	}
	p.SetReadData("off", false)
	p.ReadWait = 100 * time.Millisecond
	if r := within(t, readRows(p, context.Background(), src("off"), &c)); !errors.Is(r.err, ErrNoReader) {
		t.Fatalf("turned off again: %v", r.err)
	}
}

// Reads spread over the workers named: two at once go to two workers.
func TestReadSpreads(t *testing.T) {
	p := testPool()
	_, got1 := reader(t, p, "w1")
	_, got2 := reader(t, p, "w2")
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	var c1, c2 collect
	r1 := readRows(p, ctx, src("w1", "w2"), &c1)
	nextRead(t, got1)
	r2 := readRows(p, ctx, src("w1", "w2"), &c2)
	nextRead(t, got2)
	cancel()
	within(t, r1)
	within(t, r2)
}

// A reader that has what it needs stops the worker's query.
func TestReadStopsEarly(t *testing.T) {
	p := testPool()
	w, got := reader(t, p, "w1")
	res := make(chan error, 1)
	n := 0
	go func() {
		_, err := Reader{p}.Rows(context.Background(), src("w1"), "SELECT a, b FROM t", func([]string) error { return nil }, func([]string) bool { n++; return false })
		res <- err
	}()
	task := nextRead(t, got)
	reply(t, w, &mimirv1.ReadReply{TaskId: task.TaskId, Columns: []string{"a", "b"}, Cells: []string{"1", "x", "2", "y"}})
	if err := within(t, res); err != nil || n != 1 {
		t.Fatalf("err %v after %d rows", err, n)
	}
	nextCancel(t, got, task.TaskId)
	// Rows the worker sent before it heard are dropped without holding
	// up the link: a heartbeat-free reply after them still arrives.
	for range 3 * readBuffer {
		reply(t, w, &mimirv1.ReadReply{TaskId: task.TaskId, Cells: []string{"3", "z"}})
	}
	var c collect
	res2 := readRows(p, context.Background(), src("w1"), &c)
	t2 := nextRead(t, got)
	reply(t, w, &mimirv1.ReadReply{TaskId: t2.TaskId, Columns: []string{"a", "b"}, Done: true})
	if r := within(t, res2); r.err != nil {
		t.Fatal(r.err)
	}
}

// A read whose caller gives up, or whose worker goes quiet past the
// limit, ends and cancels the worker's query instead of hanging.
func TestReadGivesUp(t *testing.T) {
	p := testPool()
	_, got := reader(t, p, "w1")
	ctx, cancel := context.WithCancel(context.Background())
	var c collect
	res := readRows(p, ctx, src("w1"), &c)
	task := nextRead(t, got)
	cancel()
	if r := within(t, res); !errors.Is(r.err, context.Canceled) {
		t.Fatalf("err = %v", r.err)
	}
	nextCancel(t, got, task.TaskId)

	p.ReadLimit = 100 * time.Millisecond
	res = readRows(p, context.Background(), src("w1"), &c)
	task = nextRead(t, got)
	if r := within(t, res); !errors.Is(r.err, dbsource.ErrBadQuery) || !strings.Contains(r.err.Error(), "took longer") {
		t.Fatalf("err = %v", r.err)
	}
	nextCancel(t, got, task.TaskId)
}

// A worker that keeps dropping can't keep a read going round forever.
func TestReadTriesBounded(t *testing.T) {
	p := testPool()
	p.ReadWait = 2 * time.Second
	var c collect
	res := readRows(p, context.Background(), src("w1"), &c)
	for range readTries {
		w, got := reader(t, p, "w1")
		nextRead(t, got)
		w.CloseRequest()
		w.CloseResponse()
	}
	if r := within(t, res); !errors.Is(r.err, dbsource.ErrBadQuery) || !strings.Contains(r.err.Error(), "kept dropping") {
		t.Fatalf("err = %v", r.err)
	}
}

// Describe returns a worker's answer to the other reads.
func TestReadDescribe(t *testing.T) {
	p := testPool()
	w, got := reader(t, p, "w1")
	out := make(chan []byte, 1)
	go func() {
		b, err := Reader{p}.Describe(context.Background(), src("w1"), "explain", "SELECT 1", []byte(`[{"Name":"t"}]`))
		if err != nil {
			b = []byte(err.Error())
		}
		out <- b
	}()
	task := nextRead(t, got)
	if task.Op != "explain" || string(task.Tables) != `[{"Name":"t"}]` {
		t.Fatalf("read = %v", task)
	}
	reply(t, w, &mimirv1.ReadReply{TaskId: task.TaskId, Done: true, Result: []byte(`{"RowsRead":5}`)})
	if b := within(t, out); string(b) != `{"RowsRead":5}` {
		t.Fatalf("Describe = %s", b)
	}
	if _, err := (Reader{p}).Describe(context.Background(), src("w1"), "drop", "", nil); !errors.Is(err, dbsource.ErrBadQuery) {
		t.Fatalf("an unknown op: %v", err)
	}
}
