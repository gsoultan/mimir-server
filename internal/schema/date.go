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

// Package schema turns the columns of a table, and photos, into the
// numbers a model reads.
//
// A table's columns are found once, from the examples a model learns
// from: which hold numbers, which pick from a few values, which hold free
// text. The resulting []Column is saved with the model, so a question
// asked later is turned into numbers exactly the same way.
package schema

import (
	"strings"
	"sync/atomic"
	"time"

	"github.com/gsoultan/mimir-server/internal/plain"
)

// DateWidth is how many numbers a date column becomes: when, as a year
// with its fraction, and the month, weekday and day of the month, so a
// model sees both the trend and the season.
const DateWidth = 4

// DateLayouts are the ways a date or time cell may be written.
var DateLayouts = []string{
	time.RFC3339, "2006-01-02T15:04:05", "2006-01-02T15:04", "2006-01-02 15:04:05", "2006-01-02 15:04",
	"2006-01-02", "2006/01/02", "2006-01", "2006/01", "02.01.2006", "Jan 2006", "January 2006", "2 Jan 2006",
}

// ParseDate reads a date or time cell, in any of the ways a table may
// write one. Of 05/12/2026 it reads the day first. A number, such as
// 20261231, isn't one here: only its column can tell (see package tidy).
func ParseDate(v string) (time.Time, bool) {
	if t, ok := parseLayouts(v); ok {
		return t, true
	}
	if !strings.ContainsAny(v, "/-. ") {
		return time.Time{}, false
	}
	out, _, ok := plain.Date(v, plain.Usual)
	if !ok {
		return time.Time{}, false
	}
	return parseLayouts(out)
}

// IsPlainDate reports whether v is a date written year first, as every
// part of mimir reads one.
func IsPlainDate(v string) bool {
	if len(v) < 7 || v[4] != '-' {
		return false
	}
	_, ok := parseLayouts(v)
	return ok
}

func parseLayouts(v string) (time.Time, bool) {
	v = strings.TrimSpace(v)
	// Every layout starts with a digit or a month's name; anything else
	// is not a date, and is turned away before trying them all.
	if len(v) < 6 {
		return time.Time{}, false
	}
	if c := v[0] | 0x20; !(v[0] >= '0' && v[0] <= '9' || c >= 'a' && c <= 'z') {
		return time.Time{}, false
	}
	// A column writes its dates one way, so the way that read the last
	// one is tried first: a failed try costs an error to make.
	at := int(lastLayout.Load())
	if t, err := time.Parse(DateLayouts[at], v); err == nil {
		return t, true
	}
	for i, l := range DateLayouts {
		if i == at {
			continue
		}
		if t, err := time.Parse(l, v); err == nil {
			lastLayout.Store(int32(i))
			return t, true
		}
	}
	return time.Time{}, false
}

// lastLayout is the place in DateLayouts of the layout that last read a
// date.
var lastLayout atomic.Int32

// yearOf is t as a year with its fraction: the middle of 2024 is 2024.5.
func yearOf(t time.Time) float64 {
	start := time.Date(t.Year(), 1, 1, 0, 0, 0, 0, t.Location())
	end := start.AddDate(1, 0, 0)
	return float64(t.Year()) + float64(t.Sub(start))/float64(end.Sub(start))
}

// encodeDate appends a date cell's numbers. A cell that holds no date
// reads as the column's middle, Fill, with no month, weekday or day.
func encodeDate(dst []float32, c Column, v string) []float32 {
	t, ok := ParseDate(v)
	if !ok {
		return append(dst, float32(c.Fill), 0, 0, 0)
	}
	return append(dst, float32(yearOf(t)), float32(t.Month()), float32(t.Weekday()), float32(t.Day()))
}
