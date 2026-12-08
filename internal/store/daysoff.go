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

import "encoding/json"

// DayOff is a day, or days in a row to End, nobody works, such as a
// holiday, that a forecast over time learns around. Dates are
// YYYY-MM-DD; End is "" for one day.
type DayOff struct {
	Date string `json:"date"`
	End  string `json:"end_date,omitempty"`
	Name string `json:"name,omitempty"`
}

// readDaysOff reads a run's days off; a bad or empty list is none.
func readDaysOff(b []byte) []DayOff {
	var out []DayOff
	if json.Unmarshal(b, &out) != nil || len(out) == 0 {
		return nil
	}
	return out
}

// daysOffJSON writes a run's days off, [] for none.
func daysOffJSON(ds []DayOff) []byte {
	if len(ds) == 0 {
		return []byte("[]")
	}
	b, err := json.Marshal(ds)
	if err != nil {
		return []byte("[]")
	}
	return b
}
