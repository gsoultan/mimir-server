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

package training

import (
	"bytes"
	"context"
	"encoding/csv"
	"encoding/json"
	"os"
	"slices"
	"strconv"
	"strings"
	"testing"
	"time"

	"github.com/gsoultan/mimir/nn"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/ask"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

// TestHeldOut trains a table model the way the server does, on a train
// file only, and answers every row of a separate test file through the
// serving path (ask.Encode, then the runtime cache), so its test score
// can be set beside other libraries' on exactly the same rows. It runs
// only when MIMIR_TRAIN, MIMIR_TEST, MIMIR_ARCH and MIMIR_OUT are set:
//
//	MIMIR_TRAIN=train0.csv MIMIR_TEST=test0.csv MIMIR_ARCH=table-boost MIMIR_OUT=pred.csv go test -run TestHeldOut ./internal/training
//
// The last column of both files is the answer. MIMIR_OUT gets one row per
// test row: the true answer, then the model's chance of each answer (or
// its number), with a header naming them. A JSON line with the time it
// took goes to MIMIR_OUT + ".json".
func TestHeldOut(t *testing.T) {
	trainPath, testPath, name, out := os.Getenv("MIMIR_TRAIN"), os.Getenv("MIMIR_TEST"), os.Getenv("MIMIR_ARCH"), os.Getenv("MIMIR_OUT")
	if trainPath == "" || testPath == "" || name == "" || out == "" {
		t.Skip("set MIMIR_TRAIN, MIMIR_TEST, MIMIR_ARCH and MIMIR_OUT to run")
	}
	train, err := os.ReadFile(trainPath)
	if err != nil {
		t.Fatal(err)
	}
	a, ok := arch.Lookup(name)
	if !ok {
		t.Fatalf("no model type %q", name)
	}
	rows := int64(bytes.Count(train, []byte("\n")))
	s := SettingsFor(store.Dataset{Kind: store.DatasetTable, Rows: rows})
	if h := os.Getenv("MIMIR_HOLDOUT"); h != "" {
		s.HoldOut, _ = strconv.ParseFloat(h, 64)
	}
	if e, _ := strconv.Atoi(os.Getenv("MIMIR_EPOCHS")); e > 0 {
		s.Epochs = e
	}
	if e, _ := strconv.Atoi(os.Getenv("MIMIR_STOP")); e > 0 {
		StopAfter = e
	}
	if os.Getenv("MIMIR_COSINE") != "" {
		Plateau = false
	}
	if v, _ := strconv.ParseFloat(os.Getenv("MIMIR_LR"), 64); v > 0 {
		s.LearningRate = v
	}
	seed, _ := strconv.Atoi(os.Getenv("MIMIR_SEED"))
	nn.ManualSeed(uint64(seed + 1))
	start := time.Now()
	target, raw := os.Getenv("MIMIR_TARGET"), os.Getenv("MIMIR_RAW") != ""
	res, err := Fit(context.Background(), Task{Arch: a, Source: Source{Kind: store.DatasetTable, CSV: train, Target: target}, Settings: s}, nil)
	if err != nil {
		t.Fatal(err)
	}
	fitTime := time.Since(start)

	f, err := os.Open(testPath)
	if err != nil {
		t.Fatal(err)
	}
	defer f.Close()
	r := csv.NewReader(f)
	header, err := r.Read()
	if err != nil {
		t.Fatal(err)
	}
	reads := map[string]bool{}
	for _, c := range res.Columns {
		reads[c.Name] = true
	}
	cache := runtime.NewCache(0)
	load := runtime.InMemory(func() ([]byte, error) { return res.Weights, nil })
	var buf bytes.Buffer
	w := csv.NewWriter(&buf)
	labels := res.Spec.Labels
	ti := len(header) - 1
	if target != "" {
		ti = slices.Index(header, target)
	}
	if raw {
		w.Write([]string{"truth", "raw..."})
	} else if a.Answers() == arch.Number {
		w.Write([]string{"truth", "value"})
	} else {
		w.Write(append([]string{"truth"}, labels...))
	}
	fields := map[string]string{}
	start = time.Now()
	n := 0
	for {
		row, err := r.Read()
		if err != nil {
			break
		}
		clear(fields)
		for i, h := range header {
			if i != ti && reads[h] && i < len(row) {
				fields[h] = row[i]
			}
		}
		input, err := ask.Encode(a, res.Columns, res.Features, fields, nil, nil)
		if err != nil {
			t.Fatal(err)
		}
		got, err := cache.Predict(context.Background(), "m", "1", a, res.Spec, load, input)
		if err != nil {
			t.Fatal(err)
		}
		rec := []string{row[ti]}
		if raw {
			for _, v := range got.Output {
				rec = append(rec, strconv.FormatFloat(float64(v), 'g', -1, 32))
			}
		} else if a.Answers() == arch.Number {
			rec = append(rec, strconv.FormatFloat(float64(got.Output[0]), 'g', -1, 32))
		} else {
			for _, p := range got.Probability {
				rec = append(rec, strconv.FormatFloat(float64(p), 'g', -1, 32))
			}
		}
		w.Write(rec)
		n++
	}
	w.Flush()
	if err := os.WriteFile(out, buf.Bytes(), 0o644); err != nil {
		t.Fatal(err)
	}
	info := map[string]any{"arch": name, "train_s": fitTime.Seconds(), "predict_s": time.Since(start).Seconds(), "test_rows": n, "labels": labels}
	if len(res.History) > 0 {
		info["internal_score"] = res.History[len(res.History)-1].Accuracy
		info["epochs"] = len(res.History)
	}
	if r := res.Report; r != nil {
		// How the kept model did on the rows it held back from train.
		info["kept_accuracy"], info["kept_rmse"] = r.Accuracy, r.RMSE
	}
	j, _ := json.Marshal(info)
	os.WriteFile(out+".json", j, 0o644)
	t.Log(strings.TrimSpace(string(j)))
}

// TestReport trains any model type the way the server does on one file
// and writes what it learned and how it scored on the rows it kept aside
// (its run report) to MIMIR_OUT as JSON. It runs only when MIMIR_CSV,
// MIMIR_ARCH and MIMIR_OUT are set; MIMIR_TARGET names the answer column
// when it isn't the last.
func TestReport(t *testing.T) {
	path, name, out := os.Getenv("MIMIR_CSV"), os.Getenv("MIMIR_ARCH"), os.Getenv("MIMIR_OUT")
	if path == "" || name == "" || out == "" {
		t.Skip("set MIMIR_CSV, MIMIR_ARCH and MIMIR_OUT to run")
	}
	b, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	a, ok := arch.Lookup(name)
	if !ok {
		t.Fatalf("no model type %q", name)
	}
	kind := store.DatasetTable
	if k := os.Getenv("MIMIR_KIND"); k != "" {
		n, _ := strconv.Atoi(k)
		kind = store.DatasetKind(n)
	}
	s := SettingsFor(store.Dataset{Kind: kind, Rows: int64(bytes.Count(b, []byte("\n")))})
	if e, _ := strconv.Atoi(os.Getenv("MIMIR_EPOCHS")); e > 0 {
		s.Epochs = e
	}
	nn.ManualSeed(1)
	start := time.Now()
	src := Source{Kind: kind, CSV: b, Target: os.Getenv("MIMIR_TARGET"), MNISTDir: os.Getenv("MIMIR_MNIST")}
	res, err := Fit(context.Background(), Task{Arch: a, Source: src, Settings: s}, nil)
	if err != nil {
		t.Fatal(err)
	}
	j, _ := json.MarshalIndent(map[string]any{"arch": name, "train_s": time.Since(start).Seconds(), "history": res.History, "report": res.Report, "labels": res.Spec.Labels, "features": len(res.Features)}, "", " ")
	if err := os.WriteFile(out, j, 0o644); err != nil {
		t.Fatal(err)
	}
}
