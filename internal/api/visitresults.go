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
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"math"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/store"
)

// storyDays is how far back a customer's story goes.
const storyDays = 365

// maxMissed is how many missed customers a salesperson's results name.
const maxMissed = 10

func (s *Service) GetForecastCustomer(ctx context.Context, req *connect.Request[mimirv1.GetForecastCustomerRequest]) (*connect.Response[mimirv1.GetForecastCustomerResponse], error) {
	id := strings.TrimSpace(req.Msg.GetCustomerId())
	if id == "" {
		return nil, invalid("Say which customer.")
	}
	fc, err := s.getVisitForecast(ctx, req.Msg.GetForecastId())
	if err != nil {
		return nil, err
	}
	h, why := s.forecastHistory(ctx, fc)
	if why != "" {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
	}
	today := min(h.Last+1, forecast.Day(time.Now()))
	from := today - storyDays
	out := &mimirv1.ForecastCustomer{Id: id, From: forecast.Date(from), To: forecast.Date(today - 1)}
	if c := h.Customers[id]; c != nil {
		out.Found, out.Kind = true, c.Kind
		for _, o := range c.Orders {
			if o.Day >= from && o.Day < today {
				so := &mimirv1.StoryOrder{Date: forecast.Date(o.Day), Amount: o.Amount}
				if len(o.Promos) > 0 {
					so.Promo = o.Promos[0]
				}
				out.Orders = append(out.Orders, so)
			}
		}
		for _, v := range c.Visits {
			if v.Day >= from && v.Day < today {
				out.Visits = append(out.Visits, &mimirv1.StoryVisit{Date: forecast.Date(v.Day), Ordered: v.Ordered, Known: v.Known})
			}
		}
	}
	o := h.Outlook(id, today, forecast.MaxWindow)
	out.Reason, out.ReasonParts = forecast.Word(req.Msg.GetLanguage(), o.Parts), reasonPartsProto(o.Parts)
	out.TrendPct, out.AvgAmount = math.Round(o.Trend), math.Round(o.AvgAmount)
	if o.Gap > 0 && o.Gap < storyDays && o.SinceOrder < storyDays {
		out.UsualGapDays = math.Round(o.Gap*10) / 10
		out.NextDue = forecast.Date(today + int(math.Round(o.Gap-o.SinceOrder)))
	}
	return connect.NewResponse(&mimirv1.GetForecastCustomerResponse{Customer: out}), nil
}

func (s *Service) GetVisitPlanResults(ctx context.Context, req *connect.Request[mimirv1.GetVisitPlanResultsRequest]) (*connect.Response[mimirv1.GetVisitPlanResultsResponse], error) {
	plan, err := s.getVisitPlan(ctx, req.Msg.GetPlanId())
	if err != nil {
		return nil, err
	}
	res := &mimirv1.VisitPlanResults{}
	say := func(why string) (*connect.Response[mimirv1.GetVisitPlanResultsResponse], error) {
		res.Problem = why
		return connect.NewResponse(&mimirv1.GetVisitPlanResultsResponse{Results: res}), nil
	}
	if plan.Settings.ForecastID == "" {
		return say("Results need a plan made with a sales forecast: the forecast's orders show who ordered after the visits.")
	}
	if plan.Runs == 0 {
		return say("The plan isn't made yet.")
	}
	fc, err := s.getVisitForecast(ctx, plan.Settings.ForecastID)
	if err != nil {
		return say("The plan's sales forecast was deleted, so its orders can't be read.")
	}
	h, why := s.forecastHistory(ctx, fc)
	if why != "" {
		return say(why)
	}
	var found forecastFindings
	json.Unmarshal(fc.Findings, &found)
	people, err := s.planPeople(ctx, plan.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	return connect.NewResponse(&mimirv1.GetVisitPlanResultsResponse{Results: planResults(h, people, found.OrderDelay, forecast.Day(time.Now()), fc.Upload())}), nil
}

func (s *Service) planPeople(ctx context.Context, planID string) ([]store.SalespersonPlan, error) {
	var people []store.SalespersonPlan
	err := s.store.AllPlanSalespeople(ctx, planID, func(sp store.SalespersonPlan) error {
		people = append(people, sp)
		return nil
	})
	return people, err
}

// planResults compares the planned visits on days whose orders are in
// with the orders in h. A visit counts as ordered when the customer
// ordered that day or within delay days after (at least one).
func planResults(h *forecast.History, people []store.SalespersonPlan, delay, today int, upload bool) *mimirv1.VisitPlanResults {
	res := &mimirv1.VisitPlanResults{}
	after := max(delay, 1)
	res.OrderDays = int32(after)
	first, last := math.MaxInt, math.MinInt
	for _, sp := range people {
		for _, d := range sp.Detail.Days {
			if t, err := time.Parse(time.DateOnly, d.Date); err == nil {
				day := forecast.Day(t)
				first, last = min(first, day), max(last, day)
			}
		}
	}
	if first == math.MaxInt {
		res.Problem = "The plan has no days of visits."
		return res
	}
	// Days count once their orders could be in: the order window after a
	// visit has passed, and the forecast's orders reach that far.
	through := min(last, today-1-after, h.Last-after)
	if through < first {
		switch {
		case first >= today:
			res.Problem = "The plan's days haven't come yet. Results show once its first days have passed and their orders are in."
		case upload:
			res.Problem = "The forecast's orders end before the plan's days. Upload newer orders to the forecast to see how the plan went."
		default:
			res.Problem = "The orders of the plan's first days aren't in yet. Look again in a day or two."
		}
		return res
	}
	res.From, res.Through, res.Days = forecast.Date(first), forecast.Date(through), int32(through-first+1)

	firstOrder := func(id string, from, to int) (int, float64, bool) {
		c := h.Customers[id]
		if c == nil {
			return 0, 0, false
		}
		day, amount, ok := 0, 0.0, false
		for _, o := range c.Orders {
			if o.Day >= from && o.Day <= to {
				if !ok {
					day, ok = o.Day, true
				}
				amount += o.Amount
			}
		}
		return day, amount, ok
	}

	planned, visited := map[string]bool{}, map[string]bool{}
	for _, sp := range people {
		for _, d := range sp.Detail.Days {
			t, err := time.Parse(time.DateOnly, d.Date)
			for _, v := range d.Visits {
				planned[v.CustomerID] = true
				if err == nil && forecast.Day(t) <= through {
					visited[v.CustomerID] = true
				}
			}
		}
	}
	for _, sp := range people {
		r := &mimirv1.ResultSalesperson{Id: sp.SalespersonID, Name: sp.Name}
		for _, d := range sp.Detail.Days {
			t, err := time.Parse(time.DateOnly, d.Date)
			if err != nil || forecast.Day(t) > through {
				continue
			}
			day := forecast.Day(t)
			for _, v := range d.Visits {
				r.Planned++
				r.Expected += min(max(v.Priority, 0), 1)
				if _, amount, ok := firstOrder(v.CustomerID, day, day+after); ok {
					r.Ordered++
					r.Sales += amount
				}
			}
		}
		for _, c := range sp.Detail.Left {
			if planned[c.CustomerID] {
				continue
			}
			if day, amount, ok := firstOrder(c.CustomerID, first, through+after); ok {
				r.Missed = append(r.Missed, &mimirv1.ResultCustomer{Id: c.CustomerID, Name: c.Name, Date: forecast.Date(day), Amount: amount, Chance: c.Priority})
			}
		}
		slices.SortFunc(r.Missed, func(a, b *mimirv1.ResultCustomer) int { return cmp.Compare(b.Amount, a.Amount) })
		if len(r.Missed) > maxMissed {
			r.Missed = r.Missed[:maxMissed]
		}
		r.Sales, r.Expected = math.Round(r.Sales), math.Round(r.Expected*10)/10
		res.Planned += r.Planned
		res.Ordered += r.Ordered
		res.Sales += r.Sales
		res.Expected += r.Expected
		res.Salespeople = append(res.Salespeople, r)
	}
	res.Expected = math.Round(res.Expected*10) / 10
	for id := range visited {
		res.Visited++
		if _, _, ok := firstOrder(id, first, through+after); ok {
			res.VisitedOrdered++
		}
	}
	for id := range h.Customers {
		if planned[id] {
			continue
		}
		res.Others++
		if _, _, ok := firstOrder(id, first, through+after); ok {
			res.OthersOrdered++
		}
	}
	slices.SortFunc(res.Salespeople, func(a, b *mimirv1.ResultSalesperson) int {
		return cmp.Or(cmp.Compare(b.Planned, a.Planned), cmp.Compare(a.Name, b.Name))
	})
	return res
}
