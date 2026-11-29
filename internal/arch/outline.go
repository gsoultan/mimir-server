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

	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/nn/loss"
	"github.com/gsoultan/mimir/optim"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/vision"

	"github.com/gsoultan/mimir-server/internal/schema"
)

// ---- Outline things in photos (semantic segmentation) ----

// Outline is, for each pixel of a photo stretched to SceneSize square,
// what is there: 0 for nothing, else 1 more than its label's place.
const Outline Output = "outline"

func init() {
	builtin = append(builtin, Architecture{
		Name:        "outline-things",
		Title:       "Outline it in a photo",
		Description: "Outlines each kind of thing in a photo pixel by pixel, like a crack in a wall, rust on a pipe or a weed in a field, and says how much of the photo each covers. A U-Net learns it from photos and a mask for each, a picture of the same size with each kind of thing painted in its own colour. It is scored by how much its outlines overlap the real ones on photos it didn't learn from: 100 is a perfect match.",
		Input:       Scene, Output: Outline, Learner: outliner,
	})
}

const (
	// outlineBase and outlineDepth size the U-Net: 16 channels at its
	// first level, three levels down.
	outlineBase  = 16
	outlineDepth = 3
	outlineBatch = 4
)

// OutlineShape sizes an Outliner.
type OutlineShape struct {
	Classes int `json:"classes"` // kinds of thing, not counting nothing
	Base    int `json:"base"`
	Depth   int `json:"depth"`
}

// Outliner is an outliner's model: Forward maps photos [N, 3, SceneSize,
// SceneSize], from 0 to 1, to [N, SceneSize·SceneSize], for each pixel,
// row by row, 0 for nothing or 1 more than its label's place.
type Outliner struct {
	Net   *vision.UNet
	shape OutlineShape
}

func newOutliner(s OutlineShape) *Outliner {
	return &Outliner{Net: vision.NewUNet(3, s.Classes+1, s.Base, s.Depth), shape: s}
}

func (o *Outliner) Forward(x *tensor.Tensor) *tensor.Tensor {
	if err := x.Err(); err != nil {
		return x
	}
	out := o.Net.Forward(scene(x))
	if err := out.Err(); err != nil {
		return out
	}
	n := out.Shape()[0]
	return out.Argmax(1).Cast(tensor.Float32).Reshape(n, schema.SceneSize*schema.SceneSize)
}

// outliner learns to outline things in photos with a U-Net, from masks,
// on cross-entropy and Dice together.
var outliner = &Learner{
	Boxes: func(ctx context.Context, b Boxed, epochs int, progress func(int, int)) (Learned, error) {
		k := len(b.Labels)
		if k < 1 {
			return Learned{}, cellsError("no colour of the masks says what it is")
		}
		n := b.Photos()
		if len(b.Masks) != n*schema.SceneSize*schema.SceneSize {
			return Learned{}, cellsError("the photos have no masks to learn from; add a masks folder with one for each photo")
		}
		train := n - b.Held
		if train < 1 {
			return Learned{}, cellsError("no photos to learn from")
		}
		shape := OutlineShape{Classes: k, Base: outlineBase, Depth: outlineDepth}
		o := newOutliner(shape)
		opt := optim.Adam(nn.Parameters(o.Net), optim.LR(2e-3), optim.ClipNorm(10))
		r := rand.New(rand.NewPCG(17, uint64(n)))
		order := make([]int, train)
		for i := range order {
			order[i] = i
		}
		perEpoch := (train + outlineBatch - 1) / outlineBatch
		total := max(epochs, 1) * perEpoch
		done := 0
		for range max(epochs, 1) {
			r.Shuffle(train, func(i, j int) { order[i], order[j] = order[j], order[i] })
			for lo := 0; lo < train; lo += outlineBatch {
				if err := ctx.Err(); err != nil {
					return Learned{}, err
				}
				x, m := b.masked(order[lo:min(lo+outlineBatch, train)], r)
				logits := o.Net.Forward(scene(x))
				l := loss.CrossEntropy(logits, m).Add(loss.Dice(logits, m))
				if err := l.Backward(ctx); err != nil {
					return Learned{}, err
				}
				if err := opt.Step(ctx); err != nil {
					return Learned{}, err
				}
				opt.ZeroGrad()
				done++
				if progress != nil {
					progress(done, total)
				}
			}
		}
		nn.Eval(o.Net)
		var acc float64
		if b.Held > 0 {
			var pred, truth []int32
			for lo := train; lo < n; lo += outlineBatch {
				idx := make([]int, 0, outlineBatch)
				for i := lo; i < min(lo+outlineBatch, n); i++ {
					idx = append(idx, i)
				}
				x, m := b.masked(idx, nil)
				got, err := o.Forward(x).Data[float32](ctx)
				if err != nil {
					return Learned{}, err
				}
				want, err := m.Data[int32](ctx)
				if err != nil {
					return Learned{}, err
				}
				for _, v := range got {
					pred = append(pred, int32(v))
				}
				truth = append(truth, want...)
			}
			acc = ThingsIoU(pred, truth, k+1)
		}
		s, err := shapeJSON(shape)
		return Learned{Module: o, Shape: s, Labels: b.Labels, Accuracy: acc}, err
	},
	Build: func(shape string) (nn.Module, error) {
		var s OutlineShape
		if err := json.Unmarshal([]byte(shape), &s); err != nil {
			return nil, fmt.Errorf("an outliner's shape: %w", err)
		}
		if s.Classes < 1 || s.Base < 1 || s.Depth < 1 || schema.SceneSize%(1<<s.Depth) != 0 {
			return nil, fmt.Errorf("an outliner's shape %+v doesn't fit", s)
		}
		return newOutliner(s), nil
	},
}

// ThingsIoU is the intersection over union of each kind of thing's
// predicted and true pixels, averaged over the kinds present in either,
// leaving out class 0, nothing, which would make any model look good on
// photos that are mostly background. It is 1 when no photo has anything
// and the model finds nothing.
func ThingsIoU(pred, truth []int32, classes int) float64 {
	inter, union := make([]float64, classes), make([]float64, classes)
	for i, p := range pred {
		t := truth[i]
		if p == t {
			inter[p]++
			union[p]++
			continue
		}
		if p >= 0 && int(p) < classes {
			union[p]++
		}
		if t >= 0 && int(t) < classes {
			union[t]++
		}
	}
	var sum float64
	n := 0
	for c := 1; c < classes; c++ {
		if union[c] > 0 {
			sum += inter[c] / union[c]
			n++
		}
	}
	if n == 0 {
		return 1
	}
	return sum / float64(n)
}

// masked returns photos idx as [len(idx), 3, SceneSize, SceneSize] from 0
// to 1, and their masks as [len(idx), SceneSize, SceneSize] classes. With
// r, each photo and its mask are flipped left to right at random.
func (b Boxed) masked(idx []int, r *rand.Rand) (*tensor.Tensor, *tensor.Tensor) {
	const side, plane = schema.SceneSize, schema.SceneSize * schema.SceneSize
	x := make([]float32, 0, len(idx)*schema.ScenePixels)
	m := make([]int32, 0, len(idx)*plane)
	for _, i := range idx {
		px := b.Pixels[i*schema.ScenePixels : (i+1)*schema.ScenePixels]
		mask := b.Masks[i*plane : (i+1)*plane]
		flip := r != nil && r.IntN(2) == 1
		for c := range 3 {
			for y := range side {
				row := px[c*plane+y*side : c*plane+(y+1)*side]
				for xx := range side {
					if flip {
						xx = side - 1 - xx
					}
					x = append(x, float32(row[xx])/255)
				}
			}
		}
		for y := range side {
			for xx := range side {
				if flip {
					xx = side - 1 - xx
				}
				m = append(m, int32(mask[y*side+xx]))
			}
		}
	}
	return tensor.FromSlice(x, len(idx), 3, side, side), tensor.FromSlice(m, len(idx), side, side)
}

// Outlined is what an outliner's answer for one photo says: how much of
// the photo each label covers, in the labels' order, from 0 to 1.
func Outlined(out []float32, labels []string) []float64 {
	shares := make([]float64, len(labels))
	if len(out) == 0 {
		return shares
	}
	for _, v := range out {
		if c := int(v) - 1; c >= 0 && c < len(labels) {
			shares[c]++
		}
	}
	for i := range shares {
		shares[i] /= float64(len(out))
	}
	return shares
}
