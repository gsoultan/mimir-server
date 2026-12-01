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

package forecast

import (
	"fmt"
	"math"
	"strings"
)

type trend int

const (
	statusSteady trend = iota
	statusGrowing
	statusDropping
	statusStopped
	statusNew // no orders yet
)

// status says how a customer's orders are moving. Stopped is a customer
// who ordered at least three times in the last half year and is now past
// twice their usual gap and a month; dropping is 30% or more down on the
// 90 days before; growing 30% or more up.
func status(f Features) trend {
	switch {
	case f.SinceOrder >= never:
		return statusNew
	case f.Orders180 >= 3 && f.Gap < never && f.SinceOrder > 2*f.Gap && f.SinceOrder > 30:
		return statusStopped
	case f.Before90 > 0 && f.Trend <= -30:
		return statusDropping
	case f.Before90 > 0 && f.Trend >= 30:
		return statusGrowing
	}
	return statusSteady
}

// Outlook is one customer as a plan sees them today.
type Outlook struct {
	Features
	// Boost multiplies the customer's worth: BoostStopped or
	// BoostDropping, else 1.
	Boost float64
	// LikelyDay is the day of the plan, from 1, their next order is due
	// by their usual gap; 0 when it isn't known or falls after the window.
	LikelyDay int
	// Reason says in a few words why they are worth a visit.
	Reason string
	// Trend is the percent change used in the reason; 0 when unknown.
	Trend float64
}

// Outlook describes customer id on day today for a window of days. A
// customer with no history gets an outlook of no orders.
func (h *History) Outlook(id string, today, days int) Outlook {
	c := h.Customers[id]
	if c == nil {
		c = &Customer{ID: id}
	}
	f := c.At(today)
	o := Outlook{Features: f, Boost: 1, Trend: f.Trend}
	st := status(f)
	switch st {
	case statusStopped:
		o.Boost = BoostStopped
	case statusDropping:
		o.Boost = BoostDropping
	}
	if f.Gap < never {
		due := int(math.Round(f.Gap - f.SinceOrder))
		switch {
		case due < 0:
			o.LikelyDay = 1 // overdue
		case due < days:
			o.LikelyDay = due + 1
		}
	}
	o.Reason = reason(f, st, o.LikelyDay)
	return o
}

// reason is up to two short sentences on why to visit.
func reason(f Features, st trend, likelyDay int) string {
	var parts []string
	switch st {
	case statusNew:
		return "No orders yet."
	case statusStopped:
		parts = append(parts, fmt.Sprintf("Stopped ordering: last order %d days ago, usually every %s days.", int(f.SinceOrder), days(f.Gap)))
	case statusDropping:
		parts = append(parts, fmt.Sprintf("Orders down %d%% on the 3 months before.", int(math.Round(-f.Trend))))
	case statusGrowing:
		parts = append(parts, fmt.Sprintf("Orders up %d%% on the 3 months before.", int(math.Round(f.Trend))))
	}
	if season(f) {
		parts = append(parts, fmt.Sprintf("Season: last year they ordered %d times in these weeks.", int(f.LastYear)))
	}
	if st != statusStopped && f.Gap < never {
		switch {
		case f.Due >= 1:
			parts = append(parts, fmt.Sprintf("Due: orders every %s days, last %d days ago.", days(f.Gap), int(f.SinceOrder)))
		case likelyDay > 0:
			parts = append(parts, fmt.Sprintf("Next order likely on day %d: orders every %s days.", likelyDay, days(f.Gap)))
		default:
			parts = append(parts, fmt.Sprintf("Orders every %s days, last %d days ago.", days(f.Gap), int(f.SinceOrder)))
		}
	}
	if f.VisitNoOrder >= 3 {
		parts = append(parts, fmt.Sprintf("%d visits without an order lately.", int(f.VisitNoOrder)))
	}
	if len(parts) == 0 {
		parts = append(parts, fmt.Sprintf("Last order %d days ago.", int(f.SinceOrder)))
	}
	return strings.Join(parts[:min(2, len(parts))], " ")
}

// season says whether the coming four weeks were busy for a customer a
// year ago: at least two orders, and half again their usual four weeks.
func season(f Features) bool {
	return f.LastYear >= 2 && f.LastYear >= 1.5*f.Orders365*28/365
}

func days(v float64) string {
	if v < 10 {
		return fmt.Sprintf("%.1f", v)
	}
	return fmt.Sprintf("%.0f", v)
}
