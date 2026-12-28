// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A stored report (internal/store's `Report`, kept as JSON) as the API
//! sends it: Go's `reportOf`, `reportProto`, `storyProto` and `fillBases`.

use mimir_api::mimir::v1 as pb;
use serde_json::Value;

fn f(v: &Value, k: &str) -> f64 {
    v[k].as_f64().unwrap_or(0.0)
}

fn i(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap_or(0)
}

fn i32_of(v: &Value, k: &str) -> i32 {
    i32::try_from(i(v, k)).unwrap_or(0)
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").to_owned()
}

fn b(v: &Value, k: &str) -> bool {
    v[k].as_bool().unwrap_or(false)
}

fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn strs(v: &Value, k: &str) -> Vec<String> {
    arr(v, k)
        .iter()
        .map(|x| x.as_str().unwrap_or("").to_owned())
        .collect()
}

fn floats(v: &Value, k: &str) -> Vec<f64> {
    arr(v, k)
        .iter()
        .map(|x| x.as_f64().unwrap_or(0.0))
        .collect()
}

fn ints(v: &Value) -> Vec<i64> {
    v.as_array()
        .map(|a| a.iter().map(|x| x.as_i64().unwrap_or(0)).collect())
        .unwrap_or_default()
}

/// Go's `reportOf` then `reportProto`: none when nothing is stored.
pub fn proto(v: &Value) -> Option<pb::RunReport> {
    let kind = s(v, "kind");
    if kind.is_empty() {
        return None;
    }
    let mut out = pb::RunReport {
        kind,
        examples: i(v, "examples"),
        on_training: b(v, "on_training"),
        millis_per_example: f(v, "ms_per_example"),
        size_bytes: i(v, "size_bytes"),
        accuracy: f(v, "accuracy"),
        macro_f1: f(v, "macro_f1"),
        log_loss: f(v, "log_loss"),
        mae: f(v, "mae"),
        rmse: f(v, "rmse"),
        r2: f(v, "r2"),
        within10: f(v, "within10"),
        k: i32_of(v, "k"),
        hit_at: floats(v, "hit_at"),
        mrr: f(v, "mrr"),
        ndcg: f(v, "ndcg"),
        made: i(v, "made"),
        left: i(v, "left"),
        parts: i32_of(v, "parts"),
        skipped: i(v, "skipped"),
        benchmark: i(v, "benchmark"),
        taught_rows: i(v, "taught_rows"),
        held_back: i(v, "held_back"),
        query_seen: i(v, "query_seen"),
        query_kept: i(v, "query_kept"),
        learned_all: b(v, "learned_all"),
        accuracy_low: f(v, "accuracy_low"),
        accuracy_high: f(v, "accuracy_high"),
        mae_low: f(v, "mae_low"),
        mae_high: f(v, "mae_high"),
        baseline: f(v, "baseline"),
        baseline_label: s(v, "baseline_label"),
        copies: i(v, "copies"),
        ap50: f(v, "ap50"),
        ap75: f(v, "ap75"),
        tokens: i(v, "tokens"),
        before_accuracy: f(v, "before_accuracy"),
        before_loss: f(v, "before_loss"),
        learned: ints(&v["learned"]),
        plan_logged: f(v, "plan_logged"),
        plan_value: f(v, "plan_value"),
        plan_low: f(v, "plan_low"),
        plan_high: f(v, "plan_high"),
        plan_effective: f(v, "plan_effective"),
        plan_agrees: f(v, "plan_agrees"),
        plan_steps: f(v, "plan_steps"),
        across: strs(v, "across"),
        up: strs(v, "up"),
        tag: s(v, "tag"),
        shown: f(v, "shown"),
        mape: f(v, "mape"),
        base_mae: f(v, "base_mae"),
        base_rmse: f(v, "base_rmse"),
        base_mape: f(v, "base_mape"),
        base_within10: f(v, "base_within10"),
        balanced_accuracy: f(v, "balanced_accuracy"),
        auc: f(v, "auc"),
        base_log_loss: f(v, "base_log_loss"),
        ..pb::RunReport::default()
    };
    let t = &v["taught"];
    if t.is_object() {
        out.taught = Some(pb::TaughtScores {
            examples: i(t, "examples"),
            accuracy: f(t, "accuracy"),
            balanced_accuracy: f(t, "balanced_accuracy"),
            mae: f(t, "mae"),
            r2: f(t, "r2"),
        });
    }
    let m = &v["method"];
    if m.is_object() {
        out.method = Some(pb::SearchMethod {
            kind: s(m, "kind"),
            trees: i32_of(m, "trees"),
            metric: s(m, "metric"),
            parts: arr(m, "parts")
                .iter()
                .map(|p| pb::SearchPart {
                    kind: s(p, "kind"),
                    weight: f(p, "weight"),
                    trees: i32_of(p, "trees"),
                })
                .collect(),
            trials: arr(m, "trials")
                .iter()
                .map(|t| pb::SearchTrial {
                    kind: s(t, "kind"),
                    settings: t["settings"]
                        .as_object()
                        .map(|o| {
                            o.iter()
                                .map(|(k, x)| (k.clone(), x.as_f64().unwrap_or(0.0)))
                                .collect()
                        })
                        .unwrap_or_default(),
                    score: f(t, "score"),
                    plain: f(t, "plain"),
                    millis: i(t, "ms"),
                    failed: b(t, "failed"),
                })
                .collect(),
        });
    }
    out.story = story(&v["story"]);
    out.spots = arr(v, "spots")
        .iter()
        .map(|p| pb::MapSpot {
            x: f(p, "x"),
            y: f(p, "y"),
            tag: s(p, "tag"),
        })
        .collect();
    out.classes = arr(v, "classes")
        .iter()
        .map(|c| pb::ClassScore {
            label: s(c, "label"),
            precision: f(c, "precision"),
            recall: f(c, "recall"),
            f1: f(c, "f1"),
            support: i(c, "support"),
            ap: f(c, "ap"),
            auc: f(c, "auc"),
        })
        .collect();
    out.confusion = arr(v, "confusion")
        .iter()
        .map(|r| pb::ConfusionRow { counts: ints(r) })
        .collect();
    out.points = arr(v, "points")
        .iter()
        .map(|p| pb::GuessPoint {
            real: f(p, "real"),
            guess: f(p, "guess"),
        })
        .collect();
    out.curves = arr(v, "curves")
        .iter()
        .map(|c| pb::AnswerCurve {
            label: s(c, "label"),
            real: ints(&c["real"]),
            other: ints(&c["other"]),
        })
        .collect();
    let g = &v["groups"];
    if g.is_object() {
        out.groups = Some(pb::GroupReport {
            rows: i(g, "rows"),
            chosen: i32_of(g, "chosen"),
            forced: b(g, "forced"),
            kept: f(g, "kept"),
            fits: arr(g, "fits")
                .iter()
                .map(|x| pb::GroupFit {
                    k: i32_of(x, "k"),
                    score: f(x, "score"),
                    method: s(x, "method"),
                })
                .collect(),
            groups: arr(g, "groups")
                .iter()
                .map(|x| pb::GroupSummary {
                    name: s(x, "name"),
                    rows: i(x, "rows"),
                    fit: f(x, "fit"),
                    fit_bins: ints(&x["fit_bins"]),
                    traits: arr(x, "traits")
                        .iter()
                        .map(|t| pb::GroupTrait {
                            column: s(t, "column"),
                            kind: s(t, "kind"),
                            value: s(t, "value"),
                            group: f(t, "group"),
                            all: f(t, "all"),
                            z: f(t, "z"),
                        })
                        .collect(),
                })
                .collect(),
            #[allow(clippy::cast_possible_truncation)]
            points: arr(g, "points")
                .iter()
                .map(|p| pb::GroupPoint {
                    x: f(p, "x") as f32,
                    y: f(p, "y") as f32,
                    group: i32_of(p, "group"),
                    fit: f(p, "fit") as f32,
                })
                .collect(),
        });
    }
    let st = &v["study"];
    if st.is_object() {
        out.study = Some(pb::StudyReport {
            fits: i32_of(st, "fits"),
            splits: floats(st, "splits"),
            ran: i32_of(st, "ran"),
            unbalanced: b(st, "unbalanced"),
            by_date: s(st, "by_date"),
            curve: arr(st, "curve")
                .iter()
                .map(|p| pb::StudyPoint {
                    rows: i(p, "rows"),
                    test: f(p, "test"),
                    learned: f(p, "learned"),
                })
                .collect(),
            passes: arr(st, "passes")
                .iter()
                .map(|p| pb::StudyPass {
                    pass: i32_of(p, "pass"),
                    test: f(p, "test"),
                    learned: f(p, "learned"),
                })
                .collect(),
        });
    }
    fill_bases(&mut out);
    Some(out)
}

/// Go's `storyProto`.
fn story(v: &Value) -> Option<pb::RunStory> {
    if !v.is_object() {
        return None;
    }
    let m = &v["map"];
    Some(pb::RunStory {
        rows: i(v, "rows"),
        kept: i(v, "kept"),
        kept_by: s(v, "keptBy"),
        answer: s(v, "answer"),
        mean: f(v, "mean"),
        labels: strs(v, "labels"),
        shares: floats(v, "shares"),
        focus: i32_of(v, "focus"),
        family: s(v, "family"),
        trees: i32_of(v, "trees"),
        columns: arr(v, "columns")
            .iter()
            .map(|c| pb::StoryColumn {
                name: s(c, "name"),
                kind: s(c, "kind"),
            })
            .collect(),
        drawn: arr(v, "drawn")
            .iter()
            .map(|t| pb::StoryTree {
                nodes: arr(t, "nodes")
                    .iter()
                    .map(|n| pb::StoryNode {
                        column: s(n, "column"),
                        at: f(n, "at"),
                        r#in: strs(n, "in"),
                        is: s(n, "is"),
                        left: i32_of(n, "left"),
                        right: i32_of(n, "right"),
                        rows: i(n, "rows"),
                        value: f(n, "value"),
                    })
                    .collect(),
                paths: ints(&t["paths"])
                    .into_iter()
                    .map(|p| i32::try_from(p).unwrap_or(0))
                    .collect(),
            })
            .collect(),
        weights: arr(v, "weights")
            .iter()
            .map(|w| pb::StoryWeight {
                column: s(w, "column"),
                value: s(w, "value"),
                per: s(w, "per"),
                weight: f(w, "weight"),
            })
            .collect(),
        map: m.is_object().then(|| pb::StoryMap {
            x: s(m, "x"),
            y: s(m, "y"),
            points: arr(m, "points")
                .iter()
                .map(|p| pb::StoryPoint {
                    x: f(p, "x"),
                    y: f(p, "y"),
                    a: f(p, "a"),
                })
                .collect(),
        }),
        clues: arr(v, "clues")
            .iter()
            .map(|c| pb::StoryClue {
                column: s(c, "column"),
                value: s(c, "value"),
                above: b(c, "above"),
                mean: s(c, "mean"),
                times: f(c, "times"),
            })
            .collect(),
        examples: arr(v, "examples")
            .iter()
            .map(|e| pb::StoryRow {
                cells: strs(e, "cells"),
                answer: s(e, "answer"),
                guess: f(e, "guess"),
            })
            .collect(),
    })
}

/// Go's `fillBases`: for reports kept before they held them, the scores
/// to judge a model against that its other scores give exactly.
#[allow(clippy::cast_precision_loss)]
fn fill_bases(out: &mut pb::RunReport) {
    if out.base_rmse == 0.0 && out.rmse > 0.0 && out.r2 < 1.0 {
        out.base_rmse = out.rmse / (1.0 - out.r2).sqrt();
    }
    if out.kind != "class" && out.kind != "ranked" {
        return;
    }
    if out.balanced_accuracy == 0.0 {
        let (mut sum, mut n) = (0.0, 0);
        for c in &out.classes {
            if c.support > 0 {
                sum += c.recall;
                n += 1;
            }
        }
        if n > 0 {
            out.balanced_accuracy = sum / f64::from(n);
        }
    }
    if out.auc == 0.0 {
        if out.classes.len() == 2 {
            out.auc = out.classes.get(1).map_or(0.0, |c| c.auc);
        } else {
            let (mut sum, mut n) = (0.0, 0);
            for c in &out.classes {
                if c.auc > 0.0 {
                    sum += c.auc;
                    n += 1;
                }
            }
            if n > 0 {
                out.auc = sum / f64::from(n);
            }
        }
    }
    if out.base_log_loss == 0.0 {
        let total: f64 = out.classes.iter().map(|c| c.support as f64).sum();
        for c in &out.classes {
            if c.support > 0 && total > 0.0 {
                let p = c.support as f64 / total;
                out.base_log_loss -= p * p.ln();
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn nothing_stored_is_no_report() {
        assert!(proto(&serde_json::json!({})).is_none());
    }

    #[test]
    fn bases_are_filled_in() {
        let r = proto(&serde_json::json!({
            "kind": "class", "examples": 10, "ms_per_example": 0.5, "size_bytes": 9,
            "accuracy": 0.8,
            "classes": [
                {"label": "no", "precision": 1, "recall": 0.5, "f1": 0.6, "support": 2, "auc": 0.7},
                {"label": "yes", "precision": 1, "recall": 1, "f1": 1, "support": 8, "auc": 0.9}
            ]
        }))
        .unwrap();
        assert_eq!(r.examples, 10);
        assert_eq!(r.balanced_accuracy, 0.75);
        assert_eq!(r.auc, 0.9);
        let want = -(0.2f64 * 0.2f64.ln() + 0.8 * 0.8f64.ln());
        assert!((r.base_log_loss - want).abs() < 1e-15);
        let n = proto(&serde_json::json!({"kind": "number", "rmse": 2.0, "r2": 0.75})).unwrap();
        assert_eq!(n.base_rmse, 4.0);
    }
}
