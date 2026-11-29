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
	"time"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/ask"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
)

// Colours of a mask: a red spot and a blue strip of tape.
var (
	spotColour = color.RGBA{255, 0, 0, 255}
	tapeColour = color.RGBA{0, 0, 255, 255}
)

// wall draws a photo of w by h of a grey wall with a dark round spot, a
// pale strip of tape or both, and its mask.
func wall(r *rand.Rand, w, h int) (photo, mask *image.RGBA) {
	photo = image.NewRGBA(image.Rect(0, 0, w, h))
	mask = image.NewRGBA(image.Rect(0, 0, w, h))
	for y := range h {
		for x := range w {
			v := uint8(120 + r.IntN(50))
			photo.Set(x, y, color.RGBA{v, v, v - 10, 255})
			mask.Set(x, y, color.RGBA{0, 0, 0, 255})
		}
	}
	kinds := 1 + r.IntN(3)
	if kinds&1 != 0 {
		cx, cy, rad := r.IntN(w), r.IntN(h), h/8+r.IntN(h/6)
		for y := max(cy-rad, 0); y < min(cy+rad, h); y++ {
			for x := max(cx-rad, 0); x < min(cx+rad, w); x++ {
				if (x-cx)*(x-cx)+(y-cy)*(y-cy) <= rad*rad {
					v := uint8(40 + r.IntN(30))
					photo.Set(x, y, color.RGBA{v + 20, v, v - 10, 255})
					mask.Set(x, y, spotColour)
				}
			}
		}
	}
	if kinds&2 != 0 {
		y0, th := r.IntN(h-h/6), h/12+r.IntN(h/10)
		for y := y0; y < min(y0+th, h); y++ {
			for x := range w {
				photo.Set(x, y, color.RGBA{235, 225, uint8(150 + r.IntN(30)), 255})
				mask.Set(x, y, tapeColour)
			}
		}
	}
	return photo, mask
}

func pngOf(img image.Image) []byte {
	var b bytes.Buffer
	png.Encode(&b, img)
	return b.Bytes()
}

// walls writes a ZIP of n photos, a mask for each and labels.csv; edit
// changes the files before they are written, by name.
func walls(n int, edit func(files map[string][]byte)) []byte {
	r := rand.New(rand.NewPCG(21, 22))
	files := map[string][]byte{"labels.csv": []byte("colour,what\n#000000,nothing\n#ff0000,spot\n0 0 255,tape\n")}
	for i := range n {
		w, h := 160+r.IntN(80), 120+r.IntN(60)
		p, m := wall(r, w, h)
		files[fmt.Sprintf("photos/%04d.jpg", i)] = pngOf(p) // a PNG named .jpg still reads
		files[fmt.Sprintf("masks/%04d.png", i)] = pngOf(m)
	}
	if edit != nil {
		edit(files)
	}
	var b bytes.Buffer
	z := zip.NewWriter(&b)
	names := make([]string, 0, len(files))
	for n := range files {
		names = append(names, n)
	}
	slices.Sort(names)
	for _, n := range names {
		f, _ := z.Create("walls/" + n)
		f.Write(files[n])
	}
	z.Close()
	return b.Bytes()
}

func TestReadMasks(t *testing.T) {
	ctx := context.Background()
	arc, err := OpenArchive(walls(12, nil))
	if err != nil {
		t.Fatal(err)
	}
	if !arc.HasMasks() {
		t.Fatal("no masks seen")
	}
	mt, err := ReadMasks(ctx, arc)
	if err != nil {
		t.Fatal(err)
	}
	if len(mt.Photos) != 12 || !slices.Equal(mt.Labels, []string{"spot", "tape"}) || mt.Covered[0] == 0 || mt.Covered[1] == 0 {
		t.Fatalf("photos %d, labels %v, covered %v", len(mt.Photos), mt.Labels, mt.Covered)
	}
	if m := mt.Masks[mt.Photos[0]]; len(m) != schema.SceneSize*schema.SceneSize || slices.Max(m) == 0 {
		t.Fatalf("mask of %d, most %d", len(m), slices.Max(m))
	}
	bad := []struct {
		edit func(map[string][]byte)
		says string
	}{
		{func(f map[string][]byte) { delete(f, "labels.csv") }, "labels.csv"},
		{func(f map[string][]byte) { f["labels.csv"] = []byte("colour,what\npurple,spot\n") }, "isn't a colour"},
		{func(f map[string][]byte) { f["labels.csv"] = []byte("colour,what\n#ff0000,spot\n#ff0000,tape\n") }, "two kinds of thing the colour"},
		{func(f map[string][]byte) { f["labels.csv"] = []byte("colour,what\n#ff0000,spot\n") }, "#0000ff, which labels.csv doesn't name"},
		{func(f map[string][]byte) { f["labels.csv"] = []byte("hue,name\n#ff0000,spot\n") }, "a colour and a what column"},
		{func(f map[string][]byte) {
			for n := range f {
				if strings.HasPrefix(n, "masks/") {
					f[n] = pngOf(image.NewRGBA(image.Rect(0, 0, 40, 40)))
				}
			}
		}, "shape of its photo"},
		{func(f map[string][]byte) {
			for n := range f {
				if strings.HasPrefix(n, "masks/") {
					delete(f, n)
					f["masks/other"+strings.TrimPrefix(n, "masks/")] = pngOf(image.NewRGBA(image.Rect(0, 0, 4, 3)))
				}
			}
		}, "no photo has a mask"},
	}
	for _, c := range bad {
		arc, err := OpenArchive(walls(3, c.edit))
		if err == nil {
			_, err = ReadMasks(ctx, arc)
		}
		if err == nil || !strings.Contains(err.Error(), c.says) {
			t.Errorf("want %q, got %v", c.says, err)
		}
	}
	// A photo without a mask is left out and named.
	arc, _ = OpenArchive(walls(4, func(f map[string][]byte) { delete(f, "masks/0002.png") }))
	if mt, err := ReadMasks(ctx, arc); err != nil || len(mt.Photos) != 3 || len(mt.Missing) != 1 {
		t.Errorf("missing mask: %v, %v", mt.Missing, err)
	}
}

func TestOutlineThings(t *testing.T) {
	if testing.Short() {
		t.Skip("trains an outliner")
	}
	ctx := context.Background()
	a, ok := arch.Lookup("outline-things")
	if !ok {
		t.Fatal("no outline-things architecture")
	}
	if got := Architectures(store.Dataset{Kind: store.DatasetBoxes, Target: OutlineTarget}); !slices.Equal(got, []string{"outline-things"}) {
		t.Fatalf("photos with masks offer %v", got)
	}
	if got := Architectures(store.Dataset{Kind: store.DatasetBoxes}); slices.Contains(got, "outline-things") {
		t.Fatalf("photos with boxes offer %v", got)
	}
	defer func(n int) { outlineSeen = n }(outlineSeen)
	outlineSeen = 300
	start := time.Now()
	res, err := Fit(ctx, Task{Arch: a, Source: Source{Kind: store.DatasetBoxes, CSV: walls(60, nil)}, Settings: store.Settings{HoldOut: 0.2}}, nil)
	if err != nil {
		t.Fatal(err)
	}
	iou := res.History[0].Accuracy
	t.Logf("held-out IoU %.2f in %v", iou, time.Since(start))
	if !slices.Equal(res.Spec.Labels, []string{"spot", "tape"}) {
		t.Fatalf("labels %v", res.Spec.Labels)
	}
	if iou < 0.6 {
		t.Errorf("held-out IoU %.2f, want at least 0.6", iou)
	}
	// A new photo answers with each pixel's class, and the shares of it.
	cache := runtime.NewCache(1 << 30)
	load := func() ([]byte, error) { return res.Weights, nil }
	r := rand.New(rand.NewPCG(5, 6))
	p, m := wall(r, 300, 200)
	in, err := ask.Encode(a, nil, nil, nil, pngOf(p), nil)
	if err != nil {
		t.Fatal(err)
	}
	out, err := cache.Predict(ctx, "m", "1", a, res.Spec, runtime.InMemory(load), in)
	if err != nil {
		t.Fatal(err)
	}
	if len(out.Output) != schema.SceneSize*schema.SceneSize {
		t.Fatalf("output %d", len(out.Output))
	}
	want, _ := decodeMask(pngOf(m), [][3]uint8{{255, 0, 0}, {0, 0, 255}})
	pred := make([]int32, len(out.Output))
	truth := make([]int32, len(want))
	for i, v := range out.Output {
		pred[i], truth[i] = int32(v), int32(want[i])
	}
	t.Logf("new photo IoU %.2f, shares %v", arch.ThingsIoU(pred, truth, 3), arch.Outlined(out.Output, res.Spec.Labels))
	if v := arch.ThingsIoU(pred, truth, 3); v < 0.5 {
		t.Errorf("new photo IoU %.2f", v)
	}
}
