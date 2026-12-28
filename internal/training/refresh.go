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

package training

import (
	"bytes"
	"cmp"
	"context"
	"fmt"
	"runtime/debug"
	"slices"
	"strconv"
	"time"

	"github.com/gsoultan/mimir-server/internal/cleanup"
	"github.com/gsoultan/mimir-server/internal/s3source"
	rowsample "github.com/gsoultan/mimir-server/internal/sample"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/tidy"
)

// Refresh runs a query dataset's query again, or reads its files from
// storage again, and stores the new rows. It checks them the same way an
// upload is checked, so a broken query leaves the old rows in place.
func Refresh(ctx context.Context, st *store.Store, d store.Dataset) (store.Dataset, error) {
	if !d.FromQuery() {
		return d, nil
	}
	b, sampled, err := fetch(ctx, st, d)
	if err != nil {
		return d, err
	}
	raw, known := Tidy(b, d)
	b, d.Fixes = cleanup.Apply(raw, d.Fixes)
	t, err := ParseTable(bytes.NewReader(b), d.Target, Source{Columns: d.Columns}.Hints(), known...)
	if err != nil {
		return d, err
	}
	t.Describe(&d)
	d.Sample = sampled
	if err := st.KeepRawDataset(d, raw); err != nil {
		return d, err
	}
	return st.RefreshDataset(ctx, d, b)
}

// Requery reads the rows of query dataset d from another query, or
// another path in its bucket, and stores them as a new dataset named
// name, with d's connection, answer column and column kinds. d is left
// as it is, for the models and runs that learned from it. The rows are
// checked as Refresh checks them, so a query without the answer column
// stores nothing.
func Requery(ctx context.Context, st *store.Store, d store.Dataset, query, name string) (store.Dataset, error) {
	nd := store.Dataset{
		Name: name, Kind: d.Kind, Target: d.Target, Columns: d.Columns, TeamID: d.TeamID,
		Driver: d.Driver, DSN: d.DSN, ConnectionID: d.ConnectionID, Query: query,
	}
	b, sampled, err := fetch(ctx, st, nd)
	if err != nil {
		return d, err
	}
	nd.Sample = sampled
	raw, known := Tidy(b, d)
	// The new rows are cleaned as d's are.
	b, nd.Fixes = cleanup.Apply(raw, d.Fixes)
	t, err := ParseTable(bytes.NewReader(b), nd.Target, Source{Columns: d.Columns}.Hints(), known...)
	if err != nil {
		return d, err
	}
	t.Describe(&nd)
	if nd, err = st.CreateDataset(ctx, nd, b); err != nil {
		return nd, err
	}
	return nd, st.KeepRawDataset(nd, raw)
}

// Tidy puts newer rows of dataset d in plain form, as d's own are, and
// returns its columns with how they are written. A dataset read before
// that was kept stays as its models were taught: its rows come back as
// they are.
func Tidy(b []byte, d store.Dataset) ([]byte, []schema.Column) {
	if !slices.ContainsFunc(d.Columns, func(c schema.Column) bool { return c.Reads != "" }) {
		// Nothing to put in plain form; only what a person picked, such
		// as the date column, is passed on.
		return b, keepPicks(nil, d.Columns)
	}
	t := tidy.Read(b, tidy.Options{Query: d.FromQuery() && d.Driver != s3source.Driver, Known: d.Columns})
	known := t.Known()
	for i, c := range known {
		for _, was := range d.Columns {
			if was.Name == c.Name {
				known[i].Blank = was.Blank
			}
		}
	}
	return t.CSV, keepPicks(known, d.Columns)
}

// keepPicks returns known with what a person picked on the columns was,
// which a fresh read of the cells can't know: the column that says when
// each row happened.
func keepPicks(known, was []schema.Column) []schema.Column {
	for _, w := range was {
		if !w.When {
			continue
		}
		if i := slices.IndexFunc(known, func(c schema.Column) bool { return c.Name == w.Name }); i >= 0 {
			known[i].When = true
		} else {
			known = append(known, schema.Column{Name: w.Name, When: true})
		}
	}
	return known
}

func fetch(ctx context.Context, st *store.Store, d store.Dataset) ([]byte, *store.DatasetSample, error) {
	if d.Driver == s3source.Driver {
		c, err := s3source.Parse(d.DSN)
		if err != nil {
			return nil, nil, err
		}
		cl, err := s3source.New(c)
		if err != nil {
			return nil, nil, err
		}
		b, err := cl.Table(ctx, d.Query, MaxTableBytes)
		return b, nil, err
	}
	// The same rows a new dataset from the query keeps: all of them when
	// they fit, or a sample that stands for them.
	r, rep, err := rowsample.Fetch(ctx, d.Driver, d.DSN, d.Query, st.RefuseOwnDatabase, rowsample.Plan{Max: MaxRows, Memory: rowsample.Memory(), Answer: d.Target})
	if err != nil {
		return nil, nil, err
	}
	return r.CSV(), SampleOf(rep), nil
}

// SampleOf is what a dataset keeps of how its rows were picked from a
// query; nil when every row was kept.
func SampleOf(r rowsample.Report) *store.DatasetSample {
	if (r.Method == "" || r.Method == rowsample.All) && !r.Capped {
		return nil
	}
	return &store.DatasetSample{Method: cmp.Or(r.Method, rowsample.All), Seen: r.Seen, Kept: r.Kept, Groups: r.Groups, GroupsKept: r.GroupsKept,
		Who: r.Who, Answer: r.Answer, From: r.From, Capped: r.Capped}
}

// ClaimLease is how long a claimed keep-learning pass is left to this
// server while its rows are fetched; one that never gets queued, because
// the server stopped, is due again after it.
const ClaimLease = time.Hour

// MemoryRetry is how soon a pass that was short of memory looks again.
const MemoryRetry = 5 * time.Minute

// RefreshesAtOnce bounds how many datasets the scheduler fetches at a
// time: each fetch holds its rows in memory.
const RefreshesAtOnce = 2

// schedule claims the keep-learning passes that are due and prepares
// each in the background: it fetches the examples again and, when there
// are enough new rows, queues a pass that continues from the model. The
// runner loop doesn't wait, so a slow database never holds up the queue.
func (r *Runner) schedule(ctx context.Context) {
	due, err := r.st.ClaimDueJobs(ctx, r.Now(), ClaimLease, 100)
	if err != nil {
		r.log.ErrorContext(ctx, "training: due jobs", "error", err)
		return
	}
	for _, j := range due {
		r.refreshing.Go(func() {
			select {
			case r.refreshSlots <- struct{}{}:
			case <-ctx.Done():
				return
			}
			defer func() { <-r.refreshSlots }()
			defer func() {
				if v := recover(); v != nil {
					r.log.ErrorContext(ctx, "training: preparing the next pass crashed", "job_id", j.ID, "panic", v, "stack", string(debug.Stack()))
				}
			}()
			r.nextPass(ctx, j)
		})
	}
}

// nextPass fetches a keep-learning job's examples again and queues its
// next pass, or, when it waits for new rows that haven't come, records
// what it found and when it looks again.
func (r *Runner) nextPass(ctx context.Context, j store.Job) {
	log := r.log.With("job_id", j.ID)
	every := time.Duration(j.RepeatSeconds) * time.Second
	rows, stale := j.TrainedRows, error(nil)
	if d, err := r.st.GetDataset(ctx, j.DatasetID); err == nil {
		rows = d.Rows
		if d.FromQuery() {
			if !r.admitFetch(refreshNeed(d)) {
				log.WarnContext(ctx, "training: short of memory to fetch new rows; trying again soon")
				r.st.SetJobCheck(ctx, j.ID, "The server was short of memory to fetch new rows, so it will look again in a few minutes.", r.Now().Add(MemoryRetry))
				return
			}
			if nd, err := Refresh(ctx, r.st, d); err != nil {
				// Learn from the rows already here; the run page says why.
				log.WarnContext(ctx, "training: refresh before next pass", "error", err)
				stale = err
			} else {
				rows = nd.Rows
			}
		}
	}
	if ctx.Err() != nil {
		return // stopping; the claim runs out and the next start does it
	}
	if j.MinNewRows > 0 {
		if stale != nil {
			r.st.SetJobCheck(ctx, j.ID, "Couldn't fetch new rows ("+stale.Error()+"); it will look again.", r.Now().Add(every))
			return
		}
		if gained := rows - j.TrainedRows; gained < j.MinNewRows {
			r.st.SetJobCheck(ctx, j.ID, fmt.Sprintf("%s new rows since the last pass; it waits for %s.", count(max(gained, 0)), count(j.MinNewRows)), r.Now().Add(every))
			log.DebugContext(ctx, "training: not enough new rows yet", "new_rows", gained, "min_new_rows", j.MinNewRows)
			return
		}
	}
	next := store.Job{
		Name: j.Name, Description: j.Description, Architecture: j.Architecture, DatasetID: j.DatasetID,
		Settings: j.Settings, CreatedBy: j.CreatedBy, RepeatSeconds: j.RepeatSeconds,
		ParentID: j.ParentID, BaseModelID: j.BaseModelID, TeamID: j.TeamID, RunOn: j.RunOn,
		MinNewRows: j.MinNewRows, TrainedRows: rows,
	}
	if next.ParentID == "" {
		next.ParentID = j.ID
	}
	if j.ModelID != "" {
		next.BaseModelID = j.ModelID
	}
	n, err := r.st.HandOver(ctx, j, next)
	if err != nil {
		log.ErrorContext(ctx, "training: queue next pass", "error", err)
		return
	}
	if stale != nil {
		r.st.SetJobNote(ctx, n.ID, "Couldn't fetch new rows ("+stale.Error()+"), so it learned from the rows already here.")
	}
	log.InfoContext(ctx, "training: next pass queued", "next_job_id", n.ID, "rows", rows)
	r.Kick()
}

// admitFetch reports whether a keep-learning fetch of need bytes may run
// now: Admit decides when set, else the memory budget from WatchMemory.
func (r *Runner) admitFetch(need int64) bool {
	if r.Admit != nil {
		return r.Admit(need)
	}
	return r.memory.Admit(need)
}

// refreshNeed guesses the memory a dataset's fetch takes: its rows as
// text, once read and once parsed, from the size of the last fetch.
func refreshNeed(d store.Dataset) int64 {
	return 3 * max(d.SizeBytes, 1<<20)
}

// count writes n with thousands separators.
func count(n int64) string {
	s := strconv.FormatInt(n, 10)
	for i := len(s) - 3; i > 0; i -= 3 {
		s = s[:i] + "," + s[i:]
	}
	return s
}
