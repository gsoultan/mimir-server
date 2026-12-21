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
	"strings"
	"time"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/store"
)

// A plan's dates off are optional: on top of the weekdays nobody works,
// a days-off list (the forecast's, a query on the customers' database, or
// an uploaded file) keeps holidays clear for everyone and one
// salesperson's leave clear for them.

// planDaysOffSettings reads where a plan's dates off come from into set,
// and reads them once to check them. conn is the customers' database,
// when they come from one.
func (s *Service) planDaysOffSettings(ctx context.Context, msg *mimirv1.VisitPlanSettings, set *store.VisitPlanSettings, conn *mimirv1.Connection, f *planForecast) ([]forecast.DayOff, error) {
	from, q, b := strings.TrimSpace(msg.GetDaysOffFrom()), strings.TrimSpace(msg.GetDaysOffQuery()), msg.GetDaysOffCsv()
	switch from {
	case "":
		return nil, nil
	case store.DaysOffFromForecast:
		if f == nil {
			return nil, invalid("Only a plan ranked by a sales forecast can take the forecast's days off. Give them as a file or a query, or plan without dates off.")
		}
		if !f.history.HasDaysOff() {
			return nil, invalid("The sales forecast %s has no days off. Give them as a file or a query, or plan without dates off.", f.name)
		}
		set.DaysOffFrom = from
		return f.history.DaysOff, nil
	case store.DaysOffFromQuery:
		if q == "" {
			return nil, invalid("Write the days off query.")
		}
		if conn == nil {
			return nil, invalid("Read the days off from the same database as the customers, or upload them as a file.")
		}
		rows, err := s.fetchRows(ctx, conn, q, forecast.MaxDaysOff)
		if err != nil {
			return nil, err
		}
		ds, err := forecast.ReadDaysOff(rows)
		if err != nil {
			return nil, invalid("%s.", capital(err.Error()))
		}
		set.DaysOffFrom, set.DaysOffQuery = from, q
		return ds, nil
	case store.DaysOffFromUpload:
		if len(b) == 0 {
			return nil, invalid("Add the days off file.")
		}
		if len(b) > maxCSVBytes {
			return nil, invalid("The days off file is too big.")
		}
		ds, err := forecast.ReadDaysOff(b)
		if err != nil {
			return nil, invalid("%s.", capital(err.Error()))
		}
		set.DaysOffFrom, set.DaysOff = from, storeDaysOff(ds)
		return ds, nil
	}
	return nil, invalid("Take the days off from the sales forecast, a query or a file, or plan without them.")
}

// planDaysOff reads a plan's dates off for a run. It returns why it
// can't, for people.
func (s *Service) planDaysOff(ctx context.Context, plan store.VisitPlan, f *planForecast) ([]forecast.DayOff, string) {
	set := plan.Settings
	switch set.DaysOffFrom {
	case store.DaysOffFromForecast:
		if f == nil {
			return nil, "The plan takes its days off from a sales forecast it no longer has."
		}
		return f.history.DaysOff, ""
	case store.DaysOffFromQuery:
		r, err := dbsource.Fetch(ctx, plan.Driver, plan.DSN, set.DaysOffQuery, forecast.MaxDaysOff, s.store.RefuseOwnDatabase)
		if err != nil {
			return nil, fmt.Sprintf("The days off query didn't give rows: %v", strings.TrimPrefix(err.Error(), "dbsource: bad query: "))
		}
		ds, err := forecast.ReadDaysOff(r.CSV())
		if err != nil {
			return nil, capital(err.Error()) + "."
		}
		return ds, ""
	case store.DaysOffFromUpload:
		return forecastDaysOff(set.DaysOff), ""
	}
	// A plan with no days off of its own takes the company's.
	return s.companyDaysOffNow(ctx), ""
}

// storeDaysOff and forecastDaysOff turn days off from one kind to the
// other.
func storeDaysOff(ds []forecast.DayOff) []store.PlanDayOff {
	out := make([]store.PlanDayOff, 0, len(ds))
	for _, d := range ds {
		out = append(out, storeDayOff(d))
	}
	return out
}

func storeDayOff(d forecast.DayOff) store.PlanDayOff {
	o := store.PlanDayOff{Date: forecast.Date(d.Start), Salesperson: d.Salesperson, Name: d.Name}
	if d.End != d.Start {
		o.End = forecast.Date(d.End)
	}
	return o
}

func forecastDaysOff(ds []store.PlanDayOff) []forecast.DayOff {
	out := make([]forecast.DayOff, 0, len(ds))
	for _, d := range ds {
		start, err := time.Parse(time.DateOnly, d.Date)
		if err != nil {
			continue
		}
		end := start
		if d.End != "" {
			if e, err := time.Parse(time.DateOnly, d.End); err == nil && !e.Before(start) {
				end = e
			}
		}
		out = append(out, forecast.DayOff{Start: forecast.Day(start), End: forecast.Day(end), Salesperson: d.Salesperson, Name: d.Name})
	}
	return out
}

// planOff is what a days-off list does to a plan's dates: the dates left
// to plan, the days off it kept clear (for everyone, or for one of the
// plan's salespeople), and each salesperson's own days off among the
// dates left, by id.
type planOff struct {
	dates []time.Time
	kept  []store.PlanDayOff
	leave map[string]planLeave
}

// planLeave is one salesperson's days off among a plan's dates: the plan
// days, from 1, and the rows they came from.
type planLeave struct {
	days []int
	rows []store.PlanDayOff
}

// applyDaysOff takes the days off for everyone out of dates, and finds
// each of people's own days off among the dates left.
func applyDaysOff(dates []time.Time, ds []forecast.DayOff, people []store.PlanSalesperson) planOff {
	out := planOff{dates: dates}
	if len(ds) == 0 || len(dates) == 0 {
		return out
	}
	first, last := forecast.Day(dates[0]), forecast.Day(dates[len(dates)-1])
	ids := map[string]bool{}
	for _, sp := range people {
		ids[strings.ToLower(sp.ID)] = true
	}
	for _, d := range ds {
		if d.End < first || d.Start > last {
			continue
		}
		if d.Everyone() || ids[strings.ToLower(d.Salesperson)] {
			out.kept = append(out.kept, storeDayOff(d))
		}
	}
	left := dates[:0:0]
	for _, t := range dates {
		day := forecast.Day(t)
		off := false
		for _, d := range ds {
			if d.Everyone() && d.Covers(day) {
				off = true
				break
			}
		}
		if !off {
			left = append(left, t)
		}
	}
	out.dates = left
	for _, sp := range people {
		var l planLeave
		for i, t := range left {
			day := forecast.Day(t)
			for _, d := range ds {
				if !d.Everyone() && strings.EqualFold(d.Salesperson, sp.ID) && d.Covers(day) {
					l.days = append(l.days, i+1)
					row := storeDayOff(d)
					if len(l.rows) == 0 || l.rows[len(l.rows)-1] != row {
						l.rows = append(l.rows, row)
					}
					break
				}
			}
		}
		if len(l.days) > 0 {
			if out.leave == nil {
				out.leave = map[string]planLeave{}
			}
			out.leave[sp.ID] = l
		}
	}
	return out
}

func dayOffProto(d store.PlanDayOff) *mimirv1.DayOff {
	return &mimirv1.DayOff{Date: d.Date, EndDate: d.End, SalespersonId: d.Salesperson, Name: d.Name}
}

func daysOffProto(ds []store.PlanDayOff) []*mimirv1.DayOff {
	var out []*mimirv1.DayOff
	for _, d := range ds {
		out = append(out, dayOffProto(d))
	}
	return out
}
