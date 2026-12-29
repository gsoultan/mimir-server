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

package history

import (
	"fmt"
	"time"
)

// The calendar periods a question can answer for, instead of a number of
// days: a day, a week from Monday to Sunday, a month, a quarter (January
// to March and so on), a half year (January to June, July to December)
// or a year.
const (
	Day      = "day"
	Week     = "week"
	Month    = "month"
	Quarter  = "quarter"
	Semester = "semester"
	Year     = "year"
)

// Periods are the calendar periods, shortest first.
var Periods = []string{Day, Week, Month, Quarter, Semester, Year}

// longest is the most days a period can have.
var longest = map[string]int{Day: 1, Week: 7, Month: 31, Quarter: 92, Semester: 184, Year: 366}

// dayTime is day d (days since 1970-01-01) at midnight UTC.
func dayTime(d int) time.Time { return time.Unix(int64(d)*86400, 0).UTC() }

// dayOf is the day number of t's date, whatever its time zone.
func dayOf(t time.Time) int {
	y, m, d := t.Date()
	return int(time.Date(y, m, d, 0, 0, 0, 0, time.UTC).Unix() / 86400)
}

// PeriodStart is the first day of the period p that holds day d; d
// itself when p isn't a period.
func PeriodStart(p string, d int) int {
	t := dayTime(d)
	y, m := t.Year(), t.Month()
	switch p {
	case Week:
		return d - (int(t.Weekday())+6)%7 // back to Monday
	case Month:
		return dayOf(time.Date(y, m, 1, 0, 0, 0, 0, time.UTC))
	case Quarter:
		return dayOf(time.Date(y, (m-1)/3*3+1, 1, 0, 0, 0, 0, time.UTC))
	case Semester:
		return dayOf(time.Date(y, (m-1)/6*6+1, 1, 0, 0, 0, 0, time.UTC))
	case Year:
		return dayOf(time.Date(y, 1, 1, 0, 0, 0, 0, time.UTC))
	}
	return d
}

// PeriodNext is the first day of the period after the one of p that
// holds day d.
func PeriodNext(p string, d int) int {
	t := dayTime(PeriodStart(p, d))
	switch p {
	case Week:
		return PeriodStart(p, d) + 7
	case Month:
		return dayOf(t.AddDate(0, 1, 0))
	case Quarter:
		return dayOf(t.AddDate(0, 3, 0))
	case Semester:
		return dayOf(t.AddDate(0, 6, 0))
	case Year:
		return dayOf(t.AddDate(1, 0, 0))
	}
	return d + 1
}

// Window is the days a question answers for as of day: from (the first)
// up to to (not included). With a period, it is Count whole periods
// after Skip more, from the next one on; or, when the question asks for
// the rest, what is left of the period day is in and Count-1 more.
// Without one, it is the Ahead days from day.
func (q Question) Window(day int) (from, to int) {
	if q.Period == "" {
		return day, day + q.Ahead
	}
	n := max(q.Count, 1)
	if q.Rest {
		from, to = day, PeriodNext(q.Period, day)
		n--
	} else {
		from = PeriodNext(q.Period, day)
		for range q.Skip {
			from = PeriodNext(q.Period, from)
		}
		to = from
	}
	for range n {
		to = PeriodNext(q.Period, to)
	}
	return from, to
}

// reach is the most days from a date to the end of its answer.
func (q Question) reach() int {
	if q.Period == "" {
		return q.Ahead
	}
	n := max(q.Count, 1) + q.Skip
	if !q.Rest {
		n++
	}
	return n * longest[q.Period]
}

// span names a calendar question's window: "next_month",
// "next_3_months", "month_after_next_2", "rest_of_month",
// "rest_of_month_and_2_more".
func (q Question) span() string {
	n, p := max(q.Count, 1), q.Period
	switch {
	case q.Rest && n == 1:
		return "rest_of_" + p
	case q.Rest:
		return fmt.Sprintf("rest_of_%s_and_%d_more", p, n-1)
	}
	s := "next_" + p
	if n > 1 {
		s = fmt.Sprintf("next_%d_%ss", n, p)
	}
	if q.Skip > 0 {
		s += fmt.Sprintf("_after_%d", q.Skip)
	}
	return s
}

// periodColumns are the clues a calendar question adds: how many days
// until the period starts and how long it is, or how many days of it are
// left.
func (q Question) periodColumns() []string {
	switch {
	case q.Period == "":
		return nil
	case q.Rest:
		return []string{q.span() + "_days_left"}
	}
	return []string{"days_until_" + q.span(), q.span() + "_days"}
}

// periodClues are the values of periodColumns as of day.
func (q Question) periodClues(day int) []float64 {
	from, to := q.Window(day)
	switch {
	case q.Period == "":
		return nil
	case q.Rest:
		return []float64{float64(to - from)}
	}
	return []float64{float64(from - day), float64(to - from)}
}
