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
	"fmt"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/store"
)

// Kinds of solution a person can pin.
const (
	pinOwn       = "own"
	pinForecast  = "forecast"
	pinVisits    = "visits"
	pinDocuments = "documents"
	pinAsk       = "ask"
)

// ListSolutionPins returns the caller's pins whose solutions they can
// still open, in menu order.
func (s *Service) ListSolutionPins(ctx context.Context, _ *connect.Request[mimirv1.ListSolutionPinsRequest]) (*connect.Response[mimirv1.ListSolutionPinsResponse], error) {
	p, _ := auth.From(ctx)
	pins, err := s.store.SolutionPins(ctx, p.User.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	live, _ := s.livePins(ctx, pins)
	return connect.NewResponse(&mimirv1.ListSolutionPinsResponse{Pins: pinsProto(live)}), nil
}

// PinSolution adds a solution the caller can open to their pins.
func (s *Service) PinSolution(ctx context.Context, req *connect.Request[mimirv1.PinSolutionRequest]) (*connect.Response[mimirv1.PinSolutionResponse], error) {
	pin, err := s.pinOf(ctx, req.Msg.GetPin())
	if err != nil {
		return nil, err
	}
	p, _ := auth.From(ctx)
	pins, err := s.store.SolutionPins(ctx, p.User.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	_, gone := s.livePins(ctx, pins)
	pins, err = s.store.PinSolution(ctx, p.User.ID, pin, gone)
	if errors.Is(err, store.ErrTooManyPins) {
		return nil, connect.NewError(connect.CodeFailedPrecondition, fmt.Errorf("You can pin up to %d solutions. Unpin one first.", store.MaxSolutionPins))
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	live, _ := s.livePins(ctx, pins)
	return connect.NewResponse(&mimirv1.PinSolutionResponse{Pins: pinsProto(live)}), nil
}

// UnpinSolution takes a solution off the caller's pins. Unpinning one that
// isn't pinned, or is gone, changes nothing.
func (s *Service) UnpinSolution(ctx context.Context, req *connect.Request[mimirv1.UnpinSolutionRequest]) (*connect.Response[mimirv1.UnpinSolutionResponse], error) {
	in := req.Msg.GetPin()
	if in == nil || !validPinKind(in.GetKind()) {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("Say which solution to unpin."))
	}
	p, _ := auth.From(ctx)
	pins, err := s.store.UnpinSolution(ctx, p.User.ID, store.SolutionPin{Kind: in.GetKind(), Ref: in.GetRef()})
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	live, _ := s.livePins(ctx, pins)
	return connect.NewResponse(&mimirv1.UnpinSolutionResponse{Pins: pinsProto(live)}), nil
}

func validPinKind(k string) bool {
	return k == pinOwn || k == pinForecast || k == pinVisits || k == pinDocuments || k == pinAsk
}

// pinOf checks that the caller can open the solution a pin names.
func (s *Service) pinOf(ctx context.Context, in *mimirv1.SolutionPin) (store.SolutionPin, error) {
	if in == nil || !validPinKind(in.GetKind()) {
		return store.SolutionPin{}, connect.NewError(connect.CodeInvalidArgument, errors.New("Say which solution to pin: one you built, an order forecast, a visit plan, a document collection or Ask your data."))
	}
	pin := store.SolutionPin{Kind: in.GetKind(), Ref: in.GetRef()}
	switch pin.Kind {
	case pinAsk:
		pin.Ref = ""
	case pinOwn:
		if _, err := s.getSolution(ctx, pin.Ref); err != nil {
			return store.SolutionPin{}, err
		}
	case pinForecast:
		if _, err := s.getVisitForecast(ctx, pin.Ref); err != nil {
			return store.SolutionPin{}, err
		}
	case pinVisits:
		if _, err := s.getVisitPlan(ctx, pin.Ref); err != nil {
			return store.SolutionPin{}, err
		}
	case pinDocuments:
		if _, err := s.getCollection(ctx, pin.Ref); err != nil {
			return store.SolutionPin{}, err
		}
	}
	return pin, nil
}

// livePins splits pins into those the caller can still open and those
// whose solution is gone or out of reach. A pin that couldn't be checked
// stays, so a passing database error drops nothing.
func (s *Service) livePins(ctx context.Context, pins []store.SolutionPin) (live, gone []store.SolutionPin) {
	for _, p := range pins {
		var err error
		switch p.Kind {
		case pinOwn:
			_, err = s.getSolution(ctx, p.Ref)
		case pinForecast:
			_, err = s.getVisitForecast(ctx, p.Ref)
		case pinVisits:
			_, err = s.getVisitPlan(ctx, p.Ref)
		case pinDocuments:
			_, err = s.getCollection(ctx, p.Ref)
		}
		if connect.CodeOf(err) == connect.CodeNotFound {
			gone = append(gone, p)
			continue
		}
		live = append(live, p)
	}
	return live, gone
}

func pinsProto(pins []store.SolutionPin) []*mimirv1.SolutionPin {
	out := make([]*mimirv1.SolutionPin, len(pins))
	for i, p := range pins {
		out[i] = &mimirv1.SolutionPin{Kind: p.Kind, Ref: p.Ref}
	}
	return out
}
