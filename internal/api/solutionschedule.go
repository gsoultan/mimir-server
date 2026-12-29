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
	"errors"
	"strings"
	"time"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/store"
)

// byTheClock is who starts the runs a schedule starts.
const byTheClock = "schedule"

// scheduleOf checks a request's schedule. self is the solution it is for,
// "" for a new one; team is its team, for the solution it runs after.
func (s *Service) scheduleOf(ctx context.Context, in *mimirv1.SolutionSchedule, self, team string) (*store.SolutionSchedule, error) {
	if in == nil || (in.GetEvery() == "" && in.GetAfter() == "") {
		return nil, nil
	}
	sc := &store.SolutionSchedule{Every: in.GetEvery(), At: strings.TrimSpace(in.GetAt()), Weekday: int(in.GetWeekday()), TimeZone: strings.TrimSpace(in.GetTimeZone()), After: in.GetAfter(),
		Day: int(in.GetDay()), Month: int(in.GetMonth())}
	switch sc.Every {
	case "", "hour", "day", "week", "month", "quarter", "semester", "year":
	default:
		return nil, invalid("Run it every hour, day, week, month, quarter, half year or year.")
	}
	if monthsIn[sc.Every] == 0 {
		sc.Day, sc.Month = 0, 0 // only monthly to yearly runs have them
	}
	if sc.Day < 0 || sc.Day > 31 {
		return nil, invalid("Pick a day of the month from 1 to 31, or the last day.")
	}
	if n := monthsIn[sc.Every]; sc.Month < 0 || sc.Month > n {
		return nil, invalid("Pick a month of the period, or the last one.")
	}
	if sc.At != "" && minuteOf(sc.At) < 0 {
		return nil, invalid("Give the time as HH:MM, such as 06:00.")
	}
	if sc.Weekday < 0 || sc.Weekday > 6 {
		return nil, invalid("Pick a day of the week.")
	}
	if sc.TimeZone != "" {
		if _, err := time.LoadLocation(sc.TimeZone); err != nil {
			return nil, invalid("%q isn't a time zone.", sc.TimeZone)
		}
	}
	if sc.After != "" {
		if sc.After == self {
			return nil, invalid("A solution can't run after itself.")
		}
		// Following the chain of solutions each runs after must not come
		// back here, or they would run each other forever.
		seen := map[string]bool{self: true}
		for id := sc.After; id != ""; {
			if seen[id] {
				return nil, invalid("That would run these solutions after each other forever. Pick another one to run after.")
			}
			seen[id] = true
			other, err := s.store.GetSolution(ctx, id)
			if err != nil || other.TeamID != team {
				return nil, invalid("The solution to run after isn't there. Pick another one.")
			}
			id = ""
			if other.Steps.Schedule != nil {
				id = other.Steps.Schedule.After
			}
		}
	}
	return sc, nil
}

func scheduleProto(sc *store.SolutionSchedule) *mimirv1.SolutionSchedule {
	if sc == nil {
		return nil
	}
	return &mimirv1.SolutionSchedule{Every: sc.Every, At: sc.At, Weekday: int32(sc.Weekday), TimeZone: sc.TimeZone, After: sc.After,
		Day: int32(sc.Day), Month: int32(sc.Month)}
}

// lastDue is the newest time at or before now that sc says to run; zero
// when it runs only after another solution.
func lastDue(sc store.SolutionSchedule, now time.Time) time.Time {
	loc := time.Local
	if l, err := time.LoadLocation(sc.TimeZone); err == nil && sc.TimeZone != "" {
		loc = l
	}
	now = now.In(loc)
	at := minuteOf(sc.At)
	if at < 0 {
		at = 6 * 60
	}
	switch sc.Every {
	case "hour":
		t := time.Date(now.Year(), now.Month(), now.Day(), now.Hour(), at%60, 0, 0, loc)
		if t.After(now) {
			t = t.Add(-time.Hour)
		}
		return t
	case "day", "week":
		t := time.Date(now.Year(), now.Month(), now.Day(), at/60, at%60, 0, 0, loc)
		if t.After(now) {
			t = t.AddDate(0, 0, -1)
		}
		if sc.Every == "week" {
			for int(t.Weekday()) != sc.Weekday {
				t = t.AddDate(0, 0, -1)
			}
		}
		return t
	case "month", "quarter", "semester", "year":
		// Step back a period at a time from the one now is in until its
		// run time has come.
		n := monthsIn[sc.Every]
		y, m := now.Year(), int(now.Month())-1
		first := y*12 + m - m%n // the period's first month, counted from year 0
		for range 3 {
			t := monthlyRun(first, n, sc.Day, sc.Month, at, loc)
			if !t.After(now) {
				return t
			}
			first -= n
		}
	}
	return time.Time{}
}

// monthsIn is how many months each monthly to yearly period has.
var monthsIn = map[string]int{"month": 1, "quarter": 3, "semester": 6, "year": 12}

// monthlyRun is when a period of n months starting at month first
// (counted from January of year 0) runs: on day of its month-th month
// (the last month or day when 0, the last day when the month is
// shorter), at minute at of the day.
func monthlyRun(first, n, day, month, at int, loc *time.Location) time.Time {
	if month < 1 || month > n {
		month = n
	}
	mo := first + month - 1
	y, m := mo/12, time.Month(mo%12+1)
	last := time.Date(y, m+1, 0, 0, 0, 0, 0, loc).Day()
	if day < 1 || day > last {
		day = last
	}
	return time.Date(y, m, day, at/60, at%60, 0, 0, loc)
}

// runSchedules starts a run of each solution whose time has come since
// it last ran.
func (s *Service) runSchedules(ctx context.Context, now time.Time) {
	sols, err := s.store.ScheduledSolutions(ctx)
	if err != nil {
		if ctx.Err() == nil {
			s.log.ErrorContext(ctx, "solution: schedules", "error", err)
		}
		return
	}
	var due []store.Solution
	for _, sol := range sols {
		if t := lastDue(*sol.Steps.Schedule, now); !t.IsZero() && sol.Created.Before(t) {
			due = append(due, sol)
		}
	}
	if len(due) == 0 {
		return
	}
	ids := make([]string, len(due))
	for i, sol := range due {
		ids[i] = sol.ID
	}
	latest, err := s.store.LatestSolutionRuns(ctx, ids)
	if err != nil {
		s.log.ErrorContext(ctx, "solution: schedules", "error", err)
		return
	}
	started := false
	for _, sol := range due {
		if r, ok := latest[sol.ID]; ok && !r.Created.Before(lastDue(*sol.Steps.Schedule, now)) {
			continue
		}
		started = s.startScheduled(ctx, sol) || started
	}
	if started {
		s.KickSolutions()
	}
}

// runAfter starts the solutions of sol's team that run after it.
func (s *Service) runAfter(ctx context.Context, sol store.Solution) {
	sols, err := s.store.ListSolutions(ctx, sol.TeamID)
	if err != nil {
		s.log.ErrorContext(ctx, "solution: run after", "solution_id", sol.ID, "error", err)
		return
	}
	started := false
	for _, next := range sols {
		if next.Steps.Schedule != nil && next.Steps.Schedule.After == sol.ID && next.ID != sol.ID {
			started = s.startScheduled(ctx, next) || started
		}
	}
	if started {
		s.KickSolutions()
	}
}

func (s *Service) startScheduled(ctx context.Context, sol store.Solution) bool {
	_, err := s.store.StartSolutionRun(ctx, sol.ID, nil, byTheClock)
	if errors.Is(err, store.ErrSolutionRunning) || errors.Is(err, store.ErrTooManyRuns) || errors.Is(err, store.ErrNotFound) {
		return false // one is waiting already, or it's gone
	}
	if err != nil {
		s.log.ErrorContext(ctx, "solution: scheduled run", "solution_id", sol.ID, "error", err)
		return false
	}
	return true
}
