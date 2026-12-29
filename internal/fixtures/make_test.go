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

// Package fixtures writes the models the Rust server must read: one of
// every model type, trained here on small examples, with rows asked and
// the answers this server gives. The Rust tests in rust/crates/mimir-arch
// open them and answer the same. Write them again with
//
//	MIMIR_FIXTURES=$PWD/rust/crates/mimir-arch/testdata/models go test ./internal/fixtures -run TestMake -timeout 1h
package fixtures

import (
	"archive/zip"
	"bytes"
	"compress/gzip"
	"context"
	"encoding/csv"
	"encoding/json"
	"fmt"
	"image"
	"image/color"
	"image/png"
	"io"
	"math"
	"math/rand/v2"
	"os"
	"path/filepath"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/gsoultan/mimir/audio"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/ask"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/templates"
	"github.com/gsoultan/mimir-server/internal/training"
)

// example is what a model type learns from.
type example struct {
	kind   store.DatasetKind
	data   []byte
	target string
	cols   []schema.Column
	set    store.Settings
}

func ofTemplate(t *testing.T, id string) example {
	tpl, ok := templates.Get(id)
	if !ok {
		t.Fatal("no template", id)
	}
	_, _, b, err := templates.Example(tpl)
	if err != nil {
		t.Fatal(err)
	}
	e := example{data: b, set: store.Settings{Also: strings.Join(tpl.Also, "\n")}}
	switch tpl.Data {
	case templates.Photos:
		e.kind = store.DatasetPhotos
		return e
	case templates.PhotoTable:
		e.kind = store.DatasetPhotoTable
	default:
		e.kind = store.DatasetTable
	}
	if n := len(tpl.Columns); n > 0 {
		e.target = tpl.Columns[n-1].Name
		for _, c := range tpl.Columns {
			e.cols = append(e.cols, schema.Column{Name: c.Name, Kind: c.Kind})
		}
	}
	return e
}

func (e example) with(f func(*example)) example { f(&e); return e }

func csvOf(rows [][]string) []byte {
	var b bytes.Buffer
	w := csv.NewWriter(&b)
	w.WriteAll(rows)
	return b.Bytes()
}

// history is a year of daily sales of two stores, one of which sells a
// part only now and then, with a week and a trend.
func history() []byte {
	r := rand.New(rand.NewPCG(1, 2))
	rows := [][]string{{"day", "store", "units"}}
	at := time.Date(2025, 1, 1, 0, 0, 0, 0, time.UTC)
	for d := range 365 {
		day := at.AddDate(0, 0, d)
		a := 100 + 0.1*float64(d) + 20*math.Sin(2*math.Pi*float64(d)/7) + 3*r.NormFloat64()
		if d == 200 {
			a = 20
		}
		b := 0
		if r.IntN(9) == 0 {
			b = 1 + r.IntN(4)
		}
		rows = append(rows, []string{day.Format(time.DateOnly), "main", strconv.FormatFloat(a, 'f', 1, 64)},
			[]string{day.Format(time.DateOnly), "spares", strconv.Itoa(b)})
	}
	return csvOf(rows)
}

func zipped(files map[string][]byte) []byte {
	var b bytes.Buffer
	z := zip.NewWriter(&b)
	names := make([]string, 0, len(files))
	for n := range files {
		names = append(names, n)
	}
	slices.Sort(names)
	for _, n := range names {
		f, _ := z.Create(n)
		f.Write(files[n])
	}
	z.Close()
	return b.Bytes()
}

func pngOf(img image.Image) []byte {
	var b bytes.Buffer
	png.Encode(&b, img)
	return b.Bytes()
}

func tones(n int, low, high string) []byte {
	r := rand.New(rand.NewPCG(7, 8))
	files := map[string][]byte{}
	for i := range n {
		name, hz := low, 150+r.Float64()*100
		if i%2 == 1 {
			name, hz = high, 2000+r.Float64()*1000
		}
		c := audio.Clip{Rate: 8000, Samples: make([]float32, 4000+r.IntN(4000))}
		phase := r.Float64() * 2 * math.Pi
		for i := range c.Samples {
			c.Samples[i] = float32(0.5*math.Sin(phase+2*math.Pi*hz*float64(i)/8000) + 0.1*r.NormFloat64())
		}
		var b bytes.Buffer
		audio.WriteWAV(&b, c)
		files[fmt.Sprintf("%s/%04d.wav", name, i)] = b.Bytes()
	}
	return zipped(files)
}

// scenes are photos with yellow and blue patches, and boxes.csv or masks.
func scenes(n int, masks bool) []byte {
	r := rand.New(rand.NewPCG(9, 10))
	files := map[string][]byte{}
	table := "photo,what,left,top,width,height\n"
	for i := range n {
		w, h := 120+r.IntN(40), 90+r.IntN(30)
		img, mask := image.NewRGBA(image.Rect(0, 0, w, h)), image.NewRGBA(image.Rect(0, 0, w, h))
		for k := range img.Pix {
			img.Pix[k] = uint8(40 + r.IntN(40))
		}
		for y := range h {
			for x := range w {
				mask.Set(x, y, color.RGBA{0, 0, 0, 255})
			}
		}
		label, c, in := "yellow", color.RGBA{230, 220, 40, 255}, color.RGBA{255, 0, 0, 255}
		if r.IntN(2) == 1 {
			label, c, in = "blue", color.RGBA{40, 80, 230, 255}, color.RGBA{0, 0, 255, 255}
		}
		bw, bh := w/5+r.IntN(w/4), h/5+r.IntN(h/4)
		x0, y0 := r.IntN(w-bw), r.IntN(h-bh)
		for y := y0; y < y0+bh; y++ {
			for x := x0; x < x0+bw; x++ {
				img.Set(x, y, c)
				mask.Set(x, y, in)
			}
		}
		name := fmt.Sprintf("photos/%04d.png", i)
		files["shapes/"+name] = pngOf(img)
		if masks {
			files[fmt.Sprintf("shapes/masks/%04d.png", i)] = pngOf(mask)
		}
		table += fmt.Sprintf("%s,%s,%d,%d,%d,%d\n", name, label, x0, y0, bw, bh)
	}
	if masks {
		files["shapes/labels.csv"] = []byte("colour,what\n#000000,nothing\n#ff0000,yellow\n#0000ff,blue\n")
	} else {
		files["shapes/boxes.csv"] = []byte(table)
	}
	return zipped(files)
}

func examples(t *testing.T) map[string]example {
	quick := func(e *example) { e.set.Epochs, e.set.BatchSize, e.set.LearningRate, e.set.HoldOut = 3, 32, 5e-3, 0.2 }
	class := ofTemplate(t, "ticket-topic")
	yes := ofTemplate(t, "account-churn")
	number := ofTemplate(t, "customer-value")
	words := ofTemplate(t, "feedback-topic")
	hist := example{kind: store.DatasetTable, data: history(), target: "units"}
	photos := ofTemplate(t, "pallet-check").with(quick)
	noTarget := func(e *example) { e.target = "" }
	// A forest's trees are big; on a few rows they stay small enough to keep.
	few := func(e *example) {
		quick(e)
		if lines := bytes.SplitAfterN(e.data, []byte("\n"), 82); len(lines) == 82 {
			e.data = bytes.Join(lines[:81], nil)
		}
	}
	out := map[string]example{
		"find-groups": yes.with(noTarget), "map-rows": yes.with(noTarget),
		"odd-one": yes.with(noTarget), "odd-one-local": yes.with(noTarget),
		"text-topics": words, "forecast": hist, "unusual-days": hist,
		"text-embedding": words, "reranker": words,
		"photo-cnn": photos, "photo-resnet": photos, "photo-mobilenet": photos,
		"photo-search": photos, "photo-table": ofTemplate(t, "defect-with-details").with(quick),
		"sound":          example{kind: store.DatasetSounds, data: tones(40, "hum", "whistle")}.with(quick),
		"speech-to-text": example{kind: store.DatasetSounds, data: tones(40, "turn_left", "stop")}.with(quick),
		"find-things":    example{kind: store.DatasetBoxes, data: scenes(20, false)}.with(quick),
		"outline-things": example{kind: store.DatasetBoxes, data: scenes(20, true)}.with(quick),
	}
	for _, a := range []string{"mlp", "auto", "either", "boost", "xgboost", "forest", "linear", "svm", "knn", "bayes"} {
		out["table-"+a] = class.with(quick)
		if a != "bayes" {
			out["number-"+a] = number.with(quick)
		}
	}
	out["table-svm"] = yes.with(quick)
	out["table-linear"] = yes.with(quick)
	out["number-counts"] = number.with(quick)
	out["table-forest"], out["number-forest"] = class.with(few), number.with(few)
	out["text-mlp"] = words.with(quick)
	_, ts := templates.All()
	for _, tpl := range ts {
		if n := tpl.Architecture(); tpl.Arch != "" {
			if _, ok := out[n]; !ok {
				out[n] = ofTemplate(t, tpl.ID).with(quick)
			}
		}
	}
	return out
}

type question struct {
	Fields map[string]string `json:"fields,omitempty"`
	// File is the photo or sound asked about.
	File   []byte    `json:"file,omitempty"`
	Input  []float32 `json:"input,omitempty"`
	Output []float32 `json:"output"`
	Reason string    `json:"reason,omitempty"`
}

type made struct {
	Arch     string            `json:"arch"`
	Kind     store.DatasetKind `json:"kind"`
	Target   string            `json:"target"`
	Known    []schema.Column   `json:"known,omitempty"`
	Settings store.Settings    `json:"settings"`
	Data     string            `json:"data"`
	Shape    []int             `json:"shape"`
	Labels   []string          `json:"labels"`
	Features []string          `json:"features"`
	Columns  []schema.Column   `json:"columns"`
	History  []store.Epoch     `json:"history"`
	Report   *store.Report     `json:"report"`
	Asked    []question        `json:"asked"`
}

func gz(t *testing.T, path string, b []byte) {
	var out bytes.Buffer
	w, _ := gzip.NewWriterLevel(&out, gzip.BestCompression)
	w.Write(b)
	w.Close()
	if err := os.WriteFile(path, out.Bytes(), 0o644); err != nil {
		t.Fatal(err)
	}
}

func TestMake(t *testing.T) {
	dir := os.Getenv("MIMIR_FIXTURES")
	if dir == "" {
		t.Skip("set MIMIR_FIXTURES to the folder to write the models to")
	}
	os.MkdirAll(dir, 0o755)
	ctx := context.Background()
	all := examples(t)
	names := make([]string, 0, len(all))
	for n := range all {
		names = append(names, n)
	}
	slices.Sort(names)
	saved := map[string]string{} // the data already written, by content
	for _, name := range names {
		if only := os.Getenv("ONLY"); only != "" && !slices.Contains(strings.Split(only, ","), name) {
			continue
		}
		e := all[name]
		t.Run(name, func(t *testing.T) {
			a, ok := arch.Lookup(name)
			if !ok {
				t.Fatal("no such type")
			}
			start := time.Now()
			res, err := training.Fit(ctx, training.Task{Arch: a, Source: training.Source{Kind: e.kind, CSV: e.data, Target: e.target, Columns: e.cols}, Settings: e.set}, nil)
			if err != nil {
				t.Fatal(err)
			}
			took := time.Since(start)
			m := made{Arch: name, Kind: e.kind, Target: e.target, Known: e.cols, Settings: e.set, Shape: res.Spec.InputShape, Labels: res.Spec.Labels, Features: res.Features, Columns: res.Columns, History: res.History, Report: res.Report}
			file, ok := saved[string(e.data)]
			if !ok {
				file = name + ".data.gz"
				saved[string(e.data)] = file
				gz(t, filepath.Join(dir, file), e.data)
			}
			m.Data = file
			if !a.File {
				m.Asked = askAll(t, ctx, a, e, res)
			}
			gz(t, filepath.Join(dir, name+".mim.gz"), res.Weights)
			b, err := json.Marshal(m)
			if err != nil {
				t.Fatal(err)
			}
			gz(t, filepath.Join(dir, name+".json.gz"), b)
			t.Logf("%s: %v, weights %d KB", name, took.Round(time.Millisecond), len(res.Weights)/1024)
		})
	}
}

// askAll asks a table model 24 questions: rows of its table, or what its
// question columns name, some with cells left empty.
func askAll(t *testing.T, ctx context.Context, a arch.Architecture, e example, res training.Result) []question {
	data := e.data
	var files [][]byte // the photos or sounds asked about
	if e.kind != store.DatasetTable {
		z, err := zip.NewReader(bytes.NewReader(e.data), int64(len(e.data)))
		if err != nil {
			t.Fatal(err)
		}
		for i, f := range z.File {
			r, err := f.Open()
			if err != nil {
				t.Fatal(err)
			}
			b, _ := io.ReadAll(r)
			switch ext := filepath.Ext(f.Name); {
			case ext == ".csv":
				data = b
			case (ext == ".png" || ext == ".jpg" || ext == ".wav") && i%5 == 0 && len(files) < 4 && !strings.Contains(f.Name, "masks/"):
				files = append(files, b)
			}
		}
	}
	rows := [][]string{{""}, {""}}
	if e.kind == store.DatasetTable || e.kind == store.DatasetPhotoTable {
		var err error
		if rows, err = csv.NewReader(bytes.NewReader(data)).ReadAll(); err != nil {
			t.Fatal(err)
		}
	}
	header, rows := rows[0], rows[1:]
	r := rand.New(rand.NewPCG(3, 4))
	cache := runtime.NewCache(0)
	load := runtime.InMemory(func() ([]byte, error) { return res.Weights, nil })
	var out []question
	for i := range 24 {
		var photo, sound []byte
		if len(files) > 0 {
			if i == len(files) {
				break
			}
			if photo = files[i]; e.kind == store.DatasetSounds {
				photo, sound = nil, files[i]
			}
		}
		row := rows[r.IntN(len(rows))]
		f := map[string]string{}
		for j, c := range res.Columns {
			k := slices.Index(header, c.Name)
			switch {
			case c.Kind == schema.Key && len(c.Values) > 0:
				f[c.Name] = c.Values[r.IntN(len(c.Values))]
			case k >= 0 && !(i%6 == 5 && j%3 == 0):
				f[c.Name] = row[k]
			case k >= 0:
				f[c.Name] = ""
			default:
				f[c.Name] = strconv.FormatFloat(c.Fill+float64(r.IntN(6)), 'g', -1, 64)
			}
		}
		q := question{Fields: f, File: slices.Concat(photo, sound)}
		in, err := ask.Encode(a, res.Columns, res.Features, f, photo, sound)
		if err != nil {
			q.Reason = ask.Reason(err)
			out = append(out, q)
			continue
		}
		if len(files) == 0 {
			q.Input = in // a photo's pixels take too much room
		}
		got, err := cache.Predict(ctx, "m", "1", a, arch.Resolve(a, res.Spec), load, in)
		if err != nil {
			t.Fatal(err)
		}
		q.Output = got.Output
		for k, v := range q.Output { // JSON has no NaN
			if math.IsNaN(float64(v)) || math.IsInf(float64(v), 0) {
				q.Output[k] = -1e30
			}
		}
		out = append(out, q)
	}
	return out
}
