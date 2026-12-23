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

package store

import (
	"context"
	"encoding/json"

	"github.com/gsoultan/mimir-server/internal/picture"
	"github.com/gsoultan/mimir-server/internal/store/db/trainingjob"
)

// Report is how a finished run's model did on the examples kept aside,
// in more detail than each pass's accuracy: what someone needs to judge
// it. Which fields are set depends on Kind.
type Report struct {
	// Kind is "class" (picks a label), "number" or "ranked" (lists the
	// labels that fit best, as a recommender does).
	Kind string `json:"kind"`
	// Examples is how many were scored. OnTraining says nothing was kept
	// aside, so these are the examples it learned from.
	Examples   int  `json:"examples"`
	OnTraining bool `json:"on_training,omitempty"`
	// MillisPerExample is how long an answer took while scoring, in
	// batches, on the machine that trained it. SizeBytes is the model file.
	MillisPerExample float64 `json:"ms_per_example"`
	SizeBytes        int64   `json:"size_bytes"`
	// Made counts the made-up rows of rare answers it learned from beside
	// the real ones (see Settings.Balance); none of them were scored.
	Made int `json:"made,omitempty"`
	// Left counts rows left out so the run fit the memory it could use
	// (see Settings.Budget).
	Left int `json:"left,omitempty"`
	// What it learned from, beside Left: Skipped counts the dataset's rows
	// with no answer, Benchmark those a benchmark of the dataset tests on,
	// which no model learns from; TaughtRows the real rows in the share it
	// learned from, and HeldBack those of them boosting kept back to know
	// when to stop adding trees. QuerySeen and QueryKept are set when the
	// dataset kept only QueryKept of the QuerySeen rows its query gave.
	Skipped    int64 `json:"skipped,omitempty"`
	Benchmark  int   `json:"benchmark,omitempty"`
	TaughtRows int   `json:"taught_rows,omitempty"`
	HeldBack   int   `json:"held_back,omitempty"`
	QuerySeen  int64 `json:"query_seen,omitempty"`
	QueryKept  int64 `json:"query_kept,omitempty"`
	// LearnedAll says the model was taught once more after it was scored,
	// from every row, the ones kept aside too (Settings.LearnAll); its
	// scores are from before, on the rows kept aside.
	LearnedAll bool `json:"learned_all,omitempty"`
	// Parts is how many workers each learned a model from a share of the
	// rows, merged into this one; 0 when one learned it all.
	Parts int `json:"parts,omitempty"`

	// Class and ranked models.
	Accuracy float64 `json:"accuracy,omitempty"`
	// MacroF1 averages F1 over the labels, so a rare label counts as much
	// as a common one. LogLoss is how sure it was of the right answers.
	MacroF1 float64      `json:"macro_f1,omitempty"`
	LogLoss float64      `json:"log_loss,omitempty"`
	Classes []ClassScore `json:"classes,omitempty"`
	// Confusion counts each real label (row) against each guess (column),
	// in Classes' order; left out when there are too many labels to show.
	Confusion [][]int64 `json:"confusion,omitempty"`
	// BalancedAccuracy averages the share right over the real labels, so
	// a rare one counts as much as a common one. AUC is how often, of one
	// example with a label and one without, it gives the label the higher
	// chance: the positive label's for two labels, else the average over
	// them. BaseLogLoss is the log loss of always giving each label its
	// share of the examples: doing nothing.
	BalancedAccuracy float64 `json:"balanced_accuracy,omitempty"`
	AUC              float64 `json:"auc,omitempty"`
	BaseLogLoss      float64 `json:"base_log_loss,omitempty"`

	// Number models, in the answer's units.
	MAE      float64 `json:"mae,omitempty"`
	RMSE     float64 `json:"rmse,omitempty"`
	R2       float64 `json:"r2,omitempty"`
	Within10 float64 `json:"within10,omitempty"`
	// Points are some real answers and the model's guesses, for a chart.
	Points []Point `json:"points,omitempty"`
	// MAPE is the average miss as a share of the real answer, left out
	// when some real answers are 0. BaseMAE, BaseRMSE, BaseMAPE and
	// BaseWithin10 are the same scores for always answering the average
	// of the real answers: what doing nothing gets, to judge it against.
	MAPE         float64 `json:"mape,omitempty"`
	BaseMAE      float64 `json:"base_mae,omitempty"`
	BaseRMSE     float64 `json:"base_rmse,omitempty"`
	BaseMAPE     float64 `json:"base_mape,omitempty"`
	BaseWithin10 float64 `json:"base_within10,omitempty"`

	// Ranked models: HitAt[i] is the share whose right answer was in the
	// first i+1 suggestions; MRR and NDCG reward it nearer the top.
	K     int       `json:"k,omitempty"`
	HitAt []float64 `json:"hit_at,omitempty"`
	MRR   float64   `json:"mrr,omitempty"`
	NDCG  float64   `json:"ndcg,omitempty"`

	// AccuracyLow and AccuracyHigh (class and ranked models), and MAELow
	// and MAEHigh (number models), are the range the score on new examples
	// likely falls in, 95% of the time: narrow with many examples scored,
	// wide with few.
	AccuracyLow  float64 `json:"accuracy_low,omitempty"`
	AccuracyHigh float64 `json:"accuracy_high,omitempty"`
	MAELow       float64 `json:"mae_low,omitempty"`
	MAEHigh      float64 `json:"mae_high,omitempty"`
	// Baseline is the share always giving the most common answer,
	// BaselineLabel, gets right (class and ranked models): the score to
	// beat.
	Baseline      float64 `json:"baseline,omitempty"`
	BaselineLabel string  `json:"baseline_label,omitempty"`
	// Copies counts examples picked for scoring that were exact copies of
	// ones it learned from; they weren't scored, so they don't flatter the
	// score.
	Copies int `json:"copies,omitempty"`

	// Models that find things in photos ("boxes"): AP50 and AP75 average,
	// over the labels, how well it finds them and how sure it is, counting
	// a box right when it overlaps the real one by half (AP50) or three
	// quarters (AP75). Classes score each label at the least score it
	// answers with; Support there counts the real boxes.
	AP50 float64 `json:"ap50,omitempty"`
	AP75 float64 `json:"ap75,omitempty"`

	// Fine-tuned language models ("text"): Accuracy is the share of word
	// pieces of the answers it guessed right as its first choice, LogLoss
	// how surprised it was by them on average (perplexity is its exp).
	// BeforeAccuracy and BeforeLoss are the same scores before this run
	// taught it, on the same examples, when it started fresh. Tokens counts
	// the word pieces scored.
	Tokens         int64   `json:"tokens,omitempty"`
	BeforeAccuracy float64 `json:"before_accuracy,omitempty"`
	BeforeLoss     float64 `json:"before_loss,omitempty"`

	// Curves count, for each label in Classes' order (class and ranked
	// models with few enough labels), the scored examples by the chance
	// the model gave that label. Learned counts the real examples it
	// learned from with each label.
	Curves  []Curve `json:"curves,omitempty"`
	Learned []int64 `json:"learned,omitempty"`

	// Models that plan step by step ("plan"), per journey kept aside, of
	// which Examples counts: PlanLogged is the mean total a journey
	// brought as it was done, PlanValue what it would likely have brought
	// following the model, and PlanLow and PlanHigh the range that falls
	// in 9 times in 10. PlanEffective is how many journeys that rests on,
	// PlanAgrees the share of steps where the model picks what was done,
	// and PlanSteps the steps a journey has on average.
	PlanLogged    float64 `json:"plan_logged,omitempty"`
	PlanValue     float64 `json:"plan_value,omitempty"`
	PlanLow       float64 `json:"plan_low,omitempty"`
	PlanHigh      float64 `json:"plan_high,omitempty"`
	PlanEffective float64 `json:"plan_effective,omitempty"`
	PlanAgrees    float64 `json:"plan_agrees,omitempty"`
	PlanSteps     float64 `json:"plan_steps,omitempty"`
	// Maps of rows ("map"): Spots are some rows on the map, coloured by
	// their value of Tag, a column, when it is set. Across and Up name
	// the columns that most move a row right and up, "-" first for those
	// that move it left or down. Shown is the share of how the rows
	// differ that the map shows.
	Spots  []Spot   `json:"spots,omitempty"`
	Across []string `json:"across,omitempty"`
	Up     []string `json:"up,omitempty"`
	Tag    string   `json:"tag,omitempty"`
	Shown  float64  `json:"shown,omitempty"`

	// Taught is the headline scores on the examples it learned from,
	// when others were kept aside to score it on: far better there than
	// on those says it learned its examples by heart.
	Taught *Taught `json:"taught,omitempty"`
	// Method is what an automatic search kept and tried, for "Best of
	// several" models.
	Method *Method `json:"method,omitempty"`
	// Story is what the training page draws of a table run, step by step;
	// nil for other runs and runs taught before it was kept.
	Story *Story `json:"story,omitempty"`

	// Grouping models ("groups"): how the groups came out.
	Groups *picture.Grouping `json:"groups,omitempty"`

	// Studies ("study"): what teaching the run's model again on parts of
	// its examples showed.
	Study *Study `json:"study,omitempty"`
}

// Taught is a model's headline scores on the examples it learned from.
type Taught struct {
	Examples         int     `json:"examples"`
	Accuracy         float64 `json:"accuracy,omitempty"`
	BalancedAccuracy float64 `json:"balanced_accuracy,omitempty"`
	MAE              float64 `json:"mae,omitempty"`
	R2               float64 `json:"r2,omitempty"`
}

// Method is what an automatic search kept and what it tried.
type Method struct {
	// Kind is the kind kept: "boost", "forest", "linear", "svm",
	// "knn", "bayes", "network", or "stack" for a blend of Parts. Trees is
	// how many trees a tree model kept has.
	Kind  string       `json:"kind"`
	Parts []MethodPart `json:"parts,omitempty"`
	Trees int          `json:"trees,omitempty"`
	// Trials are every way it tried, best first, scored by Metric ("log
	// loss" or "rmse", lower better) and Plain (share right or R²).
	Trials []MethodTrial `json:"trials,omitempty"`
	Metric string        `json:"metric,omitempty"`
}

// MethodPart is one kind in a blend and its share of the answer.
type MethodPart struct {
	Kind   string  `json:"kind"`
	Weight float64 `json:"weight"`
	Trees  int     `json:"trees,omitempty"`
}

// MethodTrial is one way an automatic search tried and how it scored.
type MethodTrial struct {
	Kind     string             `json:"kind"`
	Settings map[string]float64 `json:"settings,omitempty"`
	Score    float64            `json:"score"`
	Plain    float64            `json:"plain"`
	Millis   int64              `json:"ms"`
	Failed   bool               `json:"failed,omitempty"`
}

// Spot is one row on a map.
type Spot struct {
	X   float64 `json:"x"`
	Y   float64 `json:"y"`
	Tag string  `json:"tag,omitempty"`
}

// Study is what teaching a run's model again on parts of its examples
// showed, for the "Would more examples help?" pictures. Scores are the
// share of right answers, or for a number model the share within 10% of
// the real one, as a run's accuracy is.
type Study struct {
	// Fits is how many times it was taught.
	Fits int `json:"fits"`
	// Curve is the score after learning from more and more of the run's
	// examples, on the same examples kept aside (Test) and on those it
	// learned from (Learned), fewest first.
	Curve []StudyPoint `json:"curve,omitempty"`
	// Splits are the scores of teaching it on all the examples but one
	// fifth and scoring it on that fifth, each fifth in turn.
	Splits []float64 `json:"splits,omitempty"`
	// Passes is the score after each pass over the examples, for a
	// network: Test on the examples kept aside, Learned on those it
	// learned from; Ran is the passes the run made.
	Passes []StudyPass `json:"passes,omitempty"`
	Ran    int         `json:"ran,omitempty"`
	// Unbalanced says the run made up rows of rare answers to learn from
	// (see Settings.Balance) and the study didn't, so its scores are of
	// the real rows alone.
	Unbalanced bool `json:"unbalanced,omitempty"`
	// ByDate names the date column the run kept its latest examples aside
	// by; the splits are still picked at random.
	ByDate string `json:"by_date,omitempty"`
}

// StudyPoint is a score after learning from Rows examples.
type StudyPoint struct {
	Rows    int     `json:"rows"`
	Test    float64 `json:"test"`
	Learned float64 `json:"learned"`
}

// StudyPass is a score after Pass passes over the examples.
type StudyPass struct {
	Pass    int     `json:"pass"`
	Test    float64 `json:"test"`
	Learned float64 `json:"learned"`
}

// CurveSteps is how many steps of chance a Curve counts in: 1% each.
const CurveSteps = 100

// Curve counts a label's scored examples by the chance the model gave it:
// Real[i] those that really had the label with a chance in [i%, i+1%),
// Other[i] the rest; the last step also holds 100%.
type Curve struct {
	Label string  `json:"label"`
	Real  []int64 `json:"real"`
	Other []int64 `json:"other"`
}

// ClassScore is how a model did on one label.
type ClassScore struct {
	Label     string  `json:"label"`
	Precision float64 `json:"precision"`
	Recall    float64 `json:"recall"`
	F1        float64 `json:"f1"`
	// AP is a box-finding model's average precision on this label, a box
	// counting right when it overlaps the real one by half.
	AP float64 `json:"ap,omitempty"`
	// AUC is the chance that, of one example with this label and one
	// without, the model gives this label the higher chance, ties counting
	// half: 0.5 is guessing, 1 always right.
	AUC float64 `json:"auc,omitempty"`
	// Support is how many examples really had this label.
	Support int64 `json:"support"`
}

// Point is one real answer and the model's guess.
type Point struct {
	Real  float64 `json:"real"`
	Guess float64 `json:"guess"`
}

// SetJobReport records a finished run's report.
func (s *Store) SetJobReport(ctx context.Context, id string, r *Report) error {
	m := trainingjob.MutateKey(id)
	m.SetReport(reportDoc(r))
	return s.updateJob(ctx, m)
}

func reportDoc(r *Report) []byte {
	if r == nil {
		return []byte("{}")
	}
	b, err := json.Marshal(r)
	if err != nil { // only unsupported values fail, and these have none
		return []byte("{}")
	}
	return b
}

// reportOf reads a stored report; nil when there is none.
func reportOf(b []byte) *Report {
	var r Report
	if err := json.Unmarshal(b, &r); err != nil || r.Kind == "" {
		return nil
	}
	return &r
}

// Story is what the training page draws of a table run, from its own rows
// and model: what it read, how it split them, and how its kind of model
// learned.
type Story struct {
	// Rows it learned from, and Kept aside for scoring, the latest by
	// KeptBy when that names a date column.
	Rows   int    `json:"rows"`
	Kept   int    `json:"kept,omitempty"`
	KeptBy string `json:"keptBy,omitempty"`
	// Columns it learned from.
	Columns []StoryColumn `json:"columns"`
	// Answer names a number answer, and Mean is its average; else Labels
	// are the answers, Shares how common each is in the learning rows, and
	// Focus the one the pictures follow.
	Answer string    `json:"answer,omitempty"`
	Mean   float64   `json:"mean,omitempty"`
	Labels []string  `json:"labels,omitempty"`
	Shares []float64 `json:"shares,omitempty"`
	Focus  int       `json:"focus,omitempty"`
	// Family is the kind of model it kept: "boost", "forest", "linear",
	// "svm", "knn", "bayes" or "stack".
	Family string `json:"family,omitempty"`
	// Trees counts a tree model's trees, and Drawn are its first few, the
	// top levels of each.
	Trees int         `json:"trees,omitempty"`
	Drawn []StoryTree `json:"drawn,omitempty"`
	// Weights are a weighted sum's biggest pulls.
	Weights []StoryWeight `json:"weights,omitempty"`
	// Map places learning rows on two number columns.
	Map *StoryMap `json:"map,omitempty"`
	// Clues are how the first example's values change the chance of the
	// focus answer.
	Clues []StoryClue `json:"clues,omitempty"`
	// Examples are a few learning rows the pictures follow.
	Examples []StoryRow `json:"examples,omitempty"`
}

// StoryColumn is a column a model learned from.
type StoryColumn struct {
	Name string `json:"name"`
	Kind string `json:"kind"`
}

// StoryTree is the top of one tree. Node 0 is the root; Paths are the
// node each example ends at.
type StoryTree struct {
	Nodes []StoryNode `json:"nodes"`
	Paths []int       `json:"paths,omitempty"`
}

// StoryNode is one question of a tree, or an end (Left and Right -1). A
// row goes Left when Column is at most At; for a category, when its
// value is one of In, or when it isn't Is.
type StoryNode struct {
	Column string   `json:"column,omitempty"`
	At     float64  `json:"at,omitempty"`
	In     []string `json:"in,omitempty"`
	Is     string   `json:"is,omitempty"`
	Left   int      `json:"left"`
	Right  int      `json:"right"`
	// Rows counts the learning rows that reach it, of a sample, and Value
	// is their average answer, or share with the focus answer.
	Rows  int     `json:"rows"`
	Value float64 `json:"value"`
}

// StoryWeight is how much a column pulls the answer: for a number, Weight
// for a change of Per; for a category, for being Value.
type StoryWeight struct {
	Column string  `json:"column"`
	Value  string  `json:"value,omitempty"`
	Per    string  `json:"per,omitempty"`
	Weight float64 `json:"weight"`
}

// StoryMap places rows on columns X and Y.
type StoryMap struct {
	X      string       `json:"x"`
	Y      string       `json:"y"`
	Points []StoryPoint `json:"points"`
}

// StoryPoint is one row on a map, with its answer, or 1 for the focus
// answer and 0 for another.
type StoryPoint struct {
	X float64 `json:"x"`
	Y float64 `json:"y"`
	A float64 `json:"a"`
}

// StoryClue is one value of a row and how many times as likely the focus
// answer is among rows like it. A number is "like it" when on the same
// side of the column's Mean (Above).
type StoryClue struct {
	Column string  `json:"column"`
	Value  string  `json:"value"`
	Above  bool    `json:"above,omitempty"`
	Mean   string  `json:"mean,omitempty"`
	Times  float64 `json:"times"`
}

// StoryRow is one example: its cells, one per column, its real answer,
// and the model's: the number, or the chance of the focus answer.
type StoryRow struct {
	Cells  []string `json:"cells"`
	Answer string   `json:"answer"`
	Guess  float64  `json:"guess"`
}
