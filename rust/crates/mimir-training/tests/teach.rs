// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching from a table, from the upload to the model and its report.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fmt::Write;

use common::{large, open, settings, signs, table, table_error, task, taught, Heard};
use mimir_arch::{layers, Tensors};
use mimir_data::gorand::{Pcg, Rand};
use mimir_runtime::Map;
use mimir_training::report::Story;
use mimir_training::settings::TABLE_DEFAULTS;
use mimir_training::{fit, Base, Error, Follow, Nobody, Settings, Source, STOP_AFTER};

fn learned() -> Settings {
    settings(1, 64, 1e-3, 0.2)
}

/// Checks a run's story has what its kind draws.
fn check_story(name: &str, s: &Story) {
    assert!(
        s.rows >= 1000 && s.kept >= 200 && s.columns.len() == 3,
        "{name}: {s:?}"
    );
    assert!(
        s.examples.len() == 6 && !s.family.is_empty(),
        "{name}: {s:?}"
    );
    for e in &s.examples {
        assert!(e.cells.len() == 3 && !e.answer.is_empty(), "{name}: {e:?}");
    }
    match s.family.as_str() {
        "boost" | "forest" => {
            assert!(s.trees > 0, "{name}");
            let t = &s.drawn[0];
            let root = &t.nodes[0];
            assert!(!root.column.is_empty() && root.rows > 0 && t.paths.len() == 6);
            let below = |i: i64| t.nodes[usize::try_from(i).unwrap()].rows;
            assert_eq!(below(root.left) + below(root.right), root.rows);
        }
        "linear" => assert!(!s.weights.is_empty(), "{name}"),
        "knn" | "svm" => {
            let m = s.map.as_ref().unwrap();
            assert!(m.points.len() >= 100 && m.x != m.y, "{name}");
            assert!(
                m.x != "noise" && m.y != "noise",
                "{name}: the map uses noise"
            );
        }
        "bayes" => assert!(!s.clues.is_empty(), "{name}"),
        _ => {}
    }
    if name.starts_with("number-") {
        assert!(s.answer == "amount" && s.labels.is_empty());
    } else {
        assert!(s.labels.len() == 2 && s.shares.len() == 2);
    }
}

#[test]
fn every_kind_of_table_model_learns_and_answers() {
    for (name, least) in [
        ("table-boost", 0.9),
        ("table-xgboost", 0.9),
        ("table-forest", 0.9),
        ("table-linear", 0.4),
        ("table-auto", 0.9),
        ("table-svm", 0.9),
        ("table-knn", 0.85),
        ("table-bayes", 0.4),
        ("number-boost", 8.0),
        ("number-xgboost", 8.0),
        ("number-forest", 8.0),
        ("number-linear", 40.0),
        ("number-auto", 8.0),
        ("number-svm", 8.0),
        ("number-knn", 12.0),
    ] {
        let number = name.starts_with("number-");
        let target = if number { "amount" } else { "label" };
        let src = table(signs(1500, target, false), target);
        let heard = Heard::default();
        let got = fit(&task(name, &src, learned()), &heard).unwrap();
        assert!(got.history.len() == 1 && heard.all.lock().unwrap().len() >= 2);
        let e = got.history[0];
        let r = got.report.as_ref().unwrap();
        assert!(
            !r.on_training && r.examples > 0 && r.size_bytes > 0,
            "{name}"
        );
        if number {
            assert!(e.mae <= least, "{name}: off by {}", e.mae);
            assert!(r.kind == "number" && (r.mae - e.mae).abs() < 1e-3, "{name}");
        } else {
            assert!(e.accuracy >= least, "{name}: {} right", e.accuracy);
            assert!(r.kind == "class" && r.classes.len() == 2, "{name}");
            assert!((r.accuracy - e.accuracy).abs() < 1e-9, "{name}");
        }
        // It says how it did on the rows it learned from too, and an
        // automatic search what it kept and tried.
        assert!(r.taught.as_ref().unwrap().examples > 0, "{name}");
        match &r.method {
            Some(m) => {
                assert!(name.ends_with("-auto") && m.trials.len() >= 2);
                assert!(!m.kind.is_empty() && !m.metric.is_empty());
                assert!(m.kind != "stack" || m.parts.len() >= 2);
            }
            None => assert!(!name.ends_with("-auto")),
        }
        check_story(name, r.story.as_ref().unwrap());

        // The saved weights open as a model that answers alike.
        assert_eq!(got.features, ["a", "b", "noise"]);
        let out = open(name, &got)
            .ask(&[5.0, 5.0, 0.0, -5.0, 5.0, 0.0])
            .unwrap();
        if number {
            let near = |v: f32, want: f32| (v - want).abs() <= 8.0;
            let rough = name == "number-linear" || name == "number-knn";
            assert!(
                rough || near(out[0], 25.0) && near(out[1], -25.0),
                "{name}: {out:?}"
            );
        } else {
            let yes = got.spec.labels.iter().position(|l| l == "yes").unwrap();
            let rough = name == "table-linear" || name == "table-bayes";
            let right = out[yes] > out[1 - yes] && out[2 + yes] < out[3 - yes];
            assert!(rough || right, "{name}: {out:?}");
        }
    }
}

#[test]
fn trees_read_text() {
    let src = table(signs(300, "label", true), "label");
    let got = taught("table-boost", &src, learned());
    assert!(got.columns.iter().any(|c| c.kind == "text"));
    assert!(got.history[0].accuracy >= 0.85, "{:?}", got.history);
}

#[test]
fn a_run_can_learn_once_more_from_every_row() {
    let src = table(signs(1000, "label", false), "label");
    let one = taught("table-boost", &src, learned());
    let r = one.report.unwrap();
    assert_eq!(
        (r.taught_rows, r.held_back, r.learned_all),
        (800, 80, false)
    );
    assert_eq!(r.examples + r.copies, 200);
    let s = Settings {
        learn_all: true,
        ..learned()
    };
    let all = taught("table-boost", &src, s);
    let ra = all.report.unwrap();
    assert_eq!(
        (ra.taught_rows, ra.held_back, ra.learned_all),
        (1000, 100, true)
    );
    assert_eq!((ra.accuracy, ra.examples), (r.accuracy, r.examples));
    assert_ne!(all.weights, one.weights);
}

#[test]
fn a_bad_rule_or_table_says_so() {
    let src = table("a,b\n1,2\n", "");
    let e = fit(&task("table-boost", &src, learned()), &Nobody).unwrap_err();
    assert!(table_error(e).contains("at least 10 rows"));
    let src = table(signs(100, "label", false), "label");
    let e = fit(&task("number-boost", &src, learned()), &Nobody).unwrap_err();
    assert!(table_error(e).contains("a number model needs a number in every row"));
    // A table is nothing these can read.
    for name in ["reranker", "find-things", "photo-search"] {
        let e = fit(&task(name, &src, learned()), &Nobody).unwrap_err();
        println!("{name}: {e}");
        assert!(!matches!(e, Error::Broke(_)), "{name}: {e}");
    }
}

/// Answers that are coin flips: whatever a network learns beyond the first
/// epoch or two is the rows by heart, so the held-out loss climbs.
fn coins() -> Source {
    let mut csv = String::from("a,b,c,label\n");
    for i in 0..800u32 {
        let h = i.wrapping_mul(2_654_435_761) ^ 0x9e37_79b9;
        let label = ["yes", "no"][(h as usize >> 24) & 1];
        let (a, b, c) = (h % 97, (h >> 8) % 89, (h >> 16) % 83);
        writeln!(csv, "{a},{b},{c},{label}").unwrap();
    }
    table(csv, "label")
}

#[test]
fn a_network_keeps_its_best_epoch() {
    // One batch holds every row kept aside, so the loss of an epoch is the
    // report's.
    let s = settings(30, 100, 0.03, 0.125);
    let got = taught("table-mlp", &coins(), s.clone());
    let h = &got.history;
    let best = h
        .iter()
        .reduce(|b, e| if e.val_loss <= b.val_loss { e } else { b });
    let best = best.unwrap();
    assert!(
        h.len() < s.epochs && h.len() <= best.epoch + STOP_AFTER,
        "{h:?}"
    );
    assert!(h.iter().enumerate().all(|(i, e)| e.epoch == i + 1));
    assert!(best.epoch < h.len(), "it learned nothing by heart");
    let r = got.report.unwrap();
    assert!(
        (r.log_loss - best.val_loss).abs() < 1e-4,
        "{} {best:?}",
        r.log_loss
    );
}

#[test]
fn an_undesigned_network_has_the_usual_layers() {
    let mut csv = String::from("a,b,label\n");
    for i in 0..40 {
        writeln!(csv, "{i},{},{}", 40 - i, ["x", "y"][i % 2]).unwrap();
    }
    let src = table(csv, "");
    let s = settings(1, 8, 1e-3, 0.2);
    let got = taught("table-mlp", &src, s.clone());
    assert_eq!(got.spec.layers, layers::DEFAULT);
    let base = |weights: Vec<u8>| Base {
        weights: Map::from_bytes(&weights).unwrap(),
        labels: got.spec.labels.clone(),
        features: got.features.clone(),
        adapter: Vec::new(),
    };
    let again = |b: &Base| {
        let mut t = task("table-mlp", &src, s.clone());
        t.base = Some(b);
        fit(&t, &Nobody).unwrap()
    };
    let more = again(&base(got.weights.clone()));
    assert!(!more.fresh && more.spec.layers == layers::DEFAULT);

    // A model from before the usual layers carries none and keeps its
    // older shape when it goes on learning.
    let designed = Settings {
        layers: "dense:16,dense:16".into(),
        ..s.clone()
    };
    let old = taught("table-mlp", &src, designed);
    let mut t = Tensors::read(&old.weights).unwrap();
    t.notes.clear();
    let more = again(&base(t.write().unwrap()));
    assert!(!more.fresh && more.spec.layers.is_empty());

    // One that answers something else starts fresh, and says so.
    let mut other = base(got.weights.clone());
    other.labels[0] = "z".into();
    let more = again(&other);
    assert!(more.fresh && more.report.is_some());
}

#[test]
fn a_network_without_rows_aside_is_scored_on_its_own() {
    let s = settings(3, 32, 0.01, 0.0);
    let src = table(signs(400, "amount", false), "amount");
    let heard = Heard::default();
    let got = fit(&task("number-mlp", &src, s), &heard).unwrap();
    let last = got.history.last().unwrap();
    assert!(last.mae > 0.0 && got.history[0].mae == 0.0 && got.history.len() == 3);
    let r = got.report.unwrap();
    assert!(r.on_training && r.taught.is_none() && r.examples == 400);
    assert!((r.mae - last.mae).abs() < 1e-6);
    let heard = heard.all.into_inner().unwrap();
    assert_eq!((heard[0].0, heard.last().unwrap().0), (0, 3));
}

/// A folder of this test's own, gone when it ends.
struct Folder(std::path::PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("mimir-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Folder(dir)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Stops a run once it has finished so many epochs, and keeps its history.
struct Until(usize, std::sync::Mutex<Vec<mimir_training::Epoch>>);

impl Follow for Until {
    fn progress(&self, _: usize, _: usize, _: usize, h: &[mimir_training::Epoch]) {
        *self.1.lock().unwrap() = h.to_vec();
    }

    fn stopped(&self) -> bool {
        self.1.lock().unwrap().len() >= self.0
    }
}

#[test]
fn a_run_carried_on_ends_as_an_unbroken_one() {
    let src = coins();
    let s = settings(30, 64, 0.02, 0.125);
    let whole = taught("table-mlp", &src, s.clone());
    for stop in [1, 6] {
        let dir = Folder::new(&format!("carry-on-{stop}"));
        let mut t = task("table-mlp", &src, s.clone());
        t.checkpoints = Some(&dir.0);
        let until = Until(stop, Default::default());
        assert_eq!(fit(&t, &until).unwrap_err(), Error::Stopped);
        t.history = until.1.into_inner().unwrap();
        assert_eq!(t.history.len(), stop);
        let more = fit(&t, &Nobody).unwrap();
        let loss = |o: &mimir_training::Outcome| -> Vec<f64> {
            o.history.iter().map(|e| e.val_loss).collect()
        };
        assert_eq!(loss(&more), loss(&whole));
        assert!(more.weights == whole.weights, "stopped after {stop}");
    }
}

#[test]
fn a_checkpoint_of_another_network_is_thrown_away() {
    let dir = Folder::new("other");
    let src = table(signs(200, "label", false), "label");
    let s = settings(2, 32, 0.01, 0.2);
    std::fs::write(dir.0.join("checkpoint.fst"), b"not a checkpoint").unwrap();
    let mut t = task("table-mlp", &src, s.clone());
    t.checkpoints = Some(&dir.0);
    let got = fit(&t, &Nobody).unwrap();
    assert!(got.weights == taught("table-mlp", &src, s).weights);
}

/// A run may be carried on after its table changed, or after a benchmark was
/// made, whose rows it mustn't know: then also the model it went on from does.
/// What it learned until then goes.
#[test]
fn a_checkpoint_of_other_lessons_is_thrown_away() {
    let s = settings(5, 32, 0.01, 0.2);
    let [less, more] = [200, 220].map(|n| table(signs(n, "label", false), "label"));
    let known = taught("table-mlp", &less, s.clone());
    let base = Base {
        weights: Map::from_bytes(&known.weights).unwrap(),
        labels: known.spec.labels.clone(),
        features: known.features.clone(),
        adapter: Vec::new(),
    };
    for (name, src, from) in [("rows", &less, None), ("base", &more, Some(&base))] {
        let dir = Folder::new(&format!("other-{name}"));
        let mut t = task("table-mlp", src, s.clone());
        t.checkpoints = Some(&dir.0);
        t.base = from;
        let until = Until(3, Default::default());
        assert_eq!(fit(&t, &until).unwrap_err(), Error::Stopped);

        let mut t = task("table-mlp", &more, s.clone());
        t.checkpoints = Some(&dir.0);
        t.history = until.1.into_inner().unwrap();
        let got = fit(&t, &Nobody).unwrap();
        let anew = taught("table-mlp", &more, s.clone());
        assert!(got.weights == anew.weights, "{name}");
        assert_eq!(got.history.len(), anew.history.len());
    }
}

#[test]
fn a_big_batch_is_taken_in_parts_when_memory_is_short() {
    let src = table(large(1200), "label");
    let s = settings(2, 512, 5e-3, 0.2);
    let t = task("table-mlp", &src, s);
    let free = fit(&t, &Nobody).unwrap();
    let short = Heard {
        room: Some(1 << 20),
        ..Heard::default()
    };
    let tight = fit(&t, &short).unwrap();
    let off = free.history[1].val_loss - tight.history[1].val_loss;
    assert!(off.abs() < 1e-3, "{off}");
}

/// A table whose answer y is no less than 0: a sum of many columns when
/// smooth, which a network learns well from few rows, and otherwise a step
/// that changes with a category, which trees do.
fn either(smooth: bool) -> Source {
    let mut r = Rand::new(Pcg::new(4, 4));
    let mut b = String::from("a,b,c,d,e,f,k,y\n");
    for _ in 0..1500 {
        let x: Vec<f64> = (0..6).map(|_| r.float64()).collect();
        let sum: f64 = x.iter().zip(1..).map(|(x, i)| x * f64::from(i)).sum();
        let k = r.int_n(30);
        let y = match smooth {
            true => (10.0 * (sum - 8.0)).max(0.0),
            false if x[0] > 0.5 && k.is_multiple_of(2) => 0.0,
            false => ((k * 7) % 11) as f64 * 10.0,
        };
        for x in x {
            write!(b, "{x:.4},").unwrap();
        }
        writeln!(b, "k{k},{y:.3}").unwrap();
    }
    table(b, "y")
}

#[test]
fn the_better_of_trees_and_a_network_is_kept() {
    let s = Settings {
        epochs: 1,
        ..TABLE_DEFAULTS
    };
    for (smooth, want) in [(true, "network"), (false, "boost")] {
        let got = taught("number-either", &either(smooth), s.clone());
        let r = got.report.as_ref().unwrap();
        let m = r.method.as_ref().unwrap();
        assert!(m.kind == want && m.metric == "rmse" && m.trials.len() == 2);
        assert!(m.trials[0].kind == want && m.trials[0].score < m.trials[1].score);
        assert_eq!((got.history.len(), got.history[0].epoch), (1, 1));
        assert_eq!(r.held_back > 0, !smooth);
        // What is saved opens by the kind's name, whichever was kept, and
        // never answers below 0.
        let out = open("number-either", &got).ask(&vec![0.0; got.features.len()]);
        assert!(out.unwrap()[0] >= 0.0);
    }
}

#[test]
fn a_rule_keeps_the_trees() {
    let s = Settings {
        epochs: 1,
        rules: r#"{"a":"up"}"#.into(),
        ..TABLE_DEFAULTS
    };
    let got = taught("number-either", &either(true), s);
    assert!(got.report.unwrap().method.is_none());
}
