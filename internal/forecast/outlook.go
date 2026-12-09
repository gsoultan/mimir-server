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
	"strconv"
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
	// Parts say in a few words why they are worth a visit, to be worded
	// in any language; Reason is them in English.
	Parts  []ReasonPart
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
	f := h.describe(c, today, max(days, 1), c.AtWith(today, h.Look))
	o := Outlook{Features: f, Boost: 1, Trend: f.Trend}
	st := status(f)
	switch st {
	case statusStopped:
		o.Boost = BoostStopped
	case statusDropping:
		if !afterPromo(f) {
			o.Boost = BoostDropping
		}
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
	o.Parts = reasonParts(f, st, o.LikelyDay, today)
	o.Reason = Word(English, o.Parts)
	return o
}

// afterPromo says whether a drop is only a promo ending: most of the 90
// days before were promo orders, and without them the drop is under 30%.
func afterPromo(f Features) bool {
	if f.PromoShareBefore < 0.5 || f.Before90 <= 0 {
		return false
	}
	usual := f.Before90 * (1 - f.PromoShareBefore)
	now := f.Total90 * (1 - f.PromoShare90)
	return usual <= 0 || (now-usual)/usual > -0.3
}

func itoa(v float64) string { return strconv.Itoa(int(math.Round(v))) }

// reasonParts is up to two short sentences on why to visit.
func reasonParts(f Features, st trend, likelyDay, today int) []ReasonPart {
	var parts []ReasonPart
	// A promo coming that they usually join comes first: it is what to
	// talk about.
	if f.NextPromo != "" && f.PromosOpen > 0 && f.Joined >= 0.5 {
		joined, open := strconv.Itoa(f.PromosJoined), strconv.Itoa(f.PromosOpen)
		if in := f.NextPromoDay - today; in > 0 {
			parts = append(parts, Part("promo_soon", "promo", f.NextPromo, "days", strconv.Itoa(in), "n", strconv.Itoa(in), "joined", joined, "open", open))
		} else {
			parts = append(parts, Part("promo_now", "promo", f.NextPromo, "joined", joined, "open", open))
		}
	}
	switch st {
	case statusNew:
		return append(parts, Part("new"))
	case statusStopped:
		parts = append(parts, Part("stopped", "since", itoa(f.SinceOrder), "gap", days(f.Gap)))
	case statusDropping:
		if afterPromo(f) {
			parts = append(parts, Part("after_promo", "pct", itoa(-f.Trend), "promo", f.PromoBefore))
		} else {
			parts = append(parts, Part("dropping", "pct", itoa(-f.Trend)))
		}
	case statusGrowing:
		if f.PromoShare90 >= 0.5 && f.Promo90 != "" {
			parts = append(parts, Part("growing_promo", "pct", itoa(f.Trend), "promo", f.Promo90))
		} else {
			parts = append(parts, Part("growing", "pct", itoa(f.Trend)))
		}
	}
	if season(f) {
		parts = append(parts, Part("season", "n", itoa(f.LastYear)))
	}
	if st != statusStopped && f.Gap < never {
		since := itoa(f.SinceOrder)
		switch {
		case f.Due >= 1:
			parts = append(parts, Part("due", "gap", days(f.Gap), "since", since, "n", since))
		case likelyDay > 0:
			parts = append(parts, Part("likely_day", "day", strconv.Itoa(likelyDay), "gap", days(f.Gap)))
		default:
			parts = append(parts, Part("every", "gap", days(f.Gap), "since", since, "n", since))
		}
	}
	if f.VisitNoOrder >= 3 {
		parts = append(parts, Part("no_order_visits", "n", itoa(f.VisitNoOrder)))
	}
	if len(parts) == 0 {
		since := itoa(f.SinceOrder)
		parts = append(parts, Part("last_order", "since", since, "n", since))
	}
	return parts[:min(2, len(parts))]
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
