// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Jobs that keep learning: when the next pass comes, and whether what it
//! made replaces the model.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;
mod shelf;

use std::fmt::Write;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::Column;
use mimir_training::exam::Question;
use mimir_training::jobs::{Benchmark, Dataset, Job, JobStatus, Model, Origin, Sample};
use mimir_training::memory::{need_memory, BUDGET_SHARE};
use mimir_training::refresh::requery;
use mimir_training::renew::score_base;
use mimir_training::runner::Fit;
use mimir_training::settings::TABLE_DEFAULTS;
use mimir_training::{fit, Base, Epoch, Outcome, Report, Runner, Settings};
use shelf::{Office, Shelf};

const HOUR: u64 = 60 * 60;

/// n fruits in two clouds: apples up and to the right, pears down and to
/// the left; the other way round when they are mixed up.
fn fruit(n: usize, mixed_up: bool) -> String {
    let mut r = Rand::new(Pcg::new(7, 7));
    let mut b = String::from("width,height,kind\n");
    for i in 0..n {
        let at = if i % 2 == 0 { 1.0 } else { -1.0 };
        let mut near = || at + r.norm_float64() * 0.2;
        let (w, h) = (near(), near());
        let kind = if (at > 0.0) == mixed_up {
            "pear"
        } else {
            "apple"
        };
        writeln!(b, "{w:.3},{h:.3},{kind}").unwrap();
    }
    b
}

/// A store whose dataset comes from a query that gives so many fruits.
fn office(n: usize) -> Arc<Office> {
    let o = Office::with(fruit(n, false), "kind", Origin::Query);
    gives(&o, fruit(n, false));
    o
}

fn gives(o: &Office, rows: String) {
    o.shelf().query = Some((rows.into_bytes(), None));
}

fn quick() -> Settings {
    Settings {
        epochs: 8,
        learning_rate: 0.01,
        ..TABLE_DEFAULTS
    }
}

fn hours(n: u64) -> Duration {
    Duration::from_secs(n * HOUR)
}

/// Has every run made with this share right, one after the other.
fn scoring(scores: &[f64]) -> Box<Fit> {
    let left = Mutex::new(scores.to_vec());
    Box::new(move |_, _| {
        Ok(Outcome {
            weights: b"weights".to_vec(),
            history: vec![Epoch {
                epoch: 1,
                accuracy: left.lock().unwrap().remove(0),
                ..Epoch::default()
            }],
            report: Some(Report {
                last_ticket: 1,
                ..Report::default()
            }),
            ..Outcome::default()
        })
    })
}

#[test]
fn a_job_learns_again_when_it_is_due() {
    let o = office(200);
    let first = o.queue("table-mlp", |j| {
        j.settings = quick();
        j.repeat_seconds = 24 * HOUR as i64;
    });
    let r = o.runner(None);
    r.tick();
    let (m, file) = o.shelf().models[0].clone();
    assert!(m.accuracy >= 0.9, "{}", m.accuracy);
    // Nothing is due yet.
    r.tick();
    assert_eq!(o.shelf().jobs.len(), 1);

    // A day later, with new rows, the next pass fetches them and goes on
    // from the model, keeping its id.
    gives(&o, fruit(300, false));
    o.later(hours(25));
    r.tick();
    let shelf = o.shelf();
    let [was, next] = &shelf.jobs[..] else {
        panic!("{} jobs", shelf.jobs.len());
    };
    assert_eq!((was.repeat_seconds, next.repeat_seconds), (0, 86_400));
    assert_eq!((&next.parent_id, &next.base_model_id), (&first, &m.id));
    assert_eq!((next.status, &next.model_id), (JobStatus::Succeeded, &m.id));
    assert_eq!((next.trained_rows, shelf.datasets["d"].0.rows), (300, 300));
    let says = "Updated the model with what it learned from the latest examples: 100% right on the examples kept aside, where the previous version got 100%. This pass is version 2.";
    assert_eq!(next.note, says);
    assert_eq!(shelf.models.len(), 1);
    assert_ne!(shelf.models[0].1, file);
    assert_eq!(shelf.versions, [(m.id, true, String::new())]);
}

#[test]
fn a_job_waits_for_new_rows() {
    let o = office(200);
    let id = o.queue("table-mlp", |j| {
        j.repeat_seconds = 900;
        j.min_new_rows = 50;
        j.trained_rows = 200;
    });
    let r = o.taught_by(scoring(&[0.9, 0.9]));
    r.tick();
    let look = |after: u64| {
        o.later(Duration::from_secs(after * 60));
        r.tick();
        let shelf = o.shelf();
        let says = shelf.checks.get(&id).cloned().unwrap_or_default();
        (shelf.jobs.len(), says)
    };
    let waits = |n: usize| format!("{n} new rows since the last pass; it waits for 50.");
    assert_eq!(look(20), (1, waits(0)));
    // It doesn't look again at once.
    gives(&o, fruit(230, false));
    assert_eq!(look(0), (1, waits(0)));
    assert_eq!(look(16), (1, waits(30)));
    // The source is away, or memory short.
    let rows = o.shelf().query.take();
    let says = "Couldn't fetch new rows (no such host); it will look again.";
    assert_eq!(look(16), (1, says.to_owned()));
    o.shelf().query = rows;
    o.free.store(false, Ordering::SeqCst);
    let says =
        "The server was short of memory to fetch new rows, so it will look again in a few minutes.";
    assert_eq!(look(16), (1, says.to_owned()));
    o.free.store(true, Ordering::SeqCst);
    gives(&o, fruit(260, false));
    assert_eq!(look(6).0, 2);
    let next = o.shelf().jobs[1].clone();
    assert_eq!((&*next.parent_id, next.trained_rows), (&*id, 260));
    assert_eq!((next.min_new_rows, next.repeat_seconds), (50, 900));
    assert_eq!(next.status, JobStatus::Succeeded);
}

/// A job that waits for nothing learns from the rows it has when it can't
/// fetch new ones.
#[test]
fn a_pass_goes_on_without_new_rows() {
    let o = office(200);
    o.queue("table-mlp", |j| j.repeat_seconds = HOUR as i64);
    let r = o.taught_by(scoring(&[0.9, 0.9]));
    r.tick();
    o.shelf().query = None;
    o.later(hours(2));
    r.tick();
    let next = o.shelf().jobs[1].clone();
    assert_eq!(next.status, JobStatus::Succeeded);
    let says = "Couldn't fetch new rows (no such host), so it learned from the rows already here. Updated the model with what it learned from the latest examples. This pass is version 2.";
    assert_eq!(next.note, says);
}

/// A model with a score, and what a pass of this share right leads to: the
/// run's note, and whether the version went live and why not.
fn pass(o: &Arc<Office>, accuracy: f64, but: impl FnOnce(&mut Job)) -> (String, bool, String) {
    if o.shelf().models.is_empty() {
        let m = Model {
            id: "m1".into(),
            accuracy: 0.85,
            ..Model::default()
        };
        o.shelf().models.push((m, b"old".to_vec()));
    }
    let id = o.queue("table-mlp", |j| {
        j.base_model_id = "m1".into();
        but(j);
    });
    o.taught_by(scoring(&[accuracy])).tick();
    let shelf = o.shelf();
    let j = shelf.jobs.iter().find(|j| j.id == id).unwrap();
    assert_eq!((j.status, &*j.model_id), (JobStatus::Succeeded, "m1"));
    let (_, live, kept) = shelf.versions.last().unwrap().clone();
    (j.note.clone(), live, kept)
}

#[test]
fn a_worse_pass_is_kept_but_not_live() {
    let o = office(20);
    let (note, live, kept) = pass(&o, 0.8, |_| {});
    let says =
        "Kept the previous version: it got 85% right, this pass 80%. This pass is version 2.";
    assert_eq!((&*note, live), (says, false));
    let says = "Not put live: it did worse than the version answering then.";
    assert_eq!(kept, says);
    assert_eq!(o.shelf().models[0].1, b"old");

    // One as good goes live, and so does one asked to start over.
    let (note, live, _) = pass(&o, 0.85, |_| {});
    let says =
        "Updated the model with what it learned from the latest examples. This pass is version 3.";
    assert_eq!((&*note, live), (says, true));
    let (note, live, kept) = pass(&o, 0.5, |j| {
        j.fresh = true;
        j.note = "Asked for.".into();
    });
    let says = "Asked for. Learned from scratch, as asked, and replaced the model. This pass is version 4.";
    assert_eq!((&*note, live), (says, true));
    assert_eq!(kept, "Learned from scratch, as asked.");
}

/// A pass that learned from the rows its memory has room for is compared with
/// the version before it on some of those, not on rows it never read.
#[test]
fn a_pass_short_of_memory_is_compared_on_its_own_rows() {
    let o = office(200);
    o.queue("table-mlp", |j| j.settings = quick());
    o.runner(None).tick();

    // Newer examples, one in five wrong, with room for a tenth of them.
    let (right, wrong) = (fruit(20_000, false), fruit(20_000, true));
    let rows = right.lines().zip(wrong.lines()).enumerate();
    let rows = rows.map(|(i, (right, wrong))| if i % 5 == 4 { wrong } else { right });
    let rows: Vec<&str> = rows.collect();
    o.shelf().datasets.get_mut("d").unwrap().1 = rows.join("\n").into_bytes();
    let room = need_memory(common::kind("table-mlp"), 2000, 2) as f64 / BUDGET_SHARE;
    o.limit.store(room.ceil() as i64, Ordering::SeqCst);

    // It learns just what that version knows, so on the same rows they are as
    // good as each other.
    let (tell, told) = mpsc::channel();
    let fit: Box<Fit> = Box::new(move |t, follow| {
        let on = |budget| {
            let s = Settings {
                budget,
                ..t.settings.clone()
            };
            score_base(t.source, t.arch, &s, t.base.unwrap(), None, follow)
        };
        let (own, all) = (on(t.settings.budget)?.unwrap(), on(0)?.unwrap());
        tell.send((own, all)).unwrap();
        scoring(&[own])(t, follow)
    });
    let id = o.queue("table-mlp", |j| {
        j.settings = quick();
        j.base_model_id = "m1".into();
    });
    o.taught_by(fit).tick();
    let (own, all) = told.try_recv().unwrap();
    assert!((own - all).abs() > 0.01, "{own} of its own, {all} of all");
    let shelf = o.shelf();
    let note = &shelf.jobs.iter().find(|j| j.id == id).unwrap().note;
    let share = format!("{:.0}%", own * 100.0);
    let says = format!("Updated the model with what it learned from the latest examples: {share} right on the examples kept aside, where the previous version got {share}. This pass is version 2.");
    assert_eq!(*note, says);
}

/// n customers who left or stayed as six numbers of them say, with so much
/// chance in it that about 80% is the most anyone gets right of new ones. Those
/// after the first thousand are of another kind: the first of their numbers is
/// far higher, and four in five of them stay.
fn customers(n: usize) -> String {
    let mut r = Rand::new(Pcg::new(3, 5));
    let mut b = String::from("visits,spend,calls,returns,months,age,left\n");
    for i in 0..n {
        let mut x: Vec<f64> = (0..6).map(|_| r.norm_float64()).collect();
        let chance = r.norm_float64();
        let mut left = x.iter().sum::<f64>() / 6.0_f64.sqrt() + 0.73 * chance > 0.0;
        if i >= 1000 {
            x[0] += 4.0;
            left = r.float64() < 0.2;
        }
        for v in x {
            write!(b, "{v:.4},").unwrap();
        }
        writeln!(b, "{}", ["no", "yes"][usize::from(left)]).unwrap();
    }
    b
}

/// Teaches a forest from this many customers and then from more, and gives how
/// well the first one did, and the note of the second pass and whether it went
/// live. `set` says how it learns, and `between` changes what is kept in the
/// meantime.
fn more_customers(
    [first, then]: [usize; 2],
    set: impl Fn(&mut Settings),
    between: impl FnOnce(&mut Shelf),
) -> (f64, String, bool) {
    let o = Office::with(customers(first), "left", Origin::Upload);
    let r = o.runner(None);
    let learn = |base: &str| {
        let id = o.queue("table-forest", |j| {
            set(&mut j.settings);
            j.base_model_id = base.into();
        });
        r.tick();
        let shelf = o.shelf();
        let j = shelf.jobs.iter().find(|j| j.id == id).unwrap();
        assert_eq!(j.status, JobStatus::Succeeded, "{}", j.error);
        j.note.clone()
    };
    learn("");
    let right = o.shelf().models[0].0.accuracy;
    o.shelf().datasets.get_mut("d").unwrap().1 = customers(then).into_bytes();
    between(&mut o.shelf());
    let note = learn("m1");
    let live = o.shelf().versions[0].1;
    (right, note, live)
}

/// A forest learns its rows by heart, so the version before a pass is asked
/// only about rows it never learned from, also once there are more of them:
/// else no pass could ever do as well.
#[test]
fn a_pass_with_more_rows_is_compared_on_rows_neither_learned() {
    let (first, note, live) = more_customers([1000, 1100], |_| {}, |_| {});
    let shares: Vec<f64> = note
        .split_whitespace()
        .filter_map(|w| w.trim_end_matches('.').strip_suffix('%')?.parse().ok())
        .collect();
    let [now, before] = shares[..] else {
        panic!("{note}");
    };
    for right in [first * 100.0, now, before] {
        assert!((70.0..85.0).contains(&right), "{first} at first; {note}");
    }
    assert!(live, "{note}");
}

/// A version that learned from every row in the end, or was made before rows
/// drew tickets for what is kept aside, knows most of the rows kept aside now.
/// It is held to the score it had when it was made.
#[test]
fn a_version_that_knows_the_rows_keeps_its_own_score() {
    const UPDATED: &str =
        "Updated the model with what it learned from the latest examples. This pass is version 2.";
    const KEPT: &str = "Kept the previous version: it got 90% right, this pass ";
    for learn_all in [true, false] {
        for (accuracy, says) in [(0.7, UPDATED), (0.9, KEPT)] {
            let set = |s: &mut Settings| s.learn_all = learn_all;
            let (_, note, live) = more_customers([1000, 1100], set, |shelf| {
                shelf.models[0].0.accuracy = accuracy;
                let made = shelf.reports.get_mut("j1").unwrap();
                assert_eq!((made.learned_all, made.last_ticket > 0), (learn_all, true));
                if !learn_all {
                    // As a run from before then left it.
                    made.last_ticket = 0;
                }
            });
            assert!(note.starts_with(says), "{note}");
            assert_eq!(live, says == UPDATED);
        }
    }
}

/// With so few rows that none are kept aside, a version is scored on those it
/// learned by heart. No later pass is held to that.
#[test]
fn a_version_that_kept_no_rows_aside_is_scored_on_new_ones() {
    let set = |s: &mut Settings| s.hold_out = 0.05;
    let (first, note, live) = more_customers([19, 2000], set, |shelf| {
        assert!(shelf.reports["j1"].on_training);
    });
    assert!(first > 0.9, "{first} of those it learned");
    assert!(
        live && note.contains("where the previous version got"),
        "{note}"
    );
}

/// Whether a run went on from a model, and the file it made.
type Ran = (bool, Vec<u8>);

/// Networks taught from customers in a store, and what each run was given and
/// made.
struct Nets {
    o: Arc<Office>,
    r: Runner,
    runs: Arc<Mutex<Vec<Ran>>>,
}

impl Nets {
    /// One taught from this table, and then `between` changes what is kept.
    fn of(table: String, answer: &str, between: impl FnOnce(&mut Shelf)) -> Nets {
        let o = Office::with(table, answer, Origin::Upload);
        let runs: Arc<Mutex<Vec<_>>> = Arc::default();
        let seen = Arc::clone(&runs);
        let r = o.taught_by(Box::new(move |t, follow| {
            let made = fit(t, follow)?;
            let run = (t.base.is_some(), made.weights.clone());
            seen.lock().unwrap().push(run);
            Ok(made)
        }));
        let nets = Nets { o, r, runs };
        nets.learn(|_| {});
        between(&mut nets.o.shelf());
        nets
    }

    /// Teaches another, and gives its job and whether it went on from a model.
    /// One that didn't made what a run without any makes of the same rows.
    fn learn(&self, but: impl Fn(&mut Job)) -> (Job, bool) {
        let run = |fresh| {
            let id = self.o.queue("table-mlp", |j| {
                j.settings = quick();
                but(j);
                if fresh {
                    (j.start_from, j.base_model_id) = Default::default();
                }
            });
            self.r.tick();
            let j = self.o.shelf().jobs.iter().find(|j| j.id == id).cloned();
            let j = j.unwrap();
            assert_eq!(j.status, JobStatus::Succeeded, "{}", j.error);
            (j, self.runs.lock().unwrap().pop().unwrap())
        };
        let (j, (went_on, made)) = run(false);
        let (_, (_, anew)) = run(true);
        assert_eq!(made != anew, went_on, "{}", j.note);
        (j, went_on)
    }

    /// Teaches a pass of the first one's model from more rows, and gives its
    /// note and its report, whether it went on from that model, and whether it
    /// went live.
    fn pass(&self, table: String) -> (String, Report, bool, bool) {
        self.o.shelf().datasets.get_mut("d").unwrap().1 = table.into_bytes();
        let (j, went_on) = self.learn(|j| j.base_model_id = "m1".into());
        let shelf = self.o.shelf();
        let made = shelf.reports[&j.id].clone();
        (j.note, made, went_on, shelf.versions[0].1)
    }
}

/// A network goes on from what the version before learned, but for rows that one
/// may know and this pass is scored on. Then it learns from scratch, and is held
/// to that version's score unless that one's came about the same way.
#[test]
fn a_network_never_goes_on_from_one_that_knows_its_rows() {
    /// How the version before was made.
    #[derive(Clone, Copy, Debug)]
    enum Was {
        Now,
        /// By a run that went on from another model, and looked into that.
        GoneOn,
        /// By one that went on without looking.
        GoneOnBlindly,
        /// By one from before rows drew tickets.
        Old,
        OldGoneOn,
        /// By one that learned from every row in the end.
        All,
        AllGoneOn,
    }
    const LIVE: &str = "This pass learned from scratch, as the version before may know some of the examples it is scored or tested on. It did at least as well and replaced the model.";
    const KEPT: &str = "Kept the previous version: it got 99% right, this pass ";
    const APART: &str = "This pass learned from scratch and replaced the model. The version before may have known some of the examples it was scored on, so the two can't be compared.";
    for (was, accuracy, says) in [
        (Was::Now, 0.5, ""),
        (Was::GoneOn, 0.5, ""),
        (Was::GoneOnBlindly, 0.99, APART),
        (Was::Old, 0.5, LIVE),
        (Was::Old, 0.99, KEPT),
        (Was::OldGoneOn, 0.99, APART),
        (Was::All, 0.5, LIVE),
        (Was::All, 0.99, KEPT),
        (Was::AllGoneOn, 0.99, APART),
    ] {
        let nets = Nets::of(customers(600), "left", |shelf| {
            shelf.models[0].0.accuracy = accuracy;
            let made = shelf.reports.get_mut("j1").unwrap();
            assert!(made.new_to_it && made.last_ticket > 0);
            use Was::{All, AllGoneOn, GoneOn, GoneOnBlindly, Now, Old, OldGoneOn};
            made.learned_all = matches!(was, All | AllGoneOn);
            made.new_to_it = matches!(was, Now | GoneOn);
            if matches!(was, Old | OldGoneOn) {
                made.last_ticket = 0;
            }
            if matches!(was, GoneOn | GoneOnBlindly | OldGoneOn | AllGoneOn) {
                shelf.jobs[0].base_model_id = "m0".into();
            }
        });
        let (note, made, went_on, live) = nets.pass(customers(700));
        assert_eq!(went_on, says.is_empty(), "{was:?}: {note}");
        if !went_on {
            assert!(note.starts_with(says), "{was:?}: {note}");
            assert_eq!(live, says != KEPT, "{was:?}");
        }
        // The next one can go on from it.
        assert!(made.new_to_it && made.last_ticket > 0);
    }
}

/// Of a table with dates the latest rows are kept aside, which no version before
/// can know, whenever it was made.
#[test]
fn a_network_goes_on_from_an_old_one_that_kept_the_latest_rows() {
    let visits = |n: usize| -> String {
        let rows = (0..n).map(|i| {
            let day = format!("2026-{:02}-{:02}", 1 + i / 28, 1 + i % 28);
            let x = (i * 37 % 100) as f64 / 100.0;
            format!("{day},{x:.2},{:.2},{}\n", 1.0 - x * x, x > 0.5)
        });
        "date,x,z,big\n".to_owned() + &rows.collect::<String>()
    };
    for (gone_on, learned_all) in [(false, false), (true, false), (true, true)] {
        let nets = Nets::of(visits(250), "big", |shelf| {
            let made = shelf.reports.get_mut("j1").unwrap();
            assert_eq!((made.last_ticket, &*made.kept_by), (0, "date"));
            // As a run up to version 0.7.1 left it.
            (made.new_to_it, made.learned_all) = (false, learned_all);
            made.kept_by.clear();
            if gone_on {
                shelf.jobs[0].base_model_id = "m0".into();
            }
        });
        let (note, made, went_on, live) = nets.pass(visits(300));
        assert_eq!((went_on, live), (!learned_all, true), "{note}");
        assert_eq!((made.new_to_it, &*made.kept_by), (true, "date"));
    }
}

/// A benchmark made since then tests on rows that the version before learned
/// from. One it already left out doesn't.
#[test]
fn a_network_never_goes_on_from_one_that_knows_a_test() {
    for named in [false, true] {
        let nets = Nets::of(customers(600), "left", |shelf| {
            let rows: Vec<String> = customers(60).lines().map(String::from).collect();
            shelf.benchmarks = vec![Benchmark {
                id: "b1".into(),
                name: "June".into(),
                rows: Some(rows.join("\n").into_bytes()),
            }];
            if named {
                let made = shelf.reports.get_mut("j1").unwrap();
                made.benchmarks.push("b1".into());
            }
        });
        let (note, made, went_on, _) = nets.pass(customers(700));
        assert_eq!(went_on, named, "{note}");
        assert_eq!((made.benchmark, made.new_to_it), (60, true));
    }
}

/// The same holds for a new model that starts from another one, when both are
/// taught from the same examples.
#[test]
fn a_new_network_never_starts_from_one_that_knows_its_rows() {
    const KNOWS: &str = "The model to start from may know some of the examples this one is scored or tested on, so this one learned from scratch.";
    const STARTED: &str = "Started from what the chosen model had learned.";
    for (old, elsewhere, says) in [
        (false, false, STARTED),
        (true, false, KNOWS),
        (true, true, STARTED),
    ] {
        let nets = Nets::of(customers(600), "left", |shelf| {
            if old {
                shelf.reports.get_mut("j1").unwrap().last_ticket = 0;
            }
            if elsewhere {
                shelf.jobs[0].dataset_id = "other".into();
            }
        });
        let (j, went_on) = nets.learn(|j| j.start_from = "m1".into());
        assert_eq!((&*j.note, went_on), (says, says == STARTED));
    }
}

/// A worker from before rows drew tickets keeps other ones aside than the
/// version before did. What it makes of that one knows most of them.
#[test]
fn what_an_older_worker_goes_on_with_is_not_put_live() {
    let o = Office::with(customers(600), "left", Origin::Upload);
    let r = o.taught_by(Box::new(|t, follow| {
        let mut made = fit(t, follow)?;
        if t.base.is_some() {
            made.report.as_mut().unwrap().last_ticket = 0;
        }
        Ok(made)
    }));
    for base in ["", "m1", "m1"] {
        o.queue("table-mlp", |j| {
            (j.settings, j.base_model_id) = (quick(), base.into());
        });
        r.tick();
    }
    let shelf = o.shelf();
    let says = "Kept the previous version: an older worker taught this pass and scored it on examples the model already knew. Update that worker. This pass is version 2.";
    assert_eq!(shelf.jobs[1].note, says);
    let live: Vec<bool> = shelf.versions.iter().map(|v| v.1).collect();
    assert_eq!(live, [false, false]);
    assert!(!shelf.reports["j2"].new_to_it);
}

#[test]
fn a_better_pass_may_be_tried_first() {
    let o = office(20);
    let was = Model {
        id: "m1".into(),
        accuracy: 0.85,
        new_version_share: 10,
        ..Model::default()
    };
    o.shelf().models.push((was, b"old".to_vec()));
    let (note, live, _) = pass(&o, 0.9, |_| {});
    let says = "Trying it on 10% of the questions first; put it live from the model's page. This pass is version 2.";
    assert_eq!((&*note, live), (says, false));
    assert_eq!(o.shelf().trials, [("m1-v2".to_owned(), 10)]);
}

/// A pass that gets fewer of the model's test questions right doesn't go
/// live, even one asked to start over.
#[test]
fn test_questions_hold_a_pass_back() {
    let o = office(200);
    let ask = |width: &str, label: &str| Question {
        id: width.into(),
        fields: [("width", width), ("height", width)]
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .into(),
        label: label.into(),
        value: 0.0,
    };
    o.shelf().questions = vec![ask("1", "apple"), ask("-1", "pear")];
    let r = o.runner(None);
    let learn = |but: fn(&mut Job)| {
        let id = o.queue("table-mlp", |j| {
            j.settings = quick();
            but(j);
        });
        r.tick();
        let shelf = o.shelf();
        let j = shelf.jobs.iter().find(|j| j.id == id).unwrap();
        assert_eq!(j.status, JobStatus::Succeeded, "{}", j.error);
        j.note.clone()
    };
    learn(|_| {});
    let note = learn(|j| j.base_model_id = "m1".into());
    let says = "It got 2 of its 2 test questions right. This pass is version 2.";
    assert!(note.ends_with(says), "{note}");

    // The new rows have it all wrong.
    let wrong = fruit(200, true).into_bytes();
    o.shelf().datasets.get_mut("d").unwrap().1 = wrong;
    let note = learn(|j| {
        j.base_model_id = "m1".into();
        j.fresh = true;
    });
    let says = "Kept the previous version: it got 2 of the 2 test questions right, this pass 0. This pass is version 3.";
    assert_eq!(note, says);
    let (_, live, kept) = o.shelf().versions[1].clone();
    let says =
        "Not put live: it got fewer of its test questions right than the version answering then.";
    assert_eq!((live, &*kept), (false, says));
}

/// A run may start from what another model learned; what it makes is a new
/// model. So is what a pass makes once its model is gone.
#[test]
fn a_run_starts_from_another_model() {
    let o = office(200);
    let r = o.runner(None);
    let learn = |but: fn(&mut Job)| {
        o.queue("table-mlp", |j| {
            j.settings = quick();
            but(j);
        });
        r.tick();
        o.shelf().jobs.last().unwrap().clone()
    };
    learn(|_| {});
    let j = learn(|j| j.start_from = "m1".into());
    let says = "Started from what the chosen model had learned.";
    assert_eq!((&*j.model_id, &*j.note), ("m2", says));
    o.shelf().models[0].0.features = vec!["weight".into()];
    let j = learn(|j| j.start_from = "m1".into());
    let says = "The model to start from reads other columns or can't take new answers, so this one learned from scratch.";
    assert_eq!((&*j.model_id, &*j.note), ("m3", says));
    let j = learn(|j| j.start_from = "gone".into());
    let says =
        "Training stopped with an error: the model to start from is gone: store: model not found";
    assert_eq!((j.status, &*j.error), (JobStatus::Failed, says));
    let j = learn(|j| j.base_model_id = "gone".into());
    assert_eq!((&*j.model_id, &*j.note), ("m4", ""));
}

/// The rows of a benchmark are never learned from, and the report says how
/// many there were and how the query's rows were picked.
#[test]
fn a_report_says_what_was_left_out() {
    let o = office(200);
    let rows = fruit(200, false);
    let some: Vec<&str> = rows.lines().take(11).collect();
    {
        let mut shelf = o.shelf();
        shelf.benchmarks = vec![
            Benchmark {
                id: "b1".into(),
                name: "June".into(),
                rows: Some(some.join("\n").into_bytes()),
            },
            Benchmark {
                id: "b2".into(),
                name: "Gone".into(),
                rows: None,
            },
        ];
        let d = &mut shelf.datasets.get_mut("d").unwrap().0;
        d.skipped = 3;
        d.sample = Some(Sample {
            seen: 5000,
            kept: 200,
            ..Sample::default()
        });
    }
    let id = o.queue("table-boost", |_| {});
    o.runner(None).tick();
    let r = o.shelf().reports[&id].clone();
    assert_eq!((r.benchmark, r.skipped), (10, 3));
    assert_eq!(r.benchmarks, ["b1"]);
    assert_eq!((r.query_seen, r.query_kept), (5000, 200));
    assert_eq!(r.examples + r.taught_rows, 190);
}

/// A study leaves a report and no model; a worker too old to make one is
/// named as the reason.
#[test]
fn a_study_makes_no_model() {
    let o = office(200);
    let id = o.queue("table-mlp", |j| j.study_of = "j0".into());
    o.taught_by(Box::new(|_, _| {
        Ok(Outcome {
            report: Some(Report::default()),
            ..Outcome::default()
        })
    }))
    .tick();
    let j = o.shelf().jobs[0].clone();
    let says = "Training stopped with an error: the worker that ran it doesn't know how to find out whether more examples would help; update it";
    assert_eq!((j.status, &*j.error), (JobStatus::Failed, says));
    let study = o.queue("table-boost", |j| {
        j.study_of = id;
        j.settings.study = true;
    });
    o.runner(None).tick();
    assert_eq!(o.status(&study), JobStatus::Succeeded);
    let shelf = o.shelf();
    assert!(shelf.reports[&study].study.is_some() && shelf.models.is_empty());
    assert!(o.done.lock().unwrap().is_empty());
}

/// A fine-tune of a fine-tune starts from the first one's language model
/// with what that one learned, and keeps its chat settings.
#[test]
fn a_fine_tune_starts_from_the_language_model() {
    let o = office(20);
    let chat = serde_json::json!({"System": "Be kind."});
    let model = |id: &str, base: &str| Model {
        id: id.into(),
        base_model_id: base.into(),
        language: chat.clone(),
        ..Model::default()
    };
    o.shelf().models = vec![
        (model("lm", ""), b"language".to_vec()),
        (model("tuned", "lm"), b"adapter".to_vec()),
    ];
    let bases: Arc<Mutex<Vec<Base>>> = Arc::default();
    let seen = Arc::clone(&bases);
    let r = o.taught_by(Box::new(move |t, _| {
        seen.lock().unwrap().push(t.base.unwrap().clone());
        Ok(Outcome::default())
    }));
    for from in ["lm", "tuned"] {
        o.queue("language-model", |j| j.base_model_id = from.into());
    }
    r.tick();
    let shelf = o.shelf();
    let bases = bases.lock().unwrap();
    let adapters: std::collections::BTreeSet<&[u8]> = bases.iter().map(|b| &*b.adapter).collect();
    assert_eq!(adapters, [&b""[..], b"adapter"].into());
    assert!(bases.iter().all(|b| b.weights.bytes() == b"language"));
    let made = &shelf.models[2..];
    assert_eq!(made.len(), 2);
    for (m, _) in made {
        assert_eq!((&*m.base_model_id, &m.language), ("lm", &chat));
    }
}

/// Another query's rows become a dataset of their own, read as the first
/// one's; one without the answer column stores nothing.
#[test]
fn another_query_makes_another_dataset() {
    let o = office(200);
    let d: Dataset = o.shelf().datasets["d"].0.clone();
    gives(&o, fruit(120, false));
    let new = requery(&*o, &d, "SELECT 1", "June").unwrap();
    assert_eq!(
        (&*new.name, &*new.query, new.rows),
        ("June", "SELECT 1", 120)
    );
    let kinds = |d: &Dataset| {
        let of = |c: &Column| (c.name.clone(), c.kind.clone());
        d.columns.iter().map(of).collect::<Vec<_>>()
    };
    assert_eq!((new.origin, kinds(&new)), (Origin::Query, kinds(&d)));
    assert_eq!(o.shelf().datasets.len(), 2);
    gives(&o, "width,height\n1,2\n".into());
    assert!(requery(&*o, &d, "SELECT 2", "July").is_err());
    assert_eq!(o.shelf().datasets.len(), 2);
}
