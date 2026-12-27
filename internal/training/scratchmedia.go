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
	"fmt"
	"image"
	"image/color"
	"math"
	"math/rand/v2"
	"strings"
	"time"

	mimfile "github.com/gsoultan/mimir-model"
	"github.com/gsoultan/mimir/audio"
	"github.com/gsoultan/mimir/audio/whisper"
	"github.com/gsoultan/mimir/io/mim"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/vision/clip"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/schema"
	"github.com/gsoultan/mimir-server/internal/store"
)

// Limits on teaching photo search and speech to text from scratch.
const (
	maxHeldMedia = 500 // photos or recordings kept aside to score on
	// mediaSteps is about how many steps a run takes, so a small ZIP
	// passes over its files more often than a large one.
	mediaSteps = 3_000
	// maxSpeechSeconds is the longest window a model taught from scratch
	// hears at once; a longer recording teaches from its start.
	maxSpeechSeconds = 30
)

// teachFolders builds a photo search or speech to text model from
// scratch from a ZIP of photos or recordings sorted into folders, each
// folder's name the words for what its files show or say.
func teachFolders(ctx context.Context, t Task, progress Progress) (Result, error) {
	arc, err := OpenArchive(t.Source.CSV)
	if err != nil {
		return Result{}, err
	}
	start, last := time.Now(), time.Time{}
	progress(0, 0, 1, nil)
	tick := func(done, total int) {
		if time.Since(last) > time.Second || done == total {
			last = time.Now()
			progress(0, done, total, nil)
		}
	}
	var got arch.Taught
	switch {
	case t.Arch.Name == arch.PhotoSearch && t.Source.Kind == store.DatasetPhotos:
		got, err = teachPhotoSearch(ctx, arc, 42, tick)
	case t.Arch.Name == arch.SpeechToText && t.Source.Kind == store.DatasetSounds:
		got, err = teachSpeech(ctx, arc, 42, tick)
	default:
		return Result{}, fmt.Errorf("%w: %s learns from a ZIP of %s in folders", ErrBadTable, t.Arch.Title, folderWhat(t.Arch.Name))
	}
	if err != nil {
		if ctx.Err() != nil {
			return Result{}, ctx.Err()
		}
		return Result{}, err
	}
	history := []store.Epoch{{Epoch: 1, Millis: time.Since(start).Milliseconds(), Accuracy: got.Accuracy}}
	progress(1, 0, 1, history)
	return Result{Weights: got.File, History: history}, nil
}

func folderWhat(name string) string {
	if name == arch.SpeechToText {
		return "WAV recordings"
	}
	return "photos"
}

// folderWords turns a folder's name into the words it stands for:
// "red_dress" and "red-dress" are "red dress".
func folderWords(name string) string {
	return strings.Join(strings.Fields(strings.NewReplacer("_", " ", "-", " ").Replace(name)), " ")
}

// mediaHeld returns how many of n files to keep aside to score on: a
// tenth, once there are enough to spare them.
func mediaHeld(n int) int {
	if n < 4*MinRows {
		return 0
	}
	return min(n/10, maxHeldMedia)
}

// mediaEpochs returns the passes over n files, b at a time, that make
// about mediaSteps steps.
func mediaEpochs(n, b int) int {
	per := max(1, (n+b-1)/b)
	return max(10, min(200, mediaSteps/per))
}

// photoImage turns PhotoSize×PhotoSize red, green and blue planes back
// into an image.
func photoImage(px []uint8) image.Image {
	s := schema.PhotoSize
	img := image.NewRGBA(image.Rect(0, 0, s, s))
	for y := range s {
		for x := range s {
			i := y*s + x
			img.Set(x, y, color.RGBA{px[i], px[s*s+i], px[2*s*s+i], 255})
		}
	}
	return img
}

// teachPhotoSearch teaches a small CLIP model to match each photo with
// the words of its folder, and scores it on the photos kept aside by
// how often their own folder's words fit them best of all the folders'.
func teachPhotoSearch(ctx context.Context, arc *Archive, seed uint64, progress func(done, total int)) (arch.Taught, error) {
	folders, _ := arc.Folders()
	labels, err := PhotoLabels(folders)
	if err != nil {
		return arch.Taught{}, err
	}
	var pairs []clip.Pair
	var class []int
	words := make([]string, len(labels))
	for c, label := range labels {
		words[c] = folderWords(label)
		for _, name := range folders[label] {
			if err := ctx.Err(); err != nil {
				return arch.Taught{}, err
			}
			px, err := arc.Photo(name)
			if err != nil {
				continue
			}
			pairs = append(pairs, clip.Pair{Image: photoImage(px), Text: words[c]})
			class = append(class, c)
		}
	}
	if len(pairs) < MinRows {
		return arch.Taught{}, fmt.Errorf("%w: only %d photos could be read; at least %d are needed", ErrBadTable, len(pairs), MinRows)
	}
	rng := rand.New(rand.NewPCG(seed, 0xc11b))
	order := rng.Perm(len(pairs))
	held := mediaHeld(len(pairs))
	var train []clip.Pair
	for _, i := range order[held:] {
		train = append(train, pairs[i])
	}
	o := clip.TeachOptions{ImageSize: schema.PhotoSize, PatchSize: 8, Flip: true, Seed: seed, Batch: 64}
	if len(train) < 2_000 {
		small := clip.Tower{Embed: 128, Layers: 3, Heads: 4, Hidden: 512}
		o.Vision, o.Text, o.Projection, o.Vocab = small, small, 96, 1_000
	}
	o.Epochs = mediaEpochs(len(train), o.Batch)
	o.Progress = func(epoch, epochs int, _ float64) { progress(epoch, epochs) }
	var buf bytes.Buffer
	if err := clip.Teach(ctx, &buf, train, o); err != nil {
		return arch.Taught{}, fmt.Errorf("%w: %v", ErrBadTable, err)
	}
	got := arch.Taught{File: buf.Bytes(), Examples: len(train), Held: held}
	if held == 0 {
		return got, nil
	}
	m, f, err := openTaught[*clip.Model](got.File, clip.Load)
	if err != nil {
		return arch.Taught{}, err
	}
	defer f.Close()
	texts, err := m.EmbedTexts(ctx, words)
	if err != nil {
		return arch.Taught{}, err
	}
	var imgs []image.Image
	for _, i := range order[:held] {
		imgs = append(imgs, pairs[i].Image)
	}
	embs, err := m.EmbedImages(ctx, imgs)
	if err != nil {
		return arch.Taught{}, err
	}
	right := 0
	for k, e := range embs {
		best, at := math.Inf(-1), -1
		for c, s := range m.Scores(e, texts) {
			if s > best {
				best, at = s, c
			}
		}
		if at == class[order[k]] {
			right++
		}
	}
	got.Accuracy = float64(right) / float64(held)
	return got, nil
}

// openTaught opens a Mimir Model file a Teach made with its package's
// Load.
func openTaught[M any](b []byte, load func(*mim.Model, mimfile.Metadata, tensor.Device) (M, error)) (M, *mim.Model, error) {
	var zero M
	f, err := mim.Parse(b)
	if err != nil {
		return zero, nil, err
	}
	md, err := f.Metadata()
	if err != nil {
		f.Close()
		return zero, nil, err
	}
	m, err := load(f, md, tensor.DefaultDevice())
	if err != nil {
		f.Close()
		return zero, nil, err
	}
	return m, f, nil
}

// readSpeech reads a WAV recording as samples at Whisper's rate, at most
// maxSpeechSeconds of it.
func readSpeech(arc *Archive, name string) ([]float32, error) {
	b, err := arc.read(name, schema.MaxSoundBytes)
	if err != nil {
		return nil, err
	}
	c, err := audio.ReadWAV(bytes.NewReader(b))
	if err != nil || c.Rate < 1 {
		return nil, fmt.Errorf("%w: %s: %v", schema.ErrBadSound, name, err)
	}
	if keep := c.Rate * (maxSpeechSeconds + 1); len(c.Samples) > keep {
		c.Samples = c.Samples[:keep]
	}
	c = c.Resample(schema.SoundRate)
	return c.Samples[:min(len(c.Samples), schema.SoundRate*maxSpeechSeconds)], nil
}

// teachSpeech teaches a small Whisper-shaped model to write down the
// words of each recording's folder, and scores it on the recordings kept
// aside by how often it writes their words exactly.
func teachSpeech(ctx context.Context, arc *Archive, seed uint64, progress func(done, total int)) (arch.Taught, error) {
	folders, _ := arc.FoldersOf(schema.IsSoundName)
	labels, err := SoundLabels(folders)
	if err != nil {
		return arch.Taught{}, err
	}
	var recs []whisper.Recording
	longest := 0
	for _, label := range labels {
		words := folderWords(label)
		for _, name := range folders[label] {
			if err := ctx.Err(); err != nil {
				return arch.Taught{}, err
			}
			s, err := readSpeech(arc, name)
			if err != nil || len(s) == 0 {
				continue
			}
			recs = append(recs, whisper.Recording{Samples: s, Text: words})
			longest = max(longest, len(s))
		}
	}
	if len(recs) < MinRows {
		return arch.Taught{}, fmt.Errorf("%w: only %d recordings could be read; at least %d are needed. Recordings must be WAV files", ErrBadTable, len(recs), MinRows)
	}
	rng := rand.New(rand.NewPCG(seed, 0x5eec))
	order := rng.Perm(len(recs))
	held := mediaHeld(len(recs))
	var train []whisper.Recording
	for _, i := range order[held:] {
		train = append(train, recs[i])
	}
	seconds := max(1, min(maxSpeechSeconds, (longest+schema.SoundRate-1)/schema.SoundRate))
	o := whisper.TeachOptions{Seconds: seconds, Seed: seed}
	if len(train) < 2_000 {
		o.Embed, o.EncLayers, o.DecLayers, o.Heads, o.Hidden, o.Vocab, o.TextCtx = 128, 2, 2, 4, 512, 500, 32
	}
	o.Batch = 16
	o.Epochs = mediaEpochs(len(train), o.Batch)
	o.Progress = func(epoch, epochs int, _ float64) { progress(epoch, epochs) }
	var buf bytes.Buffer
	if err := whisper.Teach(ctx, &buf, train, o); err != nil {
		return arch.Taught{}, fmt.Errorf("%w: %v", ErrBadTable, err)
	}
	got := arch.Taught{File: buf.Bytes(), Examples: len(train), Held: held}
	if held == 0 {
		return got, nil
	}
	m, f, err := openTaught[*whisper.Model](got.File, whisper.Load)
	if err != nil {
		return arch.Taught{}, err
	}
	defer f.Close()
	right := 0
	for _, i := range order[:held] {
		tr, err := m.Transcribe(ctx, recs[i].Samples, whisper.Options{Language: "en", MaxTokens: o.TextCtx - 3})
		if err != nil {
			return arch.Taught{}, err
		}
		if strings.EqualFold(strings.Join(strings.Fields(tr.Text()), " "), recs[i].Text) {
			right++
		}
	}
	got.Accuracy = float64(right) / float64(held)
	return got, nil
}
