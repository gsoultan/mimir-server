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
	"encoding/json"
	"errors"
	"math"
	"slices"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/store"
)

// forecastProof is how a forecast did, kept as its proof: the check of
// its current models on weeks they never learned from, and each
// teaching's scores.
type forecastProof struct {
	ModelID   string          `json:"model_id,omitempty"` // the chance model Check is of
	Check     *forecast.Check `json:"check,omitempty"`
	Leans     []proofLean     `json:"leans,omitempty"`
	Problem   string          `json:"problem,omitempty"`
	Teachings []proofTeaching `json:"teachings,omitempty"`
	// PromoDrop is how far the ranking falls when the promo columns are
	// shuffled together; Promos says the chance model reads them.
	PromoDrop float64 `json:"promo_drop,omitempty"`
	Promos    bool    `json:"promos,omitempty"`
	// DaysOffDrop is the same for the days-off columns; DaysOff says the
	// chance model reads them.
	DaysOffDrop float64 `json:"days_off_drop,omitempty"`
	DaysOff     bool    `json:"days_off,omitempty"`
}

// proofLean is how much the forecast's ranking falls (in AUC) when one
// column's values are shuffled between customers.
type proofLean struct {
	Column string  `json:"column"`
	Drop   float64 `json:"drop"`
}

// proofTeaching is one teaching's scores on the weeks kept aside.
type proofTeaching struct {
	Time      time.Time `json:"time"`
	ModelID   string    `json:"model_id"`
	Chance    float64   `json:"chance"`
	Baseline  float64   `json:"baseline"`
	AmountMAE float64   `json:"amount_mae"`
	Examples  int64     `json:"examples"`
}

// maxTeachings is how many teachings a forecast's proof remembers.
const maxTeachings = 52

// maxLeanRows bounds the rows shuffled per column, so a check stays quick.
const maxLeanRows = 1500

func readProof(fc store.VisitForecast) forecastProof {
	var p forecastProof
	json.Unmarshal(fc.Proof, &p) // a bad one starts afresh
	return p
}

// noteTeaching adds the teaching that made the forecast's current models
// to its proof, once.
func (s *Service) noteTeaching(ctx context.Context, fc store.VisitForecast) {
	if fc.ChanceModelID == "" {
		return
	}
	p := readProof(fc)
	for _, t := range p.Teachings {
		if t.ModelID == fc.ChanceModelID {
			return
		}
	}
	c, a := s.forecastJobs(ctx, fc)
	t := proofTeaching{Time: c.Ended, ModelID: fc.ChanceModelID}
	if t.Time.IsZero() {
		t.Time = time.Now()
	}
	if r := c.Report; r != nil {
		t.Chance, t.Baseline = r.Accuracy, r.Baseline
	}
	if r := a.Report; r != nil {
		t.AmountMAE = r.MAE
	}
	var found forecastFindings
	json.Unmarshal(fc.Findings, &found)
	t.Examples = found.Examples
	p.Teachings = append(p.Teachings, t)
	if len(p.Teachings) > maxTeachings {
		p.Teachings = p.Teachings[len(p.Teachings)-maxTeachings:]
	}
	b, _ := json.Marshal(p)
	if err := s.store.SetVisitForecastProof(ctx, fc.ID, b); err != nil {
		s.log.WarnContext(ctx, "visit forecast: note teaching", "forecast_id", fc.ID, "error", err)
	}
}

func (s *Service) GetVisitForecastProof(ctx context.Context, req *connect.Request[mimirv1.GetVisitForecastProofRequest]) (*connect.Response[mimirv1.GetVisitForecastProofResponse], error) {
	fc, err := s.getVisitForecast(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	if fc.Single() {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(fc.Name+" is one model; its scores are on its training run."))
	}
	pf, why := s.planForecastOf(ctx, fc)
	if why != "" {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
	}
	if fc, err = s.store.GetVisitForecast(ctx, fc.ID); err != nil { // settled
		return nil, s.internal(ctx, err)
	}
	s.noteTeaching(ctx, fc)
	if fc, err = s.store.GetVisitForecast(ctx, fc.ID); err != nil {
		return nil, s.internal(ctx, err)
	}
	p := readProof(fc)
	if p.ModelID != fc.ChanceModelID || (p.Check == nil && p.Problem == "") || req.Msg.GetAgain() {
		p.ModelID, p.Check, p.Leans, p.Problem = fc.ChanceModelID, nil, nil, ""
		p.DaysOff, p.DaysOffDrop = false, 0
		if err := s.prove(ctx, fc, pf, &p); err != nil {
			return nil, err
		}
		b, _ := json.Marshal(p)
		if err := s.store.SetVisitForecastProof(ctx, fc.ID, b); err != nil {
			return nil, s.internal(ctx, err)
		}
	}
	return connect.NewResponse(&mimirv1.GetVisitForecastProofResponse{Proof: proofProto(p)}), nil
}

// prove checks the forecast's models on the latest weeks they never
// learned from, filling in p.Check and p.Leans, or p.Problem for people.
func (s *Service) prove(ctx context.Context, fc store.VisitForecast, pf *planForecast, p *forecastProof) error {
	var found forecastFindings
	json.Unmarshal(fc.Findings, &found)
	rows, err := pf.history.Backtest(forecast.Day(time.Now()), found.OrderDelay)
	if err != nil {
		p.Problem = capital(err.Error()) + "."
		return nil
	}
	cm, err := newPlanModel(pf.chance)
	if err != nil {
		return err
	}
	am, err := newPlanModel(pf.amount)
	if err != nil {
		return err
	}
	ask := func(fields []map[string]string) ([]float64, error) {
		cs := make([]customer, len(fields))
		for i := range cs {
			cs[i].fields = fields[i]
		}
		if err := s.chances(ctx, cm, nil, cs, forecast.ProofWindow, nil); err != nil {
			return nil, err
		}
		chance := make([]float64, len(cs))
		for i, c := range cs {
			if !c.failed {
				chance[i] = c.Priority
			}
		}
		return chance, nil
	}
	fields := make([]map[string]string, len(rows))
	for i, r := range rows {
		fields[i] = r.F.Map()
		fields[i][forecast.ColSnapshot] = forecast.Date(r.Day)
	}
	chance, err := ask(fields)
	if err != nil {
		return s.internal(ctx, err)
	}
	cs := make([]customer, len(rows))
	for i := range cs {
		cs[i].fields = fields[i]
	}
	if err := s.amounts(ctx, am, nil, cs, forecast.ProofWindow, nil); err != nil {
		return s.internal(ctx, err)
	}
	amount := make([]float64, len(rows))
	for i, c := range cs {
		amount[i] = c.Value
		if amount[i] <= 0 {
			amount[i] = rows[i].F.AvgAmount
		}
	}
	check := forecast.Prove(rows, chance, amount)
	p.Check = &check

	// Which columns it leans on: shuffle one at a time, on a spread of
	// the rows, and see how far the ranking falls.
	some, someChance := rows, chance
	if len(rows) > maxLeanRows {
		step := float64(len(rows)) / maxLeanRows
		some, someChance = nil, nil
		for f := 0.0; int(f) < len(rows); f += step {
			some = append(some, rows[int(f)])
			someChance = append(someChance, chance[int(f)])
		}
	}
	base := forecast.AUC(some, someChance)
	var promoCols, offCols []int
	for k, col := range some[0].F.Columns() {
		if !reads(pf.chance, col) {
			continue
		}
		if slices.Contains(forecast.PromoColumns, col) {
			promoCols = append(promoCols, k)
		}
		if slices.Contains(forecast.DaysOffColumns, col) {
			offCols = append(offCols, k)
		}
		shuffled, err := ask(forecast.Shuffled(some, k))
		if err != nil {
			return s.internal(ctx, err)
		}
		p.Leans = append(p.Leans, proofLean{Column: col, Drop: math.Max(0, base-forecast.AUC(some, shuffled))})
	}
	// How much the promos help, together.
	if len(promoCols) > 0 {
		shuffled, err := ask(forecast.ShuffledSet(some, promoCols))
		if err != nil {
			return s.internal(ctx, err)
		}
		p.Promos, p.PromoDrop = true, math.Max(0, base-forecast.AUC(some, shuffled))
	}
	// And the days off.
	if len(offCols) > 0 {
		shuffled, err := ask(forecast.ShuffledSet(some, offCols))
		if err != nil {
			return s.internal(ctx, err)
		}
		p.DaysOff, p.DaysOffDrop = true, math.Max(0, base-forecast.AUC(some, shuffled))
	}
	return nil
}

func proofProto(p forecastProof) *mimirv1.VisitForecastProof {
	out := &mimirv1.VisitForecastProof{Problem: p.Problem, WindowDays: forecast.ProofWindow}
	if c := p.Check; c != nil {
		out.From, out.To, out.Rows, out.Ordered, out.Sales, out.Rate, out.Auc = c.From, c.To, int32(c.Rows), int32(c.Ordered), c.Sales, c.Rate, c.AUC
		for _, g := range c.Gain {
			out.Gain = append(out.Gain, &mimirv1.ProofGain{Share: g.Share, Orders: g.Orders, Sales: g.Sales, Overdue: g.Overdue, OverdueSales: g.OverdueSales})
		}
		for _, b := range c.Calibration {
			out.Calibration = append(out.Calibration, &mimirv1.ProofBin{From: b.From, To: b.To, Customers: int32(b.Customers), Given: b.Given, Ordered: b.Ordered})
		}
		for _, z := range c.Sizes {
			out.Sizes = append(out.Sizes, &mimirv1.ProofSize{Name: z.Name, Orders: int32(z.Orders), Real: z.Real, Off: z.Off})
		}
		for _, pt := range c.Points {
			out.Points = append(out.Points, &mimirv1.ProofPoint{Guess: pt[0], Real: pt[1]})
		}
	}
	for _, l := range p.Leans {
		out.Leans = append(out.Leans, &mimirv1.ProofLean{Column: l.Column, Drop: l.Drop})
	}
	out.Teachings = teachingsProto(p.Teachings)
	out.PromoDrop, out.Promos = p.PromoDrop, p.Promos
	out.DaysOffDrop, out.DaysOff = p.DaysOffDrop, p.DaysOff
	return out
}

func teachingsProto(ts []proofTeaching) []*mimirv1.VisitForecastTeaching {
	var out []*mimirv1.VisitForecastTeaching
	for _, t := range ts {
		out = append(out, &mimirv1.VisitForecastTeaching{Time: timestamppb.New(t.Time), ChanceScore: t.Chance, ChanceBaseline: t.Baseline, AmountMae: t.AmountMAE, Examples: t.Examples})
	}
	return out
}
