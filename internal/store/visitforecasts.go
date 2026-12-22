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

import (
	"context"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"time"

	"github.com/gsoultan/storm/v2/runtime"

	"github.com/gsoultan/mimir-server/internal/store/db/visitforecast"
)

// VisitForecast learns from a team's orders and visits who will likely
// order in the coming days, and how much, for visit plans to rank by.
// Orders and visits are uploads, kept as files, or queries on a database
// (Driver, DSN, OrdersQuery and VisitsQuery). DSN is a secret and never
// leaves the server.
type VisitForecast struct {
	ID     string
	Name   string
	Driver string
	DSN    string
	// ConnectionID is the saved connection Driver and DSN came from;
	// "" when they were typed in.
	ConnectionID string
	OrdersQuery  string
	VisitsQuery  string
	// PromosQuery reads the promo list from the database; an uploaded
	// one is a file (VisitForecastPromosPath).
	PromosQuery string
	// DaysOffQuery reads the days-off list from the database; an
	// uploaded one is a file (VisitForecastDaysOffPath).
	DaysOffQuery string
	// Findings are what the history showed, as JSON.
	Findings []byte
	// ChanceJobID and AmountJobID are the last teaching's runs;
	// ChanceModelID and AmountModelID the models plans use, changed only
	// once both runs of a teaching succeed.
	ChanceJobID, AmountJobID     string
	ChanceModelID, AmountModelID string
	Error                        string
	CreatedBy                    string
	Created                      time.Time
	TaughtAt                     time.Time
	Teaches                      int64
	RepeatSeconds                int64
	NextRun                      time.Time
	TeamID                       string
	// HistoryMonths keeps teaching to the last that many months of
	// orders and visits; 0 uses them all.
	HistoryMonths int64
	// Proof is how it did on weeks it never learned from, and each
	// teaching's scores, as JSON.
	Proof []byte
	// Question is "" for an order forecast, which teaches both models,
	// or QuestionChance or QuestionAmount for one model taught from the
	// order history alone.
	Question string
	// RecentDays, LongerDays and AverageDays are how far back a model
	// from orders looks at each customer, and AheadDays the coming days a
	// solution asks it about; 0 is the default for each.
	RecentDays, LongerDays, AverageDays, AheadDays int64
	// Spec is set on a model from a history, as history.Spec JSON; its
	// uploaded logs are files (VisitForecastLogPath), and so is its
	// uploaded details table (VisitForecastDetailsPath).
	Spec []byte
}

// FromHistory reports whether f is a model from a history: one taught
// from any raw records as its Spec says.
func (f VisitForecast) FromHistory() bool { return len(f.Spec) > 2 }

// The one model an order history can teach on its own.
const (
	QuestionChance = "chance" // will they order within the window
	QuestionAmount = "amount" // how much, when they do
)

// Single reports whether f teaches one model, not an order forecast.
func (f VisitForecast) Single() bool { return f.Question != "" }

// Needs reports whether f teaches the chance model, and the amount one.
func (f VisitForecast) Needs() (chance, amount bool) {
	return f.Question != QuestionAmount, f.Question != QuestionChance
}

// Ready reports whether every model f teaches is made.
func (f VisitForecast) Ready() bool {
	c, a := f.Needs()
	return (!c || f.ChanceModelID != "") && (!a || f.AmountModelID != "")
}

// Upload reports whether the forecast's rows were uploaded, so they can't
// be fetched again.
func (f VisitForecast) Upload() bool { return f.Driver == "" }

func visitForecastContext(id string) string { return "visit_forecasts.dsn:" + id }

// VisitForecastDir is where forecasts' uploads live.
func (s *Store) VisitForecastDir() string { return filepath.Join(s.Dir(), "visit_forecasts") }

// VisitForecastOrdersPath and VisitForecastVisitsPath are where an
// uploaded forecast's orders and visits are kept.
func (s *Store) VisitForecastOrdersPath(id string) string {
	return filepath.Join(s.VisitForecastDir(), id+".orders.csv")
}

func (s *Store) VisitForecastVisitsPath(id string) string {
	return filepath.Join(s.VisitForecastDir(), id+".visits.csv")
}

// VisitForecastDaysOffPath is where a forecast's uploaded days-off list
// is kept.
func (s *Store) VisitForecastDaysOffPath(id string) string {
	return filepath.Join(s.VisitForecastDir(), id+".daysoff.csv")
}

// SetVisitForecastDaysOff keeps an uploaded days-off list for a forecast,
// in place of the one before.
func (s *Store) SetVisitForecastDaysOff(id string, daysOff []byte) error {
	if err := os.MkdirAll(s.VisitForecastDir(), 0o700); err != nil {
		return fmt.Errorf("store: visit forecast folder: %w", err)
	}
	if err := writeFileAtomic(s.VisitForecastDaysOffPath(id), daysOff); err != nil {
		return fmt.Errorf("store: write visit forecast days off: %w", err)
	}
	return nil
}

// VisitForecastPromosPath is where a forecast's uploaded promo list is
// kept.
func (s *Store) VisitForecastPromosPath(id string) string {
	return filepath.Join(s.VisitForecastDir(), id+".promos.csv")
}

// VisitForecastLogPath is where a model from a history keeps its i-th
// uploaded log.
func (s *Store) VisitForecastLogPath(id string, i int) string {
	return filepath.Join(s.VisitForecastDir(), fmt.Sprintf("%s.log-%d.csv", id, i))
}

// VisitForecastDetailsPath is where a model from a history keeps its
// uploaded details table.
func (s *Store) VisitForecastDetailsPath(id string) string {
	return filepath.Join(s.VisitForecastDir(), id+".details.csv")
}

// maxLogFiles bounds the logs a model from a history keeps.
const maxLogFiles = 3

// SetVisitForecastLogs keeps a model from a history's uploaded logs and
// details table, each when given (nil keeps the one before).
func (s *Store) SetVisitForecastLogs(id string, logs [][]byte, details []byte) error {
	if len(logs) > maxLogFiles {
		return fmt.Errorf("store: %d logs, at most %d", len(logs), maxLogFiles)
	}
	if err := os.MkdirAll(s.VisitForecastDir(), 0o700); err != nil {
		return fmt.Errorf("store: visit forecast folder: %w", err)
	}
	for i, b := range logs {
		if b == nil {
			continue
		}
		if err := writeFileAtomic(s.VisitForecastLogPath(id, i), b); err != nil {
			return fmt.Errorf("store: write history log: %w", err)
		}
	}
	if details != nil {
		if err := writeFileAtomic(s.VisitForecastDetailsPath(id), details); err != nil {
			return fmt.Errorf("store: write history details: %w", err)
		}
	}
	return nil
}

func (s *Store) fromVisitForecast(r visitforecast.Row) (VisitForecast, error) {
	dsn, err := s.openSecret(r.Dsn, visitForecastContext(r.ID))
	if err != nil {
		return VisitForecast{}, err
	}
	return VisitForecast{
		ID: r.ID, Name: r.Name, Driver: r.Driver, DSN: dsn, ConnectionID: r.ConnectionID, OrdersQuery: r.OrdersQuery, VisitsQuery: r.VisitsQuery, PromosQuery: r.PromosQuery, DaysOffQuery: r.DaysOffQuery,
		Findings: r.Findings, ChanceJobID: r.ChanceJobID, AmountJobID: r.AmountJobID,
		ChanceModelID: r.ChanceModelID, AmountModelID: r.AmountModelID, Error: r.Error, CreatedBy: r.CreatedBy,
		Created: r.CreateTime.UTC(), TaughtAt: timeOf(r.TaughtAt), Teaches: r.Teaches,
		RepeatSeconds: r.RepeatSeconds, NextRun: timeOf(r.NextRun), TeamID: r.TeamID.V,
		HistoryMonths: r.HistoryMonths, Proof: r.Proof, Question: r.Question,
		RecentDays: r.RecentDays, LongerDays: r.LongerDays, AverageDays: r.AverageDays, AheadDays: r.AheadDays, Spec: r.Spec,
	}, nil
}

// CreateVisitForecast saves a forecast, filling in ID and Created.
// orders, visits and promos, when set, are uploads kept as files.
func (s *Store) CreateVisitForecast(ctx context.Context, f VisitForecast, orders, visits, promos []byte) (VisitForecast, error) {
	id, err := newID()
	if err != nil {
		return VisitForecast{}, err
	}
	f.ID, f.Created = id, now()
	if f.TeamID == "" {
		f.TeamID = DefaultTeam
	}
	if len(f.Findings) == 0 {
		f.Findings = []byte("{}")
	}
	if len(f.Spec) == 0 {
		f.Spec = []byte("{}")
	}
	if err := os.MkdirAll(s.VisitForecastDir(), 0o700); err != nil {
		return VisitForecast{}, fmt.Errorf("store: visit forecast folder: %w", err)
	}
	for path, b := range map[string][]byte{s.VisitForecastOrdersPath(id): orders, s.VisitForecastVisitsPath(id): visits, s.VisitForecastPromosPath(id): promos} {
		if b == nil {
			continue
		}
		if err := writeFileAtomic(path, b); err != nil {
			s.removeVisitForecastFiles(id)
			return VisitForecast{}, fmt.Errorf("store: write visit forecast rows: %w", err)
		}
	}
	dsn, err := s.box.Seal(f.DSN, visitForecastContext(id))
	if err != nil {
		s.removeVisitForecastFiles(id)
		return VisitForecast{}, err
	}
	n := visitforecast.Create()
	n.SetID(id)
	n.SetCreateTime(f.Created)
	n.SetName(f.Name)
	n.SetTeamID(f.TeamID)
	n.SetDriver(f.Driver)
	n.SetDsn(dsn)
	n.SetConnectionID(f.ConnectionID)
	n.SetOrdersQuery(f.OrdersQuery)
	n.SetVisitsQuery(f.VisitsQuery)
	n.SetPromosQuery(f.PromosQuery)
	n.SetDaysOffQuery(f.DaysOffQuery)
	n.SetFindings(f.Findings)
	n.SetCreatedBy(f.CreatedBy)
	n.SetRepeatSeconds(f.RepeatSeconds)
	n.SetHistoryMonths(f.HistoryMonths)
	n.SetQuestion(f.Question)
	n.SetRecentDays(f.RecentDays)
	n.SetLongerDays(f.LongerDays)
	n.SetAverageDays(f.AverageDays)
	n.SetAheadDays(f.AheadDays)
	n.SetSpec(f.Spec)
	if f.RepeatSeconds > 0 {
		f.NextRun = f.Created.Add(time.Duration(f.RepeatSeconds) * time.Second)
		n.SetNextRun(f.NextRun)
	}
	if _, err := n.Insert(ctx, s.ex); err != nil {
		s.removeVisitForecastFiles(id)
		return VisitForecast{}, fmt.Errorf("store: insert visit forecast: %w", err)
	}
	return f, nil
}

// GetVisitForecast returns one forecast.
func (s *Store) GetVisitForecast(ctx context.Context, id string) (VisitForecast, error) {
	r, ok, err := visitforecast.New().Where(visitforecast.ID.Eq(id)).One(ctx, s.ex)
	if err != nil {
		return VisitForecast{}, err
	}
	if !ok {
		return VisitForecast{}, ErrNotFound
	}
	return s.fromVisitForecast(r)
}

// ListVisitForecasts returns a team's forecasts, newest first.
func (s *Store) ListVisitForecasts(ctx context.Context, teamID string) ([]VisitForecast, error) {
	rows, err := visitforecast.New().
		Where(visitforecast.TeamID.Eq(teamID)).
		Order(visitforecast.CreateTime.Desc(), visitforecast.ID.Desc()).
		Limit(1000).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: list visit forecasts: %w", err)
	}
	out := make([]VisitForecast, 0, len(rows))
	for _, r := range rows {
		f, err := s.fromVisitForecast(r)
		if err != nil {
			return nil, err
		}
		out = append(out, f)
	}
	return out, nil
}

// HistoryModels returns the models from a history on the server, of
// every team.
func (s *Store) HistoryModels(ctx context.Context) ([]VisitForecast, error) {
	rows, err := visitforecast.New().
		Order(visitforecast.CreateTime.Asc(), visitforecast.ID.Asc()).
		Limit(10000).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: history models: %w", err)
	}
	var out []VisitForecast
	for _, r := range rows {
		f, err := s.fromVisitForecast(r)
		if err != nil {
			return nil, err
		}
		if f.FromHistory() {
			out = append(out, f)
		}
	}
	return out, nil
}

// SetVisitForecastFindings records what the history showed.
func (s *Store) SetVisitForecastFindings(ctx context.Context, id string, findings []byte) error {
	m := visitforecast.MutateKey(id)
	m.SetFindings(findings)
	return forecastUpdate(ctx, s, m)
}

// TaughtVisitForecast records a teaching that started its two runs, or,
// with failure set, why it couldn't start; and when it is next taught.
func (s *Store) TaughtVisitForecast(ctx context.Context, f VisitForecast, findings []byte, chanceJob, amountJob, failure string) error {
	m := visitforecast.MutateKey(f.ID)
	if findings != nil {
		m.SetFindings(findings)
	}
	m.SetError(failure)
	if failure == "" {
		m.SetChanceJobID(chanceJob)
		m.SetAmountJobID(amountJob)
		m.SetTaughtAt(now())
		m.SetTeaches(f.Teaches + 1)
	}
	if f.RepeatSeconds > 0 {
		m.SetNextRun(now().Add(time.Duration(f.RepeatSeconds) * time.Second))
	}
	return forecastUpdate(ctx, s, m)
}

// SetVisitForecastModels sets the models plans use.
func (s *Store) SetVisitForecastModels(ctx context.Context, id, chance, amount string) error {
	m := visitforecast.MutateKey(id)
	m.SetChanceModelID(chance)
	m.SetAmountModelID(amount)
	return forecastUpdate(ctx, s, m)
}

// SetVisitForecastRepeat sets how often a forecast is taught again; 0
// stops it.
func (s *Store) SetVisitForecastRepeat(ctx context.Context, id string, seconds int64) error {
	m := visitforecast.MutateKey(id)
	m.SetRepeatSeconds(seconds)
	if seconds > 0 {
		m.SetNextRun(now().Add(time.Duration(seconds) * time.Second))
	} else {
		m.SetNextRunNull()
	}
	return forecastUpdate(ctx, s, m)
}

// RenewVisitForecastFiles replaces a forecast's uploaded orders, visits
// and promo list, each when given (nil keeps the old one), and records
// the findings read from them.
func (s *Store) RenewVisitForecastFiles(ctx context.Context, id string, orders, visits, promos, findings []byte) error {
	if err := os.MkdirAll(s.VisitForecastDir(), 0o700); err != nil {
		return fmt.Errorf("store: visit forecast folder: %w", err)
	}
	for path, b := range map[string][]byte{s.VisitForecastOrdersPath(id): orders, s.VisitForecastVisitsPath(id): visits, s.VisitForecastPromosPath(id): promos} {
		if b == nil {
			continue
		}
		if err := writeFileAtomic(path, b); err != nil {
			return fmt.Errorf("store: write visit forecast rows: %w", err)
		}
	}
	if findings == nil {
		return nil
	}
	return s.SetVisitForecastFindings(ctx, id, findings)
}

// SetVisitForecastProof records how a forecast did, as JSON.
func (s *Store) SetVisitForecastProof(ctx context.Context, id string, proof []byte) error {
	m := visitforecast.MutateKey(id)
	m.SetProof(proof)
	return forecastUpdate(ctx, s, m)
}

// SetVisitForecastHistory sets how many months back a forecast learns
// from, with the findings read again over that window; 0 means all.
func (s *Store) SetVisitForecastHistory(ctx context.Context, id string, months int64, findings []byte) error {
	m := visitforecast.MutateKey(id)
	m.SetHistoryMonths(months)
	m.SetFindings(findings)
	return forecastUpdate(ctx, s, m)
}

// SetVisitForecastQueries keeps f's queries, its Spec's included, with
// the findings read by them, in place of the ones before.
func (s *Store) SetVisitForecastQueries(ctx context.Context, f VisitForecast, findings []byte) error {
	m := visitforecast.MutateKey(f.ID)
	m.SetOrdersQuery(f.OrdersQuery)
	m.SetVisitsQuery(f.VisitsQuery)
	m.SetPromosQuery(f.PromosQuery)
	m.SetDaysOffQuery(f.DaysOffQuery)
	if f.FromHistory() {
		m.SetSpec(f.Spec)
	}
	m.SetFindings(findings)
	return forecastUpdate(ctx, s, m)
}

// DueVisitForecasts returns the forecasts due to be taught again at at,
// and moves each one's next time on by its interval, so another server
// doesn't take it too. A forecast another server moved first is left out.
func (s *Store) DueVisitForecasts(ctx context.Context, at time.Time) ([]VisitForecast, error) {
	rows, err := visitforecast.New().
		Where(visitforecast.RepeatSeconds.Gt(0), visitforecast.NextRun.IsNotNull(), visitforecast.NextRun.Lte(at)).
		Order(visitforecast.NextRun.Asc(), visitforecast.ID.Asc()).
		Limit(20).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: due visit forecasts: %w", err)
	}
	var out []VisitForecast
	for _, r := range rows {
		var m visitforecast.Mut
		m.SetNextRun(at.Add(time.Duration(r.RepeatSeconds) * time.Second))
		n, err := visitforecast.New().Where(visitforecast.ID.Eq(r.ID), visitforecast.NextRun.Eq(r.NextRun.V)).UpdateAll(ctx, s.ex, m)
		if err != nil {
			return nil, fmt.Errorf("store: due visit forecasts: %w", err)
		}
		if n == 0 {
			continue
		}
		f, err := s.fromVisitForecast(r)
		if err != nil {
			return nil, err
		}
		out = append(out, f)
	}
	return out, nil
}

// DeleteVisitForecast removes a forecast and its files. Its runs and
// models stay, as any run's do.
func (s *Store) DeleteVisitForecast(ctx context.Context, id string) error {
	n, err := visitforecast.New().Where(visitforecast.ID.Eq(id)).DeleteAll(ctx, s.ex)
	if err != nil {
		return fmt.Errorf("store: delete visit forecast: %w", err)
	}
	if n == 0 {
		return ErrNotFound
	}
	return s.removeVisitForecastFiles(id)
}

func (s *Store) removeVisitForecastFiles(id string) error {
	paths := []string{s.VisitForecastOrdersPath(id), s.VisitForecastVisitsPath(id), s.VisitForecastPromosPath(id), s.VisitForecastDaysOffPath(id), s.VisitForecastDetailsPath(id)}
	for i := range maxLogFiles {
		paths = append(paths, s.VisitForecastLogPath(id, i))
	}
	for _, p := range paths {
		if err := os.Remove(p); err != nil && !errors.Is(err, fs.ErrNotExist) {
			return err
		}
	}
	return nil
}

func forecastUpdate(ctx context.Context, s *Store, m visitforecast.Mut) error {
	if err := m.Update(ctx, s.ex); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return ErrNotFound
		}
		return fmt.Errorf("store: update visit forecast: %w", err)
	}
	return nil
}
