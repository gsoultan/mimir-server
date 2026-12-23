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

package dbsource

import (
	"bytes"
	"context"
	"encoding/csv"
	"encoding/json"
	"fmt"
	"io"
	"net"
	"net/http"
	"net/url"
	"sort"
	"strings"
	"time"

	"github.com/gsoultan/mimir-server/internal/netguard"
	"github.com/gsoultan/mimir-server/internal/tidy"
)

// WebAPI is the driver name for rows read from a web API: the
// connection is an APIConn as JSON and the query is the path to call.
const WebAPI = "webapi"

// MaxAPIBytes bounds one answer from a web API.
const MaxAPIBytes = 64 << 20

// APIConn is how to call a web API.
type APIConn struct {
	// Address is the start of every address called, like
	// https://api.example.com/v1.
	Address string `json:"address"`
	// Auth is "none", "key" (an API key in a header or the address),
	// "bearer" (Authorization: Bearer) or "basic" (user and password).
	Auth string `json:"auth"`
	// KeyIn is "header" or "query", and KeyName the header or parameter
	// name, for Auth "key".
	KeyIn   string `json:"key_in,omitempty"`
	KeyName string `json:"key_name,omitempty"`
	// Username is for Auth "basic".
	Username string `json:"username,omitempty"`
	// Secret is the key, token or password.
	Secret string `json:"secret,omitempty"`
	// Headers are sent with every call.
	Headers map[string]string `json:"headers,omitempty"`
}

// JSON is the connection as stored in a DSN column.
func (c APIConn) JSON() string {
	b, _ := json.Marshal(c)
	return string(b)
}

// ParseAPI reads a connection stored by JSON.
func ParseAPI(s string) (APIConn, error) {
	var c APIConn
	if err := json.Unmarshal([]byte(s), &c); err != nil {
		return APIConn{}, fmt.Errorf("%w: the web API connection isn't valid", ErrBadQuery)
	}
	return c, nil
}

// Check says what is wrong with the connection, in words for people.
func (c APIConn) Check() error {
	u, err := url.Parse(strings.TrimSpace(c.Address))
	if err != nil || (u.Scheme != "https" && u.Scheme != "http") || u.Host == "" {
		return fmt.Errorf("%w: the address should start with https:// and name a server", ErrBadQuery)
	}
	if u.User != nil {
		return fmt.Errorf("%w: put the user and password in their own fields, not in the address", ErrBadQuery)
	}
	switch c.Auth {
	case "", "none":
	case "key":
		if strings.TrimSpace(c.KeyName) == "" {
			return fmt.Errorf("%w: name the header or address parameter the key goes in", ErrBadQuery)
		}
		if c.KeyIn != "header" && c.KeyIn != "query" {
			return fmt.Errorf("%w: send the key in a header or in the address", ErrBadQuery)
		}
		if c.Secret == "" {
			return fmt.Errorf("%w: the key is empty", ErrBadQuery)
		}
	case "bearer":
		if c.Secret == "" {
			return fmt.Errorf("%w: the token is empty", ErrBadQuery)
		}
	case "basic":
		if c.Username == "" {
			return fmt.Errorf("%w: the user name is empty", ErrBadQuery)
		}
	default:
		return fmt.Errorf("%w: choose how the API signs in", ErrBadQuery)
	}
	for k := range c.Headers {
		if !validHeader(k) {
			return fmt.Errorf("%w: %q isn't a header name", ErrBadQuery, k)
		}
	}
	return nil
}

// validHeader accepts an HTTP header name a person may set; the ones the
// client manages itself are refused.
func validHeader(k string) bool {
	if k == "" {
		return false
	}
	for _, r := range k {
		if !(r == '-' || r == '_' || (r >= 'a' && r <= 'z') || (r >= 'A' && r <= 'Z') || (r >= '0' && r <= '9')) {
			return false
		}
	}
	switch strings.ToLower(k) {
	case "host", "content-length", "transfer-encoding", "connection", "cookie":
		return false
	}
	return true
}

// target joins the address and a path into the URL to call. The path
// stays under the address: an absolute URL to another server is refused.
func (c APIConn) target(path string) (*url.URL, error) {
	base, err := url.Parse(strings.TrimSpace(c.Address))
	if err != nil {
		return nil, err
	}
	path = strings.TrimSpace(path)
	if strings.Contains(path, "://") || strings.HasPrefix(path, "//") {
		return nil, fmt.Errorf("%w: give a path like /orders, not a whole address", ErrBadQuery)
	}
	p, q, _ := strings.Cut(path, "?")
	u := *base
	if p != "" {
		u.Path = strings.TrimSuffix(base.Path, "/") + "/" + strings.TrimPrefix(p, "/")
	}
	vals := base.Query()
	extra, err := url.ParseQuery(q)
	if err != nil {
		return nil, fmt.Errorf("%w: the path's ?... part isn't valid", ErrBadQuery)
	}
	for k, vs := range extra {
		vals[k] = vs
	}
	if c.Auth == "key" && c.KeyIn == "query" {
		vals.Set(c.KeyName, c.Secret)
	}
	u.RawQuery = vals.Encode()
	return &u, nil
}

// apiClient reaches any address but a cloud's metadata service, like
// storage: an API on the local network is a fair thing to read.
var apiClient = &http.Client{
	Timeout: 2 * time.Minute,
	Transport: &http.Transport{
		Proxy:               http.ProxyFromEnvironment,
		DialContext:         (&net.Dialer{Timeout: 30 * time.Second, Control: netguard.Control(netguard.Metadata)}).DialContext,
		TLSHandshakeTimeout: 30 * time.Second,
	},
	CheckRedirect: func(req *http.Request, via []*http.Request) error {
		if len(via) >= 5 {
			return fmt.Errorf("too many redirects")
		}
		// Keys and tokens go only to the server they were given for.
		if req.URL.Host != via[0].URL.Host {
			return http.ErrUseLastResponse
		}
		return nil
	},
}

// call does one GET and returns the body and its content type.
func (c APIConn) call(ctx context.Context, path string) ([]byte, string, error) {
	if err := c.Check(); err != nil {
		return nil, "", err
	}
	u, err := c.target(path)
	if err != nil {
		return nil, "", err
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, u.String(), nil)
	if err != nil {
		return nil, "", fmt.Errorf("%w: %v", ErrBadQuery, err)
	}
	req.Header.Set("Accept", "application/json, text/csv;q=0.9, */*;q=0.5")
	req.Header.Set("User-Agent", "mimir-server")
	for k, v := range c.Headers {
		req.Header.Set(k, v)
	}
	switch c.Auth {
	case "key":
		if c.KeyIn == "header" {
			req.Header.Set(c.KeyName, c.Secret)
		}
	case "bearer":
		req.Header.Set("Authorization", "Bearer "+c.Secret)
	case "basic":
		req.SetBasicAuth(c.Username, c.Secret)
	}
	resp, err := apiClient.Do(req)
	if err != nil {
		return nil, "", fmt.Errorf("%w: couldn't reach the API: %v", ErrBadQuery, unwrapURL(err))
	}
	defer resp.Body.Close()
	body, err := io.ReadAll(io.LimitReader(resp.Body, MaxAPIBytes+1))
	if err != nil {
		return nil, "", fmt.Errorf("%w: the API stopped answering: %v", ErrBadQuery, err)
	}
	if len(body) > MaxAPIBytes {
		return nil, "", fmt.Errorf("%w: the answer is over %d MB; ask for fewer rows", ErrBadQuery, MaxAPIBytes>>20)
	}
	switch {
	case resp.StatusCode == http.StatusUnauthorized || resp.StatusCode == http.StatusForbidden:
		return nil, "", fmt.Errorf("%w: the API refused to sign in (%s); check the key", ErrBadQuery, resp.Status)
	case resp.StatusCode == http.StatusNotFound:
		return nil, "", fmt.Errorf("%w: nothing at that path (404)", ErrBadQuery)
	case resp.StatusCode >= 300:
		return nil, "", fmt.Errorf("%w: the API answered %s", ErrBadQuery, resp.Status)
	}
	return body, resp.Header.Get("Content-Type"), nil
}

func unwrapURL(err error) error {
	if u, ok := err.(*url.Error); ok {
		return u.Err
	}
	return err
}

// fetchAPI is Fetch for a web API: the path's answer, as JSON or CSV,
// turned into rows.
func fetchAPI(ctx context.Context, dsn, path string, limit, need int) (Result, error) {
	c, err := ParseAPI(dsn)
	if err != nil {
		return Result{}, err
	}
	if limit <= 0 || limit > MaxRows {
		limit = MaxRows
	}
	ctx, cancel := context.WithTimeout(ctx, Timeout)
	defer cancel()
	body, ctype, err := c.call(ctx, path)
	if err != nil {
		return Result{}, err
	}
	res, err := APIRows(body, ctype, limit)
	if err != nil {
		return Result{}, err
	}
	if len(res.Columns) < need {
		return Result{}, fewColumns
	}
	if len(res.Columns) > MaxColumns {
		return Result{}, fmt.Errorf("%w: at most %d columns", ErrBadQuery, MaxColumns)
	}
	return res, nil
}

// TestAPI calls the path and returns up to limit rows, with any number
// of columns: it checks a connection rather than making examples.
func TestAPI(ctx context.Context, c APIConn, path string, limit int) (Result, error) {
	return fetchAPI(ctx, c.JSON(), path, limit, 1)
}

// APIRows turns a web API's answer into rows. CSV is read as it is. In
// JSON the rows are the first list of objects found, looking at the
// answer itself, then its fields, then theirs; nested objects become
// "a.b" columns and lists stay as JSON text.
func APIRows(body []byte, contentType string, limit int) (Result, error) {
	trimmed := bytes.TrimSpace(body)
	if len(trimmed) == 0 {
		return Result{}, fmt.Errorf("%w: the API's answer is empty", ErrBadQuery)
	}
	if strings.Contains(contentType, "csv") || (trimmed[0] != '{' && trimmed[0] != '[') {
		return csvRows(trimmed, limit)
	}
	dec := json.NewDecoder(bytes.NewReader(trimmed))
	dec.UseNumber()
	var v any
	if err := dec.Decode(&v); err != nil {
		return Result{}, fmt.Errorf("%w: the answer isn't valid JSON: %v", ErrBadQuery, err)
	}
	list, at := findList(v)
	if list == nil {
		return Result{}, fmt.Errorf("%w: found no list of rows in the answer", ErrBadQuery)
	}
	res := Result{Found: at}
	index := map[string]int{}
	var flat []map[string]string
	for _, item := range list {
		if len(flat) >= limit {
			break
		}
		obj, ok := item.(map[string]any)
		if !ok {
			continue
		}
		row := map[string]string{}
		flatten("", obj, row)
		keys := make([]string, 0, len(row))
		for k := range row {
			if _, seen := index[k]; !seen {
				keys = append(keys, k)
			}
		}
		// A map loses the object's own order; sorting the new columns
		// keeps it the same on every read.
		sort.Strings(keys)
		for _, k := range keys {
			index[k] = len(res.Columns)
			res.Columns = append(res.Columns, k)
		}
		flat = append(flat, row)
	}
	for _, row := range flat {
		out := make([]string, len(res.Columns))
		for k, v := range row {
			out[index[k]] = v
		}
		res.Rows = append(res.Rows, out)
	}
	return res, nil
}

// findList returns the first list of objects in v, breadth first, and
// where it was.
func findList(v any) ([]any, string) {
	type node struct {
		v  any
		at string
	}
	queue := []node{{v, ""}}
	for len(queue) > 0 {
		n := queue[0]
		queue = queue[1:]
		switch x := n.v.(type) {
		case []any:
			for _, it := range x {
				if _, ok := it.(map[string]any); ok {
					return x, n.at
				}
			}
		case map[string]any:
			keys := make([]string, 0, len(x))
			for k := range x {
				keys = append(keys, k)
			}
			sort.Strings(keys)
			for _, k := range keys {
				at := k
				if n.at != "" {
					at = n.at + "." + k
				}
				queue = append(queue, node{x[k], at})
			}
		}
	}
	return nil, ""
}

// flatten writes obj's values into row as text, nested objects under
// "parent.child".
func flatten(prefix string, obj map[string]any, row map[string]string) {
	for k, v := range obj {
		name := k
		if prefix != "" {
			name = prefix + "." + k
		}
		switch x := v.(type) {
		case map[string]any:
			flatten(name, x, row)
		case []any:
			b, _ := json.Marshal(x)
			row[name] = string(b)
		case nil:
			row[name] = ""
		case bool:
			row[name] = text(x)
		case json.Number:
			row[name] = x.String()
		case string:
			row[name] = x
		default:
			row[name] = fmt.Sprint(x)
		}
	}
}

func csvRows(body []byte, limit int) (Result, error) {
	r := csv.NewReader(bytes.NewReader(tidy.Commas(body)))
	r.FieldsPerRecord, r.LazyQuotes = -1, true
	head, err := r.Read()
	if err != nil {
		return Result{}, fmt.Errorf("%w: the answer is neither JSON nor CSV", ErrBadQuery)
	}
	res := Result{Columns: head}
	for len(res.Rows) < limit {
		rec, err := r.Read()
		if err == io.EOF {
			break
		}
		if err != nil {
			return Result{}, fmt.Errorf("%w: the CSV answer is broken: %v", ErrBadQuery, err)
		}
		row := make([]string, len(head))
		copy(row, rec)
		res.Rows = append(res.Rows, row)
	}
	return res, nil
}
