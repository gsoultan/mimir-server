// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Kinds that read a table's cells, taught here from the tables the Go server
//! taught them from. Each must come out about as good, by the figures it
//! reports itself.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use common::{one, Fixture};
use mimir_arch::kinds::learner;
use mimir_arch::learner::{ByCells, How, Learned};
use mimir_arch::{Cells, Module, Tensors, Unwatched};

/// A kind taught again from its fixture's table.
struct Taught {
    go: Fixture,
    learned: Learned,
    /// As it is opened again from its file.
    model: Arc<dyn Module>,
}

/// Teaches the kind called name; None when its fixture isn't here.
fn teach(name: &str) -> Option<Taught> {
    let go = one(name)?;
    let also = go.settings["Also"].as_str().unwrap_or("");
    let cells = Cells {
        also: also.lines().map(str::to_owned).collect(),
        ..go.cells()
    };
    let l = learner(name).expect("a learner");
    let How::Cells(ByCells { learn: fit, .. }) = l.how else {
        panic!("{name} doesn't read cells")
    };
    let learned = fit(&cells, &Unwatched).unwrap();
    let kept = Tensors::read(&learned.model.write().unwrap()).unwrap();
    let model = (l.build)(kept.shape().unwrap(), &kept).unwrap();
    assert_eq!(
        model.width(),
        width(&learned),
        "{name}: the numbers it reads"
    );
    Some(Taught { go, learned, model })
}

/// How many numbers the columns of a model encode to.
fn width(l: &Learned) -> usize {
    l.columns
        .iter()
        .map(mimir_data::schema::Column::width)
        .sum()
}

impl Taught {
    /// The figure called name Go reported while it learned.
    fn go_figure(&self, name: &str) -> f64 {
        self.go.history[0][name].as_f64().expect("a figure")
    }

    /// The questions and answers are named.
    fn same_names(&self) {
        assert_eq!(self.learned.labels, self.go.spec.labels, "labels");
        assert_eq!(self.learned.columns, self.go.columns, "columns");
    }

    /// The most an answer is off Go's to the fixture's questions, for one
    /// that learns the same way every time.
    fn off(&self) -> f32 {
        let mut worst = 0f32;
        for q in &self.go.asked {
            let mine = self.model.ask(&q.input).unwrap();
            assert_eq!(mine.len(), q.output.len());
            for (a, b) in mine.iter().zip(&q.output) {
                worst = worst.max((a - b).abs() / b.abs().max(1.0));
            }
        }
        worst
    }
}

#[test]
fn recommend() {
    let Some(t) = teach("recommend") else { return };
    t.same_names();
    let (mine, go) = (t.learned.accuracy, t.go_figure("accuracy"));
    println!("recommend: {mine:.4} found, Go's {go:.4}");
    assert!(mine > go - 0.05, "{mine}, Go's {go}");
}

#[test]
fn recommend_nearby() {
    let Some(t) = teach("recommend-nearby") else {
        return;
    };
    t.same_names();
    let (mine, go) = (t.learned.accuracy, t.go_figure("accuracy"));
    println!(
        "recommend-nearby: {mine:.4} found, Go's {go:.4}; off by {}",
        t.off()
    );
    assert!((mine - go).abs() < 1e-9, "{mine}, Go's {go}");
    assert!(t.off() < 1e-4);
}

#[test]
fn forecast() {
    let Some(t) = teach("forecast") else { return };
    t.same_names();
    let (mine, go) = (t.learned.mae, t.go_figure("mae"));
    println!(
        "forecast: off by {mine:.4}, Go's {go:.4}; from Go's answers {}",
        t.off()
    );
    assert!(mine < go * 1.1, "{mine}, Go's {go}");
}

#[test]
fn unusual_days() {
    let Some(t) = teach("unusual-days") else {
        return;
    };
    t.same_names();
    let (mine, go) = (t.learned.mae, t.go_figure("mae"));
    println!(
        "unusual-days: off by {mine}, Go's {go}; from Go's answers {}",
        t.off()
    );
    assert!((mine - go).abs() < 1e-9, "{mine}, Go's {go}");
    assert!(t.off() < 1e-5);
}

#[test]
fn goes_together() {
    let Some(t) = teach("goes-together") else {
        return;
    };
    t.same_names();
    let (mine, go) = (t.learned.accuracy, t.go_figure("accuracy"));
    println!(
        "goes-together: {mine} found, Go's {go}; from Go's answers {}",
        t.off()
    );
    assert!((mine - go).abs() < 1e-9, "{mine}, Go's {go}");
    assert!(t.off() < 1e-5);
}

#[test]
fn text_topics() {
    let Some(t) = teach("text-topics") else {
        return;
    };
    t.same_names();
    let (mine, go) = (t.learned.accuracy, t.go_figure("accuracy"));
    println!(
        "text-topics: {mine} right, Go's {go}; from Go's answers {}",
        t.off()
    );
    assert!((mine - go).abs() < 1e-9, "{mine}, Go's {go}");
    assert!(t.off() < 1e-3);
}

#[test]
fn map_rows() {
    let Some(t) = teach("map-rows") else { return };
    t.same_names();
    let (mine, go) = (t.learned.accuracy, t.go_figure("accuracy"));
    println!(
        "map-rows: shows {mine}, Go's {go}; from Go's answers {}",
        t.off()
    );
    assert!((mine - go).abs() < 1e-5, "{mine}, Go's {go}");
    assert!(t.off() < 1e-3);
    // The picture is Go's too, but for the run's own time and size.
    let (mine, go) = (&t.learned.report, &t.go.report);
    for key in ["kind", "examples", "on_training", "across", "up", "tag"] {
        assert_eq!(mine[key], go[key], "{key}");
    }
    let (mine, go) = (
        mine["spots"].as_array().unwrap(),
        go["spots"].as_array().unwrap(),
    );
    assert_eq!(mine.len(), go.len());
    for (a, b) in mine.iter().zip(go) {
        assert_eq!(a["tag"], b["tag"]);
        for side in ["x", "y"] {
            let off = a[side].as_f64().unwrap() - b[side].as_f64().unwrap();
            assert!(off.abs() < 1e-3, "{a}, Go's {b}");
        }
    }
}

#[test]
fn plan_ahead() {
    let Some(t) = teach("plan-ahead") else { return };
    t.same_names();
    let figure = |of: &serde_json::Value| of.as_f64().unwrap();
    let (mine, go) = (&t.learned.report, &t.go.report);
    for (name, v) in mine {
        println!("plan-ahead: {name} {v}, Go's {}", go[name]);
    }
    // What was done is the same journeys kept aside.
    assert_eq!(
        (&mine["kind"], &mine["examples"]),
        (&go["kind"], &go["examples"])
    );
    for name in ["plan_logged", "plan_steps"] {
        assert!(
            (figure(&mine[name]) - figure(&go[name])).abs() < 1e-9,
            "{name}"
        );
    }
    // The plan is as good, by an estimate each made its own way.
    let (value, best) = (figure(&mine["plan_value"]), figure(&go["plan_value"]));
    assert!((value - best).abs() < 0.1 * best, "{value}, Go's {best}");
    assert!(figure(&mine["plan_low"]) < value && value < figure(&mine["plan_high"]));
}

#[test]
fn pull_details() {
    let Some(t) = teach("pull-details") else {
        return;
    };
    t.same_names();
    let (mine, go) = (t.learned.accuracy, t.go_figure("accuracy"));
    println!("pull-details: {mine} of the details found, Go's {go}");
    assert!((mine - go).abs() < 1e-9, "{mine}, Go's {go}");
}
