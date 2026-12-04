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

package mcp

import (
	"bytes"
	"context"
	"encoding/csv"
	"encoding/json"
	"errors"
	"io"
	"slices"
	"strings"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
)

// maxScoredRows bounds the rows of a dataset score_dataset asks a model
// about, after its filter, so one call can't keep a model busy for long.
const maxScoredRows = 5000

// datasetInfo is a table dataset, as list_models shows it.
type datasetInfo struct {
	ID      string   `json:"id"`
	Name    string   `json:"name"`
	Rows    int64    `json:"rows"`
	Columns []string `json:"columns"`
	// AnswerColumn is the column models taught from it learn to answer.
	AnswerColumn string `json:"answer_column,omitempty"`
}

// datasets lists the caller's table datasets.
func (h *handler) datasets(ctx context.Context) ([]datasetInfo, error) {
	ds, err := h.svc.TableDatasets(ctx)
	if err != nil {
		return nil, err
	}
	out := []datasetInfo{}
	for _, d := range ds {
		cols := slices.Clone(d.Features)
		if d.Target != "" {
			cols = append(cols, d.Target)
		}
		out = append(out, datasetInfo{ID: d.ID, Name: d.Name, Rows: d.Rows, Columns: cols, AnswerColumn: d.Target})
	}
	return out, nil
}

// dataset finds the table dataset a name or id stands for.
func (h *handler) dataset(ctx context.Context, ref string) (string, error) {
	ref = strings.TrimSpace(ref)
	if ref == "" {
		return "", badArgs("name a dataset")
	}
	ds, err := h.svc.TableDatasets(ctx)
	if err != nil {
		return "", err
	}
	for _, d := range ds {
		if d.ID == ref || strings.EqualFold(d.Name, ref) {
			return d.ID, nil
		}
	}
	return "", badArgs("there's no table dataset called %q; list_models lists them", ref)
}

// scoredRow is a row of a dataset with a model's answer about it.
type scoredRow struct {
	Row    int               `json:"row"`
	Values map[string]string `json:"values"`
	answer
}

// scoreDataset asks a model about the rows of a dataset that match a
// filter and returns the most telling: those given the answer asked for,
// most confident first, or the highest or lowest numbers.
func (h *handler) scoreDataset(ctx context.Context, args json.RawMessage) (any, error) {
	var in struct {
		Model   string            `json:"model"`
		Dataset string            `json:"dataset"`
		Where   map[string]string `json:"where"`
		Answer  string            `json:"answer"`
		Order   string            `json:"order"`
		Limit   int               `json:"limit"`
	}
	if err := decode(args, &in); err != nil {
		return nil, err
	}
	if in.Order != "" && in.Order != "most_likely" && in.Order != "highest" && in.Order != "lowest" {
		return nil, badArgs("order is most_likely, highest or lowest")
	}
	limit := in.Limit
	if limit <= 0 {
		limit = 20
	}
	limit = min(limit, 100) // as many as fit an answer; the count says how many more
	id, err := h.modelID(ctx, in.Model)
	if err != nil {
		return nil, err
	}
	did, err := h.dataset(ctx, in.Dataset)
	if err != nil {
		return nil, err
	}
	d, b, err := h.svc.DatasetTable(ctx, did)
	if err != nil {
		return nil, err
	}
	header, rows, err := readTable(b, in.Where)
	if err != nil {
		return nil, err
	}
	out := struct {
		Dataset string      `json:"dataset"`
		Matched int         `json:"matched"`
		Asked   int         `json:"asked"`
		Kept    int         `json:"kept"`
		Failed  int         `json:"failed"`
		Rows    []scoredRow `json:"rows"`
		Note    string      `json:"note,omitempty"`
	}{Dataset: d.Name, Matched: len(rows), Rows: []scoredRow{}}
	if len(rows) > maxScoredRows {
		out.Note = "Only the first rows that matched were asked about; narrow the filter to ask about the rest."
		rows = rows[:maxScoredRows]
	}
	var kept []scoredRow
	for _, r := range rows {
		f := map[string]string{}
		for i, c := range header {
			if i < len(r.cells) && c != d.Target {
				f[c] = r.cells[i]
			}
		}
		res, err := h.svc.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: id, Fields: f, TopK: 3}))
		out.Asked++
		switch {
		case err == nil:
		case ctx.Err() != nil:
			return nil, ctx.Err()
		case connect.CodeOf(err) == connect.CodeInvalidArgument:
			out.Failed++
			continue
		default:
			return nil, err
		}
		a := answerOf(res.Msg)
		a.PredictionID = ""
		if in.Answer != "" && !strings.EqualFold(a.Label, in.Answer) {
			continue
		}
		values := map[string]string{}
		for i, c := range header {
			if i < len(r.cells) {
				values[c] = r.cells[i]
			}
		}
		kept = append(kept, scoredRow{Row: r.n, Values: values, answer: a})
	}
	if out.Asked > 0 && out.Failed == out.Asked {
		return nil, badArgs("the model couldn't read any of these rows: its columns may not be the dataset's")
	}
	out.Kept = len(kept)
	score := func(r scoredRow) float64 {
		switch {
		case r.Value != nil:
			return *r.Value
		case r.Chance != nil:
			return float64(*r.Chance)
		}
		return 0
	}
	slices.SortStableFunc(kept, func(a, b scoredRow) int {
		x, y := score(a), score(b)
		if in.Order == "lowest" {
			x, y = y, x
		}
		switch {
		case x > y:
			return -1
		case x < y:
			return 1
		}
		return 0
	})
	out.Rows = append(out.Rows, kept[:min(limit, len(kept))]...)
	return out, nil
}

// tableRow is a row of a table and its number, counting from 1 after the
// header.
type tableRow struct {
	n     int
	cells []string
}

// readTable reads a CSV table and keeps the rows whose columns hold the
// values of where, alike when trimmed and in any case.
func readTable(b []byte, where map[string]string) ([]string, []tableRow, error) {
	r := csv.NewReader(bytes.NewReader(b))
	r.FieldsPerRecord = -1
	r.ReuseRecord = false
	header, err := r.Read()
	if err != nil {
		return nil, nil, errors.New("mcp: the dataset's table can't be read")
	}
	for i, h := range header {
		header[i] = strings.TrimSpace(strings.TrimPrefix(h, "\ufeff"))
	}
	type cond struct {
		col  int
		want string
	}
	var conds []cond
	for c, v := range where {
		i := slices.IndexFunc(header, func(h string) bool { return strings.EqualFold(h, strings.TrimSpace(c)) })
		if i < 0 {
			return nil, nil, badArgs("the dataset has no column %q; its columns are %s", c, strings.Join(header, ", "))
		}
		conds = append(conds, cond{i, strings.TrimSpace(v)})
	}
	var rows []tableRow
	for n := 1; ; n++ {
		rec, err := r.Read()
		if err == io.EOF {
			break
		}
		if err != nil {
			continue
		}
		ok := true
		for _, c := range conds {
			if c.col >= len(rec) || !strings.EqualFold(strings.TrimSpace(rec[c.col]), c.want) {
				ok = false
				break
			}
		}
		if ok {
			rows = append(rows, tableRow{n, rec})
		}
	}
	return header, rows, nil
}
