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

	"github.com/gsoultan/mimir-server/internal/safe"
)

// panicFailure is what a job says when a panic stopped it. The panic is
// logged with its stack; the server carries on.
const panicFailure = "Something went wrong on the server. It's been logged; try again."

// rowPanic is the problem a row gets when answering it panicked.
const rowPanic = "something went wrong answering this row"

// askSafely asks q about row on a worker goroutine, where a panic would
// otherwise take the whole server down: it becomes that row's problem.
func askSafely(log *slog.Logger, q rowAsker, row []string) (a asked) {
	if err := safe.Run(log, "answering a row", func() { a = q.ask(row) }); err != nil {
		return problem(len(q.added), rowPanic)
	}
	return a
}

// answerSafely is answer, with a panic made the row's problem.
func (p solutionPlan) answerSafely(log *slog.Logger, row []string) (out []string, bad bool) {
	if err := safe.Run(log, "answering a row", func() { out, bad = p.answer(row) }); err != nil {
		out = make([]string, len(p.columns))
		copy(out, row[:min(len(row), len(p.header))])
		out[len(out)-1] = rowPanic
		return out, true
	}
	return out, bad
}
