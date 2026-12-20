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
	"fmt"
	"slices"
	"strconv"
	"strings"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/ask"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// rowAsker asks one table model about the rows of a table whose header it
// was made for. Scorings and solutions both use it.
type rowAsker struct {
	// added are the columns its answers fill, in order; the last is
	// colProblem, which says why a row wasn't answered.
	added []string
	ask   func(row []string) asked
	// byID, when set, says its answers depend on the row's id alone: the
	// column at id of the row it reads, whatever else the row holds.
	byID bool
	id   int
}

// newRowAsker makes a rowAsker for model m over a table with header.
// matches maps a column m reads to the header's column, with another
// name, that holds it. failure says, for people, why m can't answer these
// rows. ctx bounds every answer.
func (s *Service) newRowAsker(ctx context.Context, m store.Model, header []string, matches map[string]string) (rowAsker, string) {
	a, err := scorable(m)
	if err != nil {
		return rowAsker{}, fmt.Sprintf("%s can't answer table rows: %v.", m.Name, err)
	}
	// use maps each column the model reads to the header's index that
	// holds it: the column of that name, or the one matches names.
	use := map[string]int{}
	for i, h := range header {
		if _, ok := use[h]; !ok && reads(m, h) {
			use[h] = i
		}
	}
	for col, from := range matches {
		if i := slices.Index(header, from); i >= 0 && from != "" && reads(m, col) {
			use[col] = i
		}
	}
	if len(use) == 0 {
		return rowAsker{}, fmt.Sprintf("None of the columns is one %s reads. It reads %s.", m.Name, strings.Join(modelColumns(m, 8), ", "))
	}
	spec := arch.Resolve(a, arch.Spec{InputShape: m.InputShape, Labels: m.Labels})
	added := append(answerColumns(a, m), colProblem)
	load := func() ([]byte, error) { return s.store.Weights(m.ID) }
	open := func() (runtime.Weights, error) { return s.store.OpenWeights(m.ID) }
	timeout := s.PredictTimeout
	if timeout <= 0 {
		timeout = DefaultPredictTimeout
	}
	// A details model's extractor runs here, on each row's text.
	var puller *arch.DetailsShape
	if a.Answers() == arch.Details {
		if puller, err = s.puller(ctx, m); err != nil {
			return rowAsker{}, "The model couldn't be read."
		}
	}
	ask1 := func(row []string) asked {
		fields := make(map[string]string, len(use))
		for col, i := range use {
			if i < len(row) {
				fields[col] = row[i]
			}
		}
		if puller != nil {
			cells := make([]string, len(added))
			for i, d := range puller.Pull(fields[puller.Text]) {
				if i < len(added)-1 {
					cells[i] = d.Text
				}
			}
			return asked{cells: cells}
		}
		input, err := ask.Encode(a, m.Columns, m.Features, fields, nil, nil)
		if err != nil {
			return problem(len(added), ask.Reason(err))
		}
		actx, cancel := context.WithTimeout(ctx, timeout)
		defer cancel()
		out, err := s.answer(actx, m, a, spec, load, open, input)
		switch {
		case err != nil && ctx.Err() != nil:
			return problem(len(added), "stopped")
		case err != nil && actx.Err() != nil:
			return problem(len(added), fmt.Sprintf("took longer than %v", timeout))
		case err != nil:
			return problem(len(added), fmt.Sprintf("the model couldn't answer: %v", err))
		}
		switch a.Answers() {
		case arch.Number:
			if len(out.Output) == 0 {
				return problem(len(added), "the model gave no answer")
			}
			return asked{cells: []string{strconv.FormatFloat(float64(out.Output[0]), 'g', 6, 64), ""}}
		case arch.Several:
			if len(out.Output) == 0 {
				return problem(len(added), "the model gave no answer")
			}
			cells := make([]string, len(added))
			for i := range len(added) - 1 {
				if i < len(out.Output) {
					cells[i] = strconv.FormatFloat(float64(out.Output[i]), 'g', 6, 64)
				}
			}
			return asked{cells: cells}
		case arch.Ranked:
			k := min(len(spec.Labels), 10)
			if a.Items > 0 {
				k = min(a.Items, maxTopK)
			}
			top := out.Top(spec.Labels, k)
			if len(top) == 0 {
				return problem(len(added), "the model gave no answer")
			}
			labels := make([]string, len(top))
			for i, g := range top {
				labels[i] = g.Label
			}
			return asked{cells: []string{top[0].Label, strings.Join(labels, "; "), ""}}
		}
		top := out.TopWith(spec.Labels, 1, cutoffFor(m, a, spec.Labels))
		if len(top) == 0 {
			return problem(len(added), "the model gave no answer")
		}
		return asked{cells: []string{top[0].Label, strconv.FormatFloat(float64(top[0].Probability), 'f', 4, 32), ""}}
	}

	return rowAsker{added: added, ask: ask1}, ""
}

// answerColumns are the columns model m's answer fills, the answer first.
func answerColumns(a arch.Architecture, m store.Model) []string {
	added := []string{colAnswer}
	switch a.Answers() {
	case arch.Class:
		added = append(added, colConfidence)
	case arch.Ranked:
		added = append(added, colSuggestions)
	case arch.Several, arch.Details:
		// The first number or detail is the answer; each other has a
		// column of its own, named after it.
		spec := arch.Resolve(a, arch.Spec{InputShape: m.InputShape, Labels: m.Labels})
		for _, l := range spec.Labels[min(1, len(spec.Labels)):] {
			added = append(added, l)
		}
	}
	return added
}
