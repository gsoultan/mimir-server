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
	"encoding/binary"
	"errors"
	"fmt"
	"math"
	"slices"

	"github.com/gsoultan/mimir/io/mim"
	"github.com/gsoultan/mimir/nn"

	"github.com/gsoultan/mimir-server/internal/arch"
)

// GroupRows is the fewest rows a table needs for a tree or straight-line
// model to be split between workers. Each worker learns from its share
// of the rows and their models become one; on a smaller table one worker
// is quick, and a share too small would learn less.
const GroupRows = 200_000

// Splits reports whether a run of architecture a on a table of rows rows
// can be split between workers: a network always can, a Learner when it
// can merge what each worker learns and the table is big enough.
func Splits(a arch.Architecture, rows int) bool {
	return Splittable(a) && rows >= SplitFrom(a)
}

// Splittable reports whether a run of architecture a can be split between
// workers at all, whatever the table's size: a network trains on all of
// them together, a Learner when it can merge what each one learns.
func Splittable(a arch.Architecture) bool {
	return a.Learner == nil || a.Learner.Merge != nil
}

// SplitFrom is the fewest rows a table needs before splitting a run of a
// helps, and a run is split without being asked to (see Splits); 0 for a
// network, which any table suits.
func SplitFrom(a arch.Architecture) int {
	switch {
	case a.Learner == nil:
		return 0
	case a.Learner.SplitRows > 0:
		return a.Learner.SplitRows
	}
	return GroupRows
}

// SplitShare is about the part of a run of a's work that divides between
// the workers it is split across; the rest, such as reading the table,
// keeping the workers in step and joining what they learned, each worker
// does whole. 0 for a type that can't be split.
//
// The shares come from measurements: boosted trees grown from shared
// sums on 1,000,000 rows took 3.4 times less work per worker on 4
// workers than on one, which is a share of 0.94. A learner that merges
// separate models hardly talks while it learns; a network averages what
// its workers learned every few steps over the network, so less of its
// work divides.
func SplitShare(a arch.Architecture) float64 {
	switch {
	case !Splittable(a):
		return 0
	case a.Learner == nil:
		return 0.9
	case a.Learner.Shares:
		return 0.94
	}
	return 0.97
}

// SplitSpeedup is about how many times faster a run of a is on k workers
// than on one of them, by Amdahl's law with SplitShare: 1 for k <= 1 or
// a type that can't be split.
func SplitSpeedup(a arch.Architecture, k int) float64 {
	return SpeedupAt(SplitShare(a), k)
}

// SpeedupAt is how many times faster work is on k workers than on one
// when the share p of it divides between them (Amdahl's law): 1 for
// k <= 1 or p <= 0.
func SpeedupAt(p float64, k int) float64 {
	if k <= 1 || p <= 0 {
		return 1
	}
	return 1 / ((1 - p) + p/float64(k))
}

// ShareFrom is the share of the work that divided between k workers, as
// SpeedupAt takes it, when they ran it speedup times faster than one of
// them alone; 0 when they were no faster.
func ShareFrom(speedup float64, k int) float64 {
	if k <= 1 || speedup <= 1 {
		return 0
	}
	return min(1, (1-1/speedup)/(1-1/float64(k)))
}

// learnsInParts reports whether this member of t's group learns from its
// share of the rows: its own model, merged with the others', or, when
// the learner shares (learnsShared), one model grown with them.
func (t Task) learnsInParts() bool {
	return t.grouped() && t.Arch.Learner != nil && (t.Arch.Learner.Merge != nil || t.Arch.Learner.Shares)
}

// learnsShared reports whether t's group grows one model together, each
// member from the sums of its share of the rows (arch.Learner.Shares).
func (t Task) learnsShared() bool {
	return t.learnsInParts() && t.Arch.Learner.Shares
}

// treeGroup lets boosted trees share their sums (tree.Group) through a
// training Group, which averages: a member's sum is the mean times the
// group's size. The numbers travel as float32, a chunk at a time; every
// member gets the same sums back, so they all grow the same trees.
type treeGroup struct {
	g   Group
	buf []float32 // reused for every sum
}

// groupError is a group's failure to share sums: the group's, not the
// table's.
type groupError struct{ err error }

func (e groupError) Error() string { return e.err.Error() }
func (e groupError) Unwrap() error { return e.err }

func (tg *treeGroup) Rank() int { return tg.g.Rank() }
func (tg *treeGroup) Size() int { return tg.g.Size() }

func (tg *treeGroup) Sum(ctx context.Context, v []float64) error {
	size := float64(tg.g.Size())
	buf := slices.Grow(tg.buf[:0], min(len(v), gatherChunk))
	tg.buf = buf
	for at := 0; at < len(v); at += gatherChunk {
		part := v[at:min(at+gatherChunk, len(v))]
		buf = buf[:len(part)]
		for i, x := range part {
			buf[i] = float32(x)
		}
		mean, err := tg.g.Mean(ctx, buf, 1)
		if err != nil {
			return groupError{err}
		}
		if len(mean) != len(part) {
			return fmt.Errorf("training: the group sent back %d sums for %d", len(mean), len(part))
		}
		for i, m := range mean {
			part[i] = float64(m) * size
		}
	}
	return nil
}

// partOf returns rank's share of s, of size members: every size-th of
// its examples from rank. The examples are already shuffled, so each
// share is a random one, with about its share of every answer. A Set
// that isn't examples is shared out by batches.
func partOf(s Set, rank, size int) Set {
	e, ok := s.(*examples)
	if !ok {
		return shardOf(s, rank, size)
	}
	p := &examples{shape: e.shape, input: e.input, cls: e.cls, num: e.num, batch: e.batch, seed: e.seed}
	real := len(e.rows) - e.made
	for i := rank; i < len(e.rows); i += size {
		p.rows = append(p.rows, e.rows[i])
		if i >= real {
			p.made++
		}
	}
	p.epoch.Store(e.epoch.Load())
	return p
}

// mergeParts shares this member's model with the rest of its group and
// returns, to member 0, the model of all of theirs, each weighed by the
// rows it learned from. Every other member gets nil: its part is done.
func mergeParts(ctx context.Context, t Task, mod nn.Module, shape string, rows int) (nn.Module, string, error) {
	var buf bytes.Buffer
	buf.Write(binary.LittleEndian.AppendUint64(nil, uint64(rows)))
	buf.Write(binary.LittleEndian.AppendUint32(nil, uint32(len(shape))))
	buf.WriteString(shape)
	if err := mim.Save(ctx, &buf, mod, nil); err != nil {
		return nil, "", fmt.Errorf("couldn't save this worker's part of the model: %w", err)
	}
	blobs, err := gather(ctx, t.Group, buf.Bytes())
	if err != nil {
		return nil, "", err
	}
	if t.Group.Rank() != 0 {
		return nil, "", nil
	}
	mods := make([]nn.Module, len(blobs))
	weights := make([]float64, len(blobs))
	for i, b := range blobs {
		if len(b) < 12 {
			return nil, "", fmt.Errorf("training: worker %d sent %d bytes for its part of the model", i, len(b))
		}
		weights[i] = float64(binary.LittleEndian.Uint64(b))
		n := int(binary.LittleEndian.Uint32(b[8:]))
		if 12+n > len(b) {
			return nil, "", fmt.Errorf("training: worker %d sent a part with a shape of %d bytes in %d", i, n, len(b))
		}
		m, err := t.Arch.Learner.Build(string(b[12 : 12+n]))
		if err != nil {
			return nil, "", err
		}
		if err := load(b[12+n:], m); err != nil {
			return nil, "", fmt.Errorf("couldn't read worker %d's part of the model: %w", i, err)
		}
		mods[i] = m
	}
	return t.Arch.Learner.Merge(mods, weights)
}

// gatherChunk is the most numbers each member puts up in one round of
// gather: two bytes a number, so 2 MB of its blob.
const gatherChunk = 1 << 20

// gather shares every member's blob with the whole group and returns
// them all, by rank. A Group only averages numbers, so each member puts
// its blob, two bytes to a number, in its own place among zeros: the
// mean there is its number over the group's size, which the others
// scale back. The lengths go first, then as many rounds as the longest
// blob takes.
func gather(ctx context.Context, g Group, blob []byte) ([][]byte, error) {
	size, rank := g.Size(), g.Rank()
	if size < 1 || rank < 0 || rank >= size {
		return nil, fmt.Errorf("training: member %d of a group of %d", rank, size)
	}
	back := func(v float32) uint64 { return uint64(math.Round(float64(v) * float64(size))) }
	const words = 3 // 16 bits each
	lens := make([]float32, words*size)
	for i := range words {
		lens[words*rank+i] = float32(uint64(len(blob)) >> (16 * i) & 0xffff)
	}
	mean, err := g.Mean(ctx, lens, 1)
	if err != nil {
		return nil, err
	}
	if len(mean) != len(lens) {
		return nil, errors.New("training: the group sent back the wrong number of lengths")
	}
	sizes, most := make([]int, size), 0
	out := make([][]byte, size)
	for m := range size {
		var n uint64
		for i := range words {
			n |= back(mean[words*m+i]) << (16 * i)
		}
		sizes[m], most = int(n), max(most, int(n))
		out[m] = make([]byte, 0, n)
	}
	chunk := min(gatherChunk, (most+1)/2)
	for at := 0; at < most; at += 2 * chunk {
		vals := make([]float32, size*chunk)
		mine := vals[rank*chunk : (rank+1)*chunk]
		for i := range mine {
			p := at + 2*i
			if p >= len(blob) {
				break
			}
			v := uint16(blob[p])
			if p+1 < len(blob) {
				v |= uint16(blob[p+1]) << 8
			}
			mine[i] = float32(v)
		}
		mean, err := g.Mean(ctx, vals, 1)
		if err != nil {
			return nil, err
		}
		if len(mean) != len(vals) {
			return nil, errors.New("training: the group sent back the wrong number of bytes")
		}
		for m := range size {
			for i := range chunk {
				p := at + 2*i
				if p >= sizes[m] {
					break
				}
				v := back(mean[m*chunk+i])
				out[m] = append(out[m], byte(v))
				if p+1 < sizes[m] {
					out[m] = append(out[m], byte(v>>8))
				}
			}
		}
	}
	return out, nil
}
