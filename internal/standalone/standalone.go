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

// Package standalone packs one model to run on its own, without the
// server: cmd/mimir-one answers with it over HTTP. The server writes the
// pack (Write); mimir-one reads it (Read).
package standalone

import (
	"archive/zip"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"strconv"
	"strings"
	"time"

	"github.com/gsoultan/mimir-server/internal/device"
	"github.com/gsoultan/mimir-server/internal/schema"
)

// The files of a pack, in one folder.
const (
	// InfoFile is the model's Info, as JSON.
	InfoFile = "model.json"
	// WeightsFile is the model's stored file.
	WeightsFile = "model.mim"
	// Program is mimir-one's name, without ".exe" on Windows.
	Program = "mimir-one"
)

// Info is what mimir-one knows about its model.
type Info struct {
	Name        string       `json:"name"`
	Description string       `json:"description,omitempty"`
	Model       device.Model `json:"model"`
}

// Target is where a pack is to run: an operating system and processor,
// or a Docker image.
type Target struct {
	ID, OS, Arch string
	Docker       bool
}

// Targets are those a pack can be made for. A Docker image runs the Linux
// program for the machine it is built on.
var Targets = []Target{
	{ID: "docker", OS: "linux", Arch: "amd64", Docker: true},
	{ID: "linux-amd64", OS: "linux", Arch: "amd64"},
	{ID: "linux-arm64", OS: "linux", Arch: "arm64"},
	{ID: "windows-amd64", OS: "windows", Arch: "amd64"},
	{ID: "darwin-arm64", OS: "darwin", Arch: "arm64"},
	{ID: "darwin-amd64", OS: "darwin", Arch: "amd64"},
}

// TargetByID finds a target.
func TargetByID(id string) (Target, bool) {
	i := slices.IndexFunc(Targets, func(t Target) bool { return t.ID == id })
	if i < 0 {
		return Target{}, false
	}
	return Targets[i], true
}

// exe is the program's file name in a pack for t.
func (t Target) exe() string {
	if t.OS == "windows" {
		return Program + ".exe"
	}
	return Program
}

// ProgramFile is the name a build of mimir-one for os and arch has
// beside the server's own program, as the release and the container
// image place it.
func ProgramFile(os, arch string) string {
	name := Program + "_" + os + "_" + arch
	if os == "windows" {
		name += ".exe"
	}
	return name
}

// FindProgram looks for a build of mimir-one for t: in dir when set, then
// beside the running program. It returns "" when there is none.
func FindProgram(t Target, dir string) string {
	var dirs []string
	if dir != "" {
		dirs = append(dirs, dir)
	}
	if exe, err := os.Executable(); err == nil {
		if real, err := filepath.EvalSymlinks(exe); err == nil {
			exe = real
		}
		dirs = append(dirs, filepath.Dir(exe))
	}
	for _, d := range dirs {
		names := []string{ProgramFile(t.OS, t.Arch)}
		// A program built for this machine alone, as `go build` names it.
		if t.OS == runtime.GOOS && t.Arch == runtime.GOARCH {
			names = append(names, t.exe())
		}
		for _, n := range names {
			p := filepath.Join(d, n)
			if st, err := os.Stat(p); err == nil && st.Mode().IsRegular() {
				return p
			}
		}
	}
	return ""
}

// Pack is what Write puts in the zip.
type Pack struct {
	Info    Info
	Weights []byte
	Target  Target
	// Program, when set, is the path of a build of mimir-one for Target.
	Program string
	// Version is the server's release, such as v0.9.0, to build mimir-one
	// from when Program is empty; "" or "dev" builds the latest.
	Version string
}

// Folder is the pack's folder name in the zip: the model's name, made
// safe for a file name.
func (p Pack) Folder() string {
	var b strings.Builder
	for _, r := range strings.ToLower(p.Info.Name) {
		switch {
		case r >= 'a' && r <= 'z', r >= '0' && r <= '9', r == '-', r == '_':
			b.WriteRune(r)
		case r == ' ' || r == '.':
			b.WriteByte('-')
		}
	}
	if b.Len() == 0 {
		return "model"
	}
	return b.String()
}

// Write writes the pack as a zip to w.
func Write(w io.Writer, p Pack) error {
	z := zip.NewWriter(w)
	dir := p.Folder() + "/"
	now := time.Now()
	add := func(name string, mode os.FileMode, body []byte) error {
		h := &zip.FileHeader{Name: dir + name, Method: zip.Deflate, Modified: now}
		h.SetMode(mode)
		f, err := z.CreateHeader(h)
		if err != nil {
			return err
		}
		_, err = f.Write(body)
		return err
	}
	info, err := json.MarshalIndent(p.Info, "", "  ")
	if err != nil {
		return err
	}
	if err := add(InfoFile, 0o644, info); err != nil {
		return err
	}
	if err := add(WeightsFile, 0o644, p.Weights); err != nil {
		return err
	}
	if p.Program != "" {
		prog, err := os.ReadFile(p.Program)
		if err != nil {
			return fmt.Errorf("standalone: reading the program: %w", err)
		}
		if err := add(p.Target.exe(), 0o755, prog); err != nil {
			return err
		}
	}
	if p.Target.Docker {
		if err := add("Dockerfile", 0o644, []byte(Dockerfile(p.Program != "", p.Version))); err != nil {
			return err
		}
	}
	if err := add("README.txt", 0o644, []byte(Readme(p))); err != nil {
		return err
	}
	return z.Close()
}

// ref is the module version to build mimir-one at for a server release.
func ref(version string) string {
	v := strings.TrimSpace(version)
	switch {
	case v == "" || v == "dev":
		return "latest"
	case v[0] >= '0' && v[0] <= '9':
		return "v" + v
	}
	return v
}

// Dockerfile builds an image that answers with the pack's model. With the
// Linux program in the pack it copies it; without, it builds it first.
func Dockerfile(hasProgram bool, version string) string {
	var b strings.Builder
	b.WriteString("# An image that answers with this model over HTTP on port 8080.\n")
	b.WriteString("# Build it here with: docker build -t my-model .\n\n")
	if !hasProgram {
		fmt.Fprintf(&b, "FROM golang:1.27 AS build\nRUN CGO_ENABLED=0 GOBIN=/out go install -trimpath -ldflags \"-s -w\" github.com/gsoultan/mimir-server/cmd/mimir-one@%s\n\n", ref(version))
	}
	b.WriteString("FROM gcr.io/distroless/static-debian12:nonroot\n")
	if hasProgram {
		b.WriteString("COPY --chmod=755 mimir-one /app/mimir-one\n")
	} else {
		b.WriteString("COPY --from=build /out/mimir-one /app/mimir-one\n")
	}
	b.WriteString("COPY model.json model.mim /app/\n")
	b.WriteString("USER 65532:65532\nEXPOSE 8080\nENTRYPOINT [\"/app/mimir-one\", \"-dir\", \"/app\", \"-addr\", \":8080\"]\n")
	return b.String()
}

// Readme says how to run the pack and ask the model.
func Readme(p Pack) string {
	var b strings.Builder
	fmt.Fprintf(&b, "%s, on its own\n\n", p.Info.Name)
	b.WriteString("This folder holds one model and what runs it without the rest of the server.\n")
	b.WriteString("It answers over HTTP. It needs no database and no internet connection, and its\n")
	b.WriteString("questions don't reach the server or count in its usage.\n\n")
	run := "./mimir-one"
	if p.Target.OS == "windows" {
		run = "mimir-one.exe"
	}
	switch {
	case p.Target.Docker:
		b.WriteString("Start it\n\n  docker build -t my-model .\n  docker run -p 8080:8080 my-model\n\n")
		if p.Program == "" {
			b.WriteString("The first build downloads and builds the program, which takes a minute or two.\n\n")
		}
	case p.Program != "":
		fmt.Fprintf(&b, "Start it\n\n  %s\n\nIt listens on port 8080; add -addr :9000 for another port.\n", run)
		if p.Target.OS == "darwin" {
			b.WriteString("On a Mac, if it is blocked as from an unknown developer, run first:\n  xattr -d com.apple.quarantine mimir-one\n")
		}
		b.WriteString("\n")
	default:
		fmt.Fprintf(&b, "Get the program first\n\nThis server didn't have the program for %s/%s to put in here. Build it with Go\n(https://go.dev/dl), in this folder:\n\n  GOOS=%s GOARCH=%s go build -o %s github.com/gsoultan/mimir-server/cmd/mimir-one@%s\n\nor take mimir-one for your system from https://github.com/gsoultan/mimir-server/releases.\nThen start it:\n\n  %s\n\n", p.Target.OS, p.Target.Arch, p.Target.OS, p.Target.Arch, p.Target.exe(), ref(p.Version), run)
	}
	b.WriteString("To ask only from apps that know a secret, start it with -token and a secret\n(or set MIMIR_ONE_TOKEN), and send Authorization: Bearer <secret>.\n\n")
	b.WriteString("Ask it\n\n")
	switch {
	case len(p.Info.Model.Columns) > 0:
		var fields []string
		for _, c := range p.Info.Model.Columns[:min(len(p.Info.Model.Columns), 4)] {
			fields = append(fields, fmt.Sprintf("%q: %q", c.Name, example(c)))
		}
		fmt.Fprintf(&b, "  curl -X POST http://localhost:8080/predict -d '{\"fields\": {%s}}'\n\n", strings.Join(fields, ", "))
		b.WriteString("Send each column by name in fields. A photo goes in \"photo\" as base64.\n")
	default:
		b.WriteString("  curl -X POST http://localhost:8080/predict -d '{\"input\": [0.1, 0.2, ...]}'\n\n")
		b.WriteString("Send the numbers it reads in input, or a photo in \"photo\" or a WAV sound in\n\"sound\", as base64.\n")
	}
	b.WriteString("You get back JSON: \"guesses\" with each label and its chance, or \"value\" for a\nnumber. GET http://localhost:8080/ says what the model reads and answers.\n")
	return b.String()
}

// example is a cell to show for column c.
func example(c schema.Column) string {
	switch c.Kind {
	case schema.Category, schema.Key:
		if len(c.Values) > 0 {
			return c.Values[0]
		}
	case schema.YesNo:
		return "yes"
	case schema.Number:
		return c.Write(strconv.FormatFloat(c.Fill, 'g', 4, 64))
	}
	return "..."
}

// Read reads a pack's model from folder dir.
func Read(dir string) (Info, []byte, error) {
	raw, err := os.ReadFile(filepath.Join(dir, InfoFile))
	if err != nil {
		return Info{}, nil, fmt.Errorf("no %s in %s: %w", InfoFile, dir, err)
	}
	var info Info
	if err := json.Unmarshal(raw, &info); err != nil {
		return Info{}, nil, fmt.Errorf("%s isn't readable: %w", InfoFile, err)
	}
	if info.Model.ID == "" || info.Model.Architecture == "" {
		return Info{}, nil, errors.New(InfoFile + " doesn't name a model")
	}
	w, err := os.ReadFile(filepath.Join(dir, WeightsFile))
	if err != nil {
		return Info{}, nil, fmt.Errorf("no %s in %s: %w", WeightsFile, dir, err)
	}
	return info, w, nil
}
