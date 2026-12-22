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

package api

import (
	"context"
	"errors"
	"strings"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/history"
	"github.com/gsoultan/mimir-server/internal/profile"
	"github.com/gsoultan/mimir-server/internal/sample"
	"github.com/gsoultan/mimir-server/internal/training"
)

// trainingMemory is the memory this server has for training.
func (s *Service) trainingMemory() int64 {
	if s.memory != nil {
		if n := s.memory.Limit(); n > 0 {
			return n
		}
	}
	return sample.Memory()
}

// fetchSample reads a query to learn from: every row when they fit, or
// the rows p picks to stand for all of them when they don't.
func (s *Service) fetchSample(ctx context.Context, conn *mimirv1.Connection, query string, p sample.Plan) (dbsource.Result, sample.Report, error) {
	driver, dsn := conn.GetDriver(), strings.TrimSpace(conn.GetDsn())
	if err := s.checkSource(driver, dsn); err != nil {
		return dbsource.Result{}, sample.Report{}, err
	}
	p.Max, p.Memory = training.MaxRows, s.trainingMemory()
	r, rep, err := sample.Fetch(ctx, driver, dsn, query, s.store.RefuseOwnDatabase, p)
	if errors.Is(err, dbsource.ErrBadQuery) {
		return dbsource.Result{}, sample.Report{}, invalid("%s", strings.TrimPrefix(err.Error(), "dbsource: bad query: "))
	}
	if err != nil {
		return dbsource.Result{}, sample.Report{}, s.internal(ctx, err)
	}
	return r, rep, nil
}

// profileDecide works out, from the first rows of a query, whether it is
// a history and of what, so a big one is sampled the right way.
func profileDecide(answer string) func(cols []string, rows [][]string) (string, string, string) {
	return func(cols []string, rows [][]string) (string, string, string) {
		b, err := tableCSV(cols, rows)
		if err != nil {
			return answer, "", ""
		}
		p, err := profile.Of(b, profile.Options{Answer: answer})
		if err != nil {
			return answer, "", ""
		}
		if p.GetShape() == mimirv1.DataShape_DATA_SHAPE_HISTORY {
			return answer, p.GetWho(), p.GetWhen()
		}
		if answer == "" && p.GetAnswer() != nil {
			answer = p.GetAnswer().GetColumn()
		}
		return answer, "", ""
	}
}

// sampleProto is a sample's report as the API gives it.
func sampleProto(r sample.Report) *mimirv1.SampleReport {
	out := &mimirv1.SampleReport{Method: r.Method, Seen: r.Seen, Kept: r.Kept, Limit: r.Limit, LimitBy: r.LimitBy,
		MemoryBytes: r.Memory, RowBytes: r.RowBytes, Fits: r.Fits, Max: r.Max, Groups: r.Groups, GroupsKept: r.GroupsKept,
		From: r.From, Copies: r.Copies, IdColumn: r.IDColumn, Capped: r.Capped, Answer: r.Answer, Who: r.Who, When: r.When, Matches: r.Matches}
	for _, c := range r.Checks {
		out.Checks = append(out.Checks, &mimirv1.SampleCheck{Column: c.Column, Value: c.Value, All: c.All, Kept: c.Kept, Ok: c.OK})
	}
	return out
}

// historyRead reads one of a history's tables by its query; i is the
// log's index, or -1 for the details.
type historyRead func(i int, query string, p sample.Plan) (dbsource.Result, sample.Report, error)

// sampleHistory reads the tables of spec that come from a query and
// lines up their samples, so every table keeps the same ids and the same
// time. It returns each log's rows as CSV by index, and the details'
// (nil when they were uploaded).
func sampleHistory(spec history.Spec, read historyRead) (map[int][]byte, []byte, error) {
	var parts []sample.Part
	var at []int
	// An answer about several columns together is sampled by one of them:
	// the first that every table has, so each customer is kept with all
	// of their products, visits and details.
	k := sampledBy(spec)
	for i, l := range spec.Logs {
		if l.Query == "" {
			continue
		}
		r, rep, err := read(i, l.Query, sample.Plan{Who: spec.WhoAt(i, k), When: l.When})
		if err != nil {
			return nil, nil, err
		}
		parts = append(parts, sample.Part{Result: &r, Report: &rep, Who: spec.WhoAt(i, k), When: l.When})
		at = append(at, i)
	}
	if d := spec.Details; d != nil && d.Query != "" {
		r, rep, err := read(-1, d.Query, sample.Plan{Who: spec.WhoAt(-1, k)})
		if err != nil {
			return nil, nil, err
		}
		parts = append(parts, sample.Part{Result: &r, Report: &rep, Who: spec.WhoAt(-1, k)})
		at = append(at, -1)
	}
	sample.Align(parts, sample.Seed)
	logs := map[int][]byte{}
	var det []byte
	for j, p := range parts {
		if at[j] < 0 {
			det = p.Result.CSV()
			continue
		}
		logs[at[j]] = p.Result.CSV()
	}
	return logs, det, nil
}

// sampledBy is which of spec's Who columns its tables are sampled by:
// the first that every table read by a query has, else the first.
func sampledBy(spec history.Spec) int {
	for k := range spec.Who() {
		all := spec.Details == nil || spec.Details.Query == "" || spec.WhoAt(-1, k) != ""
		for i, l := range spec.Logs {
			all = all && (l.Query == "" || spec.WhoAt(i, k) != "")
		}
		if all {
			return k
		}
	}
	return 0
}
