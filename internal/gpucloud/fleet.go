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

package gpucloud

import (
	"context"
	"errors"
	"log/slog"
	"sync"
	"time"
)

// Fleet rents up to Config.Machines GPUs at once, each a Launcher whose
// machine joins as a worker of its own, so a run split between several
// workers can start one for each. Machine 0 is the one a console with a
// single rented GPU always had; the others are started only when a
// waiting run wants more workers than are there (Wanted).
type Fleet struct {
	Clouds map[string]Cloud
	Log    *slog.Logger
	// Wanted reports whether a waiting run wants machine slot, which
	// joins as workerID: one placed on it, or one that wants more
	// workers than slot are there without it. Online reports whether a
	// worker has a link open.
	Wanted func(ctx context.Context, slot int, workerID string) (bool, error)
	Online func(workerID string) bool
	// ServesProgram, ConnectTimeout and Now are each Launcher's.
	ServesProgram  bool
	ConnectTimeout time.Duration
	Now            func() time.Time

	mu      sync.Mutex
	cfg     Config
	ls      []*Launcher
	running []bool // the launchers Run has started
	wake    chan struct{}
}

// NewFleet returns a Fleet over clouds, by provider.
func NewFleet(clouds map[string]Cloud, log *slog.Logger) *Fleet {
	return &Fleet{Clouds: clouds, Log: log, wake: make(chan struct{}, 1), cfg: Config{}.WithDefaults()}
}

// launcher returns machine i's Launcher, making it on first use.
func (f *Fleet) launcherLocked(i int) *Launcher {
	for len(f.ls) <= i {
		slot := len(f.ls)
		l := NewLauncher(f.Clouds, f.Log)
		l.Wanted = func(ctx context.Context, workerID string) (bool, error) { return f.Wanted(ctx, slot, workerID) }
		l.Online = f.Online
		l.ServesProgram, l.ConnectTimeout = f.ServesProgram, f.ConnectTimeout
		if f.Now != nil {
			l.Now = f.Now
		}
		f.ls = append(f.ls, l)
		f.running = append(f.running, false)
	}
	return f.ls[i]
}

// Configure sets the config of every machine. Machines past c.Machines
// are turned off, and stop on their next step.
func (f *Fleet) Configure(c Config) {
	c = c.WithDefaults()
	f.mu.Lock()
	f.cfg = c
	n := max(c.Machines, len(f.ls))
	ls := make([]*Launcher, n)
	for i := range n {
		ls[i] = f.launcherLocked(i)
	}
	f.mu.Unlock()
	for i, l := range ls {
		l.Configure(c.Slot(i))
	}
	f.Kick()
}

// Config returns the config.
func (f *Fleet) Config() Config {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.cfg
}

// launchers returns every machine's Launcher.
func (f *Fleet) launchers() []*Launcher {
	f.mu.Lock()
	defer f.mu.Unlock()
	return append([]*Launcher(nil), f.ls...)
}

// Status returns what the rented GPUs are doing, as one: the first
// machine's, unless another is further along (running, then starting)
// or failed, with how many machines run.
func (f *Fleet) Status() Status {
	ls := f.launchers()
	if len(ls) == 0 {
		return Status{State: StateOff}
	}
	rank := map[string]int{StateOff: 0, StateAsleep: 1, StateStarting: 2, StateRunning: 3, StateFailed: 4}
	out := ls[0].Status()
	for _, l := range ls {
		s := l.Status()
		if s.State == StateRunning || s.State == StateStarting {
			out.Machines++
		}
		if rank[s.State] > rank[out.State] {
			machines := out.Machines
			out = s
			out.Machines = machines
		}
	}
	return out
}

// Kick asks every machine to look now, such as when a run is queued.
func (f *Fleet) Kick() {
	for _, l := range f.launchers() {
		l.Kick()
	}
	select {
	case f.wake <- struct{}{}:
	default:
	}
}

// Run runs each machine's Launcher until ctx ends, starting the
// launchers of machines added later as they come.
func (f *Fleet) Run(ctx context.Context) {
	var wg sync.WaitGroup
	defer wg.Wait()
	for {
		f.mu.Lock()
		for i, l := range f.ls {
			if !f.running[i] {
				f.running[i] = true
				wg.Go(func() { l.Run(ctx) })
			}
		}
		f.mu.Unlock()
		select {
		case <-ctx.Done():
			return
		case <-f.wake:
		}
	}
}

// Step steps every machine once, in order, for tests.
func (f *Fleet) Step(ctx context.Context) {
	for _, l := range f.launchers() {
		l.Step(ctx)
	}
}

// Stop stops every machine that runs now.
func (f *Fleet) Stop(ctx context.Context) error {
	var errs []error
	for _, l := range f.launchers() {
		errs = append(errs, l.Stop(ctx))
	}
	return errors.Join(errs...)
}
