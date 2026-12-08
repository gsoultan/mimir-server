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
	"context"
	"fmt"
	"math"
	"math/rand/v2"
	"slices"
	"time"

	"github.com/gsoultan/mimir/data"
	"github.com/gsoultan/mimir/metrics"
	"github.com/gsoultan/mimir/nn"
	"github.com/gsoultan/mimir/tensor"
	"github.com/gsoultan/mimir/train"

	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
)

const (
	// maxConfusion is the most labels a report keeps a confusion table
	// for; maxClasses the most it scores one by one.
	maxConfusion = 30
	maxClasses   = 200
	// maxPoints is how many real answers and guesses a number model's
	// report keeps for its chart; maxReals how many real answers it keeps
	// to score always answering their average.
	maxPoints = 200
	maxReals  = 20_000
	// defaultK is how many suggestions a ranked model is scored on when
	// its architecture doesn't say.
	defaultK = 5
)

// Score scores a trained model on a set of examples in detail, for its
// kind of answer.
func Score(ctx context.Context, model nn.Module, set data.Dataset, a arch.Architecture, labels []string) (*store.Report, error) {
	sc, err := newScorer(a, labels)
	if err != nil {
		return nil, err
	}
	start := time.Now()
	if _, err := train.Evaluate(ctx, model, set, nil, func() metrics.Metric { return sc }); err != nil {
		return nil, err
	}
	r := sc.report()
	if r.Examples > 0 {
		r.MillisPerExample = float64(time.Since(start).Microseconds()) / 1000 / float64(r.Examples)
	}
	return r, nil
}

func newScorer(a arch.Architecture, labels []string) (*scorer, error) {
	sc := &scorer{kind: string(a.Answers()), labels: labels}
	switch a.Answers() {
	case arch.Number:
	case arch.Ranked:
		sc.k = a.Items
		if sc.k <= 0 {
			sc.k = defaultK
		}
		fallthrough
	case arch.Class:
		n := len(labels)
		sc.confusion = make([][]int64, n)
		for i := range sc.confusion {
			sc.confusion[i] = make([]int64, n)
		}
		sc.k = min(sc.k, n)
		sc.hits = make([]float64, sc.k)
		if n >= 2 && n <= maxConfusion {
			sc.real, sc.other = make([][]int64, n), make([][]int64, n)
			for i := range n {
				sc.real[i], sc.other[i] = make([]int64, store.CurveSteps), make([]int64, store.CurveSteps)
			}
		}
	default:
		return nil, fmt.Errorf("training: no report for %s models", a.Answers())
	}
	return sc, nil
}

// maxTaught is the most examples a model is scored on again among those it
// learned from: past it, the time isn't worth the number.
const maxTaught = 200_000

// ScoreTaught adds to report, made on examples kept aside, the headline
// scores on the examples in set, those the model learned from, so people
// can see whether it learned them by heart. It does nothing when nothing
// was kept aside or set is too big, and leaves report as it was when they
// can't be scored.
func ScoreTaught(ctx context.Context, report *store.Report, model nn.Module, set data.Dataset, a arch.Architecture, labels []string) {
	if report == nil || report.OnTraining || set == nil {
		return
	}
	if l, ok := set.(interface{ Len() int }); ok && l.Len() > maxTaught {
		return
	}
	r, err := Score(ctx, model, set, a, labels)
	if err != nil || r.Examples == 0 {
		return
	}
	report.Taught = &store.Taught{Examples: r.Examples, Accuracy: r.Accuracy, BalancedAccuracy: r.BalancedAccuracy, MAE: r.MAE, R2: r.R2}
}

// MethodOf is what an automatic search kept and tried, read from the
// shape of the model it made; nil for other models.
func MethodOf(shape string) *store.Method {
	p, ok := arch.AutoPickOf(shape)
	if !ok {
		return nil
	}
	m := &store.Method{Kind: p.Family, Trees: p.Trees, Metric: p.Metric}
	for _, part := range p.Parts {
		m.Parts = append(m.Parts, store.MethodPart{Kind: part.Family, Weight: part.Weight, Trees: part.Trees})
	}
	for _, t := range p.Tried {
		m.Trials = append(m.Trials, store.MethodTrial{Kind: t.Family, Settings: t.Settings, Score: t.Score, Plain: t.Plain, Millis: t.Millis, Failed: t.Failed})
	}
	return m
}

// Tally scores a model one answer at a time, as a benchmark asks it each
// of its examples.
type Tally struct {
	s     *scorer
	start time.Time
}

// NewTally starts scoring a model of architecture a that answers with
// labels.
func NewTally(a arch.Architecture, labels []string) (*Tally, error) {
	s, err := newScorer(a, labels)
	if err != nil {
		return nil, err
	}
	return &Tally{s: s, start: time.Now()}, nil
}

// Number adds a number model's guess at a real answer.
func (t *Tally) Number(ctx context.Context, guess, real float64) error {
	return t.s.Update(ctx, tensor.FromSlice([]float32{float32(guess)}, 1, 1), tensor.FromSlice([]float32{float32(real)}, 1, 1))
}

// Label adds a label model's scores, one per label, for an example whose
// real answer is label. A label the model never learned counts as wrong.
func (t *Tally) Label(ctx context.Context, scores []float32, label string) error {
	i := slices.Index(t.s.labels, label)
	if i < 0 {
		t.s.missed++
		return nil
	}
	return t.s.Update(ctx, tensor.FromSlice(slices.Clone(scores), 1, len(scores)), tensor.FromSlice([]int32{int32(i)}, 1))
}

// Report sums the answers up.
func (t *Tally) Report() *store.Report {
	r := t.s.report()
	if r.Examples > 0 {
		r.MillisPerExample = float64(time.Since(t.start).Microseconds()) / 1000 / float64(r.Examples)
	}
	return r
}

// scorer collects every prediction as train.Evaluate passes the batches
// by, then sums them up into a report.
type scorer struct {
	kind   string
	labels []string
	n      int64
	// missed counts examples whose answer is a label the model doesn't
	// know: wrong, whatever it says.
	missed int64

	// class and ranked
	confusion [][]int64
	logLoss   float64
	k         int
	hits      []float64 // hits[i]: right answer in the first i+1
	rr, ndcg  float64
	// real and other count, per label, the examples by the chance it
	// gave that label (see store.Curve); nil with too many labels.
	real, other [][]int64

	// number
	absSum, sqSum   float64
	realSum, realSq float64
	within          float64
	points          []store.Point
	// pctSum adds up each miss as a share of the real answer; zero says
	// a real answer was 0, so there is no such share.
	pctSum float64
	zero   bool
	// reals are some real answers, picked as points are.
	reals []float64
	// pick chooses which answers points keeps, so they are a fair sample
	// of all of them rather than the first.
	pick *rand.Rand
}

func (s *scorer) Name() string   { return "report" }
func (s *scorer) Value() float64 { return 0 }

func (s *scorer) Update(ctx context.Context, pred, target *tensor.Tensor) error {
	if s.kind == string(arch.Number) {
		return pairs(ctx, pred, target, func(p, t float64) {
			d := p - t
			s.absSum += math.Abs(d)
			s.sqSum += d * d
			s.realSum += t
			s.realSq += t * t
			if math.Abs(d) <= 0.1*math.Abs(t) {
				s.within++
			}
			if t == 0 {
				s.zero = true
			} else {
				s.pctSum += math.Abs(d / t)
			}
			if len(s.reals) < maxReals {
				s.reals = append(s.reals, t)
			} else {
				if s.pick == nil {
					s.pick = rand.New(rand.NewPCG(1, 2))
				}
				if j := s.pick.Int64N(s.n + 1); j < maxReals {
					s.reals[j] = t
				}
			}
			// Keep every answer with the same chance: the first maxPoints,
			// then each later one in place of a random kept one.
			if len(s.points) < maxPoints {
				s.points = append(s.points, store.Point{Real: t, Guess: p})
			} else {
				if s.pick == nil {
					s.pick = rand.New(rand.NewPCG(1, 2))
				}
				if j := s.pick.Int64N(s.n + 1); j < maxPoints {
					s.points[j] = store.Point{Real: t, Guess: p}
				}
			}
			s.n++
		})
	}
	p, err := pred.Data[float32](ctx)
	if err != nil {
		return err
	}
	t, err := target.Data[int32](ctx)
	if err != nil {
		return err
	}
	c := len(s.labels)
	if c == 0 || len(p) != len(t)*c {
		return fmt.Errorf("training: %d scores for %d answers of %d labels", len(p), len(t), c)
	}
	order := make([]int, c)
	for i, real := range t {
		row := p[i*c : (i+1)*c]
		if int(real) < 0 || int(real) >= c {
			continue
		}
		guess := argmax(row)
		s.confusion[real][guess]++
		s.logLoss -= logSoftmax(row, int(real))
		if s.real != nil {
			s.chances(row, int(real))
		}
		if s.k > 0 {
			for j := range order {
				order[j] = j
			}
			slices.SortStableFunc(order, func(a, b int) int {
				switch {
				case row[a] > row[b]:
					return -1
				case row[a] < row[b]:
					return 1
				}
				return 0
			})
			if rank := slices.Index(order, int(real)); rank >= 0 {
				s.rr += 1 / float64(rank+1)
				if rank < s.k {
					s.ndcg += 1 / math.Log2(float64(rank+2))
					for j := rank; j < s.k; j++ {
						s.hits[j]++
					}
				}
			}
		}
		s.n++
	}
	return nil
}

func (s *scorer) report() *store.Report {
	r := &store.Report{Kind: s.kind, Examples: int(s.n + s.missed)}
	if s.n+s.missed == 0 {
		return r
	}
	n := float64(s.n + s.missed)
	if s.kind == string(arch.Number) {
		r.MAE, r.RMSE, r.Within10, r.Points = s.absSum/n, math.Sqrt(s.sqSum/n), s.within/n, s.points
		// R² compares the errors with always answering the average.
		if spread := s.realSq - s.realSum*s.realSum/n; spread > 0 {
			r.R2 = 1 - s.sqSum/spread
			r.BaseRMSE = math.Sqrt(spread / n)
		}
		if !s.zero {
			r.MAPE = s.pctSum / n
		}
		s.base(r, s.realSum/n)
		// How far the average miss on new examples may be from this one:
		// the spread of the misses over the square root of how many.
		if n > 1 {
			sd := math.Sqrt(max(s.sqSum/n-r.MAE*r.MAE, 0))
			half := z95 * sd / math.Sqrt(n)
			r.MAELow, r.MAEHigh = max(r.MAE-half, 0), r.MAE+half
		}
		return r
	}
	var right, f1Sum float64
	labelled := 0
	for i, label := range s.labels {
		var guessed, real int64
		for j := range s.labels {
			guessed += s.confusion[j][i]
			real += s.confusion[i][j]
		}
		tp := float64(s.confusion[i][i])
		right += tp
		cs := store.ClassScore{Label: label, Support: real}
		if guessed > 0 {
			cs.Precision = tp / float64(guessed)
		}
		if real > 0 {
			cs.Recall = tp / float64(real)
			labelled++
		}
		if cs.Precision+cs.Recall > 0 {
			cs.F1 = 2 * cs.Precision * cs.Recall / (cs.Precision + cs.Recall)
		}
		if real > 0 {
			f1Sum += cs.F1
		}
		if len(s.labels) <= maxClasses {
			r.Classes = append(r.Classes, cs)
		}
	}
	r.Accuracy = right / n
	if labelled > 0 {
		var recall float64
		for i := range r.Classes {
			recall += r.Classes[i].Recall
		}
		r.BalancedAccuracy = recall / float64(labelled)
	}
	r.AccuracyLow, r.AccuracyHigh = wilson(right, n)
	// The score to beat: always giving the answer most of these have.
	var most int64
	for i, label := range s.labels {
		var real int64
		for _, c := range s.confusion[i] {
			real += c
		}
		if real > most {
			most, r.BaselineLabel = real, label
		}
	}
	r.Baseline = float64(most) / n
	if s.n > 0 {
		r.LogLoss = s.logLoss / float64(s.n)
	}
	if labelled > 0 {
		r.MacroF1 = f1Sum / float64(labelled)
	}
	if len(s.labels) <= maxConfusion {
		r.Confusion = s.confusion
	}
	if s.real != nil {
		for i, label := range s.labels {
			r.Curves = append(r.Curves, store.Curve{Label: label, Real: s.real[i], Other: s.other[i]})
			if i < len(r.Classes) {
				r.Classes[i].AUC = auc(s.real[i], s.other[i])
			}
		}
	}
	r.AUC = overallAUC(r.Classes)
	r.BaseLogLoss = priorLoss(s.confusion)
	if s.kind == string(arch.Ranked) {
		r.K, r.MRR, r.NDCG = s.k, s.rr/n, s.ndcg/n
		for _, h := range s.hits {
			r.HitAt = append(r.HitAt, h/n)
		}
	}
	return r
}

// base scores always answering mean on the real answers kept.
func (s *scorer) base(r *store.Report, mean float64) {
	if len(s.reals) == 0 {
		return
	}
	var abs, pct, within float64
	for _, t := range s.reals {
		d := math.Abs(mean - t)
		abs += d
		if t != 0 {
			pct += d / math.Abs(t)
		}
		if d <= 0.1*math.Abs(t) {
			within++
		}
	}
	k := float64(len(s.reals))
	r.BaseMAE, r.BaseWithin10 = abs/k, within/k
	if !s.zero {
		r.BaseMAPE = pct / k
	}
}

// overallAUC is the second label's AUC for two labels, as the first's
// says the same, or the average over labels that have one.
func overallAUC(classes []store.ClassScore) float64 {
	if len(classes) == 2 {
		return classes[1].AUC
	}
	var sum float64
	var n int
	for _, c := range classes {
		if c.AUC > 0 {
			sum, n = sum+c.AUC, n+1
		}
	}
	if n == 0 {
		return 0
	}
	return sum / float64(n)
}

// priorLoss is the log loss of always giving each label its share of the
// examples in confusion.
func priorLoss(confusion [][]int64) float64 {
	var total float64
	counts := make([]float64, len(confusion))
	for i, row := range confusion {
		for _, c := range row {
			counts[i] += float64(c)
		}
		total += counts[i]
	}
	if total == 0 {
		return 0
	}
	var loss float64
	for _, c := range counts {
		if c > 0 {
			p := c / total
			loss -= p * math.Log(p)
		}
	}
	return loss
}

// chances counts an example with each label's chance in the steps of its
// curve, as real for the example's answer and other for the rest.
func (s *scorer) chances(row []float32, real int) {
	top := float64(row[argmax(row)])
	var sum float64
	for _, v := range row {
		sum += math.Exp(float64(v) - top)
	}
	for j, v := range row {
		step := min(int(math.Exp(float64(v)-top)/sum*store.CurveSteps), store.CurveSteps-1)
		if j == real {
			s.real[j][max(step, 0)]++
		} else {
			s.other[j][max(step, 0)]++
		}
	}
}

// auc is the chance that, of one example counted in real and one in
// other, the real one had the higher chance, those in the same step
// counting half; 0 when either is empty.
func auc(real, other []int64) float64 {
	var pos, neg, below, area float64
	for i := range real {
		pos += float64(real[i])
		neg += float64(other[i])
	}
	if pos == 0 || neg == 0 {
		return 0
	}
	for i := range real {
		r, o := float64(real[i]), float64(other[i])
		area += r * (below + o/2)
		below += o
	}
	return area / (pos * neg)
}

// z95 is how many standard errors either side of a score hold the real
// one 95% of the time.
const z95 = 1.959964

// wilson returns the range a share of right answers on new examples likely
// falls in, 95% of the time, from right of n: the Wilson score interval,
// which stays inside 0 to 1 and is fair to small n and to shares near 0 or 1.
func wilson(right, n float64) (lo, hi float64) {
	if n <= 0 {
		return 0, 0
	}
	p, z2 := right/n, z95*z95
	mid := (p + z2/(2*n)) / (1 + z2/n)
	half := z95 * math.Sqrt(p*(1-p)/n+z2/(4*n*n)) / (1 + z2/n)
	return max(mid-half, 0), min(mid+half, 1)
}

func argmax(row []float32) int {
	best := 0
	for i, v := range row {
		if v > row[best] {
			best = i
		}
	}
	return best
}

// logSoftmax is the log of the probability the scores give label i.
func logSoftmax(row []float32, i int) float64 {
	top := float64(row[argmax(row)])
	var sum float64
	for _, v := range row {
		sum += math.Exp(float64(v) - top)
	}
	return float64(row[i]) - top - math.Log(sum)
}
