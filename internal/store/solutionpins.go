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

package store

import (
	"context"
	"errors"
	"fmt"

	"github.com/gsoultan/storm/v2"
	"github.com/gsoultan/storm/v2/runtime"

	"github.com/gsoultan/mimir-server/internal/store/db/solutionpin"
)

// MaxSolutionPins is how many solutions one person can keep in the menu.
const MaxSolutionPins = 5

// ErrTooManyPins is returned when a person already has MaxSolutionPins.
var ErrTooManyPins = errors.New("store: too many pinned solutions")

// SolutionPin is a solution a person keeps in the menu. Kind is "visits",
// "documents" or "ask"; Ref is the plan's or collection's id, empty for
// Ask your data.
type SolutionPin struct {
	Kind string
	Ref  string
}

// SolutionPins returns a person's pins, in menu order.
func (s *Store) SolutionPins(ctx context.Context, userID string) ([]SolutionPin, error) {
	return solutionPins(ctx, s.ex, userID)
}

func solutionPins(ctx context.Context, ex runtime.Executor, userID string) ([]SolutionPin, error) {
	rows, err := solutionpin.New().Where(solutionpin.UserID.Eq(userID)).
		Order(solutionpin.Position.Asc(), solutionpin.Kind.Asc(), solutionpin.Ref.Asc()).
		Limit(MaxSolutionPins*4).List(ctx, ex)
	if err != nil {
		return nil, fmt.Errorf("store: solution pins: %w", err)
	}
	pins := make([]SolutionPin, len(rows))
	for i, r := range rows {
		pins[i] = SolutionPin{Kind: r.Kind, Ref: r.Ref}
	}
	return pins, nil
}

// PinSolution adds a solution to the end of a person's pins and returns
// them all. Pinning one already pinned changes nothing. drop names pins
// whose solution is gone; they are removed first and don't count.
func (s *Store) PinSolution(ctx context.Context, userID string, p SolutionPin, drop []SolutionPin) ([]SolutionPin, error) {
	var pins []SolutionPin
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		for _, d := range drop {
			if err := solutionpin.Delete(ctx, ex, userID, d.Kind, d.Ref); err != nil && !errors.Is(err, runtime.ErrNoRow) {
				return err
			}
		}
		// The rows are locked so two pins at once can't pass the limit.
		rows, err := solutionpin.New().Where(solutionpin.UserID.Eq(userID)).
			Order(solutionpin.Position.Asc()).ForUpdate().List(ctx, ex)
		if err != nil {
			return err
		}
		var last int32
		for _, r := range rows {
			if r.Kind == p.Kind && r.Ref == p.Ref {
				pins, err = solutionPins(ctx, ex, userID)
				return err
			}
			last = max(last, r.Position)
		}
		if len(rows) >= MaxSolutionPins {
			return ErrTooManyPins
		}
		if err := solutionpin.Insert(ctx, ex, &solutionpin.Row{UserID: userID, Kind: p.Kind, Ref: p.Ref, Position: last + 1}); err != nil {
			return err
		}
		pins, err = solutionPins(ctx, ex, userID)
		return err
	})
	if err != nil {
		if errors.Is(err, ErrTooManyPins) {
			return nil, err
		}
		return nil, fmt.Errorf("store: pin solution: %w", err)
	}
	return pins, nil
}

// UnpinSolution takes a solution off a person's pins and returns the rest.
func (s *Store) UnpinSolution(ctx context.Context, userID string, p SolutionPin) ([]SolutionPin, error) {
	if err := solutionpin.Delete(ctx, s.ex, userID, p.Kind, p.Ref); err != nil && !errors.Is(err, runtime.ErrNoRow) {
		return nil, fmt.Errorf("store: unpin solution: %w", err)
	}
	return s.SolutionPins(ctx, userID)
}
