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
	"math"

	"connectrpc.com/connect"

	mimirv1 "github.com/gsoultan/mimir-server/gen/mimir/v1"
	"github.com/gsoultan/mimir-server/internal/auth"
	"github.com/gsoultan/mimir-server/internal/store"
)

// maxCompare is how many runs fit side by side.
const maxCompare = 6

func (s *Service) CompareJobs(ctx context.Context, req *connect.Request[mimirv1.CompareJobsRequest]) (*connect.Response[mimirv1.CompareJobsResponse], error) {
	var ids []string
	for _, id := range req.Msg.GetIds() {
		if !contains(ids, id) {
			ids = append(ids, id)
		}
	}
	if len(ids) < 2 {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("Pick at least two runs to compare."))
	}
	if len(ids) > maxCompare {
		return nil, connect.NewError(connect.CodeInvalidArgument, errors.New("Compare at most 6 runs at a time."))
	}
	js := make([]store.Job, 0, len(ids))
	for _, id := range ids {
		j, err := s.getJob(ctx, id)
		if err != nil {
			return nil, err
		}
		js = append(js, j)
	}
	p, _ := auth.From(ctx)
	names, err := s.datasetNames(ctx, p.Team())
	if err != nil {
		return nil, s.internal(ctx, err)
	}
	res := &mimirv1.CompareJobsResponse{Differs: differs(js), BestId: best(js)}
	for _, j := range js {
		jp := jobProto(j, names[j.DatasetID])
		jp.Report = reportProto(j.Report)
		res.Jobs = append(res.Jobs, jp)
	}
	return connect.NewResponse(res), nil
}

// differs names what is not the same in every run.
func differs(js []store.Job) []string {
	fields := []struct {
		name string
		of   func(store.Job) any
	}{
		{"architecture", func(j store.Job) any { return j.Architecture }},
		{"dataset", func(j store.Job) any { return j.DatasetID }},
		{"epochs", func(j store.Job) any { return j.Settings.Epochs }},
		{"batch_size", func(j store.Job) any { return j.Settings.BatchSize }},
		{"learning_rate", func(j store.Job) any { return j.Settings.LearningRate }},
		{"hold_out", func(j store.Job) any { return j.Settings.HoldOut }},
		{"layers", func(j store.Job) any { return j.Settings.Layers }},
		{"balance", func(j store.Job) any { return j.Settings.Balance }},
		{"rules", func(j store.Job) any { return j.Settings.Rules }},
		{"also", func(j store.Job) any { return j.Settings.Also }},
		{"groups", func(j store.Job) any { return j.Settings.Groups }},
		{"workers", func(j store.Job) any { return j.Settings.Workers }},
		{"worker", func(j store.Job) any { return j.Worker }},
	}
	var out []string
	for _, f := range fields {
		for _, j := range js[1:] {
			if f.of(j) != f.of(js[0]) {
				out = append(out, f.name)
				break
			}
		}
	}
	return out
}

// best is the finished run with the highest accuracy; the earlier one wins
// a tie.
func best(js []store.Job) string {
	id, top := "", -1.0
	for _, j := range js {
		if j.Status == store.JobSucceeded && accuracy(j) > top {
			id, top = j.ID, accuracy(j)
		}
	}
	return id
}

// reportProto is a run's report for the API; nil when it has none.
func reportProto(r *store.Report) *mimirv1.RunReport {
	if r == nil {
		return nil
	}
	out := &mimirv1.RunReport{
		Kind: r.Kind, Examples: int64(r.Examples), OnTraining: r.OnTraining, MillisPerExample: r.MillisPerExample, SizeBytes: r.SizeBytes,
		Accuracy: r.Accuracy, MacroF1: r.MacroF1, LogLoss: r.LogLoss,
		Mae: r.MAE, Rmse: r.RMSE, R2: r.R2, Within10: r.Within10,
		K: int32(r.K), HitAt: r.HitAt, Mrr: r.MRR, Ndcg: r.NDCG, Made: int64(r.Made), Left: int64(r.Left), Parts: int32(r.Parts),
		Skipped: r.Skipped, Benchmark: int64(r.Benchmark), TaughtRows: int64(r.TaughtRows), HeldBack: int64(r.HeldBack), QuerySeen: r.QuerySeen, QueryKept: r.QueryKept, LearnedAll: r.LearnedAll,
		AccuracyLow: r.AccuracyLow, AccuracyHigh: r.AccuracyHigh, MaeLow: r.MAELow, MaeHigh: r.MAEHigh,
		Baseline: r.Baseline, BaselineLabel: r.BaselineLabel, Copies: int64(r.Copies),
		Ap50: r.AP50, Ap75: r.AP75, Tokens: r.Tokens, BeforeAccuracy: r.BeforeAccuracy, BeforeLoss: r.BeforeLoss,
		Learned:    r.Learned,
		PlanLogged: r.PlanLogged, PlanValue: r.PlanValue, PlanLow: r.PlanLow, PlanHigh: r.PlanHigh,
		PlanEffective: r.PlanEffective, PlanAgrees: r.PlanAgrees, PlanSteps: r.PlanSteps,
		Across: r.Across, Up: r.Up, Tag: r.Tag, Shown: r.Shown,
		Mape: r.MAPE, BaseMae: r.BaseMAE, BaseRmse: r.BaseRMSE, BaseMape: r.BaseMAPE, BaseWithin10: r.BaseWithin10,
		BalancedAccuracy: r.BalancedAccuracy, Auc: r.AUC, BaseLogLoss: r.BaseLogLoss,
	}
	if t := r.Taught; t != nil {
		out.Taught = &mimirv1.TaughtScores{Examples: int64(t.Examples), Accuracy: t.Accuracy, BalancedAccuracy: t.BalancedAccuracy, Mae: t.MAE, R2: t.R2}
	}
	if m := r.Method; m != nil {
		sm := &mimirv1.SearchMethod{Kind: m.Kind, Trees: int32(m.Trees), Metric: m.Metric}
		for _, p := range m.Parts {
			sm.Parts = append(sm.Parts, &mimirv1.SearchPart{Kind: p.Kind, Weight: p.Weight, Trees: int32(p.Trees)})
		}
		for _, t := range m.Trials {
			sm.Trials = append(sm.Trials, &mimirv1.SearchTrial{Kind: t.Kind, Settings: t.Settings, Score: t.Score, Plain: t.Plain, Millis: t.Millis, Failed: t.Failed})
		}
		out.Method = sm
	}
	out.Story = storyProto(r.Story)
	for _, s := range r.Spots {
		out.Spots = append(out.Spots, &mimirv1.MapSpot{X: s.X, Y: s.Y, Tag: s.Tag})
	}
	for _, c := range r.Classes {
		out.Classes = append(out.Classes, &mimirv1.ClassScore{Label: c.Label, Precision: c.Precision, Recall: c.Recall, F1: c.F1, Support: c.Support, Ap: c.AP, Auc: c.AUC})
	}
	for _, row := range r.Confusion {
		out.Confusion = append(out.Confusion, &mimirv1.ConfusionRow{Counts: row})
	}
	for _, p := range r.Points {
		out.Points = append(out.Points, &mimirv1.GuessPoint{Real: p.Real, Guess: p.Guess})
	}
	for _, c := range r.Curves {
		out.Curves = append(out.Curves, &mimirv1.AnswerCurve{Label: c.Label, Real: c.Real, Other: c.Other})
	}
	if g := r.Groups; g != nil {
		gr := &mimirv1.GroupReport{Rows: int64(g.Rows), Chosen: int32(g.Chosen), Forced: g.Forced, Kept: g.Kept}
		for _, f := range g.Fits {
			gr.Fits = append(gr.Fits, &mimirv1.GroupFit{K: int32(f.K), Score: f.Score, Method: f.Method})
		}
		for _, s := range g.Groups {
			gs := &mimirv1.GroupSummary{Name: s.Name, Rows: int64(s.Rows), Fit: s.Fit, FitBins: s.FitBins}
			for _, t := range s.Traits {
				gs.Traits = append(gs.Traits, &mimirv1.GroupTrait{Column: t.Column, Kind: t.Kind, Value: t.Value, Group: t.Group, All: t.All, Z: t.Z})
			}
			gr.Groups = append(gr.Groups, gs)
		}
		for _, p := range g.Points {
			gr.Points = append(gr.Points, &mimirv1.GroupPoint{X: p.X, Y: p.Y, Group: int32(p.Group), Fit: p.Fit})
		}
		out.Groups = gr
	}
	if st := r.Study; st != nil {
		sr := &mimirv1.StudyReport{Fits: int32(st.Fits), Splits: st.Splits, Ran: int32(st.Ran), Unbalanced: st.Unbalanced, ByDate: st.ByDate}
		for _, p := range st.Curve {
			sr.Curve = append(sr.Curve, &mimirv1.StudyPoint{Rows: int64(p.Rows), Test: p.Test, Learned: p.Learned})
		}
		for _, p := range st.Passes {
			sr.Passes = append(sr.Passes, &mimirv1.StudyPass{Pass: int32(p.Pass), Test: p.Test, Learned: p.Learned})
		}
		out.Study = sr
	}
	fillBases(out)
	return out
}

// fillBases works out, for runs scored before reports kept them, the
// scores to judge a model against that its other scores give exactly.
func fillBases(out *mimirv1.RunReport) {
	if out.BaseRmse == 0 && out.Rmse > 0 && out.R2 < 1 {
		// R² = 1 − MSE / the spread, so the spread is MSE / (1 − R²).
		out.BaseRmse = out.Rmse / math.Sqrt(1-out.R2)
	}
	if out.Kind != "class" && out.Kind != "ranked" {
		return
	}
	if out.BalancedAccuracy == 0 {
		var sum float64
		var n int
		for _, c := range out.Classes {
			if c.Support > 0 {
				sum, n = sum+c.Recall, n+1
			}
		}
		if n > 0 {
			out.BalancedAccuracy = sum / float64(n)
		}
	}
	if out.Auc == 0 {
		if len(out.Classes) == 2 {
			out.Auc = out.Classes[1].Auc
		} else {
			var sum float64
			var n int
			for _, c := range out.Classes {
				if c.Auc > 0 {
					sum, n = sum+c.Auc, n+1
				}
			}
			if n > 0 {
				out.Auc = sum / float64(n)
			}
		}
	}
	if out.BaseLogLoss == 0 {
		var total float64
		for _, c := range out.Classes {
			total += float64(c.Support)
		}
		for _, c := range out.Classes {
			if c.Support > 0 && total > 0 {
				p := float64(c.Support) / total
				out.BaseLogLoss -= p * math.Log(p)
			}
		}
	}
}

// storyProto is a run's story as the API sends it.
func storyProto(s *store.Story) *mimirv1.RunStory {
	if s == nil {
		return nil
	}
	out := &mimirv1.RunStory{Rows: int64(s.Rows), Kept: int64(s.Kept), KeptBy: s.KeptBy, Answer: s.Answer, Mean: s.Mean,
		Labels: s.Labels, Shares: s.Shares, Focus: int32(s.Focus), Family: s.Family, Trees: int32(s.Trees)}
	for _, c := range s.Columns {
		out.Columns = append(out.Columns, &mimirv1.StoryColumn{Name: c.Name, Kind: c.Kind})
	}
	for _, t := range s.Drawn {
		st := &mimirv1.StoryTree{}
		for _, n := range t.Nodes {
			st.Nodes = append(st.Nodes, &mimirv1.StoryNode{Column: n.Column, At: n.At, In: n.In, Is: n.Is, Left: int32(n.Left), Right: int32(n.Right), Rows: int64(n.Rows), Value: n.Value})
		}
		for _, p := range t.Paths {
			st.Paths = append(st.Paths, int32(p))
		}
		out.Drawn = append(out.Drawn, st)
	}
	for _, w := range s.Weights {
		out.Weights = append(out.Weights, &mimirv1.StoryWeight{Column: w.Column, Value: w.Value, Per: w.Per, Weight: w.Weight})
	}
	if m := s.Map; m != nil {
		sm := &mimirv1.StoryMap{X: m.X, Y: m.Y}
		for _, p := range m.Points {
			sm.Points = append(sm.Points, &mimirv1.StoryPoint{X: p.X, Y: p.Y, A: p.A})
		}
		out.Map = sm
	}
	for _, c := range s.Clues {
		out.Clues = append(out.Clues, &mimirv1.StoryClue{Column: c.Column, Value: c.Value, Above: c.Above, Mean: c.Mean, Times: c.Times})
	}
	for _, e := range s.Examples {
		out.Examples = append(out.Examples, &mimirv1.StoryRow{Cells: e.Cells, Answer: e.Answer, Guess: e.Guess})
	}
	return out
}
