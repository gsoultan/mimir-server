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

package worker

import (
	"context"
	"fmt"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// DataReader reads databases on the worker's network for the console,
// for connections the console itself can't reach. The server's binary
// always gives one, and the console asks it to read only once reading
// is turned on on the worker's page; a worker without one reads nothing
// and the console never asks it to.
type DataReader interface {
	// Read runs op ("rows", "tables", "explain" or "preview") read-only
	// on the database driver and dsn name. A "rows" read hands begin the
	// columns and then add each row, until add returns false; the row
	// slice may be reused once add returns. The other ops return their
	// answer as JSON. arg is op's extra argument (explain's tables).
	Read(ctx context.Context, op, driver, dsn, query string, arg []byte, begin func(columns []string) error, add func(row []string) bool) (found string, result []byte, err error)
	// BadQuery reports whether err is the query's or the connection's
	// fault, which a person can fix, rather than the worker's.
	BadQuery(err error) bool
}

// Reads a worker runs at once unless Config.Reads says otherwise. A read
// waits on its database, not the CPU, so it takes no training or
// prediction slot.
const defaultReads = 4

// A rows read sends its rows in chunks of at most chunkRows rows or
// about chunkBytes bytes, whichever comes first: big enough that a
// message's cost is spread over many rows, small enough that the console
// starts on them at once and a chunk stays far under the link's limit.
const (
	chunkRows  = 4096
	chunkBytes = 1 << 20
)

// read runs a ReadTask and answers it. Every path sends exactly one
// reply with done set, unless the link is gone.
func (w *worker) read(ctx context.Context, t *mimirv1.ReadTask) {
	reply := &mimirv1.ReadReply{TaskId: t.TaskId}
	fail := func(err error) {
		reply.Columns, reply.Cells, reply.Result = nil, nil, nil
		reply.Done, reply.Error = true, err.Error()
		reply.BadQuery = w.cfg.Reader.BadQuery(err)
		w.send(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_ReadReply{ReadReply: reply}})
	}
	defer w.recovered("a read", func(msg string) { fail(fmt.Errorf("%s", msg)) })

	var (
		width   int
		size    int
		sendErr error
	)
	// flush sends the rows gathered so far. The cells slice is reused:
	// Send has marshalled the message by the time it returns.
	flush := func(done bool) error {
		reply.Done = done
		err := w.send(&mimirv1.LinkRequest{Body: &mimirv1.LinkRequest_ReadReply{ReadReply: reply}})
		reply.Columns = nil
		clear(reply.Cells)
		reply.Cells = reply.Cells[:0]
		size = 0
		return err
	}
	begin := func(cols []string) error {
		width = len(cols)
		reply.Columns = cols
		reply.Cells = make([]string, 0, min(chunkRows*width, 1<<16))
		return nil
	}
	add := func(row []string) bool {
		reply.Cells = append(reply.Cells, row...)
		for _, c := range row {
			size += len(c)
		}
		if len(reply.Cells) >= chunkRows*width || size >= chunkBytes {
			if sendErr = flush(false); sendErr != nil {
				return false // the link is gone: stop reading
			}
		}
		return ctx.Err() == nil
	}
	found, result, err := w.cfg.Reader.Read(ctx, t.Op, t.Driver, t.Dsn, t.Query, t.Tables, begin, add)
	switch {
	case sendErr != nil:
		return // nobody to tell
	case ctx.Err() != nil:
		return // the console cancelled: it waits for nothing more
	case err != nil:
		fail(err)
		return
	}
	reply.Found, reply.Result = found, result
	flush(true)
}
