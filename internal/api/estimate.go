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

package api

import (
	"cmp"
	"context"
	"math"
	"regexp"
	goruntime "runtime"
	"slices"
	"strconv"
	"strings"
	"time"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/gpucloud"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// Guessing how long a run takes. Each finished run gives a pace: the
// time it trained for, per example and pass. A new run's guess in a place
// is the middle pace of the latest runs of the same model type there,
// times its examples and passes. A place with no run of that type is
// guessed from a place that has one, scaled by how the two compare on the
// model types both have run (marked rough); with nothing to compare, it
// has no guess.

const (
	// paceRuns is how many of the latest runs a pace is taken from.
	paceRuns = 10
	// cloudStart is about how long a rented GPU takes to start and join,
	// which is paid for too.
	cloudStart = 4 * time.Minute
)

// pace is one finished run's speed.
type pace struct {
	place, arch string
	millis      float64 // per example and pass
	epochs      int
}

// paces are the speeds of jobs' finished runs, latest first. rows has
// each dataset's examples, by id.
func paces(jobs []store.Job, rows map[string]int64) []pace {
	slices.SortStableFunc(jobs, func(a, b store.Job) int { return b.Ended.Compare(a.Ended) })
	var out []pace
	for _, j := range jobs {
		if j.Status != store.JobSucceeded || j.StudyOf != "" {
			continue
		}
		n := j.TrainedRows
		if n <= 0 {
			n = rows[j.DatasetID]
		}
		epochs := len(j.History)
		var ms int64
		for _, e := range j.History {
			ms += e.Millis
		}
		if ms <= 0 && !j.Started.IsZero() && j.Ended.After(j.Started) {
			ms = j.Ended.Sub(j.Started).Milliseconds()
		}
		if n <= 0 || epochs == 0 || ms <= 0 {
			continue
		}
		out = append(out, pace{place: j.Worker, arch: j.Architecture, millis: float64(ms) / float64(n) / float64(epochs), epochs: epochs})
	}
	return out
}

func median(xs []float64) float64 {
	if len(xs) == 0 {
		return 0
	}
	xs = slices.Clone(xs)
	slices.Sort(xs)
	if len(xs)%2 == 1 {
		return xs[len(xs)/2]
	}
	return (xs[len(xs)/2-1] + xs[len(xs)/2]) / 2
}

// paceTable is the middle pace of each model type in each place, from its
// latest runs.
type paceTable map[string]map[string][]float64 // place, then arch

func tableOf(ps []pace) paceTable {
	t := paceTable{}
	for _, p := range ps {
		if t[p.place] == nil {
			t[p.place] = map[string][]float64{}
		}
		if len(t[p.place][p.arch]) < paceRuns {
			t[p.place][p.arch] = append(t[p.place][p.arch], p.millis)
		}
	}
	return t
}

// guess is a pace for model type a in place, from how many runs, and
// whether it was scaled from another place.
func (t paceTable) guess(place, a string) (millis float64, runs int, rough bool, ok bool) {
	if xs := t[place][a]; len(xs) > 0 {
		return median(xs), len(xs), false, true
	}
	// The place with most runs of this type, scaled by how this place
	// compares with it on other types.
	best, found := "", false
	for q, archs := range t {
		if q != place && !groupPlace(q) && len(archs[a]) > 0 && (!found || len(archs[a]) > len(t[best][a]) || len(archs[a]) == len(t[best][a]) && q < best) {
			best, found = q, true
		}
	}
	if !found {
		return 0, 0, false, false
	}
	var ratios []float64
	for other, xs := range t[place] {
		if ys := t[best][other]; other != a && len(ys) > 0 {
			ratios = append(ratios, median(xs)/median(ys))
		}
	}
	if len(ratios) == 0 {
		return 0, 0, false, false
	}
	return median(t[best][a]) * median(ratios), len(t[best][a]), true, true
}

// hourly reads about what an hour costs from a GPU's label, such as
// "L4, 24 GB · about $0.80/h".
var hourly = regexp.MustCompile(`\$([0-9]+(?:\.[0-9]+)?)\s*/\s*h`)

// gpuPrice is about what an hour of the provider's machine gpu costs in
// US dollars, and its label; 0 when the price isn't known.
func gpuPrice(provider, gpu string) (float64, string) {
	p, ok := gpucloud.ProviderByID(provider)
	if !ok {
		return 0, gpu
	}
	for _, g := range p.GPUs {
		if g.ID != gpu {
			continue
		}
		if m := hourly.FindStringSubmatch(g.Label); m != nil {
			v, _ := strconv.ParseFloat(m[1], 64)
			return v, g.Label
		}
		return 0, g.Label
	}
	return 0, gpu
}

func (s *Service) EstimateJob(ctx context.Context, req *connect.Request[mimirv1.EstimateJobRequest]) (*connect.Response[mimirv1.EstimateJobResponse], error) {
	msg := req.Msg
	p, _ := auth.From(ctx)
	ds, err := s.store.ListDatasets(ctx, p.Team())
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	rows := map[string]int64{}
	for _, d := range ds {
		rows[d.ID] = d.Rows
	}
	d, err := s.getDataset(ctx, msg.GetDatasetId())
	if err != nil {
		return nil, err
	}
	n := d.Rows
	res := &mimirv1.EstimateJobResponse{Rows: n}
	jobs, err := s.store.ListJobs(ctx, p.Team())
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	ps := paces(jobs, rows)
	t := tableOf(ps)
	epochs := int(msg.GetEpochs())
	if epochs <= 0 {
		var es []float64
		for _, p := range ps {
			if p.arch == msg.GetArchitecture() {
				es = append(es, float64(p.epochs))
			}
		}
		epochs = max(1, int(math.Round(median(es))))
	}

	// Where the run could train: this server, each worker, the rented GPU.
	type place struct{ key, where, name string }
	places := []place{{"", "here", ""}}
	var cloud gpucloud.Config
	if s.GPU != nil {
		cloud = s.GPU.Config()
	}
	cloudName := ""
	if cloud.Enabled && cloud.WorkerID != "" {
		if w, err := s.store.GetWorker(ctx, cloud.WorkerID); err == nil {
			cloudName = w.Name
		}
	}
	ws, err := s.store.ListWorkers(ctx)
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	rented := rentedWorkers(cloud)
	names := map[string]string{}
	for _, w := range ws {
		names[w.ID] = w.Name
		switch {
		case w.Name == "" || w.Name == cloudName:
		case w.Tasks == "serve":
			// It only answers, so a run never goes to it.
		case slices.Contains(rented, w.ID):
			// The rented machines past the first are guessed as one GPU.
		default:
			places = append(places, place{w.Name, "worker", w.Name})
		}
	}
	price, label := 0.0, ""
	if cloudName != "" {
		price, label = gpuPrice(cloud.Provider, cloud.GPU)
		places = append(places, place{cloudName, "cloud", label})
	}
	a, known := arch.Lookup(msg.GetArchitecture())
	machines := s.machines(names)
	width := len(d.Features)
	for _, pl := range places {
		m := machines[pl.key]
		ms, runs, rough, ok := t.guess(pl.key, msg.GetArchitecture())
		byHardware := false
		if !ok {
			if ms, runs, ok = t.byHardware(machines, m, msg.GetArchitecture()); !ok {
				continue
			}
			rough, byHardware = true, true
		}
		rowsHere := n
		var keep int64
		if known && d.Kind == store.DatasetTable && m.memory > 0 && n > 0 {
			have := int64(float64(m.memory) * training.BudgetShare)
			if training.NeedMemory(a, int(n), width) > have {
				keep = int64(max(min(training.RowsFor(a, width, have), int(n)), training.MinRows))
				rowsHere = keep
			}
		}
		secs := ms * float64(rowsHere) * float64(epochs) / 1000
		e := &mimirv1.JobEstimate{Where: pl.where, Name: pl.name, Seconds: int64(math.Ceil(secs)), Runs: int32(runs), Rough: rough,
			Cpus: int32(m.cpus), MemoryBytes: int64(float64(m.memory) * training.BudgetShare), Chip: m.chip, Keep: keep, ByHardware: byHardware}
		if pl.where == "cloud" && price > 0 {
			e.CostUsd = math.Round((secs+cloudStart.Seconds())/3600*price*100) / 100
		}
		res.Estimates = append(res.Estimates, e)
	}
	slices.SortStableFunc(res.Estimates, func(a, b *mimirv1.JobEstimate) int { return cmp.Compare(a.Seconds, b.Seconds) })
	if known && training.Splittable(a) {
		var able []string
		if s.Pool != nil {
			for _, id := range s.Pool.GroupWorkers(a.Name) {
				if !slices.Contains(rented, id) && names[id] != "" {
					able = append(able, names[id])
				}
			}
		}
		res.Splits = splitGuesses(t, a, float64(n)*float64(epochs), able, cloudName, price)
	}
	res.Memory = s.memoryPlan(d, msg.GetArchitecture())
	return connect.NewResponse(res), nil
}

// memoryPlan says whether a run of architecture name on table d fits the
// memory a run here may use, how many rows it would learn from if not,
// and which of the table's other model types would learn from them all.
// nil for a dataset that isn't a table, or an unknown type.
func (s *Service) memoryPlan(d store.Dataset, name string) *mimirv1.MemoryPlan {
	a, ok := arch.Lookup(name)
	if !ok || d.Kind != store.DatasetTable || d.Rows <= 0 {
		return nil
	}
	have := int64(float64(s.trainingMemory()) * training.BudgetShare)
	rows, width := int(d.Rows), len(d.Features)
	p := &mimirv1.MemoryPlan{Need: training.NeedMemory(a, rows, width), Have: have}
	if have <= 0 || p.Need <= have {
		return p
	}
	p.Keep = int64(max(min(training.RowsFor(a, width, have), rows), training.MinRows))
	type option struct {
		name string
		need int64
	}
	var fit []option
	for _, other := range training.Architectures(d) {
		o, ok := arch.Lookup(other)
		if !ok || other == name || o.Answers() != a.Answers() {
			continue
		}
		if need := training.NeedMemory(o, rows, width); need <= have {
			fit = append(fit, option{other, need})
		}
	}
	slices.SortStableFunc(fit, func(x, y option) int { return cmp.Compare(x.need, y.need) })
	p.SplitWorkers = int32(splitToFit(a, rows, width, have))
	for _, o := range fit[:min(len(fit), 3)] {
		p.FitAll = append(p.FitAll, o.name)
	}
	return p
}

// splitGuesses guesses how long a run of a takes split between 2 to
// MaxGroupWorkers workers, and as many rented GPU machines, against one
// of them. work is the run's examples times its passes; able names the
// connected workers that can take it in a group; cloud names the rented
// GPU's worker ("" for none) and price is what its hour costs.
//
// A group waits for its slowest member, so k workers are guessed at the
// pace of the slowest of the k fastest that have run this type, and
// sped up by training.SplitSpeedup. With fewer than k of them, the rest
// are taken to be like the slowest one (rough). With none, the run is
// guessed from the fastest place that has run this type, as if each
// worker were like it (rough).
func splitGuesses(t paceTable, a arch.Architecture, work float64, able []string, cloud string, price float64) []*mimirv1.SplitEstimate {
	var out []*mimirv1.SplitEstimate
	var known []float64
	for _, name := range able {
		if ms, _, _, ok := t.guess(name, a.Name); ok {
			known = append(known, ms)
		}
	}
	fallback := len(known) == 0
	if fallback {
		best := 0.0
		for place, archs := range t {
			if xs := archs[a.Name]; len(xs) > 0 && place != cloud && !groupPlace(place) && (best == 0 || median(xs) < best) {
				best = median(xs)
			}
		}
		if best > 0 {
			known = []float64{best}
		}
	}
	slices.Sort(known)
	share, measured := t.splitShare(a)
	if len(known) > 0 {
		alone := known[0] * work / 1000
		for k := 2; k <= MaxGroupWorkers; k++ {
			slowest := known[min(k, len(known))-1]
			secs := slowest * work / 1000 / training.SpeedupAt(share, k)
			out = append(out, &mimirv1.SplitEstimate{
				Where: "worker", Workers: int32(k),
				Seconds: int64(math.Ceil(secs)), AloneSeconds: int64(math.Ceil(alone)),
				Connected: int32(len(able)), Rough: fallback || k > len(known), Measured: measured,
			})
		}
	}
	if cloud == "" {
		return out
	}
	ms, _, rough, ok := t.guess(cloud, a.Name)
	if !ok {
		return out
	}
	alone := ms * work / 1000
	cost := func(k int, secs float64) float64 {
		if price <= 0 {
			return 0
		}
		return math.Round(float64(k)*(secs+cloudStart.Seconds())/3600*price*100) / 100
	}
	for k := 2; k <= gpucloud.MaxMachines; k++ {
		secs := alone / training.SpeedupAt(share, k)
		out = append(out, &mimirv1.SplitEstimate{
			Where: "cloud", Workers: int32(k), Measured: measured,
			Seconds: int64(math.Ceil(secs)), AloneSeconds: int64(math.Ceil(alone)),
			CostUsd: cost(k, secs), AloneCostUsd: cost(1, alone), Rough: rough,
		})
	}
	return out
}

// groupPlace reports whether place is a run's split between several
// workers, which paces names by its workers' names joined.
func groupPlace(place string) bool { return strings.Contains(place, ", ") }

// splitShare is the share of a run of a's work that divided between the
// workers in this team's earlier split runs of a, and whether there were
// any to measure it from; else training.SplitShare's figure. A split
// run is measured against the slowest of its workers running a alone,
// as the split waits for its slowest member.
func (t paceTable) splitShare(a arch.Architecture) (float64, bool) {
	var shares []float64
	for place, archs := range t {
		xs := archs[a.Name]
		if !groupPlace(place) || len(xs) == 0 {
			continue
		}
		names := strings.Split(place, ", ")
		slowest := 0.0
		for _, n := range names {
			ys := t[n][a.Name]
			if len(ys) == 0 {
				slowest = 0
				break
			}
			slowest = max(slowest, median(ys))
		}
		if slowest > 0 {
			shares = append(shares, training.ShareFrom(slowest/median(xs), len(names)))
		}
	}
	if len(shares) == 0 {
		return training.SplitShare(a), false
	}
	return median(shares), true
}

// machine is what a place to train reported about itself.
type machine struct {
	cpus   int
	memory int64  // what a run there may use, in bytes
	chip   string // "amd64", "arm64"
}

// machines are this server's and each connected worker's, by the names
// paces use: "" for this server, a worker's name for it. names maps
// worker ids to names.
func (s *Service) machines(names map[string]string) map[string]machine {
	out := map[string]machine{"": {cpus: goruntime.NumCPU(), memory: s.trainingMemory(), chip: goruntime.GOARCH}}
	if s.Pool == nil {
		return out
	}
	for _, st := range s.Pool.Statuses() {
		name := names[st.Worker.ID]
		if name == "" || st.Hello == nil {
			continue
		}
		m := machine{cpus: int(st.Hello.Cpus), memory: st.Hello.MemoryBytes, chip: chipOf(st.Hello.Device)}
		if st.Stats != nil && st.Stats.MemoryBudgetBytes > 0 {
			m.memory = st.Stats.MemoryBudgetBytes
		}
		out[name] = m
	}
	return out
}

// chipOf is the processor family in a worker's device, such as "arm64"
// in "linux/arm64, cuda:0".
func chipOf(device string) string {
	_, after, ok := strings.Cut(device, "/")
	if !ok {
		return ""
	}
	chip, _, _ := strings.Cut(after, ",")
	return strings.TrimSpace(chip)
}

// The time a run takes is scaled by cores to this power: a run on 4
// cores took 34 s where one on 2 took 48 s (number-boost, 300,000 rows),
// as reading the table and some steps use one core.
const coreScaling = 0.5

// armSlower is about how much slower a run is on an arm64 core than on
// an amd64 one of the same count: the trees' histograms have fast amd64
// code and a plain fallback elsewhere.
const armSlower = 1.6

// byHardware guesses model type a's pace on machine m, where it hasn't
// run, from the machine with the most runs of a, scaled by their cores
// and chips. ok is false with no machine of known cores to scale from,
// or none known for m.
func (t paceTable) byHardware(machines map[string]machine, m machine, a string) (millis float64, runs int, ok bool) {
	if m.cpus <= 0 {
		return 0, 0, false
	}
	var from machine
	for place, archs := range t {
		xs := archs[a]
		ref, known := machines[place]
		if len(xs) == 0 || !known || ref.cpus <= 0 || groupPlace(place) {
			continue
		}
		if len(xs) > runs {
			millis, runs, from, ok = median(xs), len(xs), ref, true
		}
	}
	if !ok {
		return 0, 0, false
	}
	millis *= math.Pow(float64(from.cpus)/float64(m.cpus), coreScaling)
	switch {
	case m.chip == "arm64" && from.chip != "arm64":
		millis *= armSlower
	case m.chip != "arm64" && from.chip == "arm64":
		millis /= armSlower
	}
	return millis, runs, true
}

// splitToFit is the fewest workers, 2 to MaxGroupWorkers, that learn
// from all rows of a table width wide when a run of a is split between
// them and each may use have bytes: each holds its share of the rows. 0
// when a can't be split or that many would not be enough.
func splitToFit(a arch.Architecture, rows, width int, have int64) int {
	if !training.Splittable(a) || rows <= 0 {
		return 0
	}
	for k := 2; k <= MaxGroupWorkers; k++ {
		if training.NeedMemory(a, (rows+k-1)/k, width) <= have {
			return k
		}
	}
	return 0
}
