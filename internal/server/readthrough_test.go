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

package server_test

import (
	"context"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"math/rand/v2"
	"net/url"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"connectrpc.com/connect"
	"github.com/gsoultan/caduceus"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/cluster"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/testdb"
	builtin "github.com/gsoultan/mimir-server/internal/worker"
	"github.com/gsoultan/mimir-server/worker"
)

// countingReader reads with dbsource, as a worker started with
// every mimir-server worker does, and counts its reads.
type countingReader struct{ reads atomic.Int32 }

func (c *countingReader) Read(ctx context.Context, op, driver, dsn, query string, arg []byte, begin func([]string) error, add func([]string) bool) (string, []byte, error) {
	c.reads.Add(1)
	return dbsource.Serve(ctx, op, driver, dsn, query, arg, begin, add)
}

func (c *countingReader) BadQuery(err error) bool { return errors.Is(err, dbsource.ErrBadQuery) }

// readingWorker registers a worker that reads data with r and trains,
// and runs it until stop or the test's end.
func readingWorker(t *testing.T, own clients, url, name string, r worker.DataReader) (id string, stop func()) {
	t.Helper()
	created, err := own.workers.CreateWorker(context.Background(), connect.NewRequest(&mimirv1.CreateWorkerRequest{Name: name}))
	if err != nil {
		t.Fatal(err)
	}
	id = created.Msg.GetWorker().GetId()
	ctx, cancel := context.WithCancel(context.Background())
	done := make(chan struct{})
	go func() {
		defer close(done)
		worker.Run(ctx, worker.Config{Server: url, Token: created.Msg.GetToken(), Capacity: 2, Version: "test", DataDir: t.TempDir(),
			Log: slog.New(slog.NewTextHandler(io.Discard, nil)), Reader: r}, builtin.Builtin(t.TempDir()))
	}()
	stopped := false
	stop = func() {
		if !stopped {
			stopped = true
			cancel()
			<-done
		}
	}
	t.Cleanup(stop)
	waitOnline(t, own, id, true)
	// Reading is off until it is turned on on the worker's page, with no
	// flag or restart on the worker.
	got, err := own.workers.GetWorker(context.Background(), connect.NewRequest(&mimirv1.GetWorkerRequest{Id: id}))
	if err != nil {
		t.Fatal(err)
	}
	if w := got.Msg.GetWorker(); !w.GetCanReadData() || w.GetReadData() || w.GetReadsData() {
		t.Fatalf("a new worker: can %v, set %v, reads %v; want able, off", w.GetCanReadData(), w.GetReadData(), w.GetReadsData())
	}
	on, err := own.workers.SetWorkerReadData(context.Background(), connect.NewRequest(&mimirv1.SetWorkerReadDataRequest{Id: id, ReadData: true}))
	if err != nil {
		t.Fatal(err)
	}
	if w := on.Msg.GetWorker(); !w.GetReadData() || !w.GetReadsData() {
		t.Fatalf("turned on: set %v, reads %v", w.GetReadData(), w.GetReadsData())
	}
	return id, stop
}

// privateFruit makes a database of fruit, standing in for one on a
// network only the reading workers reach, and returns its URL.
func privateFruit(t *testing.T, rows int) string {
	t.Helper()
	u := testdb.URL(t)
	ctx := context.Background()
	conn, err := caduceus.Connect(ctx, u, caduceus.Options{})
	if err != nil {
		t.Fatal(err)
	}
	defer conn.Close(ctx)
	if _, err := conn.Exec(ctx, "CREATE TABLE fruit (width float8, height float8, kind text)"); err != nil {
		t.Fatal(err)
	}
	r := rand.New(rand.NewPCG(1, 2))
	var b strings.Builder
	b.WriteString("INSERT INTO fruit VALUES ")
	for i := range rows {
		cx, cy, kind := 1.0, 1.0, "apple"
		if i%2 == 1 {
			cx, cy, kind = -1.0, -1.0, "pear"
		}
		if i > 0 {
			b.WriteString(",")
		}
		fmt.Fprintf(&b, "(%.3f,%.3f,'%s')", cx+r.NormFloat64()*0.3, cy+r.NormFloat64()*0.3, kind)
	}
	if _, err := conn.Exec(ctx, b.String()); err != nil {
		t.Fatal(err)
	}
	return u
}

// settingsFor reads a database URL into a connection's fields.
func settingsFor(t *testing.T, dbURL string, via ...string) (*mimirv1.ConnectionSettings, string) {
	t.Helper()
	u, err := url.Parse(dbURL)
	if err != nil {
		t.Fatal(err)
	}
	pass, _ := u.User.Password()
	port := 5432
	fmt.Sscan(u.Port(), &port)
	return &mimirv1.ConnectionSettings{Host: u.Hostname(), Port: int32(port), Database: strings.TrimPrefix(u.Path, "/"),
		User: u.User.Username(), Ssl: "disable", Via: via}, pass
}

// TestReadThroughWorker reads a database through the workers on its
// network: tables, a preview and a dataset come through them, a run on
// that data trains on several workers together, and a reading worker
// that is down hands its reads to another, or says so when none is left.
func TestReadThroughWorker(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	svc.Local, runner.Local = false, false
	svc.Pool.ReadWait = 300 * time.Millisecond
	dbsource.SetRemote(cluster.Reader{Pool: svc.Pool})
	t.Cleanup(func() { dbsource.SetRemote(nil) })
	runner.GroupWorkers = svc.GroupWorkers
	t.Cleanup(func() { runner.GroupWorkers = nil })

	private := privateFruit(t, 1200)
	var readA, readB countingReader
	a, stopA := readingWorker(t, own, srv.URL, "inside-a", &readA)
	b, _ := readingWorker(t, own, srv.URL, "inside-b", &readB)
	out, _, _ := joinWorker(t, own, srv.URL, "outside") // trains, can't read
	// Turning reading on for a worker that can't read changes the setting
	// but not what it does.
	set0, err := own.workers.SetWorkerReadData(ctx, connect.NewRequest(&mimirv1.SetWorkerReadDataRequest{Id: out, ReadData: true}))
	if err != nil {
		t.Fatal(err)
	}
	if w := set0.Msg.GetWorker(); w.GetCanReadData() || w.GetReadsData() || !w.GetReadData() {
		t.Fatalf("a worker that can't read: can %v, reads %v, set %v", w.GetCanReadData(), w.GetReadsData(), w.GetReadData())
	}

	choices, err := own.workers.ListWorkerChoices(ctx, connect.NewRequest(&mimirv1.ListWorkerChoicesRequest{}))
	if err != nil {
		t.Fatal(err)
	}
	readers := 0
	for _, w := range choices.Msg.GetWorkers() {
		if w.GetReadsData() {
			readers++
		}
	}
	if readers != 2 {
		t.Fatalf("%d workers read data, want 2", readers)
	}

	// Only PostgreSQL and MySQL go through workers, and only workers that
	// exist.
	set, pass := settingsFor(t, private, "nobody")
	if _, err := own.conns.CreateConnection(ctx, connect.NewRequest(&mimirv1.CreateConnectionRequest{Name: "Ghost", Kind: "postgres", Settings: set, Secret: pass})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("a worker that doesn't exist: %v", err)
	}
	if _, err := own.conns.CreateConnection(ctx, connect.NewRequest(&mimirv1.CreateConnectionRequest{Name: "File", Kind: "sqlite", Settings: &mimirv1.ConnectionSettings{Path: "/tmp/x.db", Via: []string{a}}})); code(err) != connect.CodeInvalidArgument {
		t.Fatalf("SQLite through a worker: %v", err)
	}

	set, pass = settingsFor(t, private, a, b)
	c, err := own.conns.CreateConnection(ctx, connect.NewRequest(&mimirv1.CreateConnectionRequest{Name: "Shop", Kind: "postgres", Settings: set, Secret: pass}))
	if err != nil {
		t.Fatal(err)
	}
	connID := c.Msg.GetConnection().GetId()
	if via := c.Msg.GetConnection().GetSettings().GetVia(); len(via) != 2 || via[0] != a {
		t.Fatalf("via = %v", via)
	}
	test, err := own.conns.TestConnection(ctx, connect.NewRequest(&mimirv1.TestConnectionRequest{Id: connID}))
	if err != nil || !test.Msg.GetOk() || test.Msg.GetTables() != 1 {
		t.Fatalf("TestConnection = %v, %v", test, err)
	}
	prev, err := own.conns.PreviewQuery(ctx, connect.NewRequest(&mimirv1.PreviewQueryRequest{ConnectionId: connID, Query: "SELECT * FROM fruit"}))
	if err != nil || prev.Msg.GetRows() != 1200 || len(prev.Msg.GetSample()) == 0 {
		t.Fatalf("PreviewQuery = %v, %v", prev, err)
	}
	if _, err := own.conns.CheckQuery(ctx, connect.NewRequest(&mimirv1.CheckQueryRequest{ConnectionId: connID, Query: "SELECT * FROM fruit"})); err != nil {
		t.Fatalf("CheckQuery: %v", err)
	}
	if _, err := own.conns.PreviewQuery(ctx, connect.NewRequest(&mimirv1.PreviewQueryRequest{ConnectionId: connID, Query: "SELECT * FROM nothing"})); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "nothing") {
		t.Fatalf("a bad query: %v", err)
	}

	ds, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Fruit inside", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE,
		Connection: &mimirv1.Connection{ConnectionId: connID}, Query: "SELECT width, height, kind FROM fruit", Target: "kind"}))
	if err != nil {
		t.Fatal(err)
	}
	if n := ds.Msg.GetDataset().GetRows(); n != 1200 {
		t.Fatalf("dataset has %d rows", n)
	}
	if readA.reads.Load()+readB.reads.Load() < 4 {
		t.Fatalf("only %d + %d reads went through the workers", readA.reads.Load(), readB.reads.Load())
	}

	// The run trains on three workers together, the outside one with them.
	if _, err := own.settings.UpdateTraining(ctx, connect.NewRequest(&mimirv1.UpdateTrainingRequest{GroupWorkers: new(int32(3))})); err != nil {
		t.Fatal(err)
	}
	j, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Together", Architecture: "table-mlp", DatasetId: ds.Msg.GetDataset().GetId(), Settings: &mimirv1.TrainingSettings{Epochs: 3, BatchSize: 16, LearningRate: 0.01}}))
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	got, err := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: j.Msg.GetJob().GetId()}))
	if err != nil {
		t.Fatal(err)
	}
	job := got.Msg.GetJob()
	if job.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED || len(strings.Split(job.GetWorker(), ", ")) != 3 || !strings.Contains(job.GetWorker(), "outside") {
		t.Fatalf("job on %q: %v", job.GetWorker(), job)
	}
	if acc := job.GetHistory()[len(job.GetHistory())-1].GetAccuracy(); acc < 0.95 {
		t.Fatalf("accuracy %v", acc)
	}

	// Turned off on its page, a worker stops reading at once while it
	// stays connected; the other reads.
	if _, err := own.workers.SetWorkerReadData(ctx, connect.NewRequest(&mimirv1.SetWorkerReadDataRequest{Id: b, ReadData: false})); err != nil {
		t.Fatal(err)
	}
	beforeA, beforeB := readA.reads.Load(), readB.reads.Load()
	for range 3 {
		if prev, err = own.conns.PreviewQuery(ctx, connect.NewRequest(&mimirv1.PreviewQueryRequest{ConnectionId: connID, Query: "SELECT * FROM fruit"})); err != nil || prev.Msg.GetRows() != 1200 {
			t.Fatalf("with a reader off: %v, %v", prev, err)
		}
	}
	if readB.reads.Load() != beforeB || readA.reads.Load()-beforeA != 3 {
		t.Fatalf("with inside-b off: a read %d, b read %d", readA.reads.Load()-beforeA, readB.reads.Load()-beforeB)
	}
	if _, err := own.workers.SetWorkerReadData(ctx, connect.NewRequest(&mimirv1.SetWorkerReadDataRequest{Id: b, ReadData: true})); err != nil {
		t.Fatal(err)
	}

	// With one reading worker down, the other reads.
	stopA()
	waitOnline(t, own, a, false)
	before := readB.reads.Load()
	prev, err = own.conns.PreviewQuery(ctx, connect.NewRequest(&mimirv1.PreviewQueryRequest{ConnectionId: connID, Query: "SELECT * FROM fruit"}))
	if err != nil || prev.Msg.GetRows() != 1200 || readB.reads.Load() == before {
		t.Fatalf("with a reader down: %v, %v", prev, err)
	}

	// With every reading worker down the read says so, as something a
	// person can fix, and doesn't hang.
	set, pass = settingsFor(t, private, a)
	if _, err := own.conns.UpdateConnection(ctx, connect.NewRequest(&mimirv1.UpdateConnectionRequest{Id: connID, Name: "Shop", Settings: set, Secret: pass})); err != nil {
		t.Fatal(err)
	}
	start := time.Now()
	_, err = own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Fruit again", Kind: mimirv1.DatasetKind_DATASET_KIND_TABLE,
		Connection: &mimirv1.Connection{ConnectionId: connID}, Query: "SELECT width, height, kind FROM fruit", Target: "kind"}))
	if code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "none of the workers that read this database is connected") {
		t.Fatalf("every reader down: %v", err)
	}
	if took := time.Since(start); took > 10*time.Second {
		t.Fatalf("took %v to give up", took)
	}
}
