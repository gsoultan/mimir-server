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
	"encoding/json"
	"errors"
	"fmt"
	"time"

	"github.com/gsoultan/storm/v2"
	"github.com/gsoultan/storm/v2/runtime"

	"github.com/gsoultan/mimir-server/internal/conns"
	"github.com/gsoultan/mimir-server/internal/store/db/connection"
	"github.com/gsoultan/mimir-server/internal/store/db/dataset"
	"github.com/gsoultan/mimir-server/internal/store/db/scoring"
	"github.com/gsoultan/mimir-server/internal/store/db/solution"
	"github.com/gsoultan/mimir-server/internal/store/db/visitforecast"
	"github.com/gsoultan/mimir-server/internal/store/db/visitplan"
)

// Connection is a saved way to reach a database, storage or a web API.
// Secret (a password, secret access key or API key) is sealed at rest
// and never leaves the server.
type Connection struct {
	ID           string
	Name         string
	Kind         string
	Settings     conns.Settings
	Secret       string
	CheckTime    time.Time // zero until first tested
	CheckOK      bool
	CheckMessage string
	CreatedBy    string
	Created      time.Time
	TeamID       string
}

// Source is the driver and DSN the data sources take.
func (c Connection) Source() (driver, dsn string) { return conns.Source(c.Kind, c.Settings, c.Secret) }

// ConnectionUse is one thing that reads through a connection.
type ConnectionUse struct {
	// Kind is "dataset", "scoring", "visit_plan", "visit_forecast" or
	// "solution".
	Kind string
	ID   string
	Name string
}

var (
	// ErrConnectionTaken: the team has a connection by that name.
	ErrConnectionTaken = errors.New("store: connection name in use")
	// ErrConnectionInUse: something still reads through the connection.
	ErrConnectionInUse = errors.New("store: connection in use")
)

func connectionContext(id string) string { return "connections.secret:" + id }

func (s *Store) fromConnection(r connection.Row) (Connection, error) {
	sec, err := s.openSecret(r.Secret, connectionContext(r.ID))
	if err != nil {
		return Connection{}, err
	}
	var set conns.Settings
	if err := r.Settings.Unmarshal(&set); err != nil {
		return Connection{}, fmt.Errorf("store: connection settings: %w", err)
	}
	return Connection{
		ID: r.ID, Name: r.Name, Kind: r.Kind, Settings: set, Secret: sec,
		CheckTime: timeOf(r.CheckTime), CheckOK: r.CheckOk, CheckMessage: r.CheckMessage,
		CreatedBy: r.CreatedBy, Created: r.CreateTime.UTC(), TeamID: r.TeamID.V,
	}, nil
}

func settingsJSON(s conns.Settings) runtime.JSON {
	b, err := json.Marshal(s)
	if err != nil { // a struct of strings and ints always encodes
		panic(err)
	}
	return b
}

// CreateConnection saves a connection, filling in ID and Created.
func (s *Store) CreateConnection(ctx context.Context, c Connection) (Connection, error) {
	return s.createConnection(ctx, s.ex, c)
}

func (s *Store) createConnection(ctx context.Context, ex storm.Executor, c Connection) (Connection, error) {
	id, err := newID()
	if err != nil {
		return Connection{}, err
	}
	c.ID, c.Created = id, now()
	if c.TeamID == "" {
		c.TeamID = DefaultTeam
	}
	sealed, err := s.box.Seal(c.Secret, connectionContext(c.ID))
	if err != nil {
		return Connection{}, err
	}
	n := connection.Create()
	n.SetID(c.ID)
	n.SetCreateTime(c.Created)
	n.SetName(c.Name)
	n.SetTeamID(c.TeamID)
	n.SetKind(c.Kind)
	n.SetSettings(settingsJSON(c.Settings))
	n.SetSecret(sealed)
	n.SetCreatedBy(c.CreatedBy)
	if !c.CheckTime.IsZero() {
		n.SetCheckTime(c.CheckTime)
		n.SetCheckOk(c.CheckOK)
		n.SetCheckMessage(c.CheckMessage)
	}
	if _, err := n.Insert(ctx, ex); err != nil {
		if isUnique(err) {
			return Connection{}, ErrConnectionTaken
		}
		return Connection{}, fmt.Errorf("store: insert connection: %w", err)
	}
	return c, nil
}

// GetConnection returns one connection.
func (s *Store) GetConnection(ctx context.Context, id string) (Connection, error) {
	r, ok, err := connection.New().Where(connection.ID.Eq(id)).One(ctx, s.ex)
	if err != nil {
		return Connection{}, err
	}
	if !ok {
		return Connection{}, ErrNotFound
	}
	return s.fromConnection(r)
}

// ListConnections returns a team's connections by name.
func (s *Store) ListConnections(ctx context.Context, teamID string) ([]Connection, error) {
	rows, err := connection.New().
		Where(connection.TeamID.Eq(teamID)).
		Order(connection.Name.Asc()).
		Limit(1000).
		All(ctx, s.ex, nil)
	if err != nil {
		return nil, fmt.Errorf("store: list connections: %w", err)
	}
	out := make([]Connection, 0, len(rows))
	for _, r := range rows {
		c, err := s.fromConnection(r)
		if err != nil {
			return nil, err
		}
		out = append(out, c)
	}
	return out, nil
}

// UpdateConnection saves a connection's name, settings and secret, and
// rewrites the DSN of everything that reads through it, together, so a
// changed password reaches them all at once.
func (s *Store) UpdateConnection(ctx context.Context, c Connection) (Connection, error) {
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		sealed, err := s.box.Seal(c.Secret, connectionContext(c.ID))
		if err != nil {
			return err
		}
		m := connection.MutateKey(c.ID)
		m.SetName(c.Name)
		m.SetSettings(settingsJSON(c.Settings))
		m.SetSecret(sealed)
		if !c.CheckTime.IsZero() {
			m.SetCheckTime(c.CheckTime)
			m.SetCheckOk(c.CheckOK)
			m.SetCheckMessage(c.CheckMessage)
		}
		if err := m.Update(ctx, ex); err != nil {
			if errors.Is(err, runtime.ErrNoRow) {
				return ErrNotFound
			}
			if isUnique(err) {
				return ErrConnectionTaken
			}
			return fmt.Errorf("store: update connection: %w", err)
		}
		_, dsn := c.Source()
		return s.rewriteDSN(ctx, ex, c.ID, dsn)
	})
	if err != nil {
		return Connection{}, err
	}
	return s.GetConnection(ctx, c.ID)
}

// rewriteDSN seals dsn into every row that reads through the connection,
// each bound to its own row.
func (s *Store) rewriteDSN(ctx context.Context, ex storm.Executor, id, dsn string) error {
	ds, err := dataset.New().Where(dataset.ConnectionID.Eq(id)).All(ctx, ex, nil)
	if err != nil {
		return err
	}
	for _, r := range ds {
		v, err := s.box.Seal(dsn, datasetContext(r.ID))
		if err != nil {
			return err
		}
		m := dataset.MutateKey(r.ID)
		m.SetDsn(v)
		if err := m.Update(ctx, ex); err != nil {
			return fmt.Errorf("store: rewrite dataset connection: %w", err)
		}
	}
	sc, err := scoring.New().Where(scoring.ConnectionID.Eq(id)).All(ctx, ex, nil)
	if err != nil {
		return err
	}
	for _, r := range sc {
		v, err := s.box.Seal(dsn, scoringContext(r.ID))
		if err != nil {
			return err
		}
		m := scoring.MutateKey(r.ID)
		m.SetDsn(v)
		if err := m.Update(ctx, ex); err != nil {
			return fmt.Errorf("store: rewrite scoring connection: %w", err)
		}
	}
	vp, err := visitplan.New().Where(visitplan.ConnectionID.Eq(id)).All(ctx, ex, nil)
	if err != nil {
		return err
	}
	for _, r := range vp {
		v, err := s.box.Seal(dsn, visitPlanContext(r.ID))
		if err != nil {
			return err
		}
		m := visitplan.MutateKey(r.ID)
		m.SetDsn(v)
		if err := m.Update(ctx, ex); err != nil {
			return fmt.Errorf("store: rewrite visit plan connection: %w", err)
		}
	}
	vf, err := visitforecast.New().Where(visitforecast.ConnectionID.Eq(id)).All(ctx, ex, nil)
	if err != nil {
		return err
	}
	for _, r := range vf {
		v, err := s.box.Seal(dsn, visitForecastContext(r.ID))
		if err != nil {
			return err
		}
		m := visitforecast.MutateKey(r.ID)
		m.SetDsn(v)
		if err := m.Update(ctx, ex); err != nil {
			return fmt.Errorf("store: rewrite forecast connection: %w", err)
		}
	}
	sl, err := solution.New().Where(solution.ConnectionID.Eq(id)).All(ctx, ex, nil)
	if err != nil {
		return err
	}
	for _, r := range sl {
		v, err := s.box.Seal(dsn, solutionContext(r.ID))
		if err != nil {
			return err
		}
		m := solution.MutateKey(r.ID)
		m.SetDsn(v)
		if err := m.Update(ctx, ex); err != nil {
			return fmt.Errorf("store: rewrite solution connection: %w", err)
		}
	}
	return nil
}

// SetConnectionCheck records a test of the connection.
func (s *Store) SetConnectionCheck(ctx context.Context, id string, ok bool, msg string, at time.Time) error {
	if len(msg) > 1000 {
		msg = msg[:1000]
	}
	m := connection.MutateKey(id)
	m.SetCheckTime(at)
	m.SetCheckOk(ok)
	m.SetCheckMessage(msg)
	if err := m.Update(ctx, s.ex); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return ErrNotFound
		}
		return fmt.Errorf("store: set connection check: %w", err)
	}
	return nil
}

// ConnectionUses lists what reads through a connection.
func (s *Store) ConnectionUses(ctx context.Context, id string) ([]ConnectionUse, error) {
	var out []ConnectionUse
	ds, err := dataset.New().Where(dataset.ConnectionID.Eq(id)).Order(dataset.Name.Asc()).Limit(1000).All(ctx, s.ex, nil)
	if err != nil {
		return nil, err
	}
	for _, r := range ds {
		out = append(out, ConnectionUse{"dataset", r.ID, r.Name})
	}
	sc, err := scoring.New().Where(scoring.ConnectionID.Eq(id)).Order(scoring.Name.Asc()).Limit(1000).All(ctx, s.ex, nil)
	if err != nil {
		return nil, err
	}
	for _, r := range sc {
		out = append(out, ConnectionUse{"scoring", r.ID, r.Name})
	}
	vp, err := visitplan.New().Where(visitplan.ConnectionID.Eq(id)).Order(visitplan.Name.Asc()).Limit(1000).All(ctx, s.ex, nil)
	if err != nil {
		return nil, err
	}
	for _, r := range vp {
		out = append(out, ConnectionUse{"visit_plan", r.ID, r.Name})
	}
	vf, err := visitforecast.New().Where(visitforecast.ConnectionID.Eq(id)).Order(visitforecast.Name.Asc()).Limit(1000).All(ctx, s.ex, nil)
	if err != nil {
		return nil, err
	}
	for _, r := range vf {
		out = append(out, ConnectionUse{"visit_forecast", r.ID, r.Name})
	}
	sl, err := solution.New().Where(solution.ConnectionID.Eq(id)).Order(solution.Name.Asc()).Limit(1000).All(ctx, s.ex, nil)
	if err != nil {
		return nil, err
	}
	for _, r := range sl {
		out = append(out, ConnectionUse{"solution", r.ID, r.Name})
	}
	return out, nil
}

// DeleteConnection removes a connection nothing reads through any more.
func (s *Store) DeleteConnection(ctx context.Context, id string) error {
	uses, err := s.ConnectionUses(ctx, id)
	if err != nil {
		return err
	}
	if len(uses) > 0 {
		return ErrConnectionInUse
	}
	if err := connection.Delete(ctx, s.ex, id); err != nil {
		if errors.Is(err, runtime.ErrNoRow) {
			return ErrNotFound
		}
		return fmt.Errorf("store: delete connection: %w", err)
	}
	return nil
}

// adoptConnections gives every dataset, scoring, visit plan and forecast
// that reads a typed-in connection string a saved connection instead, one
// per team and distinct string, so they show under Connections and a
// changed password can be set once. It returns how many it made.
//
// Rows are claimed only while their connection_id is still empty, so a
// second server starting at the same time claims nothing, and a
// connection it made for rows the first one claimed is removed again.
func (s *Store) adoptConnections(ctx context.Context) (int, error) {
	made := 0
	err := storm.InTx(ctx, s.ex, func(ex storm.Executor) error {
		made = 0
		type row struct {
			table, id, team, driver, dsn string
		}
		var rows []row
		ds, err := dataset.New().Where(dataset.ConnectionID.Eq(""), dataset.Dsn.NotEq("")).All(ctx, ex, nil)
		if err != nil {
			return err
		}
		for _, r := range ds {
			dsn, err := s.openSecret(r.Dsn, datasetContext(r.ID))
			if err != nil {
				return err
			}
			rows = append(rows, row{"dataset", r.ID, r.TeamID.V, r.Driver, dsn})
		}
		sc, err := scoring.New().Where(scoring.ConnectionID.Eq(""), scoring.Dsn.NotEq("")).All(ctx, ex, nil)
		if err != nil {
			return err
		}
		for _, r := range sc {
			dsn, err := s.openSecret(r.Dsn, scoringContext(r.ID))
			if err != nil {
				return err
			}
			rows = append(rows, row{"scoring", r.ID, r.TeamID.V, r.Driver, dsn})
		}
		vp, err := visitplan.New().Where(visitplan.ConnectionID.Eq(""), visitplan.Dsn.NotEq("")).All(ctx, ex, nil)
		if err != nil {
			return err
		}
		for _, r := range vp {
			dsn, err := s.openSecret(r.Dsn, visitPlanContext(r.ID))
			if err != nil {
				return err
			}
			rows = append(rows, row{"visit_plan", r.ID, r.TeamID.V, r.Driver, dsn})
		}
		vf, err := visitforecast.New().Where(visitforecast.ConnectionID.Eq(""), visitforecast.Dsn.NotEq("")).All(ctx, ex, nil)
		if err != nil {
			return err
		}
		for _, r := range vf {
			dsn, err := s.openSecret(r.Dsn, visitForecastContext(r.ID))
			if err != nil {
				return err
			}
			rows = append(rows, row{"visit_forecast", r.ID, r.TeamID.V, r.Driver, dsn})
		}
		if len(rows) == 0 {
			return nil
		}

		names := map[string]map[string]bool{} // team -> names in use
		byKey := map[string]string{}          // team, driver, dsn -> connection id
		var fresh []string                    // made here
		for _, r := range rows {
			if names[r.team] == nil {
				names[r.team] = map[string]bool{}
				cs, err := connection.New().Where(connection.TeamID.Eq(r.team)).All(ctx, ex, nil)
				if err != nil {
					return err
				}
				for _, c := range cs {
					names[r.team][c.Name] = true
					// A connection already saved with the same string is reused.
					if conn, err := s.fromConnection(c); err == nil {
						d, dsn := conn.Source()
						byKey[r.team+"\x00"+d+"\x00"+dsn] = c.ID
					}
				}
			}
			key := r.team + "\x00" + r.driver + "\x00" + r.dsn
			id, ok := byKey[key]
			if !ok {
				kind, set, secret, err := conns.FromSource(r.driver, r.dsn)
				if err != nil {
					continue // a driver this server no longer reads; leave it
				}
				name := conns.Name(kind, set)
				for i := 2; names[r.team][name]; i++ {
					name = fmt.Sprintf("%s (%d)", conns.Name(kind, set), i)
				}
				if len(name) > 100 {
					name = name[:100]
				}
				c, err := s.createConnection(ctx, ex, Connection{Name: name, Kind: kind, Settings: set, Secret: secret, TeamID: r.team})
				if err != nil {
					return err
				}
				names[r.team][name] = true
				byKey[key], id = c.ID, c.ID
				fresh = append(fresh, c.ID)
				made++
			}
			if err := claim(ctx, ex, r.table, r.id, id); err != nil {
				return err
			}
		}
		// Drop what was made for rows another server claimed first.
		for _, id := range fresh {
			uses, err := connectionUsed(ctx, ex, id)
			if err != nil {
				return err
			}
			if !uses {
				if err := connection.Delete(ctx, ex, id); err != nil && !errors.Is(err, runtime.ErrNoRow) {
					return err
				}
				made--
			}
		}
		return nil
	})
	return max(made, 0), err
}

// claim sets a row's connection while it has none.
func claim(ctx context.Context, ex storm.Executor, table, rowID, connID string) error {
	var err error
	switch table {
	case "dataset":
		var m dataset.Mut
		m.SetConnectionID(connID)
		_, err = dataset.New().Where(dataset.ID.Eq(rowID), dataset.ConnectionID.Eq("")).UpdateAll(ctx, ex, m)
	case "scoring":
		var m scoring.Mut
		m.SetConnectionID(connID)
		_, err = scoring.New().Where(scoring.ID.Eq(rowID), scoring.ConnectionID.Eq("")).UpdateAll(ctx, ex, m)
	case "visit_plan":
		var m visitplan.Mut
		m.SetConnectionID(connID)
		_, err = visitplan.New().Where(visitplan.ID.Eq(rowID), visitplan.ConnectionID.Eq("")).UpdateAll(ctx, ex, m)
	case "visit_forecast":
		var m visitforecast.Mut
		m.SetConnectionID(connID)
		_, err = visitforecast.New().Where(visitforecast.ID.Eq(rowID), visitforecast.ConnectionID.Eq("")).UpdateAll(ctx, ex, m)
	}
	return err
}

func connectionUsed(ctx context.Context, ex storm.Executor, id string) (bool, error) {
	if _, ok, err := dataset.New().Where(dataset.ConnectionID.Eq(id)).One(ctx, ex); err != nil || ok {
		return ok, err
	}
	if _, ok, err := scoring.New().Where(scoring.ConnectionID.Eq(id)).One(ctx, ex); err != nil || ok {
		return ok, err
	}
	if _, ok, err := visitplan.New().Where(visitplan.ConnectionID.Eq(id)).One(ctx, ex); err != nil || ok {
		return ok, err
	}
	_, ok, err := visitforecast.New().Where(visitforecast.ConnectionID.Eq(id)).One(ctx, ex)
	return ok, err
}

// Adopted is how many saved connections Open made for typed-in ones.
func (s *Store) Adopted() int { return s.adopted }
