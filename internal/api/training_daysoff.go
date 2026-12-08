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
	"time"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/store"
)

// daysOffOf checks the days off a new run of a learns around: a CSV file,
// or a list, as a run copied from another gives them. Only the days off
// for everyone count; one person's leave doesn't move the totals.
func daysOffOf(a arch.Architecture, st *mimirv1.TrainingSettings) ([]store.DayOff, error) {
	b, list := st.GetDaysOffCsv(), st.GetDaysOff()
	if len(b) == 0 && len(list) == 0 {
		return nil, nil
	}
	if !a.DaysOff {
		return nil, invalid("Only a forecast over time can learn around days off.")
	}
	var ds []forecast.DayOff
	if len(b) > 0 {
		if len(b) > maxCSVBytes {
			return nil, invalid("The days off file is too big.")
		}
		var err error
		if ds, err = forecast.ReadDaysOff(b); err != nil {
			return nil, invalid("%s.", capital(err.Error()))
		}
	} else {
		if len(list) > forecast.MaxDaysOff {
			return nil, invalid("Give at most %d days off.", forecast.MaxDaysOff)
		}
		for _, d := range list {
			start, err := time.Parse(time.DateOnly, d.GetDate())
			if err != nil {
				return nil, invalid("A day off needs a date like 2026-12-25, not %q.", d.GetDate())
			}
			end := start
			if e := d.GetEndDate(); e != "" {
				if end, err = time.Parse(time.DateOnly, e); err != nil || end.Before(start) || forecast.Day(end)-forecast.Day(start) >= forecast.MaxDaysOffRun {
					return nil, invalid("The day off from %s needs an end_date on or after it, at most %d days on.", d.GetDate(), forecast.MaxDaysOffRun-1)
				}
			}
			ds = append(ds, forecast.DayOff{Start: forecast.Day(start), End: forecast.Day(end), Salesperson: d.GetSalespersonId(), Name: d.GetName()})
		}
	}
	var out []store.DayOff
	for _, d := range ds {
		if !d.Everyone() {
			continue
		}
		o := store.DayOff{Date: forecast.Date(d.Start), Name: d.Name}
		if d.End != d.Start {
			o.End = forecast.Date(d.End)
		}
		out = append(out, o)
	}
	return out, nil
}
