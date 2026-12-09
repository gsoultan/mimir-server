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
	"log/slog"
	"testing"
)

// A row whose question panics fails on its own; the worker carries on.
func TestAskSafely(t *testing.T) {
	log := slog.New(slog.DiscardHandler)
	q := rowAsker{added: []string{"answer", colProblem}, ask: func(row []string) asked {
		if row[0] == "boom" {
			panic("boom")
		}
		return asked{cells: []string{"ok", ""}}
	}}
	if a := askSafely(log, q, []string{"boom"}); !a.bad || a.cells[1] != rowPanic {
		t.Fatalf("panicking row: %+v", a)
	}
	if a := askSafely(log, q, []string{"fine"}); a.bad || a.cells[0] != "ok" {
		t.Fatalf("fine row: %+v", a)
	}
	p := solutionPlan{header: []string{"x"}, columns: []string{"x", "answer", colProblem}, questions: []planQuestion{{label: "Q", q: q}}}
	out, bad := p.answerSafely(log, []string{"boom"})
	if !bad || len(out) != 3 || out[0] != "boom" || out[2] != rowPanic {
		t.Fatalf("panicking plan row: %v %v", out, bad)
	}
}
