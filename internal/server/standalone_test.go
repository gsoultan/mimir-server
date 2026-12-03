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

package server_test

import (
	"archive/zip"
	"bytes"
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/standalone"
)

// fetchPack downloads a model's pack for target as the signed-in cookie
// would, and returns its files by name.
func fetchPack(t *testing.T, srv *httptest.Server, model, target, cookie string) (int, map[string][]byte) {
	t.Helper()
	req, _ := http.NewRequest("GET", srv.URL+"/api/models/"+model+"/standalone?for="+target, nil)
	if cookie != "" {
		req.Header.Set("Cookie", cookie)
	}
	res, err := srv.Client().Do(req)
	if err != nil {
		t.Fatal(err)
	}
	defer res.Body.Close()
	body, _ := io.ReadAll(res.Body)
	if res.StatusCode != http.StatusOK {
		return res.StatusCode, nil
	}
	z, err := zip.NewReader(bytes.NewReader(body), int64(len(body)))
	if err != nil {
		t.Fatal(err)
	}
	files := map[string][]byte{}
	for _, f := range z.File {
		r, err := f.Open()
		if err != nil {
			t.Fatal(err)
		}
		b, _ := io.ReadAll(r)
		r.Close()
		_, name, _ := strings.Cut(f.Name, "/")
		files[name] = b
	}
	return res.StatusCode, files
}

// TestRunOnItsOwn downloads a model packed to run without the server, and
// asks it the way mimir-one does.
func TestRunOnItsOwn(t *testing.T) {
	srv := newServer(t)
	c := owner(t, srv)
	fruit, _ := trainFruit(t, c)

	status, files := fetchPack(t, srv, fruit, "docker", c.jar.cookie)
	if status != http.StatusOK {
		t.Fatalf("download: %d", status)
	}
	for _, name := range []string{standalone.InfoFile, standalone.WeightsFile, "Dockerfile", "README.txt"} {
		if len(files[name]) == 0 {
			t.Errorf("the pack has no %s", name)
		}
	}
	if !strings.Contains(string(files["Dockerfile"]), "go install") {
		t.Errorf("with no program beside the server, the Dockerfile should build it:\n%s", files["Dockerfile"])
	}
	var info standalone.Info
	if err := json.Unmarshal(files[standalone.InfoFile], &info); err != nil || info.Name != "Fruit" || len(info.Model.Columns) != 2 {
		t.Fatalf("info %+v, %v", info, err)
	}

	h, err := standalone.Handler(info, files[standalone.WeightsFile], "s3cret")
	if err != nil {
		t.Fatal(err)
	}
	one := httptest.NewServer(h)
	defer one.Close()
	ask := func(token, body string) (int, map[string]any) {
		req, _ := http.NewRequest("POST", one.URL+"/predict", strings.NewReader(body))
		if token != "" {
			req.Header.Set("Authorization", "Bearer "+token)
		}
		res, err := one.Client().Do(req)
		if err != nil {
			t.Fatal(err)
		}
		defer res.Body.Close()
		var out map[string]any
		json.NewDecoder(res.Body).Decode(&out)
		return res.StatusCode, out
	}
	code, a := ask("s3cret", `{"fields": {"width": "1.2", "height": "0.9"}}`)
	guesses, _ := a["guesses"].([]any)
	if code != http.StatusOK || len(guesses) == 0 || guesses[0].(map[string]any)["label"] != "apple" {
		t.Fatalf("asking on its own: %d %v", code, a)
	}
	if code, _ := ask("", `{"fields": {}}`); code != http.StatusUnauthorized {
		t.Errorf("without the token: %d", code)
	}
	if code, _ := ask("s3cret", `not json`); code != http.StatusBadRequest {
		t.Errorf("a question that isn't JSON: %d", code)
	}

	if status, _ := fetchPack(t, srv, fruit, "amiga", c.jar.cookie); status != http.StatusBadRequest {
		t.Errorf("an unknown target: %d", status)
	}
	if status, _ := fetchPack(t, srv, fruit, "docker", ""); status != http.StatusUnauthorized {
		t.Errorf("signed out: %d", status)
	}
	if status, files := fetchPack(t, srv, fruit, "windows-amd64", c.jar.cookie); status != http.StatusOK || files["Dockerfile"] != nil || !strings.Contains(string(files["README.txt"]), "GOOS=windows") {
		t.Errorf("windows pack: %d %v", status, string(files["README.txt"]))
	}
}
