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
	"fmt"
	"math"
	"os"
	"slices"
	"strings"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// The model types a forecast teaches: boosted trees for the chance of an
// order and for its amount.
const (
	forecastChanceArch = "table-boost"
	forecastAmountArch = "number-boost"
	// historyAmountArch answers how much or how many from a history: many
	// ids have nothing in the days ahead, so the answer is often exactly
	// 0, never below it, and a few large ones shouldn't pull the rest
	// about. Trees fit to the squared error give lapsed ids an amount
	// their own chance says they won't spend.
	// A network is taught beside the trees and kept when it does better.
	historyAmountArch = "number-either"
	// historyChanceArch answers whether something happens, from a history.
	historyChanceArch = "table-either"
)

// forecastFindings are a forecast's findings as kept: what the history
// showed, and the last teaching's examples.
type forecastFindings struct {
	forecast.Findings
	Examples int64   `json:"examples,omitempty"`
	Bought   float64 `json:"bought,omitempty"`
}

func noVisitForecast() error {
	return connect.NewError(connect.CodeNotFound, errors.New("That visit forecast doesn't exist."))
}

func (s *Service) CreateVisitForecast(ctx context.Context, req *connect.Request[mimirv1.CreateVisitForecastRequest]) (*connect.Response[mimirv1.CreateVisitForecastResponse], error) {
	p, _ := auth.From(ctx)
	msg := req.Msg
	if msg.GetHistory() != nil {
		return s.createHistoryModel(ctx, msg)
	}
	fallback := "Sales forecast"
	switch msg.GetQuestion() {
	case store.QuestionChance:
		fallback = "Will they order?"
	case store.QuestionAmount:
		fallback = "How much?"
	}
	name, err := cleanName("forecast", cmp.Or(strings.TrimSpace(msg.GetName()), fallback))
	if err != nil {
		return nil, err
	}
	oq, vq, pq := strings.TrimSpace(msg.GetOrdersQuery()), strings.TrimSpace(msg.GetVisitsQuery()), strings.TrimSpace(msg.GetPromosQuery())
	dq := strings.TrimSpace(msg.GetDaysOffQuery())
	conn, connID, err := s.useConnection(ctx, msg.GetConnection())
	if err != nil {
		return nil, err
	}
	fc := store.VisitForecast{Name: name, CreatedBy: p.Actor(), TeamID: p.Team(), RepeatSeconds: msg.GetRepeatSeconds(), HistoryMonths: int64(msg.GetHistoryMonths()), Question: msg.GetQuestion()}
	if q := fc.Question; q != "" && q != store.QuestionChance && q != store.QuestionAmount {
		return nil, invalid("A model from orders answers whether a customer orders (chance) or how much (amount), not %q.", q)
	}
	fc.RecentDays, fc.LongerDays, fc.AverageDays, fc.AheadDays = int64(msg.GetRecentDays()), int64(msg.GetLongerDays()), int64(msg.GetAverageDays()), int64(msg.GetAheadDays())
	if fc.RecentDays|fc.LongerDays|fc.AverageDays|fc.AheadDays != 0 {
		if !fc.Single() {
			return nil, invalid("How far back to look is set on a model from orders; an order forecast uses the usual 30, 90 and 365 days.")
		}
		if fc.RecentDays < 0 || fc.LongerDays < 0 || fc.AverageDays < 0 {
			return nil, invalid("The days to look back can't be negative.")
		}
		if err := lookOf(fc).Check(); err != nil {
			return nil, invalid("%s.", capital(err.Error()))
		}
		if fc.AheadDays < 0 || fc.AheadDays > forecast.MaxWindow {
			return nil, invalid("A solution can ask about the next 1 to %d days.", forecast.MaxWindow)
		}
	}
	if err := checkHistoryMonths(fc.HistoryMonths); err != nil {
		return nil, err
	}
	var orders, visits []byte
	var sampled *forecast.Sampled
	promos := tidyCSV(msg.GetPromosCsv())
	if len(promos) > maxCSVBytes {
		return nil, invalid("That file is too big. Tables up to %d MB work here; for more, read them from a database.", maxCSVBytes>>20)
	}
	if len(promos) > 0 && pq != "" {
		return nil, invalid("Give the promos one way: a CSV file or a database query.")
	}
	daysOff := msg.GetDaysOffCsv()
	if len(daysOff) > maxCSVBytes {
		return nil, invalid("That file is too big. Tables up to %d MB work here; for more, read them from a database.", maxCSVBytes>>20)
	}
	if len(daysOff) > 0 && dq != "" {
		return nil, invalid("Give the days off one way: a CSV file or a database query.")
	}
	switch {
	case len(msg.GetOrdersCsv()) > 0 && oq != "":
		return nil, invalid("Give the orders one way: a CSV file or a database query.")
	case len(msg.GetOrdersCsv()) > 0:
		if len(msg.GetOrdersCsv()) > maxCSVBytes || len(msg.GetVisitsCsv()) > maxCSVBytes {
			return nil, invalid("That file is too big. Tables up to %d MB work here; for more, read them from a database.", maxCSVBytes>>20)
		}
		orders, visits = tidyCSV(msg.GetOrdersCsv()), tidyCSV(msg.GetVisitsCsv())
	case oq != "":
		if conn == nil {
			return nil, invalid("Pick the database to query.")
		}
		if !p.Can(auth.DatabaseQuery) {
			return nil, connect.NewError(connect.CodePermissionDenied, errors.New("Only admins can connect a database."))
		}
		if err := s.checkSource(conn.GetDriver(), strings.TrimSpace(conn.GetDsn())); err != nil {
			return nil, err
		}
		if orders, visits, sampled, err = fetchOrders(ctx, conn.GetDriver(), strings.TrimSpace(conn.GetDsn()), oq, vq, s.store.RefuseOwnDatabase, training.MaxRows); err != nil {
			if errors.Is(err, dbsource.ErrBadQuery) {
				return nil, invalid("%s", strings.TrimPrefix(err.Error(), "dbsource: bad query: "))
			}
			return nil, s.internal(ctx, err)
		}
		if pq != "" {
			if promos, err = s.fetchRows(ctx, conn, pq, forecast.MaxPromos); err != nil {
				return nil, err
			}
		}
		if dq != "" {
			if daysOff, err = s.fetchRows(ctx, conn, dq, forecast.MaxDaysOff); err != nil {
				return nil, err
			}
		}
		fc.DaysOffQuery = dq
		fc.Driver, fc.DSN, fc.OrdersQuery, fc.VisitsQuery, fc.PromosQuery, fc.ConnectionID = conn.GetDriver(), strings.TrimSpace(conn.GetDsn()), oq, vq, pq, connID
	default:
		return nil, invalid("Give the orders: a CSV file or a database query.")
	}
	if fc.RepeatSeconds != 0 {
		if fc.Upload() {
			return nil, invalid("Uploaded files don't change, so they can't be taught again on a schedule. Read the orders from a database to keep learning.")
		}
		if err := checkRepeat(fc.RepeatSeconds, 0); err != nil {
			return nil, err
		}
	}
	if pq != "" && conn == nil {
		return nil, invalid("Read the promos from the same database as the orders, or upload them as a file.")
	}
	if dq != "" && conn == nil {
		return nil, invalid("Read the days off from the same database as the orders, or upload them as a file.")
	}
	h, err := readRecent(orders, visits, promos, fc.HistoryMonths)
	if err == nil {
		h.Look, h.Sampled = lookOf(fc), sampled
		err = s.addDaysOff(ctx, h, daysOff, dq != "")
	}
	if err != nil {
		return nil, invalid("%s.", capital(err.Error()))
	}
	found := forecastFindings{Findings: h.Find(forecast.Day(time.Now()))}
	fc.Findings, _ = json.Marshal(found)
	keepOrders, keepVisits, keepPromos := orders, visits, msg.GetPromosCsv()
	if !fc.Upload() {
		keepOrders, keepVisits = nil, nil
	}
	if len(keepPromos) == 0 {
		keepPromos = nil
	}
	if fc, err = s.store.CreateVisitForecast(ctx, fc, keepOrders, keepVisits, keepPromos); err != nil {
		return nil, s.internal(ctx, err)
	}
	if len(msg.GetDaysOffCsv()) > 0 {
		if err := s.store.SetVisitForecastDaysOff(fc.ID, msg.GetDaysOffCsv()); err != nil {
			return nil, s.internal(ctx, err)
		}
	}
	s.audit(ctx, p.Actor(), "visit_forecast.created", fc.Name, fmt.Sprintf("%d orders of %d customers", found.Orders, found.Customers))
	if msg.GetTeach() && found.Problem == "" {
		if err := s.checkTrainingLimit(ctx, p); err != nil {
			if connect.CodeOf(err) == connect.CodeResourceExhausted {
				return nil, err
			}
			return nil, s.internal(ctx, err)
		}
		if fc, err = s.teachForecast(ctx, fc, h, p.Actor()); err != nil {
			return nil, err
		}
	}
	return connect.NewResponse(&mimirv1.CreateVisitForecastResponse{Forecast: s.visitForecastProto(ctx, fc)}), nil
}

// capital starts s with a capital letter.
func capital(s string) string {
	if s == "" {
		return s
	}
	return strings.ToUpper(s[:1]) + s[1:]
}

func (s *Service) ListVisitForecasts(ctx context.Context, _ *connect.Request[mimirv1.ListVisitForecastsRequest]) (*connect.Response[mimirv1.ListVisitForecastsResponse], error) {
	p, _ := auth.From(ctx)
	list, err := s.store.ListVisitForecasts(ctx, p.Team())
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	out := &mimirv1.ListVisitForecastsResponse{}
	for _, fc := range list {
		out.Forecasts = append(out.Forecasts, s.visitForecastProto(ctx, fc))
	}
	return connect.NewResponse(out), nil
}

func (s *Service) GetVisitForecast(ctx context.Context, req *connect.Request[mimirv1.GetVisitForecastRequest]) (*connect.Response[mimirv1.GetVisitForecastResponse], error) {
	fc, err := s.getVisitForecast(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	return connect.NewResponse(&mimirv1.GetVisitForecastResponse{Forecast: s.visitForecastProto(ctx, fc)}), nil
}

func (s *Service) TeachVisitForecast(ctx context.Context, req *connect.Request[mimirv1.TeachVisitForecastRequest]) (*connect.Response[mimirv1.TeachVisitForecastResponse], error) {
	p, _ := auth.From(ctx)
	fc, err := s.getVisitForecast(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	if st := s.forecastStatus(ctx, fc); st == store.JobQueued || st == store.JobRunning {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("It is being taught now; wait for that to finish."))
	}
	if err := s.checkTrainingLimit(ctx, p); err != nil {
		if connect.CodeOf(err) == connect.CodeResourceExhausted {
			return nil, err
		}
		return nil, s.internal(ctx, err)
	}
	if fc.FromHistory() {
		h, _, why := s.modelHistory(ctx, fc)
		if why != "" {
			return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
		}
		if fc, err = s.teachHistory(ctx, fc, h, p.Actor()); err != nil {
			return nil, err
		}
		return connect.NewResponse(&mimirv1.TeachVisitForecastResponse{Forecast: s.visitForecastProto(ctx, fc)}), nil
	}
	h, why := s.forecastHistory(ctx, fc)
	if why != "" {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
	}
	if fc, err = s.teachForecast(ctx, fc, h, p.Actor()); err != nil {
		return nil, err
	}
	return connect.NewResponse(&mimirv1.TeachVisitForecastResponse{Forecast: s.visitForecastProto(ctx, fc)}), nil
}

func (s *Service) SetVisitForecastRepeat(ctx context.Context, req *connect.Request[mimirv1.SetVisitForecastRepeatRequest]) (*connect.Response[mimirv1.SetVisitForecastRepeatResponse], error) {
	p, _ := auth.From(ctx)
	fc, err := s.getVisitForecast(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	seconds := req.Msg.GetRepeatSeconds()
	if seconds != 0 {
		if fc.Upload() {
			return nil, invalid("Uploaded files don't change, so they can't be taught again on a schedule. Read the orders from a database to keep learning.")
		}
		if err := checkRepeat(seconds, 0); err != nil {
			return nil, err
		}
	}
	if err := s.store.SetVisitForecastRepeat(ctx, fc.ID, seconds); err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "visit_forecast.repeat", fc.Name, repeatWords(seconds))
	if fc, err = s.store.GetVisitForecast(ctx, fc.ID); err != nil {
		return nil, s.internal(ctx, err)
	}
	return connect.NewResponse(&mimirv1.SetVisitForecastRepeatResponse{Forecast: s.visitForecastProto(ctx, fc)}), nil
}

func (s *Service) SetVisitForecastHistory(ctx context.Context, req *connect.Request[mimirv1.SetVisitForecastHistoryRequest]) (*connect.Response[mimirv1.SetVisitForecastHistoryResponse], error) {
	p, _ := auth.From(ctx)
	fc, err := s.getVisitForecast(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	months := int64(req.Msg.GetHistoryMonths())
	if err := checkHistoryMonths(months); err != nil {
		return nil, err
	}
	fc.HistoryMonths = months
	var found []byte
	if fc.FromHistory() {
		_, f, why := s.modelHistory(ctx, fc)
		if why != "" {
			return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
		}
		found, _ = json.Marshal(f)
	} else {
		h, why := s.forecastHistory(ctx, fc)
		if why != "" {
			return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
		}
		found, _ = json.Marshal(forecastFindings{Findings: h.Find(forecast.Day(time.Now()))})
	}
	if err := s.store.SetVisitForecastHistory(ctx, fc.ID, months, found); err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "visit_forecast.history", fc.Name, historyWords(months))
	if fc, err = s.store.GetVisitForecast(ctx, fc.ID); err != nil {
		return nil, s.internal(ctx, err)
	}
	return connect.NewResponse(&mimirv1.SetVisitForecastHistoryResponse{Forecast: s.visitForecastProto(ctx, fc)}), nil
}

func (s *Service) RenewVisitForecast(ctx context.Context, req *connect.Request[mimirv1.RenewVisitForecastRequest]) (*connect.Response[mimirv1.RenewVisitForecastResponse], error) {
	p, _ := auth.From(ctx)
	msg := req.Msg
	fc, err := s.getVisitForecast(ctx, msg.GetId())
	if err != nil {
		return nil, err
	}
	if fc.FromHistory() {
		return nil, invalid("A model from a history gets newer rows from its database, or is made again from newer files.")
	}
	// onlyPromos: only the promo list or the days-off list is new.
	onlyPromos := len(msg.GetOrdersCsv()) == 0 && len(msg.GetVisitsCsv()) == 0 && (len(msg.GetPromosCsv()) > 0 || len(msg.GetDaysOffCsv()) > 0)
	if !fc.Upload() && !onlyPromos {
		return nil, invalid("This forecast reads its orders from a database, so it gets newer ones by itself. Teach it again, or let it learn every week.")
	}
	if !fc.Upload() && fc.PromosQuery != "" && len(msg.GetPromosCsv()) > 0 {
		return nil, invalid("This forecast reads its promos from the database. Change them there.")
	}
	if !fc.Upload() && fc.DaysOffQuery != "" && len(msg.GetDaysOffCsv()) > 0 {
		return nil, invalid("This forecast reads its days off from the database. Change them there.")
	}
	if len(msg.GetDaysOffCsv()) > maxCSVBytes {
		return nil, invalid("That file is too big. Tables up to %d MB work here; for more, read them from a database.", maxCSVBytes>>20)
	}
	if b := msg.GetDaysOffCsv(); len(b) > 0 {
		if _, err := forecast.ReadDaysOff(b); err != nil {
			return nil, invalid("%s.", capital(err.Error()))
		}
	}
	if len(msg.GetOrdersCsv()) == 0 && !onlyPromos {
		return nil, invalid("Give the newer orders as a CSV file.")
	}
	if len(msg.GetOrdersCsv()) > maxCSVBytes || len(msg.GetVisitsCsv()) > maxCSVBytes || len(msg.GetPromosCsv()) > maxCSVBytes {
		return nil, invalid("That file is too big. Tables up to %d MB work here; for more, read them from a database.", maxCSVBytes>>20)
	}
	if st := s.forecastStatus(ctx, fc); st == store.JobQueued || st == store.JobRunning {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("It is being taught now; wait for that to finish."))
	}
	orders, visits, promos := tidyCSV(msg.GetOrdersCsv()), tidyCSV(msg.GetVisitsCsv()), tidyCSV(msg.GetPromosCsv())
	if len(promos) == 0 {
		promos = nil
	} else if _, err := forecast.ReadPromos(promos); err != nil {
		return nil, invalid("%s.", capital(err.Error()))
	}
	if b := msg.GetDaysOffCsv(); len(b) > 0 {
		if err := s.store.SetVisitForecastDaysOff(fc.ID, b); err != nil {
			return nil, s.internal(ctx, err)
		}
	}
	var h *forecast.History
	if onlyPromos {
		// Read the history as it is, with the new promo list.
		if err := s.store.RenewVisitForecastFiles(ctx, fc.ID, nil, nil, promos, nil); err != nil {
			return nil, s.internal(ctx, err)
		}
		var why string
		if h, why = s.forecastHistory(ctx, fc); why != "" {
			return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
		}
		orders, visits = nil, nil
	} else {
		read := visits
		if len(read) == 0 {
			visits = nil
			read, _ = os.ReadFile(s.store.VisitForecastVisitsPath(fc.ID)) // the old visits, if any
		}
		readPromos := promos
		if readPromos == nil {
			readPromos, _ = os.ReadFile(s.store.VisitForecastPromosPath(fc.ID)) // the old promos, if any
		}
		h, err = readRecent(orders, read, readPromos, fc.HistoryMonths)
		if err == nil {
			h.Look = lookOf(fc)
			daysOff, _ := os.ReadFile(s.store.VisitForecastDaysOffPath(fc.ID)) // the days off, if any
			err = s.addDaysOff(ctx, h, daysOff, false)
		}
		if err != nil {
			return nil, invalid("%s.", capital(err.Error()))
		}
	}
	found := forecastFindings{Findings: h.Find(forecast.Day(time.Now()))}
	b, _ := json.Marshal(found)
	if err := s.store.RenewVisitForecastFiles(ctx, fc.ID, orders, visits, promos, b); err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "visit_forecast.renewed", fc.Name, fmt.Sprintf("%d orders of %d customers", found.Orders, found.Customers))
	if fc, err = s.store.GetVisitForecast(ctx, fc.ID); err != nil {
		return nil, s.internal(ctx, err)
	}
	if msg.GetTeach() && found.Problem == "" {
		if err := s.checkTrainingLimit(ctx, p); err != nil {
			if connect.CodeOf(err) == connect.CodeResourceExhausted {
				return nil, err
			}
			return nil, s.internal(ctx, err)
		}
		if fc, err = s.teachForecast(ctx, fc, h, p.Actor()); err != nil {
			return nil, err
		}
	}
	return connect.NewResponse(&mimirv1.RenewVisitForecastResponse{Forecast: s.visitForecastProto(ctx, fc)}), nil
}

func historyWords(months int64) string {
	if months == 0 {
		return "learns from all of the history"
	}
	return fmt.Sprintf("learns from the last %d months", months)
}

func repeatWords(seconds int64) string {
	if seconds == 0 {
		return "taught only when asked"
	}
	return "taught again every " + (time.Duration(seconds) * time.Second).String()
}

func (s *Service) DeleteVisitForecast(ctx context.Context, req *connect.Request[mimirv1.DeleteVisitForecastRequest]) (*connect.Response[mimirv1.DeleteVisitForecastResponse], error) {
	p, _ := auth.From(ctx)
	fc, err := s.getVisitForecast(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	// Its models go with it: they answer only through it, and left behind
	// they would still be offered by name in solutions and on Models.
	c, a := s.forecastJobs(ctx, fc)
	var models []string
	for _, id := range []string{fc.ChanceModelID, fc.AmountModelID, c.ModelID, a.ModelID} {
		if id != "" && !slices.Contains(models, id) {
			models = append(models, id)
		}
	}
	if err := s.store.DeleteVisitForecast(ctx, fc.ID); err != nil {
		if errors.Is(err, store.ErrNotFound) {
			return nil, noVisitForecast()
		}
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "visit_forecast.deleted", fc.Name, "")
	for _, id := range models {
		s.dropForecastModel(ctx, id)
	}
	return connect.NewResponse(&mimirv1.DeleteVisitForecastResponse{}), nil
}

// dropForecastModel deletes a model a deleted forecast taught, as
// DeleteModel does. One already gone, or still the base of a fine-tune,
// stays as it is.
func (s *Service) dropForecastModel(ctx context.Context, id string) {
	m, err := s.store.Get(ctx, id)
	if err != nil {
		return
	}
	if tunes, err := s.store.FineTunes(ctx, id); err != nil || len(tunes) > 0 {
		return
	}
	s.cache.Forget(id)
	s.forgetPuller(id)
	s.forgetTrial(id)
	if err := s.store.Delete(ctx, id); err != nil {
		if !errors.Is(err, store.ErrNotFound) {
			s.log.WarnContext(ctx, "visit forecast: delete model", "model_id", id, "error", err)
		}
		return
	}
	if s.Pool != nil {
		s.Pool.Forget(id, "")
	}
	p, _ := auth.From(ctx)
	s.audit(ctx, p.Actor(), "model.delete", m.Name, "")
	s.emit(ctx, "model.deleted", modelEvent(m, p))
}

func (s *Service) GetVisitForecastExample(_ context.Context, _ *connect.Request[mimirv1.GetVisitForecastExampleRequest]) (*connect.Response[mimirv1.GetVisitForecastExampleResponse], error) {
	orders, visits, promos := forecast.Example(forecast.Day(time.Now()))
	return connect.NewResponse(&mimirv1.GetVisitForecastExampleResponse{OrdersCsv: orders, VisitsCsv: visits, PromosCsv: promos,
		OrdersName: "example-orders.csv", VisitsName: "example-visits.csv", PromosName: "example-promos.csv",
		DaysOffCsv: forecast.ExampleDaysOff(forecast.Day(time.Now())), DaysOffName: "example-days-off.csv"}), nil
}

// getVisitForecast returns a forecast of the caller's team.
func (s *Service) getVisitForecast(ctx context.Context, id string) (store.VisitForecast, error) {
	if !store.ValidID(id) {
		return store.VisitForecast{}, noVisitForecast()
	}
	fc, err := s.store.GetVisitForecast(ctx, id)
	if errors.Is(err, store.ErrNotFound) {
		return store.VisitForecast{}, noVisitForecast()
	}
	if err != nil {
		return store.VisitForecast{}, s.internal(ctx, err)
	}
	if p, _ := auth.From(ctx); fc.TeamID != p.Team() {
		return store.VisitForecast{}, noVisitForecast()
	}
	return fc, nil
}

// forecastHistory reads a forecast's orders and visits: kept from the
// upload, or fetched again. It returns why it can't, for people.
func (s *Service) forecastHistory(ctx context.Context, fc store.VisitForecast) (*forecast.History, string) {
	if fc.FromHistory() {
		return nil, "This is a model from a history, not from orders and visits."
	}
	var orders, visits, promos []byte
	var sampled *forecast.Sampled
	promos, _ = os.ReadFile(s.store.VisitForecastPromosPath(fc.ID))    // an uploaded promo list, if any
	daysOff, _ := os.ReadFile(s.store.VisitForecastDaysOffPath(fc.ID)) // an uploaded days-off list, if any
	if fc.Upload() {
		var err error
		if orders, err = os.ReadFile(s.store.VisitForecastOrdersPath(fc.ID)); err != nil {
			return nil, "The uploaded orders are gone. Make a new forecast with the files."
		}
		visits, _ = os.ReadFile(s.store.VisitForecastVisitsPath(fc.ID)) // they may have been left out
	} else {
		var err error
		if orders, visits, sampled, err = fetchOrders(ctx, fc.Driver, fc.DSN, fc.OrdersQuery, fc.VisitsQuery, s.store.RefuseOwnDatabase, training.MaxRows); err != nil {
			return nil, fmt.Sprintf("The orders or visits query didn't give rows: %v", strings.TrimPrefix(err.Error(), "dbsource: bad query: "))
		}
		if fc.PromosQuery != "" {
			r, err := dbsource.Fetch(ctx, fc.Driver, fc.DSN, fc.PromosQuery, forecast.MaxPromos, s.store.RefuseOwnDatabase)
			if err != nil {
				return nil, fmt.Sprintf("The promos query didn't give rows: %v", strings.TrimPrefix(err.Error(), "dbsource: bad query: "))
			}
			promos = r.CSV()
		}
		if fc.DaysOffQuery != "" {
			r, err := dbsource.Fetch(ctx, fc.Driver, fc.DSN, fc.DaysOffQuery, forecast.MaxDaysOff, s.store.RefuseOwnDatabase)
			if err != nil {
				return nil, fmt.Sprintf("The days off query didn't give rows: %v", strings.TrimPrefix(err.Error(), "dbsource: bad query: "))
			}
			daysOff = r.CSV()
		}
	}
	h, err := readRecent(orders, visits, promos, fc.HistoryMonths)
	if err == nil {
		h.Look, h.Sampled = lookOf(fc), sampled
		err = s.addDaysOff(ctx, h, daysOff, fc.DaysOffQuery != "")
	}
	if err != nil {
		return nil, capital(err.Error()) + "."
	}
	return h, ""
}

// addDaysOff gives h the days-off list b, when there is one. A query
// that gives no rows is still a days-off list, of none: the forecast was
// taught to read them. A forecast with no days off of its own takes the
// company's, from Settings.
func (s *Service) addDaysOff(ctx context.Context, h *forecast.History, b []byte, asked bool) error {
	if len(b) == 0 {
		if asked {
			h.SetDaysOff([]forecast.DayOff{})
		} else if ds := s.companyDaysOffNow(ctx); len(ds) > 0 {
			h.SetDaysOff(ds)
		}
		return nil
	}
	ds, err := forecast.ReadDaysOff(b)
	if err != nil {
		return err
	}
	h.SetDaysOff(ds)
	return nil
}

// forecastTaught starts the description of the models a sales forecast
// teaches, which learn again only through their forecast.
const forecastTaught = store.ForecastTaught

// fromOrdersTaught describes a model taught from orders alone.
const fromOrdersTaught = "Taught from orders; a solution asks it by customer_id."

// readRecent reads the history, with its promo list when there is one,
// and keeps its last months months; 0 keeps it all.
func readRecent(orders, visits, promos []byte, months int64) (*forecast.History, error) {
	h, err := forecast.Read(orders, visits)
	if err != nil {
		return nil, err
	}
	if len(promos) > 0 {
		ps, err := forecast.ReadPromos(promos)
		if err != nil {
			return nil, err
		}
		h.SetPromos(ps)
	}
	if err := h.Recent(int(months)); err != nil {
		return nil, err
	}
	return h, nil
}

// Learning windows: shorter than half a year leaves too few weeks to
// learn from once the last weeks are held back to check the guesses.
const minHistoryMonths, maxHistoryMonths = 6, 60

func checkHistoryMonths(months int64) error {
	if months != 0 && (months < minHistoryMonths || months > maxHistoryMonths) {
		return invalid("Learn from %d to %d months back, or from all of the history.", minHistoryMonths, maxHistoryMonths)
	}
	return nil
}

// teachForecast makes the two tables of examples from h and starts a run
// on each. A history that can't be taught is recorded on the forecast and
// returned as an error for people.
func (s *Service) teachForecast(ctx context.Context, fc store.VisitForecast, h *forecast.History, actor string) (store.VisitForecast, error) {
	today := forecast.Day(time.Now())
	found := forecastFindings{Findings: h.Find(today)}
	fail := func(why string) (store.VisitForecast, error) {
		b, _ := json.Marshal(found)
		if err := s.store.TaughtVisitForecast(ctx, fc, b, "", "", why); err != nil {
			return fc, s.internal(ctx, err)
		}
		return fc, connect.NewError(connect.CodeFailedPrecondition, errors.New(why))
	}
	if found.Problem != "" {
		return fail(found.Problem)
	}
	ex, err := h.Examples(today, found.OrderDelay)
	if err != nil {
		return fail(capital(err.Error()) + ".")
	}
	found.Examples, found.Bought = int64(ex.ChanceRows), ex.Bought
	// Score on the latest eight weeks or so: the rows are dated, so the
	// latest are kept aside.
	weeks := float64(max(found.Days-forecast.MinHistoryDays-found.OrderDelay, 7)) / 7
	hold := math.Min(0.3, math.Max(0.1, 8/weeks))
	date := time.Now().UTC().Format("2 Jan 2006")
	start := func(table []byte, target, archName, what string) (store.Job, error) {
		d, _, err := describeTable(table, target, nil, nil, nil)
		if err != nil {
			return store.Job{}, err
		}
		d.Name, d.TeamID = trimName(fmt.Sprintf("%s: %s, %s", fc.Name, what, date)), fc.TeamID
		if fc.Single() {
			d.Name = trimName(fmt.Sprintf("%s, %s", fc.Name, date))
		}
		if d, err = s.store.CreateDataset(ctx, d, table); err != nil {
			return store.Job{}, err
		}
		set := training.SettingsFor(d)
		set.Epochs, set.HoldOut = 1, hold // boosted trees learn in one go
		job, desc := trimName(fmt.Sprintf("%s: %s", fc.Name, what)), forecastTaught+fc.Name+"."
		if fc.Single() {
			job, desc = fc.Name, fromOrdersTaught
		}
		return s.store.CreateJob(ctx, store.Job{
			Name: job, Description: desc,
			Architecture: archName, DatasetID: d.ID, Settings: set, CreatedBy: actor, TeamID: fc.TeamID, TrainedRows: d.Rows,
			ForecastID: fc.ID,
		})
	}
	// A model from orders alone teaches only its own run; its name is
	// the model's, so it needs nothing added.
	needChance, needAmount := fc.Needs()
	var chance, amount store.Job
	if needChance {
		if chance, err = start(ex.Chance, forecast.ColBuys, forecastChanceArch, cmp.Or(single(fc), "chance of an order")); err != nil {
			return fc, s.internal(ctx, err)
		}
	}
	if needAmount {
		if amount, err = start(ex.Amount, forecast.ColAmount, forecastAmountArch, cmp.Or(single(fc), "order amount")); err != nil {
			return fc, s.internal(ctx, err)
		}
	}
	b, _ := json.Marshal(found)
	if err := s.store.TaughtVisitForecast(ctx, fc, b, chance.ID, amount.ID, ""); err != nil {
		return fc, s.internal(ctx, err)
	}
	s.auditIn(ctx, fc.TeamID, actor, "visit_forecast.taught", fc.Name, fmt.Sprintf("%d examples", ex.ChanceRows))
	if s.KickTraining != nil {
		s.KickTraining()
	}
	if fc, err = s.store.GetVisitForecast(ctx, fc.ID); err != nil {
		return fc, s.internal(ctx, err)
	}
	return fc, nil
}

// trimName keeps a name within 100 characters.
func trimName(s string) string {
	if r := []rune(s); len(r) > 100 {
		return string(r[:99]) + "…"
	}
	return s
}

// forecastJobs returns a forecast's last teaching runs; a missing one is
// the zero Job.
func (s *Service) forecastJobs(ctx context.Context, fc store.VisitForecast) (chance, amount store.Job) {
	if fc.ChanceJobID != "" {
		chance, _ = s.store.GetJob(ctx, fc.ChanceJobID)
	}
	if fc.AmountJobID != "" {
		amount, _ = s.store.GetJob(ctx, fc.AmountJobID)
	}
	return chance, amount
}

// forecastStatus is the status of a forecast's teaching: failed when
// either run failed, then running, then queued; succeeded when both did.
// A forecast never taught is cancelled (idle).
func (s *Service) forecastStatus(ctx context.Context, fc store.VisitForecast) store.JobStatus {
	if fc.ChanceJobID == "" && fc.AmountJobID == "" {
		return store.JobCancelled
	}
	c, a := s.forecastJobs(ctx, fc)
	return teachingStatus(fc, c, a)
}

// teachingStatus is the status of fc's runs c and a; a model from orders
// alone has only the run it needs.
func teachingStatus(fc store.VisitForecast, c, a store.Job) store.JobStatus {
	switch needC, needA := fc.Needs(); {
	case !needA:
		a = c
	case !needC:
		c = a
	}
	switch {
	case c.ID == "" || a.ID == "":
		return store.JobFailed // a run was deleted
	case c.Status == store.JobFailed || a.Status == store.JobFailed:
		return store.JobFailed
	case c.Status == store.JobCancelled || a.Status == store.JobCancelled:
		return store.JobCancelled
	case c.Status == store.JobRunning || a.Status == store.JobRunning:
		return store.JobRunning
	case c.Status == store.JobQueued || a.Status == store.JobQueued:
		return store.JobQueued
	}
	return store.JobSucceeded
}

// settleForecast puts the models of a finished teaching in use, once both
// runs made one, and returns the forecast as it now is.
func (s *Service) settleForecast(ctx context.Context, fc store.VisitForecast) store.VisitForecast {
	c, a := s.forecastJobs(ctx, fc)
	needC, needA := fc.Needs()
	if teachingStatus(fc, c, a) != store.JobSucceeded || (needC && c.ModelID == "") || (needA && a.ModelID == "") {
		return fc
	}
	if c.ModelID == fc.ChanceModelID && a.ModelID == fc.AmountModelID {
		return fc
	}
	if err := s.store.SetVisitForecastModels(ctx, fc.ID, c.ModelID, a.ModelID); err != nil {
		s.log.WarnContext(ctx, "visit forecast: set models", "forecast_id", fc.ID, "error", err)
		return fc
	}
	fc.ChanceModelID, fc.AmountModelID = c.ModelID, a.ModelID
	s.noteTeaching(ctx, fc)
	return fc
}

func (s *Service) visitForecastProto(ctx context.Context, fc store.VisitForecast) *mimirv1.VisitForecast {
	fc = s.settleForecast(ctx, fc)
	c, a := s.forecastJobs(ctx, fc)
	status := store.JobCancelled
	if fc.ChanceJobID != "" || fc.AmountJobID != "" {
		status = teachingStatus(fc, c, a)
	}
	var found forecastFindings
	json.Unmarshal(fc.Findings, &found) // a bad one only loses the findings
	out := &mimirv1.VisitForecast{
		Id: fc.ID, Name: fc.Name, Source: "upload", SourceDetail: "uploaded files",
		Status: mimirv1.JobStatus(status), Ready: fc.Ready(), Question: fc.Question,
		RecentDays: int32(fc.RecentDays), LongerDays: int32(fc.LongerDays), AverageDays: int32(fc.AverageDays), AheadDays: int32(fc.AheadDays),
		ChanceJobId: fc.ChanceJobID, AmountJobId: fc.AmountJobID, ChanceModelId: fc.ChanceModelID, AmountModelId: fc.AmountModelID,
		Error: fc.Error, CreatedBy: fc.CreatedBy, CreateTime: timestamppb.New(fc.Created), Teaches: int32(fc.Teaches),
		RepeatSeconds: fc.RepeatSeconds, HistoryMonths: int32(fc.HistoryMonths),
		Findings: &mimirv1.VisitForecastFindings{
			From: found.From, To: found.To, Days: int32(found.Days), Customers: int32(found.Customers), Orders: int32(found.Orders),
			Visits: int32(found.Visits), Skipped: int32(found.Skipped), OrderDelayDays: int32(found.OrderDelay), SameDay: found.SameDay,
			Visited: found.Visited, MedianGapDays: found.MedianGap, Growing: int32(found.Growing), Dropping: int32(found.Dropping),
			Stopped: int32(found.Stopped), Problem: found.Problem, Examples: found.Examples, Bought: found.Bought,
			Products: int32(found.Products), Seasonal: int32(found.Seasonal),
			Kinds: int32(found.Kinds), KindColumn: found.KindColumn, KindIgnored: found.KindIgnored,
			PromoNames: int32(found.PromoNames), PromoList: int32(found.Promos), PromosSoon: int32(found.PromosSoon), PromoLift: found.PromoLift,
		},
		PromosQuery: fc.PromosQuery, Promos: found.Promos > 0,
		DaysOffQuery: fc.DaysOffQuery, DaysOff: found.DaysOff != nil,
	}
	if sm := found.Sampled; sm != nil {
		f := out.Findings
		f.SampleSeen, f.SampleKept, f.SampleFrom, f.SampleCapped = sm.Seen, sm.Kept, sm.From, sm.Capped
	}
	if d := found.DaysOff; d != nil {
		f := out.Findings
		f.DaysOff, f.LeaveDays, f.DaysOffSoon, f.DaysOffSoonDates = int32(d.Days), int32(d.Leave), int32(d.SoonCount), d.Soon
		f.DayOffName, f.DayOffBefore, f.DayOffAfter = d.Name, d.Before, d.After
		for _, c := range d.Coming {
			f.DaysOffComing = append(f.DaysOffComing, dayOffProto(storeDayOff(c)))
		}
	}
	if !fc.Upload() {
		out.Source, out.SourceDetail = "database", s.connectionLabel(ctx, fc.ConnectionID, fc.Driver)
	}
	if p, _ := auth.From(ctx); p.Can(auth.DatabaseQuery) {
		out.Queries, out.ConnectionId = forecastQueries(fc), fc.ConnectionID
	}
	if fc.FromHistory() {
		spec := specOf(fc)
		var hf historyFindings
		json.Unmarshal(fc.Findings, &hf) // a bad one only loses the findings
		out.History, out.HistoryFindings = historySpecProto(spec), historyFindingsProto(hf, spec)
		out.Findings = &mimirv1.VisitForecastFindings{From: hf.From, To: hf.To, Days: int32(hf.Days), Customers: int32(hf.Entities), Problem: hf.Problem, Examples: hf.Examples, Bought: hf.Happened}
	}
	if r := c.Report; r != nil {
		out.ChanceScore, out.ChanceBaseline = r.Accuracy, r.Baseline
	}
	if r := a.Report; r != nil {
		out.AmountMae, out.AmountBaselineMae = r.MAE, r.BaseMAE
	}
	if !fc.TaughtAt.IsZero() {
		out.TaughtTime = timestamppb.New(fc.TaughtAt)
	}
	if fc.RepeatSeconds > 0 && !fc.NextRun.IsZero() {
		out.NextRunTime = timestamppb.New(fc.NextRun)
	}
	return out
}

// teachDueForecasts teaches again the forecasts due, on fresh rows.
func (s *Service) teachDueForecasts(ctx context.Context) {
	due, err := s.store.DueVisitForecasts(ctx, time.Now())
	if err != nil {
		if ctx.Err() == nil {
			s.log.ErrorContext(ctx, "visit forecast: due", "error", err)
		}
		return
	}
	for _, fc := range due {
		if st := s.forecastStatus(ctx, fc); st == store.JobQueued || st == store.JobRunning {
			continue // the last teaching is still going; next time
		}
		if fc.FromHistory() {
			h, _, why := s.modelHistory(ctx, fc)
			if why != "" {
				if err := s.store.TaughtVisitForecast(ctx, fc, nil, "", "", why); err != nil {
					s.log.ErrorContext(ctx, "history model: record", "forecast_id", fc.ID, "error", err)
				}
				s.Notifier.Notify(ctx, "Model couldn't learn: "+fc.Name, why)
				continue
			}
			if _, err := s.teachHistory(ctx, fc, h, "server"); err != nil {
				s.log.WarnContext(ctx, "history model: teach", "forecast_id", fc.ID, "error", err)
			}
			continue
		}
		h, why := s.forecastHistory(ctx, fc)
		if why != "" {
			if err := s.store.TaughtVisitForecast(ctx, fc, nil, "", "", why); err != nil {
				s.log.ErrorContext(ctx, "visit forecast: record", "forecast_id", fc.ID, "error", err)
			}
			s.Notifier.Notify(ctx, "Visit forecast couldn't learn: "+fc.Name, why)
			continue
		}
		if _, err := s.teachForecast(ctx, fc, h, "server"); err != nil {
			s.log.WarnContext(ctx, "visit forecast: teach", "forecast_id", fc.ID, "error", err)
		}
	}
}

// planForecastOf readies a forecast for a plan: its models in use and its
// history read fresh. It returns why it can't, for people.
func (s *Service) planForecastOf(ctx context.Context, fc store.VisitForecast) (*planForecast, string) {
	fc = s.settleForecast(ctx, fc)
	if fc.FromHistory() {
		return s.historyForPlan(ctx, fc)
	}
	if fc.Single() {
		if !fc.Ready() {
			return nil, fmt.Sprintf("%s isn't taught yet. Teach it, and use it once its model is made.", fc.Name)
		}
		pf := &planForecast{name: fc.Name, question: fc.Question, ahead: aheadOf(fc)}
		id := cmp.Or(fc.ChanceModelID, fc.AmountModelID)
		m, err := s.store.Get(ctx, id)
		if err != nil {
			return nil, fmt.Sprintf("The model %s was deleted. Teach it again.", fc.Name)
		}
		if fc.Question == store.QuestionChance {
			pf.chance = m
		} else {
			pf.amount = m
		}
		h, why := s.forecastHistory(ctx, fc)
		if why != "" {
			return nil, why
		}
		pf.history = h
		return pf, ""
	}
	if fc.ChanceModelID == "" || fc.AmountModelID == "" {
		return nil, fmt.Sprintf("The visit forecast %s isn't taught yet. Teach it, and plan once both of its models are made.", fc.Name)
	}
	chance, err := s.store.Get(ctx, fc.ChanceModelID)
	if err != nil {
		return nil, fmt.Sprintf("A model of the visit forecast %s was deleted. Teach it again.", fc.Name)
	}
	amount, err := s.store.Get(ctx, fc.AmountModelID)
	if err != nil {
		return nil, fmt.Sprintf("A model of the visit forecast %s was deleted. Teach it again.", fc.Name)
	}
	h, why := s.forecastHistory(ctx, fc)
	if why != "" {
		return nil, why
	}
	return &planForecast{name: fc.Name, history: h, chance: chance, amount: amount}, ""
}

// single is the name a model from orders alone gives its run: its own.
func single(fc store.VisitForecast) string {
	if fc.Single() {
		return fc.Name
	}
	return ""
}

// lookOf is how far back fc looks at each customer.
func lookOf(fc store.VisitForecast) forecast.Lookback {
	return forecast.Lookback{Recent: int(fc.RecentDays), Longer: int(fc.LongerDays), Average: int(fc.AverageDays)}
}

// aheadOf is the coming days a solution asks fc about.
func aheadOf(fc store.VisitForecast) int {
	if fc.AheadDays > 0 {
		return int(fc.AheadDays)
	}
	return forecastQuestionDays
}
