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
	"fmt"
	"image"
	"io"
	"math"
	"math/rand/v2"
	"path"
	"slices"
	"strconv"
	"strings"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/schema"
)

// OutlineTarget is the answer of a dataset of photos and masks: each
// photo's outline of what is in it.
const OutlineTarget = "outline"

// HasMasks reports whether a ZIP holds a masks folder: photos and a mask
// for each, to learn to outline things from.
func (a *Archive) HasMasks() bool {
	for n := range a.files {
		if isMaskName(n) {
			return true
		}
	}
	return false
}

// isMaskName says whether n is a picture in a masks folder.
func isMaskName(n string) bool {
	dir, _, ok := strings.Cut(n, "/")
	d := strings.ToLower(dir)
	return ok && (d == "masks" || d == "mask") && schema.IsPhotoName(n)
}

// MaskTable is a ZIP of photos and their masks: each mask a picture the
// size of its photo, every kind of thing painted in its own colour, as a
// labels.csv names them, and black for nothing.
type MaskTable struct {
	Photos  []string           // the photos that have a mask
	Masks   map[string][]uint8 // by photo: SceneSize² classes, as arch.Boxed keeps them
	Labels  []string           // in labels.csv's order
	Colours [][3]uint8         // each label's colour
	Missing []string           // photos with no mask
	// Covered counts the photos each label is in, in Labels' order.
	Covered []int
}

// colourWords and whatWords are the names labels.csv's columns go by.
var (
	colourWords = []string{"colour", "color", "rgb", "hex", "mask_colour", "mask_color"}
	whatWords   = []string{"what", "label", "class", "name", "kind", "thing"}
)

// ReadMasks reads a ZIP of photos, a masks folder and a labels.csv, and
// every mask.
func ReadMasks(ctx context.Context, arc *Archive) (MaskTable, error) {
	name, b, err := arc.Table()
	if err != nil {
		return MaskTable{}, fmt.Errorf("%w: the ZIP needs a labels.csv with a colour and a what column, naming each colour the masks use", ErrBadTable)
	}
	var t MaskTable
	if t.Labels, t.Colours, err = readLabelColours(name, b); err != nil {
		return MaskTable{}, err
	}
	masks := map[string]string{} // by name without its extension
	for n := range arc.files {
		if isMaskName(n) {
			base := strings.TrimSuffix(path.Base(n), path.Ext(n))
			masks[strings.ToLower(base)] = n
		}
	}
	var photos []string
	for n := range arc.files {
		if schema.IsPhotoName(n) && !isMaskName(n) {
			photos = append(photos, n)
		}
	}
	slices.Sort(photos)
	if len(photos) > MaxBoxPhotos {
		return MaskTable{}, fmt.Errorf("%w: at most %d photos", ErrBadTable, MaxBoxPhotos)
	}
	t.Masks = map[string][]uint8{}
	t.Covered = make([]int, len(t.Labels))
	for _, p := range photos {
		if err := ctx.Err(); err != nil {
			return MaskTable{}, err
		}
		base := strings.TrimSuffix(path.Base(p), path.Ext(p))
		m, ok := masks[strings.ToLower(base)]
		if !ok {
			t.Missing = append(t.Missing, p)
			continue
		}
		raw, err := arc.read(m, schema.MaxPhotoBytes)
		if err != nil {
			return MaskTable{}, err
		}
		classes, err := decodeMask(raw, t.Colours)
		if err != nil {
			return MaskTable{}, fmt.Errorf("%w: %s: %v", ErrBadTable, m, err)
		}
		if err := sameShape(arc, p, raw); err != nil {
			return MaskTable{}, fmt.Errorf("%w: %s: %v", ErrBadTable, m, err)
		}
		seen := make([]bool, len(t.Labels))
		for _, c := range classes {
			if c > 0 {
				seen[c-1] = true
			}
		}
		for i, s := range seen {
			if s {
				t.Covered[i]++
			}
		}
		t.Photos = append(t.Photos, p)
		t.Masks[p] = classes
	}
	switch {
	case len(t.Photos) == 0:
		return MaskTable{}, fmt.Errorf("%w: no photo has a mask; put a mask for each photo in the masks folder, with the photo's name, like masks/photo1.png for photo1.jpg", ErrBadTable)
	case slices.Max(t.Covered) == 0:
		return MaskTable{}, fmt.Errorf("%w: every mask is black, so there is nothing to outline; paint each thing in the colour labels.csv gives it", ErrBadTable)
	}
	return t, nil
}

// readLabelColours reads labels.csv: a colour, like #ff0000 or 255 0 0,
// and what it is, on each row.
func readLabelColours(name string, b []byte) ([]string, [][3]uint8, error) {
	r := csv.NewReader(bytes.NewReader(b))
	r.TrimLeadingSpace, r.FieldsPerRecord = true, -1
	header, err := r.Read()
	if err != nil {
		return nil, nil, fmt.Errorf("%w: %s is empty", ErrBadTable, name)
	}
	find := func(words []string) int {
		return slices.IndexFunc(header, func(h string) bool { return slices.Contains(words, strings.ToLower(strings.TrimSpace(h))) })
	}
	cc, wc := find(colourWords), find(whatWords)
	if cc < 0 || wc < 0 {
		return nil, nil, fmt.Errorf("%w: %s needs a colour and a what column, like #ff0000,crack", ErrBadTable, name)
	}
	var labels []string
	var colours [][3]uint8
	for line := 2; ; line++ {
		row, err := r.Read()
		if err == io.EOF {
			break
		}
		if err != nil {
			return nil, nil, fmt.Errorf("%w: line %d of %s: %v", ErrBadTable, line, name, err)
		}
		if cc >= len(row) || wc >= len(row) {
			continue
		}
		what := strings.TrimSpace(row[wc])
		col, ok := parseColour(row[cc])
		switch {
		case what == "" && strings.TrimSpace(row[cc]) == "":
			continue
		case !ok:
			return nil, nil, fmt.Errorf("%w: line %d of %s: %q isn't a colour; write it like #ff0000 or 255 0 0", ErrBadTable, line, name, row[cc])
		case col == [3]uint8{}:
			continue // black is nothing
		case what == "":
			return nil, nil, fmt.Errorf("%w: line %d of %s says no what for its colour", ErrBadTable, line, name)
		case slices.Contains(labels, what):
			return nil, nil, fmt.Errorf("%w: %s names %s twice; give each kind of thing one colour", ErrBadTable, name, what)
		case slices.Contains(colours, col):
			return nil, nil, fmt.Errorf("%w: %s gives two kinds of thing the colour %s", ErrBadTable, name, strings.TrimSpace(row[cc]))
		}
		labels, colours = append(labels, what), append(colours, col)
	}
	switch {
	case len(labels) == 0:
		return nil, nil, fmt.Errorf("%w: %s names no colour but black; add a row for each kind of thing, like #ff0000,crack", ErrBadTable, name)
	case len(labels) > MaxClasses:
		return nil, nil, fmt.Errorf("%w: at most %d kinds of thing", ErrBadTable, MaxClasses)
	}
	return labels, colours, nil
}

// parseColour reads #rrggbb, rrggbb, #rgb or three numbers from 0 to 255.
func parseColour(s string) ([3]uint8, bool) {
	s = strings.TrimSpace(s)
	hex := strings.TrimPrefix(s, "#")
	if len(hex) == 3 {
		hex = string([]byte{hex[0], hex[0], hex[1], hex[1], hex[2], hex[2]})
	}
	if len(hex) == 6 {
		if v, err := strconv.ParseUint(hex, 16, 32); err == nil {
			return [3]uint8{uint8(v >> 16), uint8(v >> 8), uint8(v)}, true
		}
	}
	parts := strings.FieldsFunc(strings.Trim(s, "()rgbRGB"), func(r rune) bool { return r == ',' || r == ' ' || r == ';' || r == '/' })
	if len(parts) != 3 {
		return [3]uint8{}, false
	}
	var c [3]uint8
	for i, p := range parts {
		v, err := strconv.Atoi(p)
		if err != nil || v < 0 || v > 255 {
			return [3]uint8{}, false
		}
		c[i] = uint8(v)
	}
	return c, true
}

// decodeMask reads a mask, stretched to SceneSize square as photos are,
// each pixel the class of its nearest colour: 0 for black, i+1 for
// colours[i]. Edges a drawing program blended count as their nearest
// colour, but a colour far from all of them in many pixels is refused.
func decodeMask(b []byte, colours [][3]uint8) ([]uint8, error) {
	img, _, err := image.Decode(bytes.NewReader(b))
	if err != nil {
		return nil, fmt.Errorf("can't be read as a PNG, JPG or GIF")
	}
	r := img.Bounds()
	if r.Dx() == 0 || r.Dy() == 0 {
		return nil, fmt.Errorf("is empty")
	}
	const side = schema.SceneSize
	palette := append([][3]uint8{{0, 0, 0}}, colours...)
	out := make([]uint8, side*side)
	far := map[[3]uint8]int{}
	for y := range side {
		sy := r.Min.Y + (2*y+1)*r.Dy()/(2*side)
		for x := range side {
			sx := r.Min.X + (2*x+1)*r.Dx()/(2*side)
			cr, cg, cb, _ := img.At(sx, sy).RGBA()
			px := [3]uint8{uint8(cr >> 8), uint8(cg >> 8), uint8(cb >> 8)}
			best, dist := 0, math.MaxInt
			for i, c := range palette {
				d := sq(int(px[0])-int(c[0])) + sq(int(px[1])-int(c[1])) + sq(int(px[2])-int(c[2]))
				if d < dist {
					best, dist = i, d
				}
			}
			if dist > 3*60*60 {
				far[px]++
			}
			out[y*side+x] = uint8(best)
		}
	}
	for c, n := range far {
		if n*100 >= side*side {
			return nil, fmt.Errorf("uses the colour #%02x%02x%02x, which labels.csv doesn't name; add it, or paint it in a colour that is there", c[0], c[1], c[2])
		}
	}
	return out, nil
}

func sq(v int) int { return v * v }

// sameShape refuses a mask whose width to height differs from its
// photo's: it would be stretched onto the wrong places.
func sameShape(arc *Archive, photo string, mask []byte) error {
	raw, err := arc.read(photo, schema.MaxPhotoBytes)
	if err != nil {
		return nil // the photo is skipped when it is read
	}
	pc, _, err1 := image.DecodeConfig(bytes.NewReader(raw))
	mc, _, err2 := image.DecodeConfig(bytes.NewReader(mask))
	if err1 != nil || err2 != nil || pc.Height == 0 || mc.Height == 0 {
		return nil
	}
	pr, mr := float64(pc.Width)/float64(pc.Height), float64(mc.Width)/float64(mc.Height)
	if math.Abs(pr-mr)/pr > 0.02 {
		return fmt.Errorf("is %d×%d but its photo is %d×%d; a mask must be the shape of its photo", mc.Width, mc.Height, pc.Width, pc.Height)
	}
	return nil
}

// loadMasked reads a ZIP of photos and masks for an outliner, shuffled,
// with holdOut of the photos last, kept aside.
func loadMasked(ctx context.Context, arc *Archive, holdOut float64, seed uint64) (arch.Boxed, int, error) {
	t, err := ReadMasks(ctx, arc)
	if err != nil {
		return arch.Boxed{}, 0, err
	}
	photos := slices.Clone(t.Photos)
	rand.New(rand.NewPCG(seed, 0x6d61736b)).Shuffle(len(photos), func(i, j int) { photos[i], photos[j] = photos[j], photos[i] })
	b := arch.Boxed{Labels: t.Labels}
	skipped := len(t.Missing)
	for _, p := range photos {
		if err := ctx.Err(); err != nil {
			return arch.Boxed{}, 0, err
		}
		raw, err := arc.read(p, schema.MaxPhotoBytes)
		if err != nil {
			skipped++
			continue
		}
		px, w, h, err := schema.DecodeScene(raw)
		if err != nil || w == 0 || h == 0 {
			skipped++
			continue
		}
		b.Pixels = append(b.Pixels, px...)
		b.Masks = append(b.Masks, t.Masks[p]...)
		b.Truth = append(b.Truth, nil)
	}
	if n := b.Photos(); n < MinRows {
		return arch.Boxed{}, 0, fmt.Errorf("%w: only %d photos with a mask could be read; at least %d are needed", ErrBadTable, n, MinRows)
	}
	b.Held = int(float64(b.Photos())*holdOut + 0.5)
	return b, skipped, nil
}
