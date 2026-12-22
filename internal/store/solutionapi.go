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
	"encoding/json"
	"fmt"

	"github.com/gsoultan/mimir-server/internal/store/db/setting"
)

// SolutionAPIField is how a solution's API gives one column of its
// result: under Key rather than a key made from the column's name, as
// Type rather than the type its values suggest, or not at all when Off.
// Kept says the person saw a suggestion for it and kept it as it is.
type SolutionAPIField struct {
	Column string `json:"column"`
	Key    string `json:"key,omitempty"`
	Type   string `json:"type,omitempty"`
	Off    bool   `json:"off,omitempty"`
	Kept   bool   `json:"kept,omitempty"`
}

func solutionAPISetting(id string) string { return "solution_api_fields:" + id }

// SolutionAPIFields returns what a solution's API was set to give, by
// column; none when it was never set.
func (s *Store) SolutionAPIFields(ctx context.Context, id string) ([]SolutionAPIField, error) {
	v, err := s.GetSetting(ctx, solutionAPISetting(id))
	if err != nil || v == "" {
		return nil, err
	}
	var f []SolutionAPIField
	if err := json.Unmarshal([]byte(v), &f); err != nil {
		return nil, fmt.Errorf("store: solution api fields: %w", err)
	}
	return f, nil
}

// SetSolutionAPIFields keeps what a solution's API gives.
func (s *Store) SetSolutionAPIFields(ctx context.Context, id string, f []SolutionAPIField) error {
	b, err := json.Marshal(f)
	if err != nil {
		return err
	}
	return s.SetSetting(ctx, solutionAPISetting(id), string(b))
}

// deleteSolutionAPIFields forgets them, with the solution.
func (s *Store) deleteSolutionAPIFields(ctx context.Context, id string) error {
	_, err := setting.New().Where(setting.Key.Eq(solutionAPISetting(id))).DeleteAll(ctx, s.ex)
	return err
}
