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

// Package conns turns a saved connection's fields into what the data
// sources take: a driver and DSN for a database, a storage connection, or
// a web API's. It also reads a pasted connection string back into fields.
package conns

import (
	"errors"
	"fmt"
	"net"
	"net/url"
	"slices"
	"strconv"
	"strings"

	"github.com/go-sql-driver/mysql"

	"github.com/gsoultan/mimir-server/internal/dbsource"
	"github.com/gsoultan/mimir-server/internal/s3source"
)

// ErrBad is a connection a person can fix; its text says how.
var ErrBad = errors.New("conns: bad connection")

func bad(format string, a ...any) error {
	return fmt.Errorf("%w: %s", ErrBad, fmt.Sprintf(format, a...))
}

// Kinds lists what can be connected, by the name the API uses.
var Kinds = []string{"postgres", "mysql", "sqlite", "s3", "r2", "other", "webapi"}

// Database reports whether a kind is a database, which runs queries.
func Database(kind string) bool { return kind == "postgres" || kind == "mysql" || kind == "sqlite" }

// Storage reports whether a kind is S3-compatible storage.
func Storage(kind string) bool { return kind == "s3" || kind == "r2" || kind == "other" }

// Settings are the fields of a connection that people can see again.
// Which ones matter depends on the kind. The password, secret access key
// or API key is kept apart, sealed.
type Settings struct {
	// Databases.
	Host     string `json:"host,omitempty"`
	Port     int    `json:"port,omitempty"`
	Database string `json:"database,omitempty"`
	User     string `json:"user,omitempty"`
	// SSL is "prefer", "require" or "disable".
	SSL string `json:"ssl,omitempty"`
	// Path is a SQLite file on the server.
	Path string `json:"path,omitempty"`
	// Raw: a connection string that didn't read as fields, kept whole as
	// the secret. Connections moved over from before saved connections
	// can be like this.
	Raw bool `json:"raw,omitempty"`

	// Storage.
	Endpoint    string `json:"endpoint,omitempty"`
	Region      string `json:"region,omitempty"`
	AccountID   string `json:"account_id,omitempty"`
	Bucket      string `json:"bucket,omitempty"`
	AccessKeyID string `json:"access_key_id,omitempty"`

	// Web APIs.
	Address  string            `json:"address,omitempty"`
	Auth     string            `json:"auth,omitempty"`
	KeyIn    string            `json:"key_in,omitempty"`
	KeyName  string            `json:"key_name,omitempty"`
	Username string            `json:"username,omitempty"`
	Headers  map[string]string `json:"headers,omitempty"`

	// Via names the workers, by id, that read a PostgreSQL or MySQL
	// database for the console, one only machines on their network
	// reach. Empty: the console connects itself.
	Via []string `json:"via,omitempty"`
}

// MaxVia is the most workers one connection reads through.
const MaxVia = 8

// cleanVia trims and de-duplicates the workers a connection reads
// through, keeping their order.
func cleanVia(kind string, via []string) ([]string, error) {
	var out []string
	for _, id := range via {
		if id = strings.TrimSpace(id); id != "" && !slices.Contains(out, id) {
			out = append(out, id)
		}
	}
	if len(out) == 0 {
		return nil, nil
	}
	if !dbsource.RemoteDriver(kind) {
		return nil, bad("only a PostgreSQL or MySQL database can be read through a worker")
	}
	if len(out) > MaxVia {
		return nil, bad("pick at most %d workers to read it", MaxVia)
	}
	return out, nil
}

// DefaultPort is the port a database kind listens on unless changed.
func DefaultPort(kind string) int {
	switch kind {
	case "postgres":
		return 5432
	case "mysql":
		return 3306
	}
	return 0
}

// Clean trims the fields and fills in defaults, and checks that what the
// kind needs is there. secret is the password, key or connection
// string that goes with it.
func Clean(kind string, s Settings, secret string) (Settings, error) {
	trim := func(p *string) { *p = strings.TrimSpace(*p) }
	for _, p := range []*string{&s.Host, &s.Database, &s.User, &s.SSL, &s.Path, &s.Endpoint, &s.Region, &s.AccountID,
		&s.Bucket, &s.AccessKeyID, &s.Address, &s.Auth, &s.KeyIn, &s.KeyName, &s.Username} {
		trim(p)
	}
	via, err := cleanVia(kind, s.Via)
	if err != nil {
		return s, err
	}
	switch kind {
	case "postgres", "mysql":
		if s.Raw {
			if secret == "" {
				return s, bad("the connection string is empty")
			}
			return Settings{Raw: true, Via: via}, nil
		}
		if s.Host == "" {
			return s, bad("give the server address")
		}
		if strings.ContainsAny(s.Host, "/@ ") {
			return s, bad("the server address is just a host name or IP address, like db.example.com")
		}
		if s.Port == 0 {
			s.Port = DefaultPort(kind)
		}
		if s.Port < 1 || s.Port > 65535 {
			return s, bad("the port is a number from 1 to 65535")
		}
		if s.Database == "" {
			return s, bad("name the database")
		}
		if s.User == "" {
			return s, bad("give the user name")
		}
		switch s.SSL {
		case "":
			s.SSL = "prefer"
		case "prefer", "require", "disable":
		default:
			return s, bad("choose whether to use a secure connection")
		}
		return Settings{Host: s.Host, Port: s.Port, Database: s.Database, User: s.User, SSL: s.SSL, Via: via}, nil
	case "sqlite":
		if s.Path == "" {
			return s, bad("give the path to the database file on the server")
		}
		return Settings{Path: s.Path}, nil
	case "s3", "r2", "other":
		out := Settings{Bucket: s.Bucket, AccessKeyID: s.AccessKeyID, Region: s.Region}
		switch kind {
		case "r2":
			out.AccountID = s.AccountID
		case "other":
			out.Endpoint = s.Endpoint
		}
		if _, err := s3source.New(storage(kind, out, secret)); err != nil {
			return s, bad("%s", strings.TrimPrefix(err.Error(), "s3source: bad request: "))
		}
		return out, nil
	case "webapi":
		if s.Auth == "" {
			s.Auth = "none"
		}
		out := Settings{Address: s.Address, Auth: s.Auth, Headers: s.Headers}
		switch s.Auth {
		case "key":
			out.KeyIn, out.KeyName = s.KeyIn, s.KeyName
		case "basic":
			out.Username = s.Username
		}
		if err := api(out, secret).Check(); err != nil {
			return s, bad("%s", strings.TrimPrefix(err.Error(), "dbsource: bad query: "))
		}
		return out, nil
	}
	return s, bad("choose what to connect")
}

// Source is what a data source takes: the driver name as datasets store
// it and the DSN, which holds the secret. A database read through
// workers is dbsource.Remote, its DSN naming them and their own.
func Source(kind string, s Settings, secret string) (driver, dsn string) {
	if len(s.Via) > 0 && dbsource.RemoteDriver(kind) {
		direct := s
		direct.Via = nil
		d, dsn := Source(kind, direct, secret)
		return dbsource.Remote, dbsource.RemoteSource{Workers: s.Via, Driver: d, DSN: dsn}.JSON()
	}
	switch kind {
	case "postgres":
		if s.Raw {
			return kind, secret
		}
		u := url.URL{Scheme: "postgres", User: url.UserPassword(s.User, secret), Host: net.JoinHostPort(s.Host, strconv.Itoa(s.Port)), Path: "/" + s.Database}
		if s.SSL != "" {
			u.RawQuery = "sslmode=" + s.SSL
		}
		return kind, u.String()
	case "mysql":
		if s.Raw {
			return kind, secret
		}
		c := mysql.NewConfig()
		c.User, c.Passwd, c.Net, c.Addr, c.DBName = s.User, secret, "tcp", net.JoinHostPort(s.Host, strconv.Itoa(s.Port)), s.Database
		c.TLSConfig = map[string]string{"prefer": "preferred", "require": "true", "disable": "false"}[s.SSL]
		return kind, c.FormatDSN()
	case "sqlite":
		return kind, s.Path
	case "s3", "r2", "other":
		return s3source.Driver, storage(kind, s, secret).JSON()
	case "webapi":
		return dbsource.WebAPI, api(s, secret).JSON()
	}
	return "", ""
}

func storage(kind string, s Settings, secret string) s3source.Conn {
	return s3source.Conn{Provider: kind, Endpoint: s.Endpoint, Region: s.Region, AccountID: s.AccountID,
		Bucket: s.Bucket, AccessKeyID: s.AccessKeyID, SecretAccessKey: secret}
}

// StorageConn returns a storage kind's connection.
func StorageConn(kind string, s Settings, secret string) s3source.Conn {
	return storage(kind, s, secret)
}

// API returns a web API's connection.
func API(s Settings, secret string) dbsource.APIConn { return api(s, secret) }

func api(s Settings, secret string) dbsource.APIConn {
	return dbsource.APIConn{Address: s.Address, Auth: s.Auth, KeyIn: s.KeyIn, KeyName: s.KeyName,
		Username: s.Username, Secret: secret, Headers: s.Headers}
}

// Parse reads a pasted connection string into fields and the secret. A
// PostgreSQL string that isn't a URL (key=value form) is kept whole.
func Parse(kind, dsn string) (Settings, string, error) {
	dsn = strings.TrimSpace(dsn)
	if dsn == "" {
		return Settings{}, "", bad("paste a connection string")
	}
	switch kind {
	case "postgres":
		u, err := url.Parse(dsn)
		if err != nil || (u.Scheme != "postgres" && u.Scheme != "postgresql") {
			if strings.Contains(dsn, "=") {
				return Settings{Raw: true}, dsn, nil
			}
			return Settings{}, "", bad("a PostgreSQL connection string starts with postgres://")
		}
		s := Settings{Host: u.Hostname(), Database: strings.TrimPrefix(u.Path, "/"), SSL: "prefer"}
		if p := u.Port(); p != "" {
			s.Port, _ = strconv.Atoi(p)
		}
		if strings.Contains(s.Host, ",") || u.Query().Has("host") {
			return Settings{Raw: true}, dsn, nil
		}
		pass := ""
		if u.User != nil {
			s.User = u.User.Username()
			pass, _ = u.User.Password()
		}
		q := u.Query()
		switch q.Get("sslmode") {
		case "require", "verify-ca", "verify-full":
			s.SSL = "require"
		case "disable":
			s.SSL = "disable"
		}
		// Anything else the string sets would be lost as fields.
		q.Del("sslmode")
		if len(q) > 0 {
			return Settings{Raw: true}, dsn, nil
		}
		return s, pass, nil
	case "mysql":
		c, err := mysql.ParseDSN(strings.TrimPrefix(dsn, "mysql://"))
		if err != nil {
			return Settings{}, "", bad("that isn't a MySQL connection string, like user:password@tcp(db.example.com:3306)/shop")
		}
		if c.Net != "tcp" {
			return Settings{Raw: true}, dsn, nil
		}
		host, port, err := net.SplitHostPort(c.Addr)
		if err != nil {
			host, port = c.Addr, "3306"
		}
		s := Settings{Host: host, Database: c.DBName, User: c.User, SSL: "prefer"}
		s.Port, _ = strconv.Atoi(port)
		switch c.TLSConfig {
		case "true", "skip-verify":
			s.SSL = "require"
		case "false":
			s.SSL = "disable"
		}
		return s, c.Passwd, nil
	case "sqlite":
		return Settings{Path: strings.TrimPrefix(dsn, "file:")}, "", nil
	}
	return Settings{}, "", bad("only databases have a connection string")
}

// Summary says where a connection points, without its secret, like
// "db.example.com:5432 / shop".
func Summary(kind string, s Settings) string {
	switch kind {
	case "postgres", "mysql":
		if s.Raw {
			return "connection string"
		}
		return fmt.Sprintf("%s:%d / %s", s.Host, s.Port, s.Database)
	case "sqlite":
		return s.Path
	case "s3", "r2", "other":
		return "bucket " + s.Bucket
	case "webapi":
		return s.Address
	}
	return ""
}

// FromSource reads a stored driver and DSN, as datasets made before saved
// connections hold them, into a kind, fields and secret.
func FromSource(driver, dsn string) (kind string, s Settings, secret string, err error) {
	switch driver {
	case dbsource.Remote:
		r, err := dbsource.ParseRemote(dsn)
		if err != nil {
			return "", Settings{}, "", err
		}
		kind, s, secret, err = FromSource(r.Driver, r.DSN)
		s.Via = r.Workers
		return kind, s, secret, err
	case "postgres", "mysql", "sqlite":
		s, secret, err = Parse(driver, dsn)
		if err != nil {
			s, secret, err = Settings{Raw: true}, dsn, nil
		}
		return driver, s, secret, nil
	case s3source.Driver:
		c, err := s3source.Parse(dsn)
		if err != nil {
			return "", Settings{}, "", err
		}
		kind = c.Provider
		if kind == "" {
			kind = "s3"
		}
		return kind, Settings{Endpoint: c.Endpoint, Region: c.Region, AccountID: c.AccountID, Bucket: c.Bucket, AccessKeyID: c.AccessKeyID}, c.SecretAccessKey, nil
	case dbsource.WebAPI:
		c, err := dbsource.ParseAPI(dsn)
		if err != nil {
			return "", Settings{}, "", err
		}
		return "webapi", Settings{Address: c.Address, Auth: c.Auth, KeyIn: c.KeyIn, KeyName: c.KeyName, Username: c.Username, Headers: c.Headers}, c.Secret, nil
	}
	return "", Settings{}, "", bad("unknown driver %q", driver)
}

// Name suggests a name for a connection moved over from a stored DSN.
func Name(kind string, s Settings) string {
	switch kind {
	case "postgres", "mysql":
		if s.Raw || s.Database == "" {
			return map[string]string{"postgres": "PostgreSQL database", "mysql": "MySQL database"}[kind]
		}
		return s.Database + " on " + s.Host
	case "sqlite":
		parts := strings.Split(s.Path, "/")
		return parts[len(parts)-1]
	case "s3", "r2", "other":
		return "Bucket " + s.Bucket
	case "webapi":
		if u, err := url.Parse(s.Address); err == nil && u.Host != "" {
			return u.Host
		}
	}
	return "Connection"
}
