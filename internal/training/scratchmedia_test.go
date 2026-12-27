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
	"math/rand/v2"
	"strings"
	"testing"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/runtime"
	"github.com/gsoultan/mimir-server/internal/store"
)

func TestTeachPhotoSearchFromScratch(t *testing.T) {
	if testing.Short() {
		t.Skip("teaches a photo search model")
	}
	ctx := context.Background()
	a, ok := arch.Lookup(arch.PhotoSearch)
	if !ok || !a.Trainable() {
		t.Fatal("photo search can't be taught")
	}
	if !slicesContain(Architectures(store.Dataset{Kind: store.DatasetPhotos}), arch.PhotoSearch) {
		t.Fatal("photos don't offer photo search")
	}
	src := Source{Kind: store.DatasetPhotos, CSV: squares(80, "top", "bottom")}
	res, err := Fit(ctx, Task{Arch: a, Source: src}, nil)
	if err != nil {
		t.Fatal(err)
	}
	t.Logf("held-out accuracy %.2f", res.History[0].Accuracy)
	if res.History[0].Accuracy < 0.75 {
		t.Errorf("held-out accuracy %.2f, want at least 0.75", res.History[0].Accuracy)
	}
	if runtime.MediaKind(res.Weights) != "clip" {
		t.Fatalf("made a %q model", runtime.MediaKind(res.Weights))
	}
	p, err := runtime.OpenPhotos(res.Weights)
	if err != nil {
		t.Fatal(err)
	}
	defer p.Close()
	img := image.NewRGBA(image.Rect(0, 0, 48, 48))
	for dy := range 10 {
		for dx := range 18 {
			img.Set(10+dx, 36+dy, color.RGBA{230, 230, 60, 255})
		}
	}
	m, err := p.Match(ctx, []image.Image{img}, []string{"top", "bottom"})
	if err != nil {
		t.Fatal(err)
	}
	if m.Chance[0][1] <= m.Chance[0][0] {
		t.Errorf("a square at the bottom matches %v", m.Chance[0])
	}
}

// commands writes a ZIP of n recordings, a low hum said as "turn left" or
// a high whistle said as "stop", in a folder named by the words.
func commands(n int) []byte {
	r := rand.New(rand.NewPCG(7, 8))
	var b bytes.Buffer
	z := zip.NewWriter(&b)
	for i := range n {
		name, hz := "turn_left", 150+r.Float64()*100
		if i%2 == 1 {
			name, hz = "stop", 2000+r.Float64()*1000
		}
		f, _ := z.Create(fmt.Sprintf("%s/%04d.wav", name, i))
		f.Write(tone(r, hz, 16000, 0.5+r.Float64()))
	}
	z.Close()
	return b.Bytes()
}

func TestTeachSpeechFromScratch(t *testing.T) {
	if testing.Short() {
		t.Skip("teaches a speech to text model")
	}
	ctx := context.Background()
	a, ok := arch.Lookup(arch.SpeechToText)
	if !ok || !a.Trainable() {
		t.Fatal("speech to text can't be taught")
	}
	if !slicesContain(Architectures(store.Dataset{Kind: store.DatasetSounds}), arch.SpeechToText) {
		t.Fatal("recordings don't offer speech to text")
	}
	src := Source{Kind: store.DatasetSounds, CSV: commands(60)}
	res, err := Fit(ctx, Task{Arch: a, Source: src}, nil)
	if err != nil {
		t.Fatal(err)
	}
	t.Logf("held-out accuracy %.2f", res.History[0].Accuracy)
	if res.History[0].Accuracy < 0.75 {
		t.Errorf("held-out accuracy %.2f, want at least 0.75", res.History[0].Accuracy)
	}
	s, err := runtime.OpenSpeech(res.Weights)
	if err != nil {
		t.Fatal(err)
	}
	defer s.Close()
	h, err := s.Transcribe(ctx, tone(rand.New(rand.NewPCG(1, 2)), 200, 44100, 1), runtime.Hearing{})
	if err != nil {
		t.Fatal(err)
	}
	if got := strings.TrimSpace(h.Text()); got != "turn left" {
		t.Errorf("a hum written down as %q, want \"turn left\"", got)
	}
}

func TestTeachFoldersWrongData(t *testing.T) {
	a, _ := arch.Lookup(arch.SpeechToText)
	_, err := Fit(context.Background(), Task{Arch: a, Source: Source{Kind: store.DatasetPhotos, CSV: squares(12, "top")}}, nil)
	if err == nil || !strings.Contains(err.Error(), "WAV recordings") {
		t.Errorf("err = %v", err)
	}
}
