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
	"path/filepath"
	"reflect"
	"strings"
	"time"

	"connectrpc.com/connect"
	"google.golang.org/protobuf/types/known/timestamppb"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/conns"
	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/s3source"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// ListConnections returns the caller's team's saved connections.
func (s *Service) ListConnections(ctx context.Context, _ *connect.Request[mimirv1.ListConnectionsRequest]) (*connect.Response[mimirv1.ListConnectionsResponse], error) {
	p, _ := auth.From(ctx)
	cs, err := s.store.ListConnections(ctx, p.Team())
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.ListConnectionsResponse{}
	for _, c := range cs {
		uses, err := s.store.ConnectionUses(ctx, c.ID)
		if err != nil {
			return nil, s.internal(ctx, err)
		}
		res.Connections = append(res.Connections, connectionProto(c, len(uses)))
	}
	return connect.NewResponse(res), nil
}

func (s *Service) GetConnection(ctx context.Context, req *connect.Request[mimirv1.GetConnectionRequest]) (*connect.Response[mimirv1.GetConnectionResponse], error) {
	c, err := s.getConnection(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	uses, err := s.store.ConnectionUses(ctx, c.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.GetConnectionResponse{Connection: connectionProto(c, len(uses))}
	for _, u := range uses {
		res.Uses = append(res.Uses, &mimirv1.ConnectionUse{Kind: u.Kind, Id: u.ID, Name: u.Name})
	}
	return connect.NewResponse(res), nil
}

func (s *Service) CreateConnection(ctx context.Context, req *connect.Request[mimirv1.CreateConnectionRequest]) (*connect.Response[mimirv1.CreateConnectionResponse], error) {
	p, _ := auth.From(ctx)
	name, err := cleanName("connection", req.Msg.GetName())
	if err != nil {
		return nil, err
	}
	kind := req.Msg.GetKind()
	set, err := cleanConnection(kind, req.Msg.GetSettings(), req.Msg.GetSecret())
	if err != nil {
		return nil, err
	}
	c := store.Connection{Name: name, Kind: kind, Settings: set, Secret: req.Msg.GetSecret(), TeamID: p.Team(), CreatedBy: p.Actor()}
	if err := s.checkVia(ctx, set.Via); err != nil {
		return nil, err
	}
	if err := s.checkSource(c.Source()); err != nil {
		return nil, err
	}
	c, err = s.store.CreateConnection(ctx, c)
	if errors.Is(err, store.ErrConnectionTaken) {
		return nil, connect.NewError(connect.CodeAlreadyExists, fmt.Errorf("There's already a connection called %q. Pick another name.", name))
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "connection.create", c.Name, conns.Summary(c.Kind, c.Settings))
	return connect.NewResponse(&mimirv1.CreateConnectionResponse{Connection: connectionProto(c, 0)}), nil
}

func (s *Service) UpdateConnection(ctx context.Context, req *connect.Request[mimirv1.UpdateConnectionRequest]) (*connect.Response[mimirv1.UpdateConnectionResponse], error) {
	p, _ := auth.From(ctx)
	c, err := s.getConnection(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	if c.Name, err = cleanName("connection", req.Msg.GetName()); err != nil {
		return nil, err
	}
	if !req.Msg.GetKeepSecret() {
		c.Secret = req.Msg.GetSecret()
	}
	if c.Settings, err = cleanConnection(c.Kind, req.Msg.GetSettings(), c.Secret); err != nil {
		return nil, err
	}
	if err := s.checkVia(ctx, c.Settings.Via); err != nil {
		return nil, err
	}
	if err := s.checkSource(c.Source()); err != nil {
		return nil, err
	}
	// A changed connection hasn't been tried yet.
	c.CheckTime = time.Time{}
	c, err = s.store.UpdateConnection(ctx, c)
	if errors.Is(err, store.ErrConnectionTaken) {
		return nil, connect.NewError(connect.CodeAlreadyExists, fmt.Errorf("There's already a connection called %q. Pick another name.", req.Msg.GetName()))
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	uses, err := s.store.ConnectionUses(ctx, c.ID)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "connection.update", c.Name, conns.Summary(c.Kind, c.Settings))
	return connect.NewResponse(&mimirv1.UpdateConnectionResponse{Connection: connectionProto(c, len(uses))}), nil
}

func (s *Service) DeleteConnection(ctx context.Context, req *connect.Request[mimirv1.DeleteConnectionRequest]) (*connect.Response[mimirv1.DeleteConnectionResponse], error) {
	p, _ := auth.From(ctx)
	c, err := s.getConnection(ctx, req.Msg.GetId())
	if err != nil {
		return nil, err
	}
	err = s.store.DeleteConnection(ctx, c.ID)
	if errors.Is(err, store.ErrConnectionInUse) {
		return nil, connect.NewError(connect.CodeFailedPrecondition, errors.New("Something still reads through this connection. Move it to another connection or delete it first."))
	}
	if err != nil && !errors.Is(err, store.ErrNotFound) {
		return nil, s.internal(ctx, err)
	}
	s.audit(ctx, p.Actor(), "connection.delete", c.Name, "")
	return connect.NewResponse(&mimirv1.DeleteConnectionResponse{}), nil
}

// TestConnection tries a connection. Testing a saved one, unchanged or
// with its secret kept, records how it went.
func (s *Service) TestConnection(ctx context.Context, req *connect.Request[mimirv1.TestConnectionRequest]) (*connect.Response[mimirv1.TestConnectionResponse], error) {
	m := req.Msg
	var saved *store.Connection
	kind, secret := m.GetKind(), m.GetSecret()
	if m.GetId() != "" {
		c, err := s.getConnection(ctx, m.GetId())
		if err != nil {
			return nil, err
		}
		saved, kind = &c, c.Kind
		if m.GetSettings() == nil || m.GetKeepSecret() {
			secret = c.Secret
		}
	}
	var set conns.Settings
	if m.GetSettings() == nil && saved != nil {
		set = saved.Settings
	} else {
		var err error
		if set, err = cleanConnection(kind, m.GetSettings(), secret); err != nil {
			return nil, err
		}
	}
	res, err := s.tryConnection(ctx, kind, set, secret, strings.TrimSpace(m.GetPath()))
	if err != nil {
		return nil, err
	}
	// Record the test only when it was of the connection as saved.
	if saved != nil && (m.GetSettings() == nil || sameSettings(set, saved.Settings) && secret == saved.Secret) {
		if err := s.store.SetConnectionCheck(ctx, saved.ID, res.Ok, res.Message, time.Now()); err != nil {
			s.log.ErrorContext(ctx, "recording a connection test failed", "error", err)
		}
	}
	return connect.NewResponse(res), nil
}

// tryConnection connects and says what it found. A connection that
// doesn't work is a result, not an error, so people can read why.
func (s *Service) tryConnection(ctx context.Context, kind string, set conns.Settings, secret, path string) (*mimirv1.TestConnectionResponse, error) {
	failed := func(err error) (*mimirv1.TestConnectionResponse, error) {
		var msg string
		switch {
		case errors.Is(err, dbsource.ErrBadQuery):
			msg = strings.TrimPrefix(err.Error(), "dbsource: bad query: ")
		case errors.Is(err, s3source.ErrBad):
			msg = strings.TrimPrefix(err.Error(), "s3source: bad request: ")
		default:
			return nil, s.internal(ctx, err)
		}
		return &mimirv1.TestConnectionResponse{Message: sentence(msg)}, nil
	}
	switch {
	case conns.Database(kind):
		driver, dsn := conns.Source(kind, set, secret)
		if err := s.checkSource(driver, dsn); err != nil {
			return nil, err
		}
		tables, err := dbsource.Tables(ctx, driver, dsn, s.store.RefuseOwnDatabase)
		if err != nil {
			return failed(err)
		}
		msg := fmt.Sprintf("Connected. This user can read %d tables.", len(tables))
		if len(tables) == 1 {
			msg = "Connected. This user can read 1 table."
		}
		return &mimirv1.TestConnectionResponse{Ok: true, Message: msg, Tables: int32(len(tables))}, nil
	case conns.Storage(kind):
		cl, err := s3source.New(conns.StorageConn(kind, set, secret))
		if err != nil {
			return failed(err)
		}
		objs, err := cl.List(ctx, path, 1000)
		if err != nil {
			return failed(err)
		}
		msg := fmt.Sprintf("Connected. Found %d files.", len(objs))
		switch {
		case len(objs) == 1:
			msg = "Connected. Found 1 file."
		case len(objs) >= 1000:
			msg = "Connected. Found more than 1,000 files."
		}
		return &mimirv1.TestConnectionResponse{Ok: true, Message: msg, Files: int64(len(objs))}, nil
	case kind == "webapi":
		r, err := dbsource.TestAPI(ctx, conns.API(set, secret), path, training.MaxRows)
		if err != nil {
			return failed(err)
		}
		res := &mimirv1.TestConnectionResponse{Ok: true, Columns: r.Columns, Rows: int64(len(r.Rows)), Found: r.Found}
		res.Message = fmt.Sprintf("Connected. Read %d rows.", len(r.Rows))
		if len(r.Rows) == 1 {
			res.Message = "Connected. Read 1 row."
		}
		for _, row := range r.Rows[:min(5, len(r.Rows))] {
			res.Sample = append(res.Sample, &mimirv1.Row{Values: row})
		}
		return res, nil
	}
	return nil, invalid("Choose what to connect.")
}

func (s *Service) ParseConnectionString(_ context.Context, req *connect.Request[mimirv1.ParseConnectionStringRequest]) (*connect.Response[mimirv1.ParseConnectionStringResponse], error) {
	set, secret, err := conns.Parse(req.Msg.GetKind(), strings.TrimSpace(req.Msg.GetConnectionString()))
	if err != nil {
		return nil, badConnection(err)
	}
	return connect.NewResponse(&mimirv1.ParseConnectionStringResponse{Settings: settingsProto(set), Secret: secret}), nil
}

// ListTables lists what a saved database connection can read.
func (s *Service) ListTables(ctx context.Context, req *connect.Request[mimirv1.ListTablesRequest]) (*connect.Response[mimirv1.ListTablesResponse], error) {
	driver, dsn, err := s.databaseSource(ctx, req.Msg.GetConnectionId())
	if err != nil {
		return nil, err
	}
	tables, err := dbsource.Tables(ctx, driver, dsn, s.store.RefuseOwnDatabase)
	if err != nil {
		return nil, s.mapQuery(ctx, err)
	}
	res := &mimirv1.ListTablesResponse{}
	for _, t := range tables {
		pt := &mimirv1.DbTable{Name: t.Name, Rows: t.Rows}
		for _, c := range t.Columns {
			pt.Columns = append(pt.Columns, &mimirv1.DbColumn{Name: c.Name, Type: c.Type, Kind: c.Kind, Nullable: c.Nullable,
				Key: c.Key, Indexed: c.Indexed, Large: c.Large, RefTable: c.RefTable, RefColumn: c.RefColumn})
		}
		res.Tables = append(res.Tables, pt)
	}
	return connect.NewResponse(res), nil
}

// BuildQuery writes the SQL for what was picked, in the connection's
// dialect.
func (s *Service) BuildQuery(ctx context.Context, req *connect.Request[mimirv1.BuildQueryRequest]) (*connect.Response[mimirv1.BuildQueryResponse], error) {
	c, err := s.getConnection(ctx, req.Msg.GetConnectionId())
	if err != nil {
		return nil, err
	}
	if !conns.Database(c.Kind) {
		return nil, invalid("Pick a database connection to build a query.")
	}
	sp := req.Msg.GetSpec()
	spec := dbsource.Spec{Table: sp.GetTable(), Columns: sp.GetColumns(), OrderBy: sp.GetOrderBy(), Desc: sp.GetDesc(), Limit: sp.GetLimit()}
	if j := sp.GetJoin(); j != nil && j.GetTable() != "" {
		spec.Join = &dbsource.Join{Table: j.GetTable(), Column: j.GetColumn(), Ref: j.GetRef(), Columns: j.GetColumns()}
	}
	for _, f := range sp.GetFilters() {
		spec.Filters = append(spec.Filters, dbsource.Filter{Column: f.GetColumn(), Op: f.GetOp(), Value: f.GetValue(), Unit: f.GetUnit()})
	}
	for _, r := range sp.GetRenames() {
		spec.Renames = append(spec.Renames, dbsource.Rename{Column: r.GetColumn(), Joined: r.GetJoined(), Name: r.GetName()})
	}
	for _, m := range sp.GetMeasures() {
		spec.Measures = append(spec.Measures, dbsource.Measure{Fn: m.GetFn(), Column: m.GetColumn(), Joined: m.GetJoined(), Name: m.GetName()})
	}
	q, err := dbsource.Build(c.Kind, spec)
	if err != nil {
		return nil, s.mapQuery(ctx, err)
	}
	return connect.NewResponse(&mimirv1.BuildQueryResponse{Query: q}), nil
}

// CheckQuery plans a query without running it and says how to make it
// faster.
func (s *Service) CheckQuery(ctx context.Context, req *connect.Request[mimirv1.CheckQueryRequest]) (*connect.Response[mimirv1.CheckQueryResponse], error) {
	driver, dsn, err := s.databaseSource(ctx, req.Msg.GetConnectionId())
	if err != nil {
		return nil, err
	}
	query := strings.TrimSpace(req.Msg.GetQuery())
	if query == "" {
		return nil, invalid("Write or build a query first.")
	}
	tables, err := dbsource.Tables(ctx, driver, dsn, s.store.RefuseOwnDatabase)
	if err != nil {
		return nil, s.mapQuery(ctx, err)
	}
	plan, err := dbsource.Explain(ctx, driver, dsn, query, tables, s.store.RefuseOwnDatabase)
	if err != nil {
		return nil, s.mapQuery(ctx, err)
	}
	tips := dbsource.Advise(dbsource.Advice{Driver: dbsource.Dialect(driver, dsn), Query: query, Plan: plan, Tables: tables,
		Target: strings.TrimSpace(req.Msg.GetTarget()), KeepLearning: req.Msg.GetKeepLearning()})
	res := &mimirv1.CheckQueryResponse{RowsRead: plan.RowsRead, RowsOut: plan.RowsOut}
	for _, st := range plan.Steps {
		res.Steps = append(res.Steps, &mimirv1.PlanStep{Kind: st.Kind, Table: st.Table, Rows: st.Rows, Columns: st.Columns})
	}
	for _, t := range tips {
		res.Tips = append(res.Tips, &mimirv1.QueryTip{Level: t.Level, Kind: t.Kind, Title: t.Title, Why: t.Why, Sql: t.SQL, Query: t.Query})
	}
	return connect.NewResponse(res), nil
}

// PreviewQuery runs a query read-only and gives back its first rows,
// what each column holds and how many rows there are.
func (s *Service) PreviewQuery(ctx context.Context, req *connect.Request[mimirv1.PreviewQueryRequest]) (*connect.Response[mimirv1.PreviewQueryResponse], error) {
	driver, dsn, err := s.databaseSource(ctx, req.Msg.GetConnectionId())
	if err != nil {
		return nil, err
	}
	query := strings.TrimSpace(req.Msg.GetQuery())
	if query == "" {
		return nil, invalid("Write or build a query first.")
	}
	p, err := dbsource.PreviewQuery(ctx, driver, dsn, query, s.store.RefuseOwnDatabase)
	if err != nil {
		return nil, s.mapQuery(ctx, err)
	}
	res := &mimirv1.PreviewQueryResponse{Rows: p.Total}
	for i, c := range p.Columns {
		res.Columns = append(res.Columns, &mimirv1.PreviewColumn{Name: c, Kind: p.Kinds[i]})
	}
	for _, r := range p.Rows {
		res.Sample = append(res.Sample, &mimirv1.PreviewRow{Values: r})
	}
	return connect.NewResponse(res), nil
}

// getConnection returns a connection of the caller's team; others read
// as missing.
func (s *Service) getConnection(ctx context.Context, id string) (store.Connection, error) {
	missing := connect.NewError(connect.CodeNotFound, errors.New("No such connection."))
	if !store.ValidID(id) {
		return store.Connection{}, missing
	}
	c, err := s.store.GetConnection(ctx, id)
	if errors.Is(err, store.ErrNotFound) {
		return store.Connection{}, missing
	}
	if err != nil {
		return store.Connection{}, s.internal(ctx, err)
	}
	if p, _ := auth.From(ctx); c.TeamID != p.Team() {
		return store.Connection{}, missing
	}
	return c, nil
}

// databaseSource returns the driver and DSN of a saved database
// connection, checked against the server's own data.
func (s *Service) databaseSource(ctx context.Context, id string) (driver, dsn string, err error) {
	c, err := s.getConnection(ctx, id)
	if err != nil {
		return "", "", err
	}
	if !conns.Database(c.Kind) {
		return "", "", invalid("Pick a database connection.")
	}
	driver, dsn = c.Source()
	if err := s.checkSource(driver, dsn); err != nil {
		return "", "", err
	}
	return driver, dsn, nil
}

// useConnection swaps a saved connection named in a request for the
// driver and DSN it reads with, and returns its id. A request without
// one is returned as it is.
func (s *Service) useConnection(ctx context.Context, conn *mimirv1.Connection) (*mimirv1.Connection, string, error) {
	id := conn.GetConnectionId()
	if id == "" {
		return conn, "", nil
	}
	c, err := s.getConnection(ctx, id)
	if err != nil {
		return nil, "", err
	}
	if !conns.Database(c.Kind) && c.Kind != "webapi" {
		return nil, "", invalid("%q is storage. Pick a database or a web API.", c.Name)
	}
	driver, dsn := c.Source()
	return &mimirv1.Connection{Driver: driver, Dsn: dsn, ConnectionId: c.ID}, c.ID, nil
}

// useBucket is useConnection for storage.
func (s *Service) useBucket(ctx context.Context, b *mimirv1.Bucket) (*mimirv1.Bucket, string, error) {
	id := b.GetConnectionId()
	if id == "" {
		return b, "", nil
	}
	c, err := s.getConnection(ctx, id)
	if err != nil {
		return nil, "", err
	}
	if !conns.Storage(c.Kind) {
		return nil, "", invalid("%q isn't storage. Pick a storage connection.", c.Name)
	}
	sc := conns.StorageConn(c.Kind, c.Settings, c.Secret)
	return &mimirv1.Bucket{Provider: sc.Provider, Endpoint: sc.Endpoint, Region: sc.Region, AccountId: sc.AccountID,
		Bucket: sc.Bucket, AccessKeyId: sc.AccessKeyID, SecretAccessKey: sc.SecretAccessKey, ConnectionId: c.ID}, c.ID, nil
}

// checkVia makes sure the workers a connection reads through exist. They
// needn't be connected: a read waits a little for one, then says so.
func (s *Service) checkVia(ctx context.Context, via []string) error {
	for _, id := range via {
		if _, err := s.store.GetWorker(ctx, id); errors.Is(err, store.ErrNotFound) {
			return invalid("One of the workers picked to read this database was deleted. Pick another.")
		} else if err != nil {
			return s.internal(ctx, err)
		}
	}
	return nil
}

// checkSource refuses the server's own database and files: they hold
// password hashes and sessions.
func (s *Service) checkSource(driver, dsn string) error {
	dsn = strings.TrimSpace(dsn)
	if driver == dbsource.Remote {
		// The worker opens the database on its own network, never a
		// file of this server; it may still reach the server's database.
		r, err := dbsource.ParseRemote(dsn)
		if err != nil {
			return invalid("%s", sentence(strings.TrimPrefix(err.Error(), "dbsource: bad query: ")))
		}
		driver, dsn = r.Driver, strings.TrimSpace(r.DSN)
	}
	if driver == "sqlite" {
		path, ok := sqlitePath(dsn)
		if !ok {
			return invalid("That file path isn't valid.")
		}
		abs, err := filepath.Abs(path)
		if err != nil {
			return invalid("That file path isn't valid.")
		}
		if real, err := filepath.EvalSymlinks(abs); err == nil {
			abs = real
		}
		data, _ := filepath.Abs(s.store.Dir())
		if real, err := filepath.EvalSymlinks(data); err == nil {
			data = real
		}
		if abs == data || strings.HasPrefix(abs, data+string(filepath.Separator)) {
			return invalid("That file is part of this server's own data. Point at another database.")
		}
	}
	if driver == "postgres" && s.store.IsOwnDatabase(dsn) {
		return invalid("That is this server's own database. Point at another database.")
	}
	return nil
}

// mapQuery turns a dbsource error people can fix into a message.
func (s *Service) mapQuery(ctx context.Context, err error) error {
	if errors.Is(err, dbsource.ErrBadQuery) {
		return invalid("%s", sentence(strings.TrimPrefix(err.Error(), "dbsource: bad query: ")))
	}
	return s.internal(ctx, err)
}

// cleanConnection checks a connection's fields by its kind.
func cleanConnection(kind string, p *mimirv1.ConnectionSettings, secret string) (conns.Settings, error) {
	set, err := conns.Clean(kind, settingsOf(p), secret)
	if err != nil {
		return conns.Settings{}, badConnection(err)
	}
	return set, nil
}

func badConnection(err error) error {
	if errors.Is(err, conns.ErrBad) {
		return invalid("%s", sentence(strings.TrimPrefix(err.Error(), "conns: bad connection: ")))
	}
	return invalid("%s", sentence(err.Error()))
}

func sameSettings(a, b conns.Settings) bool {
	if len(a.Headers) == 0 {
		a.Headers = nil
	}
	if len(b.Headers) == 0 {
		b.Headers = nil
	}
	if len(a.Via) == 0 {
		a.Via = nil
	}
	if len(b.Via) == 0 {
		b.Via = nil
	}
	return reflect.DeepEqual(a, b)
}

func settingsOf(p *mimirv1.ConnectionSettings) conns.Settings {
	return conns.Settings{Host: p.GetHost(), Port: int(p.GetPort()), Database: p.GetDatabase(), User: p.GetUser(), SSL: p.GetSsl(),
		Path: p.GetPath(), Raw: p.GetRaw(), Endpoint: p.GetEndpoint(), Region: p.GetRegion(), AccountID: p.GetAccountId(),
		Bucket: p.GetBucket(), AccessKeyID: p.GetAccessKeyId(), Address: p.GetAddress(), Auth: p.GetAuth(), KeyIn: p.GetKeyIn(),
		KeyName: p.GetKeyName(), Username: p.GetUsername(), Headers: p.GetHeaders(), Via: p.GetVia()}
}

func settingsProto(s conns.Settings) *mimirv1.ConnectionSettings {
	return &mimirv1.ConnectionSettings{Host: s.Host, Port: int32(s.Port), Database: s.Database, User: s.User, Ssl: s.SSL,
		Path: s.Path, Raw: s.Raw, Endpoint: s.Endpoint, Region: s.Region, AccountId: s.AccountID, Bucket: s.Bucket,
		AccessKeyId: s.AccessKeyID, Address: s.Address, Auth: s.Auth, KeyIn: s.KeyIn, KeyName: s.KeyName,
		Username: s.Username, Headers: s.Headers, Via: s.Via}
}

// connectionProto is a connection for clients: never its secret.
func connectionProto(c store.Connection, uses int) *mimirv1.SavedConnection {
	out := &mimirv1.SavedConnection{Id: c.ID, Name: c.Name, Kind: c.Kind, Settings: settingsProto(c.Settings),
		HasSecret: c.Secret != "", Summary: conns.Summary(c.Kind, c.Settings), CheckOk: c.CheckOK,
		CheckMessage: c.CheckMessage, Uses: int32(uses), CreatedBy: c.CreatedBy, CreateTime: timestamppb.New(c.Created)}
	if !c.CheckTime.IsZero() {
		out.CheckTime = timestamppb.New(c.CheckTime)
	}
	return out
}
