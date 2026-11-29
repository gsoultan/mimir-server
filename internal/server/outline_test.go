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
	"context"
	"fmt"
	"image"
	"image/color"
	"image/png"
	"math/rand/v2"
	"slices"
	"strings"
	"testing"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/training"
)

// rustPhotos writes a ZIP of n photos of a grey plate with a square of
// rust, a mask for each and labels.csv; labels replaces labels.csv.
func rustPhotos(n int, labels string) []byte {
	r := rand.New(rand.NewPCG(31, 37))
	var b bytes.Buffer
	z := zip.NewWriter(&b)
	add := func(name string, img image.Image) {
		f, _ := z.Create(name)
		png.Encode(f, img)
	}
	for i := range n {
		photo, mask := image.NewRGBA(image.Rect(0, 0, 160, 120)), image.NewRGBA(image.Rect(0, 0, 160, 120))
		x0, y0, s := r.IntN(100), r.IntN(60), 30+r.IntN(25)
		for y := range 120 {
			for x := range 160 {
				v := uint8(130 + r.IntN(40))
				photo.Set(x, y, color.RGBA{v, v, v, 255})
				mask.Set(x, y, color.RGBA{0, 0, 0, 255})
				if x >= x0 && x < x0+s && y >= y0 && y < y0+s {
					photo.Set(x, y, color.RGBA{uint8(150 + r.IntN(40)), uint8(60 + r.IntN(20)), 20, 255})
					mask.Set(x, y, color.RGBA{255, 0, 0, 255})
				}
			}
		}
		add(fmt.Sprintf("photos/p%02d.png", i), photo)
		add(fmt.Sprintf("masks/p%02d.png", i), mask)
	}
	f, _ := z.Create("labels.csv")
	f.Write([]byte(labels))
	z.Close()
	return b.Bytes()
}

// TestOutlineThings uploads photos and masks, checks they are offered
// only to the outliner, teaches it, and asks it about a photo.
func TestOutlineThings(t *testing.T) {
	srv := newServer(t)
	ctx := context.Background()
	own := owner(t, srv)
	upload := func(zipped []byte) (*mimirv1.CreateDatasetResponse, error) {
		res, err := own.datasets.CreateDataset(ctx, connect.NewRequest(&mimirv1.CreateDatasetRequest{Name: "Rust", Kind: mimirv1.DatasetKind_DATASET_KIND_BOXES, Archive: zipped}))
		if err != nil {
			return nil, err
		}
		return res.Msg, nil
	}
	if _, err := upload(rustPhotos(3, "colour,what\n#00ff00,rust\n")); code(err) != connect.CodeInvalidArgument || !strings.Contains(err.Error(), "#ff0000, which labels.csv doesn't name") {
		t.Errorf("wrong colour: %v", err)
	}
	got, err := upload(rustPhotos(12, "colour,what\n#ff0000,rust\n"))
	if err != nil {
		t.Fatal(err)
	}
	d := got.GetDataset()
	if !slices.Equal(d.GetArchitectures(), []string{"outline-things"}) || !slices.Equal(d.GetLabels(), []string{"rust"}) || d.GetRows() != 12 {
		t.Fatalf("dataset %v", d)
	}
	if c := got.GetCheck(); len(c.GetAnswers()) != 1 || c.GetAnswers()[0].GetCount() != 12 {
		t.Errorf("check %v", c)
	}
	defer training.SetOutlineSeen(100)()
	j, err := own.training.CreateJob(ctx, connect.NewRequest(&mimirv1.CreateJobRequest{Name: "Rust", Architecture: "outline-things", DatasetId: d.GetId(), Settings: &mimirv1.TrainingSettings{HoldOut: 0.2}}))
	if err != nil {
		t.Fatal(err)
	}
	runner.Tick(ctx)
	res, _ := own.training.GetJob(ctx, connect.NewRequest(&mimirv1.GetJobRequest{Id: j.Msg.GetJob().GetId()}))
	job := res.Msg.GetJob()
	if job.GetStatus() != mimirv1.JobStatus_JOB_STATUS_SUCCEEDED {
		t.Fatalf("job = %v", job)
	}
	t.Logf("IoU %.2f", job.GetAccuracy())
	var photo bytes.Buffer
	img := image.NewRGBA(image.Rect(0, 0, 320, 240))
	for y := range 240 {
		for x := range 320 {
			img.Set(x, y, color.RGBA{150, 150, 150, 255})
			if x >= 160 && y >= 120 && x < 260 && y < 220 {
				img.Set(x, y, color.RGBA{170, 70, 20, 255})
			}
		}
	}
	png.Encode(&photo, img)
	p, err := own.predict.Predict(ctx, connect.NewRequest(&mimirv1.PredictRequest{ModelId: job.GetModelId(), Photo: photo.Bytes()}))
	if err != nil {
		t.Fatal(err)
	}
	o := p.Msg.GetOutline()
	if o.GetWidth() != 128 || o.GetHeight() != 128 || len(o.GetClasses()) != 128*128 || len(o.GetShares()) != 1 || o.GetShares()[0].GetLabel() != "rust" {
		t.Fatalf("outline %v", o)
	}
	// About a sixth of the photo is rust, in its bottom right.
	t.Logf("rust share %.3f", o.GetShares()[0].GetValue())
	if v := o.GetShares()[0].GetValue(); v < 0.05 || v > 0.35 {
		t.Errorf("rust share %v, want about 0.13", v)
	}
	if o.GetClasses()[0] != 0 || o.GetClasses()[100*128+100] != 1 {
		t.Errorf("top left %d, bottom right %d", o.GetClasses()[0], o.GetClasses()[100*128+100])
	}
}
