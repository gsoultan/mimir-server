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

package arch

import (
	"context"
	"encoding/json"
	"fmt"
	"math/rand/v2"
	"slices"
	"strings"

	"github.com/gsoultan/mimir/decompose"
	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/tensor"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// ---- Draw your rows on a map (dimensionality reduction) ----

const (
	// mapSpots is the most rows a map's picture shows.
	mapSpots = 600
	// mapTags is the most values a column colouring the map may have.
	mapTags = 6
	// mapWords is how many columns name each side of the map.
	mapWords = 3
)

// MapView is what a map of a table's rows shows: where some rows fall,
// and what the two sides mean.
type MapView struct {
	Spots []MapSpot
	// Across and Up name the columns that most move a row right and up,
	// with a leading "-" for those that move it left or down, the most
	// first.
	Across, Up []string
	// Tag is the column that colours the spots, "" for none.
	Tag string
	// Shown is the share of how the rows differ that the map shows.
	Shown float64
}

// MapSpot is one row on the map, with its value of MapView.Tag.
type MapSpot struct {
	X, Y float64
	Tag  string
}

// MapShape sizes a Flat.
type MapShape struct {
	Features int `json:"features"`
	// Mean and Scale standardize a row: (x - Mean) * Scale.
	Mean  []float32 `json:"mean"`
	Scale []float32 `json:"scale"`
	// Directions are the two directions, Features numbers each.
	Directions []float32 `json:"directions"`
}

// Flat puts a row on a map: Forward maps x, [batch, Features], to
// [batch, 2], how far across and how far up.
type Flat struct{ shape MapShape }

func NewFlat(s MapShape) *Flat { return &Flat{shape: s} }

func (m *Flat) Forward(x *tensor.Tensor) *tensor.Tensor {
	if err := x.Err(); err != nil {
		return x
	}
	s := m.shape
	if x.Rank() != 2 || x.Shape()[1] != s.Features {
		return tensor.Failed(fmt.Errorf("map: input %v, want [batch, %d]: %w", x.Shape(), s.Features, tensor.ErrShape))
	}
	n, f := x.Shape()[0], s.Features
	// Directions are stored by direction; the product wants [f, 2].
	w := make([]float32, f*2)
	for d := range 2 {
		for j := range f {
			w[j*2+d] = s.Directions[d*f+j]
		}
	}
	z := x.Sub(tensor.FromSlice(s.Mean, 1, f).Expand(n, f)).Mul(tensor.FromSlice(s.Scale, 1, f).Expand(n, f))
	return z.MatMul(tensor.FromSlice(w, f, 2))
}

// mapRows draws a table's rows on a map of two directions, so rows alike
// fall near each other: principal component analysis on every column,
// each standardized first. A new row can be put on the same map.
var mapRows = &Learner{
	Cells: func(ctx context.Context, c Cells, progress func(int, int)) (Learned, error) {
		// A column of names or codes, nearly one per row, says nothing
		// about how rows are alike.
		var use []int
		for j := range c.Header {
			cells := c.column(j)
			if !numbers(cells) && len(index(cells)) > len(c.Rows)/2 {
				continue
			}
			use = append(use, j)
		}
		cols, x := c.encode(use)
		f := schema.Width(cols)
		if f < 2 {
			return Learned{}, cellsError("a map needs at least 2 columns that describe the rows, like spend and visits")
		}
		n := len(c.Rows)
		p, err := decompose.PCA(ctx, x, f, 2)
		if err != nil {
			return Learned{}, cellsError("the rows can't be drawn: %v", err)
		}
		if p.K() < 2 {
			return Learned{}, cellsError("the rows only differ in one way, so there is nothing to draw on a second side")
		}
		// Turn each direction so the number column that weighs most in it,
		// or else the column, points right or up: right is more spend.
		names := schema.Features(cols)
		dirs := slices.Clone(p.Directions)
		for d := range 2 {
			ranked := p.Ranked(d)
			top := ranked[0]
			if k := slices.IndexFunc(ranked[:min(mapWords, f)], func(j int) bool { return !strings.ContainsAny(names[j], "=#") }); k >= 0 {
				top = ranked[k]
			}
			if dirs[d*f+top] < 0 {
				for j := range f {
					dirs[d*f+j] = -dirs[d*f+j]
				}
			}
		}
		shape := MapShape{Features: f, Mean: p.Scaler.Mean, Scale: make([]float32, f), Directions: dirs}
		for j, s := range p.Scaler.Std {
			if s != 0 {
				shape.Scale[j] = 1 / s
			}
		}
		// Each side is named by its columns that weigh most, a column of
		// a few values once, by its value that weighs most.
		side := func(d int) []string {
			var out []string
			seen := map[string]bool{}
			for _, j := range p.Ranked(d) {
				w := dirs[d*f+j]
				if w == 0 || len(out) == mapWords {
					break
				}
				name := names[j]
				col, _, _ := strings.Cut(strings.ReplaceAll(name, "#", "="), "=")
				if seen[col] {
					continue
				}
				seen[col] = true
				// Less of one value is better said as more of another.
				if w < 0 && col != name {
					best := -1
					for k, other := range names {
						if c2, _, _ := strings.Cut(strings.ReplaceAll(other, "#", "="), "="); c2 == col && dirs[d*f+k] > 0 && (best < 0 || dirs[d*f+k] > dirs[d*f+best]) {
							best = k
						}
					}
					if best >= 0 {
						name, w = names[best], dirs[d*f+best]
					}
				}
				if w < 0 {
					name = "-" + name
				}
				out = append(out, name)
			}
			return out
		}
		view := &MapView{Across: side(0), Up: side(1), Shown: p.Explained[0] + p.Explained[1]}
		pick := rand.New(rand.NewPCG(101, 103)).Perm(n)[:min(n, mapSpots)]
		slices.Sort(pick)
		xy := NewFlat(shape).Forward(tensor.FromSlice(rowsOf(x, f, pick), len(pick), f))
		at, err := xy.Data[float32](ctx)
		if err != nil {
			return Learned{}, err
		}
		// Colour the spots by the column of a few values whose values sit
		// most apart on the map, when there is one.
		tag, best := -1, 0.0
		for j, h := range c.Header {
			vs := slices.DeleteFunc(index(c.column(j)), func(v string) bool { return strings.TrimSpace(v) == "" })
			if len(vs) < 2 || len(vs) > mapTags || numbers(vs) {
				continue
			}
			if v := apart(at, pick, func(i int) string { return strings.TrimSpace(c.Rows[i][j]) }); tag < 0 || v > best {
				tag, best, view.Tag = j, v, h
			}
		}
		for h, i := range pick {
			s := MapSpot{X: float64(at[h*2]), Y: float64(at[h*2+1])}
			if tag >= 0 {
				s.Tag = strings.TrimSpace(c.Rows[i][tag])
			}
			view.Spots = append(view.Spots, s)
		}
		if progress != nil {
			progress(1, 1)
		}
		s, err := shapeJSON(shape)
		return Learned{Module: NewFlat(shape), Shape: s, Columns: cols, Labels: []string{"across", "up"}, Accuracy: view.Shown, Map: view}, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s MapShape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("a map's shape: %w", err)
		}
		if len(s.Mean) != s.Features || len(s.Scale) != s.Features || len(s.Directions) != 2*s.Features {
			return nil, fmt.Errorf("a map's shape doesn't fit its %d features", s.Features)
		}
		return NewFlat(s), nil
	},
}

// apart is the share of the spread of spots, xy pairs for rows, that lies
// between the groups of rows of each value of of: 1 when each group sits
// on one point, 0 when they all sit around the same middle.
func apart(xy []float32, rows []int, of func(i int) string) float64 {
	type sum struct{ x, y, n float64 }
	groups := map[string]*sum{}
	var all sum
	for h, i := range rows {
		x, y := float64(xy[h*2]), float64(xy[h*2+1])
		g := groups[of(i)]
		if g == nil {
			g = &sum{}
			groups[of(i)] = g
		}
		g.x, g.y, g.n = g.x+x, g.y+y, g.n+1
		all.x, all.y, all.n = all.x+x, all.y+y, all.n+1
	}
	mx, my := all.x/all.n, all.y/all.n
	var total, between float64
	for h := range rows {
		dx, dy := float64(xy[h*2])-mx, float64(xy[h*2+1])-my
		total += dx*dx + dy*dy
	}
	for _, g := range groups {
		dx, dy := g.x/g.n-mx, g.y/g.n-my
		between += g.n * (dx*dx + dy*dy)
	}
	if total == 0 {
		return 0
	}
	return between / total
}
