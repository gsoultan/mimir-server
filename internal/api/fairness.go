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
	"cmp"
	"context"
	"encoding/csv"
	"errors"
	"fmt"
	"io"
	"math"
	"regexp"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// Checking a model across groups.
const (
	// groupMaxRows is the most held-out rows scored.
	groupMaxRows = 2000
	// groupMinRows is the fewest rows in a group to say how it does.
	groupMinRows = 20
	// groupGap is how much lower, as a share, a group's score must be
	// than the other rows' to be called much worse.
	groupGap = 0.10
	// groupMaxValues is the most values of a column shown as groups of
	// their own; the rest are gathered as "other".
	groupMaxValues = 12
	// groupBands is how many bands a number column is split into.
	groupBands = 4
	// groupTimeout bounds scoring the rows.
	groupTimeout = 5 * time.Minute
)

// groupWords name columns people often check a model across.
var groupWords = regexp.MustCompile(`(?i)region|area|city|province|kota|wilayah|branch|cabang|store|outlet|segment|gender|sex|age|usia|umur|channel|country|state|group|band|tier|type`)

// CheckGroups implements ModelService.CheckGroups.
func (s *Service) CheckGroups(ctx context.Context, req *connect.Request[mimirv1.CheckGroupsRequest]) (*connect.Response[mimirv1.CheckGroupsResponse], error) {
	m, err := s.get(ctx, req.Msg.GetModelId())
	if err != nil {
		return nil, err
	}
	a, ok := arch.Lookup(m.Architecture)
	switch {
	case !ok:
		return nil, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("This model's type (%s) isn't available on this server anymore.", m.Architecture))
	case a.Input != arch.Table || a.Fixed() || (a.Answers() != arch.Class && a.Answers() != arch.Number):
		return nil, invalid("%s doesn't read rows of a table and answer with a label or a number, so its answers can't be split by a column.", m.Name)
	case m.JobID == "":
		return nil, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("%s was uploaded as a file, not taught here, so the rows it was scored on are unknown.", m.Name))
	}
	if p, ok := auth.From(ctx); ok {
		if err := s.admit(ctx, p); err != nil {
			return nil, err
		}
	}
	j, err := s.store.GetJob(ctx, m.JobID)
	if errors.Is(err, store.ErrNotFound) {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("The run that taught this model was deleted, so the rows it was scored on are unknown."))
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	d, err := s.store.GetDataset(ctx, j.DatasetID)
	if errors.Is(err, store.ErrNotFound) {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("The examples this model learned from were deleted, so the rows it was scored on are gone."))
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	if d.Kind != store.DatasetTable {
		return nil, invalid("%s learned from photos with a table, which can't be split by a column here yet.", m.Name)
	}
	src, err := training.SourceOf(s.store, d)
	if err != nil {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("The examples this model learned from can't be read."))
	}
	held, heldBy, err := training.HeldOutRows(ctx, src, a, j.Settings)
	if err != nil {
		return nil, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("The examples this model learned from can't be split again: %v", err))
	}
	if len(held) == 0 {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("Its run kept no rows aside to score it on, so there's nothing to split. Teach it again with some rows kept aside."))
	}

	header, rows, err := heldOutCells(src.CSV, d.Target, held, groupMaxRows)
	if err != nil {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("The examples this model learned from can't be read."))
	}
	res := &mimirv1.CheckGroupsResponse{Number: a.Answers() == arch.Number, HeldOutBy: heldBy}
	for _, h := range header {
		if h != d.Target {
			res.Columns = append(res.Columns, h)
		}
	}
	col := req.Msg.GetColumn()
	if col == "" {
		col = likelyGroupColumn(res.Columns, rows)
	} else if !slices.Contains(res.Columns, col) {
		return nil, invalid("The examples have no %q column to split by.", col)
	}
	res.Column = col
	if col == "" {
		return connect.NewResponse(res), nil
	}

	ctx, cancel := context.WithTimeout(ctx, groupTimeout)
	defer cancel()
	spec := arch.Resolve(a, arch.Spec{InputShape: m.InputShape, Labels: m.Labels})
	load := func() ([]byte, error) { return s.store.Weights(m.ID) }
	open := func() (runtime.Weights, error) { return s.store.OpenWeights(m.ID) }
	cut := cutoffFor(m, a, spec.Labels)
	results := make([]groupRow, 0, len(rows))
	for _, r := range rows {
		fields := map[string]string{}
		for h, v := range r {
			if h != d.Target && reads(m, h) {
				fields[h] = v
			}
		}
		input, err := encode(m, a, fields, nil, nil)
		if err != nil {
			continue
		}
		out, err := s.answer(ctx, m, a, spec, load, open, input)
		if err != nil {
			if ctx.Err() != nil {
				return nil, connect.NewError(connect.CodeDeadlineExceeded, fmt.Errorf("Scoring took longer than %v and was stopped.", groupTimeout))
			}
			return nil, connect.NewError(connect.CodeUnavailable, fmt.Errorf("The model couldn't answer: %v", err))
		}
		real := strings.TrimSpace(r[d.Target])
		var right bool
		if res.Number {
			v, ok := schema.ParseNumber(real)
			if !ok || len(out.Output) == 0 {
				continue
			}
			right = store.Answer{Number: true, Value: float64(out.Output[0])}.Judge("", v)
		} else {
			top := out.TopWith(spec.Labels, 1, cut)
			right = len(top) > 0 && top[0].Label == real
		}
		results = append(results, groupRow{cell: strings.TrimSpace(r[col]), right: right})
	}
	if len(results) == 0 {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("None of the rows kept aside could be scored."))
	}
	fillGroups(res, results)
	return connect.NewResponse(res), nil
}

// groupRow is one scored row: its cell in the column split by, and
// whether the model got it right.
type groupRow struct {
	cell  string
	right bool
}

// heldOutCells reads the rows of a CSV that have an answer in target and
// whose index among those is in held (sorted), up to max of them evenly
// spread, as cells by column name.
func heldOutCells(file []byte, target string, held []int, max int) ([]string, []map[string]string, error) {
	r := csv.NewReader(bytes.NewReader(file))
	r.FieldsPerRecord, r.TrimLeadingSpace = -1, true
	header, err := r.Read()
	if err != nil {
		return nil, nil, err
	}
	for i := range header {
		header[i] = cleanHeader(header[i])
	}
	ti := slices.Index(header, target)
	if ti < 0 {
		return nil, nil, fmt.Errorf("no %q column", target)
	}
	want := map[int]bool{}
	step := max1(float64(len(held)) / float64(max))
	for i := 0.0; int(i) < len(held); i += step {
		want[held[int(i)]] = true
	}
	var rows []map[string]string
	for n := 0; ; {
		rec, err := r.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			return nil, nil, err
		}
		if ti >= len(rec) || strings.TrimSpace(rec[ti]) == "" {
			continue
		}
		if want[n] {
			row := make(map[string]string, len(header))
			for i, h := range header {
				if i < len(rec) {
					row[h] = strings.TrimSpace(rec[i])
				}
			}
			rows = append(rows, row)
		}
		n++
	}
	return header, rows, nil
}

func max1(x float64) float64 { return math.Max(x, 1) }

// likelyGroupColumn picks a column to split by first: one with a few
// values that repeat, whose name says it groups rows (region, branch),
// else any with a few values, else a number column named like one (age).
func likelyGroupColumn(cols []string, rows []map[string]string) string {
	fewValues := func(c string) bool {
		seen := map[string]bool{}
		for _, r := range rows {
			seen[r[c]] = true
			if len(seen) > groupMaxValues {
				return false
			}
		}
		return len(seen) >= 2
	}
	for _, pick := range []func(string) bool{
		func(c string) bool { return groupWords.MatchString(c) && fewValues(c) },
		fewValues,
		func(c string) bool { return groupWords.MatchString(c) && numberColumn(c, rows) },
	} {
		for _, c := range cols {
			if pick(c) {
				return c
			}
		}
	}
	if len(cols) > 0 {
		return cols[0]
	}
	return ""
}

// numberColumn reports whether most filled cells of column c are numbers
// and they take more values than make sense as groups of their own.
func numberColumn(c string, rows []map[string]string) bool {
	filled, nums := 0, 0
	seen := map[string]bool{}
	for _, r := range rows {
		v := r[c]
		if v == "" {
			continue
		}
		filled++
		seen[v] = true
		if _, ok := schema.ParseNumber(v); ok {
			nums++
		}
	}
	return filled > 0 && nums*10 >= filled*9 && len(seen) > groupMaxValues
}

// fillGroups splits scored rows into groups and scores each.
func fillGroups(res *mimirv1.CheckGroupsResponse, rows []groupRow) {
	tally := func(g *mimirv1.GroupScore, rs []groupRow) {
		right := 0
		for _, r := range rs {
			if r.right {
				right++
			}
		}
		g.Rows = int32(len(rs))
		g.Right = float64(right) / float64(len(rs))
		g.RightLow, g.RightHigh = training.Wilson(float64(right), float64(len(rs)))
		g.Few = len(rs) < groupMinRows
	}
	all := &mimirv1.GroupScore{}
	tally(all, rows)
	res.Rows, res.Right, res.RightLow, res.RightHigh = all.Rows, all.Right, all.RightLow, all.RightHigh

	members := map[*mimirv1.GroupScore][]groupRow{}
	scored := make([]map[string]string, len(rows))
	for i, r := range rows {
		scored[i] = map[string]string{"c": r.cell}
	}
	if numberColumn("c", scored) {
		res.Banded = true
		var vals []float64
		for _, r := range rows {
			if v, ok := schema.ParseNumber(r.cell); ok {
				vals = append(vals, v)
			}
		}
		slices.Sort(vals)
		cuts := []float64{}
		for b := 1; b < groupBands; b++ {
			c := vals[len(vals)*b/groupBands]
			if len(cuts) == 0 || c > cuts[len(cuts)-1] {
				cuts = append(cuts, c)
			}
		}
		bands := make([]*mimirv1.GroupScore, len(cuts)+1)
		for i := range bands {
			g := &mimirv1.GroupScore{LowOpen: i == 0, HighOpen: i == len(cuts)}
			if i > 0 {
				g.Low = cuts[i-1]
			}
			if i < len(cuts) {
				g.High = cuts[i]
			}
			bands[i] = g
		}
		empty := &mimirv1.GroupScore{}
		for _, r := range rows {
			v, ok := schema.ParseNumber(r.cell)
			if !ok {
				members[empty] = append(members[empty], r)
				continue
			}
			i, _ := slices.BinarySearchFunc(cuts, v, func(c, v float64) int {
				if c <= v {
					return -1
				}
				return 1
			})
			members[bands[i]] = append(members[bands[i]], r)
		}
		for _, g := range bands {
			if len(members[g]) > 0 {
				res.Groups = append(res.Groups, g)
			}
		}
		if len(members[empty]) > 0 {
			res.Groups = append(res.Groups, empty)
		}
	} else {
		count := map[string]int{}
		for _, r := range rows {
			count[r.cell]++
		}
		values := make([]string, 0, len(count))
		for v := range count {
			values = append(values, v)
		}
		slices.SortFunc(values, func(a, b string) int {
			return cmp.Or(cmp.Compare(count[b], count[a]), cmp.Compare(a, b))
		})
		byValue := map[string]*mimirv1.GroupScore{}
		var other *mimirv1.GroupScore
		for i, v := range values {
			if i < groupMaxValues || len(values) == groupMaxValues+1 {
				g := &mimirv1.GroupScore{Name: v}
				byValue[v] = g
				res.Groups = append(res.Groups, g)
			} else if other == nil {
				other = &mimirv1.GroupScore{Other: true}
			}
		}
		if other != nil {
			res.Groups = append(res.Groups, other)
		}
		for _, r := range rows {
			g := byValue[r.cell]
			if g == nil {
				g = other
			}
			members[g] = append(members[g], r)
		}
	}
	for _, g := range res.Groups {
		tally(g, members[g])
		g.Worse = worse(g, len(rows)-len(members[g]), res.Right*float64(len(rows))-g.Right*float64(g.Rows))
	}
	if !res.Banded {
		slices.SortStableFunc(res.Groups, func(a, b *mimirv1.GroupScore) int {
			return cmp.Or(cmp.Compare(btoi(a.Other), btoi(b.Other)), cmp.Compare(b.Rows, a.Rows))
		})
	}
}

// worse reports whether group g does much worse than the other rows, of
// which there are n with right of them right: at least groupGap lower,
// and lower than chance with g's rows explains.
func worse(g *mimirv1.GroupScore, n int, right float64) bool {
	if g.Few || n < groupMinRows {
		return false
	}
	rest := right / float64(n)
	return g.Right+groupGap <= rest+1e-9 && g.RightHigh < rest
}

func btoi(b bool) int {
	if b {
		return 1
	}
	return 0
}
