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

package runtime

import (
	"bytes"
	"errors"
	"math"
	"os"
	"testing"

	"github.com/gsoultan/mimir/audio"
)

// TestReadRecording reads a WAV file and an MP3 file, a 1.5 s tone at
// 22.05 kHz in two channels, and turns down anything else.
func TestReadRecording(t *testing.T) {
	b, err := os.ReadFile("testdata/tone.mp3")
	if err != nil {
		t.Fatal(err)
	}
	c, err := ReadRecording(b)
	if err != nil {
		t.Fatal(err)
	}
	// The decoder adds a frame or so of padding.
	if c.Rate != 22050 || c.Seconds() < 1.5 || c.Seconds() > 1.6 {
		t.Errorf("%d Hz, %.3f s", c.Rate, c.Seconds())
	}
	var peak float64
	for _, s := range c.Samples {
		peak = max(peak, math.Abs(float64(s)))
	}
	if peak < 0.3 || peak > 1 {
		t.Errorf("peak %v", peak)
	}

	var w bytes.Buffer
	if err := audio.WriteWAV(&w, audio.Clip{Samples: make([]float32, 800), Rate: 8000}); err != nil {
		t.Fatal(err)
	}
	if c, err := ReadRecording(w.Bytes()); err != nil || c.Rate != 8000 || len(c.Samples) != 800 {
		t.Errorf("WAV: %v, %d Hz, %d samples", err, c.Rate, len(c.Samples))
	}
	for _, bad := range [][]byte{nil, []byte("not a recording at all"), bytes.Repeat([]byte{0xff}, 4096)} {
		if _, err := ReadRecording(bad); !errors.Is(err, ErrBadInput) {
			t.Errorf("%q: %v", bad[:min(len(bad), 8)], err)
		}
	}
}
