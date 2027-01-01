// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How a finished run's model did on the examples kept aside, as the database
//! keeps it and the web app shows it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::json::{self, empty, or_empty};
use crate::settings::Settings;

/// How many steps of chance a [`Curve`] counts in: 1% each.
pub const CURVE_STEPS: usize = 100;

/// How a finished run's model did on the examples kept aside,
/// in more detail than each pass's accuracy: what someone needs to judge
/// it. Which fields are set depends on `kind`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Report {
    /// "class" (picks a label), "number" or "ranked" (lists the
    /// labels that fit best, as a recommender does).
    pub kind: String,
    /// How many were scored.
    pub examples: usize,
    /// Nothing was kept aside, so these are the examples it learned from.
    #[serde(skip_serializing_if = "empty")]
    pub on_training: bool,
    /// How long an answer took while scoring, in batches, on the machine that
    /// taught it.
    #[serde(rename = "ms_per_example")]
    pub millis_per_example: f64,
    /// The size of the model file.
    pub size_bytes: i64,
    /// The made-up rows of rare answers it learned from beside the real ones
    /// (see `Settings::balance`); none of them were scored.
    #[serde(skip_serializing_if = "empty")]
    pub made: usize,
    /// Rows left out so the run fit the memory it could use (see
    /// `Settings::budget`).
    #[serde(skip_serializing_if = "empty")]
    pub left: usize,
    /// The dataset's rows with no answer.
    #[serde(skip_serializing_if = "empty")]
    pub skipped: i64,
    /// The rows a benchmark of the dataset tests on, which no model learns from.
    #[serde(skip_serializing_if = "empty")]
    pub benchmark: usize,
    /// The benchmarks there were when the run read its rows, by id: whatever it
    /// had of their rows was left out.
    #[serde(skip_serializing_if = "empty")]
    pub benchmarks: Vec<String>,
    /// The real rows in the share it learned from.
    #[serde(skip_serializing_if = "empty")]
    pub taught_rows: usize,
    /// Those of them held back to choose by, which the model didn't learn from:
    /// by boosting to know when to stop adding trees, by a network to know when
    /// to stop and which pass to keep. 0 for a network of few examples, which
    /// learns from all once they have chosen.
    #[serde(skip_serializing_if = "empty")]
    pub held_back: usize,
    /// How many rows the dataset's query gave, when it kept only `query_kept`.
    #[serde(skip_serializing_if = "empty")]
    pub query_seen: i64,
    #[serde(skip_serializing_if = "empty")]
    pub query_kept: i64,
    /// The model was taught once more after it was scored, from every row, the
    /// ones kept aside too (`Settings::learn_all`); its scores are from before,
    /// on the rows kept aside.
    #[serde(skip_serializing_if = "empty")]
    pub learned_all: bool,
    /// The highest ticket of an example kept aside (see `tickets.rs`). The model
    /// learned from none with one as low, so the rows it never saw can still be
    /// told when others have come. 0 when the latest were kept aside, or none,
    /// and for a run from before there were tickets, when how many examples
    /// there were said which.
    #[serde(skip_serializing_if = "empty")]
    pub last_ticket: u64,
    /// The date column whose latest rows were kept aside. Empty when they were
    /// picked at random, and for a run from before there were tickets.
    #[serde(skip_serializing_if = "empty")]
    pub kept_by: String,
    /// The column whose rows with the same value were kept on one side
    /// (`Settings::keep_together`); empty when each row was parted by itself.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub kept_together: String,
    /// The model a network went on from, if any, had learned from none of the
    /// examples this one was scored on, as far as anyone can tell, so the score
    /// says how it does on new ones. No run looked into that up to version 0.7.1.
    #[serde(skip_serializing_if = "empty")]
    pub new_to_it: bool,
    /// How many workers each learned a model from a share of the rows, merged
    /// into this one; 0 when one learned it all.
    #[serde(skip_serializing_if = "empty")]
    pub parts: usize,
    /// The share right of the rows kept aside, as a pass counts it (see
    /// [`Closeness`](crate::score::Closeness)), where the passes themselves
    /// were judged on other rows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<f64>,
    /// What the model's logits are multiplied by so that it is as sure as it was
    /// right on rows it didn't learn from (see [`mimir_arch::sureness`]): under
    /// 1 it had been too sure of itself, above 1 not sure enough.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sureness: Option<f64>,
    /// Class and ranked models.
    #[serde(skip_serializing_if = "empty")]
    pub accuracy: f64,
    /// F1 averaged over the labels, so a rare label counts as much as a common
    /// one.
    #[serde(skip_serializing_if = "empty")]
    pub macro_f1: f64,
    /// How sure it was of the right answers.
    #[serde(skip_serializing_if = "empty")]
    pub log_loss: f64,
    #[serde(skip_serializing_if = "empty")]
    pub classes: Vec<ClassScore>,
    /// Each real label (row) against each guess (column), in the order of
    /// `classes`; left out when there are too many labels to show.
    #[serde(skip_serializing_if = "empty")]
    pub confusion: Vec<Vec<i64>>,
    /// The share right averaged over the real labels, so a rare one counts as
    /// much as a common one.
    #[serde(skip_serializing_if = "empty")]
    pub balanced_accuracy: f64,
    /// How often, of one example with a label and one without, it gives the
    /// label the higher chance: the second label's for two labels, else the
    /// average over them.
    #[serde(skip_serializing_if = "empty")]
    pub auc: f64,
    /// The log loss of always giving each label its share of the examples:
    /// doing nothing.
    #[serde(skip_serializing_if = "empty")]
    pub base_log_loss: f64,
    /// Number models, in the answer's units.
    #[serde(skip_serializing_if = "empty")]
    pub mae: f64,
    #[serde(skip_serializing_if = "empty")]
    pub rmse: f64,
    #[serde(skip_serializing_if = "empty")]
    pub r2: f64,
    #[serde(skip_serializing_if = "empty")]
    pub within10: f64,
    /// Some real answers and the model's guesses, for a chart.
    #[serde(skip_serializing_if = "empty")]
    pub points: Vec<Point>,
    /// The average miss as a share of the real answer, left out when some real
    /// answers are 0. The `base_` scores are the same ones for always answering
    /// the average of the real answers: what doing nothing gets, to judge it
    /// against.
    #[serde(skip_serializing_if = "empty")]
    pub mape: f64,
    #[serde(skip_serializing_if = "empty")]
    pub base_mae: f64,
    #[serde(skip_serializing_if = "empty")]
    pub base_rmse: f64,
    #[serde(skip_serializing_if = "empty")]
    pub base_mape: f64,
    #[serde(skip_serializing_if = "empty")]
    pub base_within10: f64,
    /// Ranked models: place i of `hit_at` is the share whose right answer was
    /// in the first i + 1 suggestions; `mrr` and `ndcg` reward it nearer the
    /// top.
    #[serde(skip_serializing_if = "empty")]
    pub k: usize,
    #[serde(skip_serializing_if = "empty")]
    pub hit_at: Vec<f64>,
    #[serde(skip_serializing_if = "empty")]
    pub mrr: f64,
    #[serde(skip_serializing_if = "empty")]
    pub ndcg: f64,
    /// The range the score on new examples likely falls in, 95% of the time:
    /// narrow with many examples scored, wide with few.
    #[serde(skip_serializing_if = "empty")]
    pub accuracy_low: f64,
    #[serde(skip_serializing_if = "empty")]
    pub accuracy_high: f64,
    #[serde(skip_serializing_if = "empty")]
    pub mae_low: f64,
    #[serde(skip_serializing_if = "empty")]
    pub mae_high: f64,
    /// The share always giving the most common answer, `baseline_label`, gets
    /// right (class and ranked models): the score to beat.
    #[serde(skip_serializing_if = "empty")]
    pub baseline: f64,
    #[serde(skip_serializing_if = "empty")]
    pub baseline_label: String,
    /// Examples picked for scoring that were exact copies of ones it learned
    /// from, or photos that look almost the same as one; they weren't scored,
    /// so they don't flatter the score.
    #[serde(skip_serializing_if = "empty")]
    pub copies: usize,
    /// Models that find things in photos ("boxes"): how well it finds them and
    /// how sure it is, averaged over the labels, counting a box right when it
    /// overlaps the real one by half (`ap50`) or three quarters (`ap75`).
    /// `classes` then score each label at the least score it answers with, and
    /// count the real boxes.
    #[serde(skip_serializing_if = "empty")]
    pub ap50: f64,
    #[serde(skip_serializing_if = "empty")]
    pub ap75: f64,
    /// Fine-tuned language models ("text"): the word pieces scored. `accuracy`
    /// is the share of them it guessed right as its first choice, `log_loss`
    /// how surprised it was by them on average, and `before_accuracy` and
    /// `before_loss` the same before this run taught it, when it started fresh.
    #[serde(skip_serializing_if = "empty")]
    pub tokens: i64,
    #[serde(skip_serializing_if = "empty")]
    pub before_accuracy: f64,
    #[serde(skip_serializing_if = "empty")]
    pub before_loss: f64,
    /// The scored examples by the chance the model gave each label, in the
    /// order of `classes` (class and ranked models with few enough labels).
    #[serde(skip_serializing_if = "empty")]
    pub curves: Vec<Curve>,
    /// How many real examples of each label it learned from.
    #[serde(skip_serializing_if = "empty")]
    pub learned: Vec<i64>,
    /// Models that plan step by step ("plan"), per journey kept aside: the mean
    /// total a journey brought as it was done, what it would likely have
    /// brought following the model, the range that falls in 9 times in 10, how
    /// many journeys that rests on, the share of steps where the model picks
    /// what was done, and the steps a journey has on average.
    #[serde(skip_serializing_if = "empty")]
    pub plan_logged: f64,
    #[serde(skip_serializing_if = "empty")]
    pub plan_value: f64,
    #[serde(skip_serializing_if = "empty")]
    pub plan_low: f64,
    #[serde(skip_serializing_if = "empty")]
    pub plan_high: f64,
    #[serde(skip_serializing_if = "empty")]
    pub plan_effective: f64,
    #[serde(skip_serializing_if = "empty")]
    pub plan_agrees: f64,
    #[serde(skip_serializing_if = "empty")]
    pub plan_steps: f64,
    /// Maps of rows ("map"): some rows on the map, coloured by their value of
    /// the column `tag`, when it is set. `across` and `up` name the columns
    /// that most move a row right and up, "-" first for those that move it left
    /// or down. `shown` is the share of how the rows differ that the map shows.
    #[serde(skip_serializing_if = "empty")]
    pub spots: Vec<Spot>,
    #[serde(skip_serializing_if = "empty")]
    pub across: Vec<String>,
    #[serde(skip_serializing_if = "empty")]
    pub up: Vec<String>,
    #[serde(skip_serializing_if = "empty")]
    pub tag: String,
    #[serde(skip_serializing_if = "empty")]
    pub shown: f64,
    /// The headline scores on the examples it learned from, when others were
    /// kept aside to score it on: far better there than on those says it
    /// learned its examples by heart.
    #[serde(skip_serializing_if = "empty")]
    pub taught: Option<Taught>,
    /// What an automatic search kept and tried, for "Best of several" models.
    #[serde(skip_serializing_if = "empty")]
    pub method: Option<Method>,
    /// What the training page draws of a table run, step by step; None for
    /// other runs and runs taught before it was kept.
    #[serde(skip_serializing_if = "empty")]
    pub story: Option<Story>,
    /// Grouping models ("groups"): how the groups came out.
    #[serde(skip_serializing_if = "empty")]
    pub groups: Option<Value>,
    /// Studies ("study"): what teaching the run's model again on parts of
    /// its examples showed.
    #[serde(skip_serializing_if = "empty")]
    pub study: Option<Study>,
}

/// A model's headline scores on the examples it learned from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Taught {
    pub examples: usize,
    #[serde(skip_serializing_if = "empty")]
    pub accuracy: f64,
    #[serde(skip_serializing_if = "empty")]
    pub balanced_accuracy: f64,
    #[serde(skip_serializing_if = "empty")]
    pub mae: f64,
    #[serde(skip_serializing_if = "empty")]
    pub r2: f64,
}

/// What an automatic search kept and what it tried.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Method {
    /// The kind kept: "boost", "forest", "linear", "svm", "knn", "bayes",
    /// "network", or "stack" for a blend of `parts`.
    pub kind: String,
    #[serde(skip_serializing_if = "empty")]
    pub parts: Vec<MethodPart>,
    #[serde(skip_serializing_if = "empty")]
    pub trees: usize,
    /// Every way it tried, best first, scored by `metric` ("log loss" or
    /// "rmse", lower better) and plainly (share right or R²).
    #[serde(skip_serializing_if = "empty")]
    pub trials: Vec<MethodTrial>,
    #[serde(skip_serializing_if = "empty")]
    pub metric: String,
}

/// One kind in a blend and its share of the answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MethodPart {
    pub kind: String,
    pub weight: f64,
    #[serde(skip_serializing_if = "empty")]
    pub trees: usize,
}

/// One way an automatic search tried and how it scored.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MethodTrial {
    pub kind: String,
    #[serde(skip_serializing_if = "empty")]
    pub settings: BTreeMap<String, f64>,
    pub score: f64,
    pub plain: f64,
    #[serde(rename = "ms")]
    pub millis: i64,
    #[serde(skip_serializing_if = "empty")]
    pub failed: bool,
}

/// One row on a map.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spot {
    pub x: f64,
    pub y: f64,
    #[serde(skip_serializing_if = "empty")]
    pub tag: String,
}

/// What teaching a run's model again on parts of its examples showed, for the
/// "Would more examples help?" pictures. Scores are the share of right answers,
/// or for a number model the share within 10% of the real one, as a run's
/// accuracy is.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Study {
    /// How many times it was taught.
    pub fits: usize,
    /// The score after learning from more and more of the run's examples, on
    /// the same examples kept aside and on those it learned from, fewest first.
    #[serde(skip_serializing_if = "empty")]
    pub curve: Vec<StudyPoint>,
    /// The scores of teaching it on all the examples but one fifth and scoring
    /// it on that fifth, each fifth in turn.
    #[serde(skip_serializing_if = "empty")]
    pub splits: Vec<f64>,
    /// The score after each pass over the examples, for a network, of which the
    /// run made `ran`.
    #[serde(skip_serializing_if = "empty")]
    pub passes: Vec<StudyPass>,
    #[serde(skip_serializing_if = "empty")]
    pub ran: usize,
    /// The run made up rows of rare answers to learn from (see
    /// `Settings::balance`) and the study didn't, so its scores are of the real
    /// rows alone.
    #[serde(skip_serializing_if = "empty")]
    pub unbalanced: bool,
    /// The date column the run kept its latest examples aside by; the splits
    /// are still picked at random.
    #[serde(skip_serializing_if = "empty")]
    pub by_date: String,
}

/// A score after learning from this many examples: on those kept aside, and on
/// those it learned from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StudyPoint {
    pub rows: usize,
    pub test: f64,
    pub learned: f64,
}

/// A score after this many passes over the examples.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StudyPass {
    pub pass: usize,
    pub test: f64,
    pub learned: f64,
}

/// A label's scored examples by the chance the model gave it: place i of `real`
/// counts those that really had the label with a chance of i% to under i + 1%,
/// and of `other` the rest; the last step also holds 100%.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Curve {
    pub label: String,
    #[serde(deserialize_with = "or_empty")]
    pub real: Vec<i64>,
    #[serde(deserialize_with = "or_empty")]
    pub other: Vec<i64>,
}

/// How a model did on one label.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClassScore {
    pub label: String,
    pub precision: f64,
    pub recall: f64,
    pub f1: f64,
    /// A box-finding model's average precision on this label, a box counting
    /// right when it overlaps the real one by half.
    #[serde(skip_serializing_if = "empty")]
    pub ap: f64,
    /// The chance that, of one example with this label and one without, the
    /// model gives this label the higher chance, ties counting half: 0.5 is
    /// guessing, 1 always right.
    #[serde(skip_serializing_if = "empty")]
    pub auc: f64,
    /// How many examples really had this label.
    pub support: i64,
}

/// One real answer and the model's guess.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Point {
    pub real: f64,
    pub guess: f64,
}

/// What the training page draws of a table run, from its own rows and model:
/// what it read, how it split them, and how its kind of model learned.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Story {
    /// The rows it learned from, and those kept aside for scoring, the latest
    /// by `kept_by` when that names a date column.
    pub rows: usize,
    #[serde(skip_serializing_if = "empty")]
    pub kept: usize,
    #[serde(rename = "keptBy", skip_serializing_if = "empty")]
    pub kept_by: String,
    /// The columns it learned from.
    #[serde(deserialize_with = "or_empty")]
    pub columns: Vec<StoryColumn>,
    /// A number answer's column, and its average; else `labels` are the
    /// answers, `shares` how common each is in the learning rows, and `focus`
    /// the one the pictures follow.
    #[serde(skip_serializing_if = "empty")]
    pub answer: String,
    #[serde(skip_serializing_if = "empty")]
    pub mean: f64,
    #[serde(skip_serializing_if = "empty")]
    pub labels: Vec<String>,
    #[serde(skip_serializing_if = "empty")]
    pub shares: Vec<f64>,
    #[serde(skip_serializing_if = "empty")]
    pub focus: usize,
    /// The kind of model it kept: "boost", "forest", "linear", "svm", "knn",
    /// "bayes" or "stack".
    #[serde(skip_serializing_if = "empty")]
    pub family: String,
    /// A tree model's trees, and the top levels of its first few.
    #[serde(skip_serializing_if = "empty")]
    pub trees: usize,
    #[serde(skip_serializing_if = "empty")]
    pub drawn: Vec<StoryTree>,
    /// A weighted sum's biggest pulls.
    #[serde(skip_serializing_if = "empty")]
    pub weights: Vec<StoryWeight>,
    /// Learning rows placed on two number columns.
    #[serde(skip_serializing_if = "empty")]
    pub map: Option<StoryMap>,
    /// How the first example's values change the chance of the focus answer.
    #[serde(skip_serializing_if = "empty")]
    pub clues: Vec<StoryClue>,
    /// A few learning rows the pictures follow.
    #[serde(skip_serializing_if = "empty")]
    pub examples: Vec<StoryRow>,
}

/// A column a model learned from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoryColumn {
    pub name: String,
    pub kind: String,
}

/// The top of one tree. Node 0 is the root; `paths` are the node each example
/// ends at.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoryTree {
    #[serde(deserialize_with = "or_empty")]
    pub nodes: Vec<StoryNode>,
    #[serde(skip_serializing_if = "empty")]
    pub paths: Vec<usize>,
}

/// One question of a tree, or an end (left and right -1). A row goes left when
/// its `column` is at most `at`; for a category, when its value is one of
/// `any_of`, or when it isn't `is`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoryNode {
    #[serde(skip_serializing_if = "empty")]
    pub column: String,
    #[serde(skip_serializing_if = "empty")]
    pub at: f64,
    #[serde(rename = "in", skip_serializing_if = "empty")]
    pub any_of: Vec<String>,
    #[serde(skip_serializing_if = "empty")]
    pub is: String,
    pub left: i64,
    pub right: i64,
    /// The learning rows that reach it, of a sample, and their average answer,
    /// or share with the focus answer.
    pub rows: usize,
    pub value: f64,
}

/// How much a column pulls the answer: for a number, for a change of `per`; for
/// a category, for being `value`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoryWeight {
    pub column: String,
    #[serde(skip_serializing_if = "empty")]
    pub value: String,
    #[serde(skip_serializing_if = "empty")]
    pub per: String,
    pub weight: f64,
}

/// Rows placed on two columns.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoryMap {
    pub x: String,
    pub y: String,
    #[serde(deserialize_with = "or_empty")]
    pub points: Vec<StoryPoint>,
}

/// One row on a map, with its answer, or 1 for the focus answer and 0 for
/// another.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoryPoint {
    pub x: f64,
    pub y: f64,
    pub a: f64,
}

/// One value of a row and how many times as likely the focus answer is among
/// rows like it. A number is "like it" when on the same side of the column's
/// mean.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoryClue {
    pub column: String,
    pub value: String,
    #[serde(skip_serializing_if = "empty")]
    pub above: bool,
    #[serde(skip_serializing_if = "empty")]
    pub mean: String,
    pub times: f64,
}

/// One example: its cells, one per column, its real answer, and the model's:
/// the number, or the chance of the focus answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StoryRow {
    #[serde(deserialize_with = "or_empty")]
    pub cells: Vec<String>,
    pub answer: String,
    pub guess: f64,
}

impl Report {
    /// The report as the database keeps it.
    pub fn to_json(&self) -> String {
        json::write(self)
    }

    /// A stored report; None when there is none.
    pub fn from_json(b: &str) -> Option<Report> {
        serde_json::from_str(b)
            .ok()
            .filter(|r: &Report| !r.kind.is_empty())
    }

    /// Whether the model of a run with this report and settings s learned from
    /// every example in the end, those kept aside too. Of a run that left no
    /// report, that it was asked to is all there is to go by.
    pub fn knows_all(&self, s: &Settings) -> bool {
        self.learned_all || (self.kind.is_empty() && s.learn_all)
    }

    /// The date column whose latest rows the run kept aside, "" when it picked
    /// them at random. None when it doesn't say: of a run from before there were
    /// tickets only the story does, and not every kind has one.
    pub fn latest_by(&self) -> Option<&str> {
        if self.last_ticket > 0 || !self.kept_by.is_empty() {
            return Some(&self.kept_by);
        }
        self.story.as_ref().map(|s| s.kept_by.as_str())
    }

    /// The report with the parts a kind made itself put in, each by its
    /// name in the JSON.
    pub(crate) fn with_parts(self, parts: &Map<String, Value>) -> Report {
        if parts.is_empty() {
            return self;
        }
        let whole = match serde_json::to_value(&self) {
            Ok(Value::Object(mut m)) => {
                m.extend(parts.iter().map(|(k, v)| (k.clone(), v.clone())));
                Value::Object(m)
            }
            _ => return self,
        };
        serde_json::from_value(whole).unwrap_or(self)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_report_is_written() {
        let r = Report {
            kind: "class".into(),
            examples: 40,
            accuracy: 1.0,
            classes: vec![ClassScore {
                label: "yes".into(),
                support: 3,
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            r.to_json(),
            r#"{"kind":"class","examples":40,"ms_per_example":0,"size_bytes":0,"accuracy":1,"classes":[{"label":"yes","precision":0,"recall":0,"f1":0,"support":3}]}"#
        );
        assert_eq!(Report::from_json(&r.to_json()), Some(r));
        assert_eq!(Report::from_json("{}"), None);
    }

    #[test]
    fn a_kinds_own_parts_are_put_in() {
        let mut parts = Map::new();
        parts.insert("plan_value".into(), Value::from(2.5));
        parts.insert("kind".into(), Value::from("plan"));
        let r = Report::default().with_parts(&parts);
        assert_eq!((r.kind.as_str(), r.plan_value), ("plan", 2.5));
    }
}
