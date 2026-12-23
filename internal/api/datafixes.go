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
	"bytes"
	"context"
	"encoding/csv"
	"errors"
	"fmt"
	"io"
	"strings"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/cleanup"
	"github.com/gsoultan/mimir-server/internal/profile"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// maxFixes bounds how many fixes one dataset keeps.
const maxFixes = 50

// FixDataset sets a table dataset's fixes and makes them on its rows as
// they came, so a fix left out of the list is taken back.
func (s *Service) FixDataset(ctx context.Context, req *connect.Request[mimirv1.FixDatasetRequest]) (*connect.Response[mimirv1.FixDatasetResponse], error) {
	p, _ := auth.From(ctx)
	d, err := s.getDataset(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	switch {
	case d.Kind != store.DatasetTable:
		return nil, invalid("Only the rows of a table can be fixed here.")
	case d.VersionOf != "":
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("These are the rows a training run learned from, kept as they were. Fix the dataset they are a version of instead."))
	case d.FromHistory():
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("mimir builds these rows from a history each time it learns, so fix the history's own files instead."))
	}
	fixes := fixesOf(req.Msg.GetFixes())
	if len(fixes) > maxFixes {
		return nil, invalid("A dataset keeps at most %d fixes.", maxFixes)
	}
	raw, err := s.store.ReadRawDataset(d)
	if errors.Is(err, store.ErrNotFound) {
		return nil, connect.NewError(connect.CodeNotFound, fmt.Errorf("The rows of %s are missing from the server.", d.Name))
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	header, _, _ := training.Page(raw, 0, 0)
	if err := cleanup.Check(fixes, header, d.Target); err != nil {
		return nil, invalid("%s.", capital(strings.TrimPrefix(err.Error(), cleanup.ErrBad.Error()+": ")))
	}
	fixed, done := cleanup.Apply(raw, fixes)
	t, err := training.ParseTable(bytes.NewReader(fixed), d.Target, training.Source{Columns: d.Columns}.Hints(), d.Columns...)
	if err != nil {
		return nil, badTable(err)
	}
	nd := d
	t.Describe(&nd)
	nd.Fixes = done
	if nd, err = s.store.FixDataset(ctx, nd, raw, fixed); err != nil {
		return nil, s.internal(ctx, err)
	}
	what := "every fix taken back"
	if len(done) > 0 {
		var names []string
		for _, f := range done {
			names = append(names, strings.TrimSpace(string(f.Kind)+" "+f.Column))
		}
		what = strings.Join(names, ", ")
	}
	s.audit(ctx, p.Actor(), "dataset.fix", d.Name, fmt.Sprintf("%s; %d rows", what, nd.Rows))
	return connect.NewResponse(&mimirv1.FixDatasetResponse{Dataset: datasetProto(nd)}), nil
}

func fixesOf(in []*mimirv1.DatasetFix) []cleanup.Fix {
	out := make([]cleanup.Fix, 0, len(in))
	for _, f := range in {
		var values []string
		for _, v := range f.GetValues() {
			if v = strings.TrimSpace(v); v != "" {
				values = append(values, v)
			}
		}
		out = append(out, cleanup.Fix{Kind: cleanup.Kind(strings.TrimSpace(f.GetKind())), Column: f.GetColumn(), Values: values})
	}
	return out
}

func fixesProto(in []cleanup.Fix) []*mimirv1.DatasetFix {
	out := make([]*mimirv1.DatasetFix, 0, len(in))
	for _, f := range in {
		out = append(out, &mimirv1.DatasetFix{Kind: string(f.Kind), Column: f.Column, Values: f.Values, Changed: f.Changed})
	}
	return out
}

// matchedRows returns the header of table b, the page of its rows from
// offset that m picks, and how many it picks in all.
func matchedRows(b []byte, m *mimirv1.RowMatch, offset, limit int) ([]string, [][]string, int, error) {
	r := csv.NewReader(bytes.NewReader(b))
	r.TrimLeadingSpace = true
	r.FieldsPerRecord = -1
	r.LazyQuotes = true
	var header []string
	var rows [][]string
	for {
		rec, err := r.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			continue // a broken line is skipped, as Page skips it
		}
		for i := range rec {
			rec[i] = strings.TrimSpace(rec[i])
		}
		if header == nil {
			header = rec
			continue
		}
		rows = append(rows, rec)
	}
	picked, err := cleanup.Rows(header, rows, cleanup.Match{Kind: m.GetFinding(), Column: m.GetColumn(), Values: m.GetValues()}, time.Now())
	if err != nil {
		return nil, nil, 0, invalid("%s.", capital(strings.TrimPrefix(err.Error(), cleanup.ErrBad.Error()+": ")))
	}
	total := len(picked)
	if offset > total {
		offset = total
	}
	return header, picked[offset:min(total, offset+limit)], total, nil
}

// badData returns what a table dataset's profile finds serious, as
// sentences, when the training setting says such data stops a run. It
// returns nothing when it doesn't, or the rows can't be profiled: the run
// then says itself what is wrong.
func (s *Service) badData(ctx context.Context, d store.Dataset) []string {
	if !s.stopOnBadData.Load() || (d.Kind != store.DatasetTable && d.Kind != store.DatasetPhotoTable) {
		return nil
	}
	b, err := s.store.ReadDataset(d.ID)
	if err == nil && d.Kind == store.DatasetPhotoTable {
		var arc *training.Archive
		if arc, err = training.OpenArchive(b); err == nil {
			_, b, err = arc.Table()
		}
	}
	if err != nil {
		s.log.WarnContext(ctx, "bad data check: read the rows", "dataset_id", d.ID, "error", err)
		return nil
	}
	pr, err := profile.Of(b, profile.Options{Answer: d.Target})
	if err != nil {
		return nil
	}
	var out []string
	for _, f := range pr.GetFindings() {
		if f.GetLevel() == "bad" {
			out = append(out, profile.Says(f, pr))
		}
	}
	return out
}

// stoppedByData is the error for a run that bad data stops.
func stoppedByData(d store.Dataset, found []string) error {
	return connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf(
		"Teaching didn't start, because %s has something serious to fix first: %s Fix it on the dataset's Profile tab, or turn off \"Stop teaching when the data has a serious problem\" in Settings.",
		d.Name, strings.Join(found, " ")))
}
