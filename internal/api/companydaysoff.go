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
	"fmt"
	"strings"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/conns"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/forecast"
	"github.com/gsoultan/mimir-server/internal/store"
)

// The company's days off: public holidays and leave that every plan and
// every forecast uses unless it has days off of its own. They are kept
// once, as a file or as a query read fresh each time they are used.

// KeyCompanyDaysOff is the setting that says where they come from.
const KeyCompanyDaysOff = "company.days_off"

// maxCompanyDaysOffFile bounds an uploaded file of days off.
const maxCompanyDaysOffFile = 512 << 10

// Where the company's days off come from.
const (
	daysOffNone   = ""
	daysOffUpload = "upload"
	daysOffQuery  = "query"
)

// companyDaysOff is where the company's days off come from.
type companyDaysOff struct {
	Source       string `json:"source,omitempty"`
	CSV          string `json:"csv,omitempty"`
	ConnectionID string `json:"connection_id,omitempty"`
	Query        string `json:"query,omitempty"`
}

func (s *Service) loadCompanyDaysOff(ctx context.Context) (companyDaysOff, error) {
	var c companyDaysOff
	raw, err := s.store.GetSetting(ctx, KeyCompanyDaysOff)
	if err != nil || raw == "" {
		return c, err
	}
	err = json.Unmarshal([]byte(raw), &c)
	return c, err
}

// readCompanyDaysOff reads the company's days off now: none when there
// are none. failure says, for people, why they can't be read.
func (s *Service) readCompanyDaysOff(ctx context.Context, c companyDaysOff) (days []forecast.DayOff, failure string) {
	var b []byte
	switch c.Source {
	case daysOffUpload:
		b = []byte(c.CSV)
	case daysOffQuery:
		conn, err := s.store.GetConnection(ctx, c.ConnectionID)
		if err != nil || !conns.Database(conn.Kind) {
			return nil, "The connection the company's days off are read through is gone. Pick another one in Settings."
		}
		driver, dsn := conn.Source()
		r, err := dbsource.Fetch(ctx, driver, dsn, c.Query, forecast.MaxDaysOff, s.store.RefuseOwnDatabase)
		if err != nil {
			return nil, fmt.Sprintf("The company's days off query didn't give rows: %v", strings.TrimPrefix(err.Error(), "dbsource: bad query: "))
		}
		b = r.CSV()
	default:
		return nil, ""
	}
	ds, err := forecast.ReadDaysOff(b)
	if err != nil {
		return nil, "The company's days off: " + err.Error() + "."
	}
	return ds, ""
}

// companyDaysOffNow are the company's days off for a forecast or a plan
// without its own: none when they aren't set or can't be read, which is
// logged and not a failure of what asked.
func (s *Service) companyDaysOffNow(ctx context.Context) []forecast.DayOff {
	c, err := s.loadCompanyDaysOff(ctx)
	if err != nil || c.Source == daysOffNone {
		return nil
	}
	ds, failure := s.readCompanyDaysOff(ctx, c)
	if failure != "" {
		s.log.Warn("company days off: can't read them", "why", failure)
		return nil
	}
	return ds
}

// companyDaysOffList is the company's days off as a list a plan reads,
// with the columns its days off are read by.
func companyDaysOffList(ds []forecast.DayOff) extraList {
	l := extraList{name: companyDaysOffName, header: []string{"person", "date", "end"}}
	for _, d := range ds {
		l.rows = append(l.rows, []string{d.Salesperson, forecast.Date(d.Start), forecast.Date(d.End)})
	}
	return l
}

// companyDaysOffName is the list a plan's company days off go by; no list
// of people's can have it, as it starts with a character they can't type.
const companyDaysOffName = "\x00company days off"

// withCompanyDaysOff adds the company's days off to the lists of a plan
// that uses them.
func (s *Service) withCompanyDaysOff(ctx context.Context, r store.SolutionResult, lists map[string]extraList) map[string]extraList {
	if r.Shape != store.ShapePlan || r.IgnoreCompanyDaysOff {
		return lists
	}
	ds := s.companyDaysOffNow(ctx)
	if len(ds) == 0 {
		return lists
	}
	if lists == nil {
		lists = map[string]extraList{}
	}
	lists[listKey(companyDaysOffName)] = companyDaysOffList(ds)
	return lists
}

func companyDaysOffProto(c companyDaysOff, ds []forecast.DayOff) (*mimirv1.CompanyDaysOff, []*mimirv1.DayOff) {
	out := &mimirv1.CompanyDaysOff{Source: c.Source, Csv: []byte(c.CSV), ConnectionId: c.ConnectionID, Query: c.Query}
	var days []*mimirv1.DayOff
	for _, d := range ds {
		p := &mimirv1.DayOff{Date: forecast.Date(d.Start), SalespersonId: d.Salesperson, Name: d.Name}
		if d.End != d.Start {
			p.EndDate = forecast.Date(d.End)
		}
		days = append(days, p)
	}
	return out, days
}

func (s *Service) GetCompanyDaysOff(ctx context.Context, _ *connect.Request[mimirv1.GetCompanyDaysOffRequest]) (*connect.Response[mimirv1.GetCompanyDaysOffResponse], error) {
	c, err := s.loadCompanyDaysOff(ctx)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	ds, failure := s.readCompanyDaysOff(ctx, c)
	// Only people who manage settings see the file and the query.
	if p, _ := auth.From(ctx); !p.Can(auth.SettingsManage) {
		c = companyDaysOff{Source: c.Source}
	}
	out, days := companyDaysOffProto(c, ds)
	return connect.NewResponse(&mimirv1.GetCompanyDaysOffResponse{DaysOff: out, Days: days, Problem: failure}), nil
}

func (s *Service) UpdateCompanyDaysOff(ctx context.Context, req *connect.Request[mimirv1.UpdateCompanyDaysOffRequest]) (*connect.Response[mimirv1.UpdateCompanyDaysOffResponse], error) {
	p, _ := auth.From(ctx)
	in := req.Msg.GetDaysOff()
	c := companyDaysOff{Source: strings.TrimSpace(in.GetSource())}
	switch c.Source {
	case daysOffNone:
	case daysOffUpload:
		if len(in.GetCsv()) == 0 {
			return nil, invalid("Choose a file of days off.")
		}
		if len(in.GetCsv()) > maxCompanyDaysOffFile {
			return nil, invalid("The file of days off is over %d KB.", maxCompanyDaysOffFile>>10)
		}
		c.CSV = string(in.GetCsv())
	case daysOffQuery:
		c.ConnectionID, c.Query = strings.TrimSpace(in.GetConnectionId()), strings.TrimSpace(in.GetQuery())
		if c.Query == "" {
			return nil, invalid("Write the query that reads the days off.")
		}
		if _, _, err := s.databaseSource(ctx, c.ConnectionID); err != nil {
			return nil, err
		}
	default:
		return nil, invalid("Take the days off from a file, a query, or none.")
	}
	ds, failure := s.readCompanyDaysOff(ctx, c)
	if failure != "" {
		return nil, invalid("%s", failure)
	}
	b, _ := json.Marshal(c)
	if err := s.store.SetSetting(ctx, KeyCompanyDaysOff, string(b)); err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "settings.days_off", "", fmt.Sprintf(`{"source":%q,"days":%d}`, c.Source, len(ds)))
	out, days := companyDaysOffProto(c, ds)
	return connect.NewResponse(&mimirv1.UpdateCompanyDaysOffResponse{DaysOff: out, Days: days}), nil
}
