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

package standalone

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestFindProgram(t *testing.T) {
	dir := t.TempDir()
	win, _ := TargetByID("windows-amd64")
	if p := FindProgram(win, dir); p != "" {
		t.Fatalf("found %s in an empty folder", p)
	}
	want := filepath.Join(dir, "mimir-one_windows_amd64.exe")
	os.WriteFile(want, []byte("MZ"), 0o755)
	if p := FindProgram(win, dir); p != want {
		t.Errorf("found %q, want %q", p, want)
	}
}

func TestDockerfile(t *testing.T) {
	if d := Dockerfile(true, "0.9.0"); !strings.Contains(d, "COPY --chmod=755 mimir-one") || strings.Contains(d, "go install") {
		t.Errorf("with the program:\n%s", d)
	}
	if d := Dockerfile(false, "0.9.0"); !strings.Contains(d, "cmd/mimir-one@v0.9.0") {
		t.Errorf("building it at the server's release:\n%s", d)
	}
	if d := Dockerfile(false, "dev"); !strings.Contains(d, "cmd/mimir-one@latest") {
		t.Errorf("building it from a dev server:\n%s", d)
	}
}

func TestFolder(t *testing.T) {
	for name, want := range map[string]string{"Who will leave?": "who-will-leave", "!!": "model", "v1.2": "v1-2"} {
		if got := (Pack{Info: Info{Name: name}}).Folder(); got != want {
			t.Errorf("%q: %q, want %q", name, got, want)
		}
	}
}
