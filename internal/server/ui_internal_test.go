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

// Package server wires the API and the web UI into one HTTP handler that
// speaks Connect, gRPC and gRPC-Web on the same port.
package server

import (
	"net/http"
	"net/http/httptest"
	"testing"
	"testing/fstest"
)

// TestUIPrecompressed checks the app's files go out as the smallest stored
// copy the browser accepts, with the right type, and plain otherwise.
func TestUIPrecompressed(t *testing.T) {
	ui := fstest.MapFS{
		"index.html":         {Data: []byte("<!doctype html>")},
		"assets/app.js":      {Data: []byte("plain-js")},
		"assets/app.js.br":   {Data: []byte("br-js")},
		"assets/app.js.gz":   {Data: []byte("gz-js")},
		"assets/app.css":     {Data: []byte("plain-css")},
		"assets/app.css.gz":  {Data: []byte("gz-css")},
		"assets/small.js":    {Data: []byte("small")},
		"wasm/mimir.wasm":    {Data: []byte("plain-wasm")},
		"wasm/mimir.wasm.gz": {Data: []byte("gz-wasm")},
	}
	h := uiHandler(ui)
	cases := []struct {
		path, accept, body, encoding, ctype string
	}{
		{"/assets/app.js", "gzip, deflate, br, zstd", "br-js", "br", "text/javascript; charset=utf-8"},
		{"/assets/app.js", "gzip", "gz-js", "gzip", "text/javascript; charset=utf-8"},
		{"/assets/app.js", "br;q=0, gzip;q=0.8", "gz-js", "gzip", "text/javascript; charset=utf-8"},
		{"/assets/app.js", "", "plain-js", "", "text/javascript; charset=utf-8"},
		{"/assets/app.js", "identity", "plain-js", "", "text/javascript; charset=utf-8"},
		{"/assets/app.css", "br, gzip", "gz-css", "gzip", "text/css; charset=utf-8"},
		{"/assets/small.js", "br, gzip", "small", "", "text/javascript; charset=utf-8"},
		{"/wasm/mimir.wasm", "gzip", "gz-wasm", "gzip", "application/wasm"},
		{"/models/42", "br, gzip", "<!doctype html>", "", "text/html; charset=utf-8"},
	}
	for _, c := range cases {
		req := httptest.NewRequest(http.MethodGet, c.path, nil)
		if c.accept != "" {
			req.Header.Set("Accept-Encoding", c.accept)
		}
		rec := httptest.NewRecorder()
		h.ServeHTTP(rec, req)
		if rec.Code != http.StatusOK {
			t.Errorf("%s (%q): status %d", c.path, c.accept, rec.Code)
			continue
		}
		if got := rec.Body.String(); got != c.body {
			t.Errorf("%s (%q): body %q, want %q", c.path, c.accept, got, c.body)
		}
		if got := rec.Header().Get("Content-Encoding"); got != c.encoding {
			t.Errorf("%s (%q): Content-Encoding %q, want %q", c.path, c.accept, got, c.encoding)
		}
		if got := rec.Header().Get("Content-Type"); got != c.ctype {
			t.Errorf("%s (%q): Content-Type %q, want %q", c.path, c.accept, got, c.ctype)
		}
		stored := c.path == "/assets/app.js" || c.path == "/assets/app.css" || c.path == "/wasm/mimir.wasm"
		if got := rec.Header().Get("Vary") == "Accept-Encoding"; got != stored {
			t.Errorf("%s (%q): Vary %q", c.path, c.accept, rec.Header().Get("Vary"))
		}
	}
}
