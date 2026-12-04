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
	"context"
	"errors"
	"fmt"
	"slices"
	"sync"
	"sync/atomic"
	"time"

	"github.com/gsoultan/mimir-server/internal/safe"
	"github.com/gsoultan/mimir/io/mim"
	"github.com/gsoultan/mimir/tensor"
)

// A language model writes several answers at once, each in a slot of
// its key-value cache, and keeps what each slot read after its answer is
// done: the prompt cache. A new answer takes the free slot whose cache
// starts with the longest part of its prompt and reads only the rest, so
// the next turn of a chat reads only the new message instead of the
// whole conversation, and questions that share instructions or document
// passages read them once.
//
// A model converted with several slots (see convert.Slots) holds them all
// in one session and reads the next token of every answer being written
// in one run: continuous batching, which costs little more than reading
// one, so answers come several times faster in all when several people
// chat at once. A model converted before that has one slot per session,
// and the answers take turns on the processors.

// prefillChunk is the most prompt tokens a slot reads in one run, so that
// a long prompt read in a batched run holds up the answers being written
// alongside it only a little.
const prefillChunk = 256

// gatherWait is how long a batched run waits for the answers of the run
// before to ask for their next token, so they go together rather than
// one run each. An answer whose writer is slow, as one streaming to a
// slow client is, misses the run rather than holding it up.
const gatherWait = 5 * time.Millisecond

// errSlotLost is a slot whose cache a failed run left unreadable.
var errSlotLost = errors.New("runtime: the model's cache was reset after a failed run")

// sequences holds the slots of a language model and their caches.
type sequences struct {
	m       *mim.Model
	context int  // tokens each slot holds
	batched bool // the graph reads a slots input, and one session holds them all

	turns chan struct{} // a token per slot taken

	mu       sync.Mutex
	free     []bool
	cached   [][]int32 // the tokens each slot's cache holds, from position 0
	used     []uint64  // when each slot was last taken, for least recently used
	epoch    []uint64  // bumped when a slot's cache is lost
	clock    uint64
	sessions []*mim.Session // one per slot, or the one of a batched model

	// For a batched model: queued are the reads waiting for a run, taken
	// counts the slots taken, and wake tells the runner a read came.
	queued []*read
	taken  int
	wake   chan struct{}
	quit   chan struct{}
	done   chan struct{}

	// widest is the most reads one run took, for tests.
	widest atomic.Int64
}

// read is a slot's request to read ids at positions pos, pos+1, ...
type read struct {
	s    *sequence
	ids  []int32
	pos  int
	all  bool // want the logits of every token, not only the last
	out  [][]float32
	err  error
	done chan struct{}
}

func newSequences(m *mim.Model, context, slots int, batched bool) *sequences {
	q := &sequences{
		m: m, context: context, batched: batched,
		turns:  make(chan struct{}, slots),
		free:   slices.Repeat([]bool{true}, slots),
		cached: make([][]int32, slots),
		used:   make([]uint64, slots),
		epoch:  make([]uint64, slots),
	}
	if batched {
		q.sessions = []*mim.Session{m.NewSession()}
		q.wake = make(chan struct{}, 1)
		q.quit = make(chan struct{})
		q.done = make(chan struct{})
		go q.runner()
	} else {
		for range slots {
			q.sessions = append(q.sessions, m.NewSession())
		}
	}
	return q
}

// slots is how many answers the model writes at once.
func (q *sequences) slots() int { return len(q.free) }

// close stops the runner of a batched model.
func (q *sequences) close() {
	if q.batched {
		close(q.quit)
		<-q.done
	}
}

// sequence is a slot taken for one answer: the tokens its cache holds,
// which it reads more of and may go back on.
type sequence struct {
	q      *sequences
	slot   int
	epoch  uint64
	tokens []int32 // the tokens the cache holds, from position 0
}

// acquire waits for a free slot and takes the one whose cache starts
// with the longest part of prompt, short of its last token, which must
// be read for the logits that follow it. The sequence holds that part;
// the caller reads the rest.
func (q *sequences) acquire(ctx context.Context, prompt []int32) (*sequence, error) {
	select {
	case q.turns <- struct{}{}:
	case <-ctx.Done():
		return nil, ctx.Err()
	}
	q.mu.Lock()
	defer q.mu.Unlock()
	best, keep := -1, -1
	for i, f := range q.free {
		if !f {
			continue
		}
		n := min(common(q.cached[i], prompt), len(prompt)-1)
		if n > keep || (n == keep && q.used[i] < q.used[best]) {
			best, keep = i, n
		}
	}
	q.clock++
	q.free[best], q.used[best] = false, q.clock
	q.taken++
	return &sequence{q: q, slot: best, epoch: q.epoch[best], tokens: slices.Clone(q.cached[best][:keep])}, nil
}

// common is how many tokens a and b start with alike.
func common(a, b []int32) int {
	n := 0
	for n < len(a) && n < len(b) && a[n] == b[n] {
		n++
	}
	return n
}

// release gives the slot back, keeping what its cache holds for the
// next answer.
func (s *sequence) release() {
	q := s.q
	q.mu.Lock()
	if q.epoch[s.slot] == s.epoch {
		q.cached[s.slot] = s.tokens
	} else {
		q.cached[s.slot] = nil
	}
	q.free[s.slot] = true
	q.taken--
	q.mu.Unlock()
	q.nudge()
	<-q.turns
}

// cached is how many tokens the slot's cache holds.
func (s *sequence) cached() int { return len(s.tokens) }

// rewind forgets the cache past its first n tokens, as when a guess at
// the next tokens turned out wrong. The keys and values past n stay in
// the cache but no later read sees them: a token reads only the
// positions before its own.
func (s *sequence) rewind(n int) { s.tokens = s.tokens[:min(n, len(s.tokens))] }

// feed reads ids after the tokens the cache holds and returns the logits
// of the last, or of every one with all set. It reads a long prompt in
// chunks.
func (s *sequence) feed(ctx context.Context, ids []int32, all bool) ([][]float32, error) {
	var out [][]float32
	for len(ids) > 0 {
		n := min(len(ids), prefillChunk)
		got, err := s.read(ctx, ids[:n], all)
		if err != nil {
			return nil, err
		}
		if all {
			out = append(out, got...)
		} else {
			out = got
		}
		ids = ids[n:]
	}
	return out, nil
}

// read runs ids at the positions after the cache's tokens.
func (s *sequence) read(ctx context.Context, ids []int32, all bool) ([][]float32, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	q := s.q
	pos := len(s.tokens)
	if pos+len(ids) > q.context {
		return nil, fmt.Errorf("runtime: %d tokens don't fit a context of %d", pos+len(ids), q.context)
	}
	var out [][]float32
	var err error
	if q.batched {
		r := &read{s: s, ids: ids, pos: pos, all: all, done: make(chan struct{})}
		q.mu.Lock()
		if q.epoch[s.slot] != s.epoch {
			q.mu.Unlock()
			return nil, errSlotLost
		}
		q.queued = append(q.queued, r)
		q.mu.Unlock()
		q.nudge()
		select {
		case <-r.done:
		case <-ctx.Done():
			q.mu.Lock()
			if i := slices.Index(q.queued, r); i >= 0 {
				q.queued = slices.Delete(q.queued, i, i+1)
				q.mu.Unlock()
				return nil, ctx.Err()
			}
			q.mu.Unlock()
			<-r.done // already running; the cache is written either way
		}
		out, err = r.out, r.err
	} else {
		sess := q.sessions[s.slot]
		out, err = run(ctx, sess, []*read{{ids: ids, pos: pos}}, false)
		if err == nil && !all {
			out = out[len(out)-1:]
		}
		if err != nil {
			// The session may be left unreadable; start the slot afresh.
			sess.Reset()
			q.mu.Lock()
			q.epoch[s.slot]++
			q.mu.Unlock()
		}
	}
	if err != nil {
		return nil, err
	}
	s.tokens = append(s.tokens[:pos], ids...)
	return out, nil
}

// nudge wakes the runner of a batched model.
func (q *sequences) nudge() {
	if q.wake == nil {
		return
	}
	select {
	case q.wake <- struct{}{}:
	default:
	}
}

// runner runs the reads of a batched model's slots, all the waiting ones
// in each run.
func (q *sequences) runner() {
	defer close(q.done)
	ctx, cancel := context.WithCancel(context.Background())
	defer cancel()
	for {
		select {
		case <-q.quit:
			q.fail(errors.New("runtime: the model is closed"))
			return
		case <-q.wake:
		}
		// Give the answers of the last run a moment to ask again, so
		// they share this one.
		deadline := time.Now().Add(gatherWait)
		for {
			q.mu.Lock()
			n, taken := len(q.queued), q.taken
			q.mu.Unlock()
			if n == 0 || n >= taken || time.Now().After(deadline) {
				break
			}
			select {
			case <-q.wake:
			case <-time.After(time.Until(deadline)):
			case <-q.quit:
				q.fail(errors.New("runtime: the model is closed"))
				return
			}
		}
		q.mu.Lock()
		batch := q.queued
		q.queued = nil
		q.mu.Unlock()
		if len(batch) == 0 {
			continue
		}
		if n := int64(len(batch)); n > q.widest.Load() {
			q.widest.Store(n)
		}
		var outs [][]float32
		var err error
		if p := safe.Run(nil, "running a language model batch", func() { outs, err = run(ctx, q.sessions[0], batch, true) }); p != nil {
			err = p
		}
		if err != nil {
			// The cache may be left unreadable: every slot starts afresh.
			q.sessions[0].Reset()
			q.mu.Lock()
			for i := range q.epoch {
				q.epoch[i]++
				q.cached[i] = nil
			}
			q.mu.Unlock()
			for _, r := range batch {
				r.err = err
				close(r.done)
			}
			continue
		}
		at := 0
		for _, r := range batch {
			if r.all {
				r.out = outs[at : at+len(r.ids)]
			} else {
				r.out = outs[at+len(r.ids)-1 : at+len(r.ids)]
			}
			at += len(r.ids)
			close(r.done)
		}
		// There may be more queued already.
		q.nudge()
	}
}

// fail ends the queued reads with err.
func (q *sequences) fail(err error) {
	q.mu.Lock()
	batch := q.queued
	q.queued = nil
	q.mu.Unlock()
	for _, r := range batch {
		r.err = err
		close(r.done)
	}
}

// run reads the reads of rs in one run of sess, with their slots when
// slots is set, and returns the logits of each token read, in order.
func run(ctx context.Context, sess *mim.Session, rs []*read, slots bool) ([][]float32, error) {
	if err := ctx.Err(); err != nil {
		return nil, err
	}
	var ids []int32
	var pos, slot []int32
	for _, r := range rs {
		ids = append(ids, r.ids...)
		for i := range r.ids {
			pos = append(pos, int32(r.pos+i))
			if slots {
				slot = append(slot, int32(r.s.slot))
			}
		}
	}
	in := map[string]*tensor.Tensor{
		"tokens":    tensor.FromSlice(ids, 1, len(ids)),
		"positions": tensor.FromSlice(pos, 1, len(ids)),
	}
	if slots {
		in["slots"] = tensor.FromSlice(slot, 1, len(ids))
	}
	out, err := sess.Run(ctx, in)
	if err != nil {
		return nil, fmt.Errorf("runtime: run language model: %w", err)
	}
	all, err := out["logits"].Data[float32](ctx)
	if err != nil {
		return nil, fmt.Errorf("runtime: run language model: %w", err)
	}
	if len(all)%len(ids) != 0 {
		return nil, errors.New("runtime: run language model: logits don't fit the tokens")
	}
	v := len(all) / len(ids)
	rows := make([][]float32, len(ids))
	for i := range rows {
		rows[i] = all[i*v : (i+1)*v : (i+1)*v]
	}
	return rows, nil
}
