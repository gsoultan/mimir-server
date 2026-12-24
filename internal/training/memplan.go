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
	"math/rand/v2"
	"slices"
	"strings"

	"github.com/gsoultan/mimir-server/internal/arch"
)

// memBase is what a run takes before its table: the model's code, its
// scores and the server around it.
const memBase = 256 << 20

// BudgetShare is the share of the server's memory a run here may plan
// to use; the rest is left for the server and anything else it does.
const BudgetShare = 0.8

// copies is about how many copies of a table, as numbers, a model of
// type a holds at once while it learns and is scored, measured on
// 1,000,000 rows of 163 numbers each: trees bin and sort the table and
// keep their gradients, a straight line works from a copy, and a network
// reads a batch at a time.
func copies(a arch.Architecture) float64 {
	name := a.Name
	switch {
	case strings.Contains(name, "forest"), strings.Contains(name, "boost"), strings.Contains(name, "auto"), strings.Contains(name, "counts"), strings.Contains(name, "either"):
		return 6
	case strings.Contains(name, "linear"), strings.Contains(name, "logistic"):
		return 4
	case a.Learner == nil:
		return 2.5
	}
	return 4
}

// NeedMemory is about how much memory a run of type a takes to learn
// from rows rows of width numbers each.
func NeedMemory(a arch.Architecture, rows, width int) int64 {
	return memBase + int64(copies(a)*float64(rows)*float64(max(width, 1))*4)
}

// RowsFor is how many rows of width numbers a run of type a can learn
// from in budget bytes of memory; 0 when not even the base fits.
func RowsFor(a arch.Architecture, width int, budget int64) int {
	free := budget - memBase
	if free <= 0 {
		return 0
	}
	return int(float64(free) / (copies(a) * float64(max(width, 1)) * 4))
}

// fitMemory narrows t to the rows a run of type a can learn from in
// budget bytes, when all of them would take more, and returns how many
// rows it left out. Each answer keeps its share of the rows, so rare
// answers are kept as often as common ones; the rows are the same each
// time for the same table and budget.
func (t *Table) fitMemory(a arch.Architecture, budget int64) int {
	if budget <= 0 || NeedMemory(a, t.Rows, len(t.Features)) <= budget {
		return 0
	}
	keep := max(RowsFor(a, len(t.Features), budget), MinRows)
	if keep >= t.Rows {
		return 0
	}
	r := rand.New(rand.NewPCG(0x6d656d, uint64(t.Rows)))
	order := r.Perm(t.Rows)
	var rows []int
	if t.Y != nil {
		// Each answer keeps its share: the first of its rows in the
		// shuffled order, as many as its share of keep.
		count := map[int32]int{}
		for _, y := range t.Y {
			count[y]++
		}
		taken := map[int32]int{}
		for _, i := range order {
			y := t.Y[i]
			if want := max(1, count[y]*keep/t.Rows); taken[y] < want {
				taken[y]++
				rows = append(rows, i)
			}
		}
	} else {
		rows = order[:keep]
	}
	slices.Sort(rows)
	left := t.Rows - len(rows)
	t.keep(rows)
	return left
}
