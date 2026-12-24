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
	"os"
	"slices"
	"strings"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/conns"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// A solution can read other lists besides its rows, each by a name: the
// people a plan gives rows to, their days off, and whatever else a step
// needs. A list is a file kept with the solution, a table dataset, a
// query read again on every run, or another solution's latest result.

// Limits on a solution's other lists.
const (
	maxSolutionLists = 10
	maxListRows      = 1_000_000 // two years of a shop's order lines are about 700,000
)

// extraList is another list as read for one run or try.
type extraList struct {
	name   string
	header []string
	rows   [][]string
}

// col finds a column of l by name, case and spacing aside; -1 when none.
func (l extraList) col(name string) int {
	name = strings.TrimSpace(name)
	if name == "" {
		return -1
	}
	for i, c := range l.header {
		if strings.EqualFold(strings.TrimSpace(c), name) {
			return i
		}
	}
	for i, c := range l.header {
		if normal(c) == normal(name) {
			return i
		}
	}
	return -1
}

// listKey is how lists are found by name.
func listKey(name string) string { return strings.ToLower(strings.TrimSpace(name)) }

// listsOf reads a request's lists: what each is, checked, and the files
// sent for them, by key. A list sent with no rows keeps the file the
// solution self already has for it.
func (s *Service) listsOf(ctx context.Context, in []*mimirv1.SolutionList, self string) ([]store.SolutionList, map[string][]byte, error) {
	if len(in) > maxSolutionLists {
		return nil, nil, invalid("Use up to %d other lists.", maxSolutionLists)
	}
	var out []store.SolutionList
	sent := map[string][]byte{}
	seen := map[string]bool{}
	for _, l := range in {
		name := strings.TrimSpace(l.GetName())
		switch {
		case name == "":
			return nil, nil, invalid("Give each list a name, such as People.")
		case len([]rune(name)) > 60:
			return nil, nil, invalid("%q is too long; keep list names under 60 letters.", name)
		case seen[normal(name)]:
			return nil, nil, invalid("Two lists are called %q; give each its own name.", name)
		}
		seen[normal(name)] = true
		sl := store.SolutionList{Name: name}
		rows := l.GetRows()
		switch {
		case len(rows.GetCsv()) > 0:
			b, err := listFile(rows.GetCsv())
			if err != nil {
				return nil, nil, err
			}
			if _, _, err := readList(name, b); err != nil {
				return nil, nil, invalid("%v", err)
			}
			sent[listKey(name)] = b
		case rows.GetDatasetId() != "":
			d, err := s.getDataset(ctx, rows.GetDatasetId())
			if err != nil {
				return nil, nil, err
			}
			if d.Kind != store.DatasetTable {
				return nil, nil, invalid("%s isn't a table; pick a table for %s.", d.Name, name)
			}
			sl.DatasetID = d.ID
		case fromQuery(rows):
			_, connID, query, err := s.queryConnection(ctx, rows)
			if err != nil {
				return nil, nil, err
			}
			sl.ConnectionID, sl.Query = connID, query
		case rows.GetSolutionId() != "":
			p, _ := auth.From(ctx)
			sol, err := s.store.GetSolution(ctx, rows.GetSolutionId())
			if err != nil || sol.TeamID != p.Team() {
				return nil, nil, invalid("The solution for %s isn't there. Pick another one.", name)
			}
			if sol.ID == self {
				return nil, nil, invalid("%s can't be this solution's own result.", name)
			}
			sl.SolutionID = sol.ID
		default:
			if self == "" {
				return nil, nil, invalid("Give the rows for %s: a file, a table, a query or a solution.", name)
			}
			if _, err := os.Stat(s.store.SolutionListPath(self, name)); err != nil {
				return nil, nil, invalid("Upload the file for %s again.", name)
			}
		}
		out = append(out, sl)
	}
	return out, sent, nil
}

// readList reads a list's CSV.
func readList(name string, b []byte) ([]string, [][]string, error) {
	cr := csv.NewReader(strings.NewReader(string(b)))
	cr.FieldsPerRecord, cr.LazyQuotes = -1, true
	header, err := cr.Read()
	if err != nil {
		return nil, nil, fmt.Errorf("%s has no header row", name)
	}
	if len(header) > 0 {
		header[0] = strings.TrimPrefix(header[0], "\ufeff")
	}
	for i := range header {
		header[i] = strings.TrimSpace(header[i])
	}
	var rows [][]string
	for {
		row, err := cr.Read()
		if errors.Is(err, io.EOF) {
			break
		}
		if err != nil {
			continue
		}
		if len(rows) >= maxListRows {
			return nil, nil, fmt.Errorf("%s has more than %d rows", name, maxListRows)
		}
		rows = append(rows, row)
	}
	return header, rows, nil
}

// loadLists reads a solution's lists for a run or a try: sent are files
// sent with a request, by key; self is the solution whose kept files to
// read, "" for none; team is whose solutions a list may read.
func (s *Service) loadLists(ctx context.Context, lists []store.SolutionList, sent map[string][]byte, self, team string) (map[string]extraList, string) {
	out := map[string]extraList{}
	for _, l := range lists {
		b, failure := s.listBytes(ctx, l, sent, self, team)
		if failure != "" {
			return nil, failure
		}
		header, rows, err := readList(l.Name, b)
		if err != nil {
			return nil, err.Error() + "."
		}
		out[listKey(l.Name)] = extraList{name: l.Name, header: header, rows: rows}
	}
	return out, ""
}

func (s *Service) listBytes(ctx context.Context, l store.SolutionList, sent map[string][]byte, self, team string) ([]byte, string) {
	if b, ok := sent[listKey(l.Name)]; ok {
		return b, ""
	}
	switch {
	case l.DatasetID != "":
		b, err := s.store.ReadDataset(l.DatasetID)
		if err != nil {
			return nil, fmt.Sprintf("The table for %s was deleted. Pick another one.", l.Name)
		}
		return b, ""
	case l.ConnectionID != "":
		c, err := s.store.GetConnection(ctx, l.ConnectionID)
		if err != nil || (!conns.Database(c.Kind) && c.Kind != "webapi") {
			return nil, fmt.Sprintf("The connection for %s is gone. Pick another one.", l.Name)
		}
		driver, dsn := c.Source()
		r, err := dbsource.Fetch(ctx, driver, dsn, l.Query, training.MaxRows, s.store.RefuseOwnDatabase)
		if err != nil {
			return nil, fmt.Sprintf("The query for %s didn't give a list: %v", l.Name, strings.TrimPrefix(err.Error(), "dbsource: bad query: "))
		}
		return r.CSV(), ""
	case l.SolutionID != "":
		sol, err := s.store.GetSolution(ctx, l.SolutionID)
		if err != nil || sol.TeamID != team {
			return nil, fmt.Sprintf("The solution %s reads was deleted. Pick another one.", l.Name)
		}
		run := s.resultRun(ctx, sol.ID)
		if run == nil {
			return nil, fmt.Sprintf("%s has no result yet. Run it first.", sol.Name)
		}
		b, err := os.ReadFile(s.store.RunResultPath(*run))
		if err != nil {
			return nil, fmt.Sprintf("%s's latest result is gone. Run it again.", sol.Name)
		}
		return b, ""
	}
	if self == "" {
		return nil, fmt.Sprintf("Upload the file for %s.", l.Name)
	}
	b, err := os.ReadFile(s.store.SolutionListPath(self, l.Name))
	if err != nil {
		return nil, fmt.Sprintf("The file for %s is gone. Upload it again.", l.Name)
	}
	return b, ""
}

// keepLists keeps the files sent for a saved solution's lists.
func (s *Service) keepLists(id string, sent map[string][]byte, lists []store.SolutionList) error {
	for _, l := range lists {
		if b, ok := sent[listKey(l.Name)]; ok {
			if err := s.store.WriteSolutionList(id, l.Name, b); err != nil {
				return err
			}
		}
	}
	return nil
}

// listsProto are a solution's lists for a reply, with where each comes
// from in words.
func (s *Service) listsProto(ctx context.Context, sol store.Solution) []*mimirv1.SolutionList {
	var out []*mimirv1.SolutionList
	for _, l := range sol.Steps.Lists {
		pl := &mimirv1.SolutionList{Name: l.Name, Rows: &mimirv1.SolutionRows{}}
		switch {
		case l.DatasetID != "":
			pl.Rows.DatasetId, pl.Source, pl.SourceDetail = l.DatasetID, "dataset", "a deleted table"
			if d, err := s.store.GetDataset(ctx, l.DatasetID); err == nil {
				pl.SourceDetail = d.Name
			}
		case l.ConnectionID != "":
			pl.Rows.Connection, pl.Rows.Query, pl.Source = &mimirv1.Connection{ConnectionId: l.ConnectionID}, l.Query, "query"
			if c, err := s.store.GetConnection(ctx, l.ConnectionID); err == nil {
				pl.SourceDetail = c.Name
			}
		case l.SolutionID != "":
			pl.Rows.SolutionId, pl.Source, pl.SourceDetail = l.SolutionID, "solution", "a deleted solution"
			if sub, err := s.store.GetSolution(ctx, l.SolutionID); err == nil && sub.TeamID == sol.TeamID {
				pl.SourceDetail = sub.Name
			}
		default:
			pl.Source, pl.SourceDetail = "upload", "an uploaded file"
			// A kept file is small and here, so say what is in it.
			if b, err := os.ReadFile(s.store.SolutionListPath(sol.ID, l.Name)); err == nil {
				if header, rows, err := readList(l.Name, b); err == nil {
					pl.Columns, pl.RowsCount = header, int64(len(rows))
				}
			}
		}
		out = append(out, pl)
	}
	return out
}

// colRowKind is the column that says which list a row came from.
const colRowKind = "Kind"

// unionRows puts the rows of the lists st adds under rows (a CSV with a
// header). Columns are matched by name; a column only some lists have is
// empty in the others' rows. With any kind set, a Kind column says where
// each row came from.
func unionRows(rows []byte, st store.SolutionSteps, lists map[string]extraList) ([]byte, error) {
	if len(st.Adds) == 0 {
		return rows, nil
	}
	header, main, err := readList("The list", rows)
	if err != nil {
		return nil, err
	}
	marked := strings.TrimSpace(st.MainKind) != ""
	for _, a := range st.Adds {
		marked = marked || strings.TrimSpace(a.Kind) != ""
	}
	out := slices.Clone(header)
	at := map[string]int{}
	for i, h := range header {
		at[normal(h)] = i
	}
	type part struct {
		l    extraList
		kind string
		cols []int // the list's column for each of out's, or -1
	}
	var parts []part
	for _, a := range st.Adds {
		l, ok := lists[listKey(a.List)]
		if !ok {
			return nil, fmt.Errorf("there's no list called %q to add rows from", a.List)
		}
		for _, h := range l.header {
			if _, ok := at[normal(h)]; !ok && normal(h) != "" {
				at[normal(h)] = len(out)
				out = append(out, h)
			}
		}
		parts = append(parts, part{l: l, kind: strings.TrimSpace(a.Kind)})
	}
	if marked && !slices.ContainsFunc(out, func(h string) bool { return normal(h) == normal(colRowKind) }) {
		out = append(out, colRowKind)
	}
	kindAt := slices.IndexFunc(out, func(h string) bool { return normal(h) == normal(colRowKind) })
	var b bytes.Buffer
	w := csv.NewWriter(&b)
	_ = w.Write(out)
	put := func(row []string, from []int, kind string) {
		line := make([]string, len(out))
		for i, j := range from {
			if j >= 0 && j < len(row) {
				line[i] = row[j]
			}
		}
		if marked && kindAt >= 0 && (kindAt >= len(header) || line[kindAt] == "") {
			line[kindAt] = kind
		}
		_ = w.Write(line)
	}
	mainFrom := make([]int, len(out))
	for i := range out {
		mainFrom[i] = -1
		if i < len(header) {
			mainFrom[i] = i
		}
	}
	n := len(main)
	for _, row := range main {
		put(row, mainFrom, strings.TrimSpace(st.MainKind))
	}
	for _, p := range parts {
		from := make([]int, len(out))
		for i, h := range out {
			from[i] = p.l.col(h)
		}
		for _, row := range p.l.rows {
			if n++; n > maxListRows*2 {
				return nil, fmt.Errorf("the lists together have more than %d rows", maxListRows*2)
			}
			put(row, from, p.kind)
		}
	}
	w.Flush()
	return b.Bytes(), w.Error()
}
