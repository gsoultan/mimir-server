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
	"context"
	"errors"
	"fmt"
	"slices"
	"sync"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/arch"
	"github.com/gsoultan/mimir-server/internal/store"
	"github.com/gsoultan/mimir-server/internal/training"
)

// quickTests keeps each dataset's quick test, so going back and forth
// while teaching doesn't run it again. A dataset whose rows change gets a
// new key.
var quickTests = struct {
	sync.Mutex
	m map[string]*training.QuickResult
}{m: map[string]*training.QuickResult{}}

// maxQuickTests bounds how many are kept; past it the oldest go first.
const maxQuickTests = 200

func quickKey(d store.Dataset, number bool) string {
	return fmt.Sprintf("%s|%t|%d|%d", d.ID, number, d.Rows, d.Refreshed.UnixNano())
}

var quickOrder []string

func keptQuickTest(key string) *training.QuickResult {
	quickTests.Lock()
	defer quickTests.Unlock()
	return quickTests.m[key]
}

func keepQuickTest(key string, r *training.QuickResult) {
	quickTests.Lock()
	defer quickTests.Unlock()
	if _, ok := quickTests.m[key]; !ok {
		quickOrder = append(quickOrder, key)
	}
	quickTests.m[key] = r
	for len(quickOrder) > maxQuickTests {
		delete(quickTests.m, quickOrder[0])
		quickOrder = quickOrder[1:]
	}
}

func (s *Service) tableSource(ctx context.Context, id string) (store.Dataset, training.Source, error) {
	d, err := s.getDataset(ctx, id)
	if err != nil {
		return d, training.Source{}, err
	}
	if d.Kind != store.DatasetTable {
		return d, training.Source{}, invalid("A recommendation is made for tables; %s isn't one.", d.Name)
	}
	src, err := training.SourceOf(s.store, d)
	if err != nil {
		return d, training.Source{}, s.internal(ctx, err)
	}
	return d, src, nil
}

func (s *Service) AdviseKind(ctx context.Context, req *connect.Request[mimirv1.AdviseKindRequest]) (*connect.Response[mimirv1.AdviseKindResponse], error) {
	number := req.Msg.GetNumber()
	d, src, err := s.tableSource(ctx, req.Msg.GetDatasetId())
	if err != nil {
		return nil, err
	}
	p, err := training.ProfileOf(src, number)
	if err != nil {
		return nil, invalid("%s", err.Error())
	}
	goal := arch.Goal(req.Msg.GetGoal())
	if goal != arch.GoalExplain && goal != arch.GoalSmall {
		goal = arch.GoalBest
	}
	kinds := arch.Recommend(p, goal)
	test := keptQuickTest(quickKey(d, number))
	if test != nil {
		kinds = settle(kinds, test, goal)
	}
	allowed := training.Architectures(d)
	kinds = slices.DeleteFunc(kinds, func(k arch.Advice) bool { return !slices.Contains(allowed, k.Arch) })
	out := &mimirv1.AdviseKindResponse{Profile: &mimirv1.TableProfile{
		Rows: int64(p.Rows), Inputs: int32(p.Inputs), Categories: int32(p.Categories), Texts: int32(p.Texts), Numbers: int32(p.Numbers),
		Empty: p.Empty, Number: p.Number, Labels: int32(p.Labels), Rare: p.Rare, RareLabel: p.RareLabel, GivesAway: p.GivesAway, Dated: p.Dated,
	}, Test: quickProto(test)}
	for _, k := range kinds {
		out.Kinds = append(out.Kinds, &mimirv1.KindAdvice{Architecture: k.Arch, Family: k.Family, Reasons: reasonsProto(k.Reasons), Warnings: reasonsProto(k.Warnings), Poor: k.Poor})
	}
	return connect.NewResponse(out), nil
}

// smallFirst orders the table kinds by the size of the model they make
// and how fast it answers, smallest first.
var smallFirst = []string{"linear", "bayes", "svm", "boost", "forest", "knn"}

// settle lets a quick test overrule the rules: the kind that did best
// is recommended, unless it was too close to call, when the rules' pick
// stays if it was among the closest. For "small", the smallest kind
// within 2 points of the best wins; for "explain", linear stays and says
// what it costs.
func settle(kinds []arch.Advice, t *training.QuickResult, goal arch.Goal) []arch.Advice {
	if len(kinds) == 0 || len(t.Tries) == 0 || t.Tries[0].Failed {
		return kinds
	}
	best := t.Tries[0]
	score := map[string]float64{}
	for _, q := range t.Tries {
		if !q.Failed {
			score[q.Family] = q.Plain
		}
	}
	pick := kinds[0].Family
	var why arch.Reason
	switch goal {
	case arch.GoalExplain:
		if v, ok := score["linear"]; ok && best.Family != "linear" {
			why = arch.Reason{Code: "test_cost", Share: best.Plain - v, Name: best.Family}
		}
	case arch.GoalSmall:
		for _, f := range smallFirst {
			if v, ok := score[f]; ok && best.Plain-v <= 0.02 {
				pick, why = f, arch.Reason{Code: "test_small", Share: best.Plain - v}
				break
			}
		}
	default:
		rule, ok := score[pick]
		switch {
		case best.Family == pick:
			why = arch.Reason{Code: "test_best", Share: best.Plain}
		case t.Close && ok && best.Plain-rule < closeGap(t):
			why = arch.Reason{Code: "test_close", Name: best.Family}
		default:
			pick, why = best.Family, arch.Reason{Code: "test_best", Share: best.Plain}
		}
	}
	i := slices.IndexFunc(kinds, func(k arch.Advice) bool { return k.Family == pick })
	if i < 0 {
		return kinds
	}
	k := kinds[i]
	if why.Code != "" {
		k.Reasons = append([]arch.Reason{why}, k.Reasons...)
	}
	return append([]arch.Advice{k}, slices.Delete(slices.Clone(kinds), i, i+1)...)
}

// closeGap is how far below the best a kind may score and still count as
// too close to call.
func closeGap(t *training.QuickResult) float64 {
	if t.Number || len(t.Tries) == 0 {
		return 0.02
	}
	return t.Tries[0].Plain - t.Tries[0].Low
}

func (s *Service) QuickTest(ctx context.Context, req *connect.Request[mimirv1.QuickTestRequest]) (*connect.Response[mimirv1.QuickTestResponse], error) {
	number := req.Msg.GetNumber()
	d, src, err := s.tableSource(ctx, req.Msg.GetDatasetId())
	if err != nil {
		return nil, err
	}
	key := quickKey(d, number)
	if r := keptQuickTest(key); r != nil {
		return connect.NewResponse(&mimirv1.QuickTestResponse{Test: quickProto(r)}), nil
	}
	r, err := training.QuickTest(ctx, src, number)
	if errors.Is(err, training.ErrBadTable) {
		return nil, invalid("%s", err.Error())
	}
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	keepQuickTest(key, r)
	return connect.NewResponse(&mimirv1.QuickTestResponse{Test: quickProto(r)}), nil
}

func reasonsProto(rs []arch.Reason) []*mimirv1.KindReason {
	var out []*mimirv1.KindReason
	for _, r := range rs {
		out = append(out, &mimirv1.KindReason{Code: r.Code, N: int64(r.N), Of: int64(r.Of), Share: r.Share, Name: r.Name})
	}
	return out
}

func quickProto(r *training.QuickResult) *mimirv1.QuickTestResult {
	if r == nil {
		return nil
	}
	out := &mimirv1.QuickTestResult{Rows: int64(r.Rows), Of: int64(r.Of), Number: r.Number, Baseline: r.Baseline, BaselineLabel: r.BaselineLabel, Close: r.Close}
	for _, q := range r.Tries {
		out.Tries = append(out.Tries, &mimirv1.QuickTry{Family: q.Family, Architecture: q.Arch, Plain: q.Plain, Low: q.Low, High: q.High, Millis: q.Millis, Failed: q.Failed})
	}
	return out
}
