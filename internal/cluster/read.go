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
	"cmp"
	"context"
	"errors"
	"fmt"
	"slices"
	"time"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/dbsource"
)

// Reading databases through workers: a connection the console can't
// reach names the workers that can, and the console asks one of them,
// over its link, to run each read and send the rows back. The rows then
// go wherever rows read by the console itself go: into a dataset, a
// sample, a training run (on any worker, or a group of them).

// Waits on a read through a worker.
const (
	// readWait is how long a read waits for one of its workers to
	// connect, so a worker restarting, or one that just dropped, can
	// take the read rather than fail it.
	readWait = 30 * time.Second
	// readLimit bounds one attempt, past the worker's own limit on a
	// query (dbsource.Timeout), so a worker that stops answering without
	// dropping its link can't hold the read.
	readLimit = dbsource.Timeout + time.Minute
	// readBuffer is how many replies may wait for the reader. A chunk is
	// at most about 1 MB; past this the link waits for the reader, which
	// only appends.
	readBuffer = 8
	// readTries bounds the workers one read goes through, so a worker
	// that keeps dropping and coming back can't keep a read going round.
	readTries = 5
)

// ErrNoReader is a read whose workers are all away.
var ErrNoReader = fmt.Errorf("%w: none of the workers that read this database is connected with reading turned on. Start one of them, or turn on Read databases on its page under Settings → Workers", dbsource.ErrBadQuery)

// errLost is an attempt whose worker dropped; another may take over.
var errLost = errors.New("cluster: the reading worker dropped")

// Reader reads databases through the pool's workers. It is a
// dbsource.Reader.
type Reader struct{ Pool *Pool }

var _ dbsource.Reader = Reader{}

// Rows runs query on one of src's workers and hands its rows to add as
// they arrive. When that worker drops part way, the next one connected
// starts over, calling begin again.
func (r Reader) Rows(ctx context.Context, src dbsource.RemoteSource, query string, begin func([]string) error, add func([]string) bool) (string, error) {
	var found string
	err := r.Pool.read(ctx, src, &mimirv1.ReadTask{Op: "rows", Driver: src.Driver, Dsn: src.DSN, Query: query},
		func(rep *mimirv1.ReadReply, first bool, width *int) (bool, error) {
			if first || len(rep.Columns) > 0 {
				if len(rep.Columns) == 0 {
					return false, errors.New("cluster: the worker sent rows without their columns")
				}
				*width = len(rep.Columns)
				if err := begin(rep.Columns); err != nil {
					return false, err
				}
			}
			cells, w := rep.Cells, *width
			if len(cells)%w != 0 {
				return false, fmt.Errorf("cluster: the worker sent %d cells for rows of %d", len(cells), w)
			}
			// Each row is a window on the message's own cells: nothing
			// is copied, and the cap keeps an append from spilling into
			// the next row.
			for i := 0; i < len(cells); i += w {
				if !add(cells[i : i+w : i+w]) {
					return true, nil
				}
			}
			found = rep.Found
			return rep.Done, nil
		})
	return found, err
}

// Describe runs op on one of src's workers and returns its answer.
func (r Reader) Describe(ctx context.Context, src dbsource.RemoteSource, op, query string, arg []byte) ([]byte, error) {
	var out []byte
	err := r.Pool.read(ctx, src, &mimirv1.ReadTask{Op: op, Driver: src.Driver, Dsn: src.DSN, Query: query, Tables: arg},
		func(rep *mimirv1.ReadReply, _ bool, _ *int) (bool, error) {
			if !rep.Done {
				return false, errors.New("cluster: the worker answered in parts")
			}
			out = rep.Result
			return true, nil
		})
	return out, err
}

// read sends t to one of src's workers and hands each reply to take,
// until take says it is done. A worker that drops hands the read to the
// next connected one, from the start; one that answers with an error
// fails the read.
func (p *Pool) read(ctx context.Context, src dbsource.RemoteSource, t *mimirv1.ReadTask, take func(rep *mimirv1.ReadReply, first bool, width *int) (done bool, err error)) error {
	if !slices.Contains(dbsource.Ops, t.Op) {
		return fmt.Errorf("%w: a worker can't %q", dbsource.ErrBadQuery, t.Op)
	}
	tried := map[*link]bool{}
	for range readTries {
		l, err := p.readLink(ctx, src.Workers, tried)
		if err != nil {
			return err
		}
		tried[l] = true
		err = l.readOnce(ctx, t, cmp.Or(p.ReadLimit, readLimit), take)
		if !errors.Is(err, errLost) {
			return err
		}
		p.log.WarnContext(ctx, "worker: dropped during a read; trying another", "worker", l.worker.Name)
	}
	return fmt.Errorf("%w: the workers that read this database kept dropping. Check their network under Settings → Workers", dbsource.ErrBadQuery)
}

// readLink returns the link to read through: of the workers named, the
// connected ones that can read data, are set to on their page, and
// weren't tried yet, the one with the
// fewest reads running, earlier names first on a tie. With none it waits
// up to readWait for one to connect.
func (p *Pool) readLink(ctx context.Context, workers []string, tried map[*link]bool) (*link, error) {
	wait := time.NewTimer(cmp.Or(p.ReadWait, readWait))
	defer wait.Stop()
	for {
		p.mu.Lock()
		freed := p.freed
		var best *link
		bestRank, bestReads := 0, 0
		for _, l := range p.links {
			rank := slices.Index(workers, l.worker.ID)
			if rank < 0 || !l.hello.GetReadsData() || !l.worker.ReadData || tried[l] {
				continue
			}
			l.mu.Lock()
			n := l.reads
			l.mu.Unlock()
			if best == nil || n < bestReads || (n == bestReads && rank < bestRank) {
				best, bestRank, bestReads = l, rank, n
			}
		}
		p.mu.Unlock()
		if best != nil {
			return best, nil
		}
		select {
		case <-freed: // a link came or a slot freed: look again
		case <-wait.C:
			return nil, ErrNoReader
		case <-p.stop:
			return nil, ErrNoReader
		case <-ctx.Done():
			return nil, ctx.Err()
		}
	}
}

// readOnce runs t on l. It returns errLost when l drops before the end.
func (l *link) readOnce(ctx context.Context, t *mimirv1.ReadTask, timeout time.Duration, take func(*mimirv1.ReadReply, bool, *int) (bool, error)) error {
	id, ch := l.listenN(readBuffer)
	l.mu.Lock()
	l.reads++
	l.mu.Unlock()
	finished := false
	defer func() {
		l.hangUp(id)
		for { // drain, so the link never blocks on a reply nobody reads
			select {
			case <-ch:
				continue
			default:
			}
			break
		}
		l.mu.Lock()
		l.reads--
		l.mu.Unlock()
		if !finished {
			// Stop the worker's query; it sends nothing more.
			l.send(&mimirv1.LinkResponse{Body: &mimirv1.LinkResponse_Cancel{Cancel: &mimirv1.CancelTask{TaskId: id}}})
		}
	}()
	task := &mimirv1.ReadTask{TaskId: id, Op: t.Op, Driver: t.Driver, Dsn: t.Dsn, Query: t.Query, Tables: t.Tables}
	if err := l.send(&mimirv1.LinkResponse{Body: &mimirv1.LinkResponse_Read{Read: task}}); err != nil {
		finished = true // nothing reached the worker
		return errLost
	}
	limit := time.NewTimer(timeout)
	defer limit.Stop()
	first, width := true, 0
	for {
		select {
		case msg := <-ch:
			rep := msg.GetReadReply()
			if rep == nil {
				continue
			}
			if rep.Error != "" {
				finished = true
				if rep.BadQuery {
					return dbsource.BadQuery(rep.Error)
				}
				return fmt.Errorf("%w: %s", ErrWorkerFailed, rep.Error)
			}
			done, err := take(rep, first, &width)
			first = false
			if rep.Done {
				finished = true
			}
			if err != nil || done {
				return err
			}
			if rep.Done {
				return errors.New("cluster: the read ended early")
			}
		case <-l.closed:
			finished = true
			return errLost
		case <-l.dropped:
			finished = true
			return errLost
		case <-limit.C:
			return fmt.Errorf("%w: the worker took longer than %s to read", dbsource.ErrBadQuery, timeout)
		case <-ctx.Done():
			return ctx.Err()
		}
	}
}
