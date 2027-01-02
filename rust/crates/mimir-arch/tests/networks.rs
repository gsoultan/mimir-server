// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The networks that see and hear against the Go server's own: the weights
//! they keep, by name and shape, and what they make of the same numbers.
//!
//! testdata/networks.json holds what the Go code answered with weights made
//! up by [`made_up`], so that no model file is needed: the scores of a
//! classifier, what a finder found, and how many dots of each row of a
//! photo an outliner called nothing and each class.

#![allow(clippy::unwrap_used, clippy::panic)]

#[path = "common/resnet.rs"]
mod resnet;

use std::collections::BTreeMap;

use ferrostat::audio::{filterbank, Mel};
use ferrostat::nn::Module as _;
use ferrostat::random::Rng;
use ferrostat::tensor::Tape;
use ferrostat::vision::{BBox, Detection};
use mim::DType;
use mimir_arch::kinds::learner;
use mimir_arch::kinds::network::{Base, Net};
use mimir_arch::kinds::scenes::Boxed;
use mimir_arch::media::{Shown, WIDE_SCENE_SIZE};
use mimir_arch::tensors::Tensor;
use mimir_arch::{lookup, open, starting, How, Spec, Tensors, Unwatched};
use serde::Deserialize;

#[derive(Deserialize)]
struct Told {
    /// Every weight's name and shape, sorted.
    names: Vec<String>,
    answers: Vec<f32>,
}

fn told() -> BTreeMap<String, Told> {
    serde_json::from_slice(include_bytes!("../testdata/networks.json")).unwrap()
}

fn labels() -> Vec<String> {
    ["a", "b", "c"].map(str::to_owned).to_vec()
}

fn spec(kind: &str) -> Spec {
    let input_shape = match kind {
        "sound" => vec![16_000],
        "find-things" | "outline-things" => vec![3, 128, 128],
        _ => vec![3, 48, 48],
    };
    Spec {
        input_shape,
        labels: labels(),
        ..Spec::default()
    }
}

/// A weight's name and its shape.
fn parts(said: &str) -> (&str, Vec<usize>) {
    let (name, dims) = said.split_once(' ').unwrap();
    let dims = dims.trim_matches(['[', ']']).split(' ');
    (name, dims.map(|d| d.parse().unwrap()).collect())
}

/// Weights that are waves, as big as keeps a deep network's numbers in hand
/// for its answers.
fn made_up(kind: &str, names: &[String]) -> Tensors {
    let mut t = Tensors::new();
    for (k, said) in names.iter().enumerate() {
        let (name, dims) = parts(said);
        let n: usize = dims.iter().product();
        if name == "Mel.Filters" {
            let filters = filterbank(Mel::new(16_000)).unwrap();
            let filters: Vec<f32> = filters.into_iter().map(|v| v as f32).collect();
            t.put_floats(name, &dims, &filters);
            continue;
        }
        let fan: usize = dims.iter().skip(1).product();
        let gain = match dims[..] {
            [_, _, _, 1] if name.starts_with("Det.") && name.ends_with("B.Weight") => 0.05,
            _ if kind == "photo-mobilenet" => 2.0,
            _ => 0.9,
        };
        let v: Vec<f32> = (0..n)
            .map(|i| (0.7 * i as f64 + k as f64).sin())
            .map(|w| match dims.len() {
                _ if name.ends_with("RunningVar") => 1.0 + 0.1 * w,
                1 if name.ends_with("Weight") => 1.0 + 0.1 * w,
                1 if name == "Det.Size.B.Bias" => 3.0 + w,
                1 => 0.1 * w,
                _ => gain / (fan as f64).sqrt() * w,
            })
            .map(|w| w as f32)
            .collect();
        t.put_floats(name, &dims, &v);
    }
    match kind {
        "find-things" => t.with_shape(r#"{"classes":3,"width":0.25}"#),
        "outline-things" => t.with_shape(r#"{"classes":3,"base":16,"depth":3}"#),
        _ => t,
    }
}

/// Two questions of numbers no two of which are alike.
fn asked(kind: &str) -> Vec<f32> {
    let size: usize = spec(kind).input_shape.iter().product();
    (0..2 * size)
        .map(|i| ((i * i * 7 + i * 31) % 251) as f32 / 250.0)
        .map(|v| if kind == "sound" { 2.0 * v - 1.0 } else { v })
        .collect()
}

#[test]
fn networks_answer() {
    for (kind, told) in told() {
        let file = made_up(&kind, &told.names).write().unwrap();
        let model = open(lookup(&kind).unwrap(), &spec(&kind), &file).unwrap();
        let mut said = model.ask(&asked(&kind)).unwrap();
        let mut near = 1e-4;
        if kind == "outline-things" {
            let rows = said.chunks(128);
            let of = |row: &[f32], c: f32| row.iter().filter(|&&v| v == c).count() as f32;
            said = rows
                .flat_map(|row| [0.0, 1.0, 2.0, 3.0].map(|c| of(row, c)))
                .collect();
            // A dot between two classes may fall either way.
            near = 2.0;
        }
        assert_eq!(said.len(), told.answers.len(), "{kind}");
        for (i, (mine, go)) in said.iter().zip(&told.answers).enumerate() {
            let off = (mine - go).abs() / go.abs().max(1.0);
            assert!(off <= near, "{kind} {i}: {mine}, not {go}");
        }
    }
}

/// Every weight's name and shape, as the test data writes them.
fn names(t: &Tensors) -> Vec<String> {
    let of = |(name, t): (&String, &Tensor)| {
        let dims: Vec<String> = t.dims.iter().map(u64::to_string).collect();
        format!("{name} [{}]", dims.join(" "))
    };
    t.tensors.iter().map(of).collect()
}

/// Two photos of so many dots each way with one thing in each, both boxed and
/// masked.
fn photos(side: usize) -> Boxed {
    let dots = side * side;
    let thing = |class| Detection {
        bbox: BBox::new(20.0, 30.0, 70.0, 90.0),
        class,
        score: 0.0,
    };
    let mut masks = vec![0; 2 * dots];
    for (i, m) in masks.iter_mut().enumerate() {
        let (x, y) = (i % side, i / side % side);
        if (20..70).contains(&x) && (30..90).contains(&y) {
            *m = 1 + (i / dots) as u8;
        }
    }
    Boxed {
        pixels: (0..6 * dots).map(|i| (i % 251) as u8).collect(),
        truth: vec![vec![thing(0)], vec![thing(1)]],
        labels: labels(),
        masks,
        held: 1,
        ..Boxed::new(side)
    }
}

#[test]
fn a_taught_network_keeps_the_weights_the_go_servers_do() {
    for (kind, told) in told() {
        if let Some(How::Boxes(_)) = learner(&kind).map(|l| &l.how) {
            // Those that look for things are other networks by now. Theirs are
            // still read (see networks_answer).
            continue;
        }
        let a = lookup(&kind).unwrap();
        let mut tape = Tape::new();
        let mut rng = Rng::seed_from_u64(1);
        let net = Net::fresh(&mut tape, a, &spec(&kind), &mut rng).unwrap();
        let t = net.save(&tape).unwrap();
        assert_eq!(names(&t), told.names, "{kind}");
        // It notes how it was shown the photos, which theirs don't.
        let upright = t.shown() == Shown::Upright;
        assert_eq!(upright, a.reads_photos(), "{kind}");
        // And it opens again from its file.
        open(a, &spec(&kind), &t.write().unwrap()).unwrap();
    }
}

#[test]
fn a_network_goes_on_from_another() {
    let a = lookup("sound").unwrap();
    let told = told();
    let weights = made_up("sound", &told["sound"].names);
    let features = vec!["sound".to_owned()];
    let was = labels();
    let start = |labels: &[&str], features: &[String], weights: &Tensors| {
        let s = Spec {
            labels: labels.iter().map(|&l| l.to_owned()).collect(),
            ..spec("sound")
        };
        let base = Base {
            weights,
            labels: &was,
            features: &["sound".to_owned()],
        };
        let mut tape = Tape::new();
        let mut rng = Rng::seed_from_u64(7);
        let (net, goes_on) =
            Net::starting(&mut tape, a, &s, features, Some(base), &mut rng).unwrap();
        (net.save(&tape).unwrap(), goes_on)
    };
    let same = |t: &Tensors, but: &str| {
        let mut all = t.tensors.iter().filter(|(name, _)| !name.starts_with(but));
        all.all(|(name, w)| weights.tensors[name].data == w.data)
    };
    // The same answers: everything stays.
    let (t, goes_on) = start(&["a", "b", "c"], &features, &weights);
    assert!(goes_on && same(&t, "none"));
    // Others: all but the last layer does, which is new.
    let (t, goes_on) = start(&["a", "x"], &features, &weights);
    assert!(goes_on && same(&t, "Head."));
    assert_eq!(t.tensors["Head.Weight"].dims, [2, 128]);
    // Other questions, or weights that aren't this network's: fresh.
    let (t, goes_on) = start(&["a", "b", "c"], &["photo".to_owned()], &weights);
    assert!(!goes_on && !same(&t, "Mel."));
    let mut broken = weights.clone();
    broken.tensors.remove("Head.Bias");
    let (t, goes_on) = start(&["a", "b", "c"], &features, &broken);
    let first = "Blocks.0.A.Weight";
    assert!(!goes_on && t.tensors[first].data != weights.tensors[first].data);
}

#[test]
fn a_photo_network_starts_from_a_ready_made_one() {
    let a = lookup("photo-pretrained").unwrap();
    let side = a.photo_size();
    let s = Spec {
        input_shape: vec![3, side, side],
        labels: labels(),
        ..Spec::default()
    };
    let weights = starting::read(&resnet::resnet18()).unwrap();
    // It answers other things than the one to start from does, so that one
    // says nothing of what its answers are.
    let base = Base {
        weights: &weights,
        labels: &[],
        features: &[],
    };
    let mut tape = Tape::new();
    let mut rng = Rng::seed_from_u64(7);
    let (net, goes_on) = Net::starting(&mut tape, a, &s, &[], Some(base), &mut rng).unwrap();
    assert!(goes_on);
    let t = net.save(&tape).unwrap();
    let (last, rest): (Vec<_>, Vec<_>) =
        (t.tensors.iter()).partition(|(name, _)| name.starts_with("Net.Head."));
    assert_eq!(last.len(), 2);
    assert_eq!(rest.len(), weights.tensors.len());
    for (name, w) in rest {
        assert_eq!(&weights.tensors[name], w, "{name}");
    }
    // And it answers once it is opened from its file.
    let model = open(a, &s, &t.write().unwrap()).unwrap();
    assert_eq!(model.width(), 3 * side * side);
    let said = model.ask(&vec![0.5; model.width()]).unwrap();
    assert!(said.len() == 3 && said.iter().all(|v| v.is_finite()));
}

/// Kinds that look for things in photos read and answer as they were taught,
/// from nothing and from a ready-made network, whose first layers stay.
#[test]
fn things_are_looked_for_from_a_ready_made_network() {
    let knew = starting::read(&resnet::resnet18()).unwrap();
    for (kind, wide, answers) in [
        ("find-things", 32, 600),
        ("find-pretrained", 64, 600),
        ("outline-things", 16, 192 * 192),
        ("outline-pretrained", 64, 192 * 192),
    ] {
        let (a, side) = (lookup(kind).unwrap(), WIDE_SCENE_SIZE);
        assert_eq!(a.photo_size(), side, "{kind}");
        let ready = starting::of(kind).is_some();
        let b = Boxed {
            start: ready.then(|| knew.clone()),
            ..photos(side)
        };
        let Some(How::Boxes(fit)) = learner(kind).map(|l| &l.how) else {
            unreachable!("{kind} learns from photos");
        };
        let made = fit(&b, 1, &Unwatched).unwrap().learned.model;
        let first = &made.tensors["Net.Stem.Layers.0.BN.Bias"];
        assert_eq!(first.dims, [wide], "{kind}");
        assert_eq!(made.shown(), Shown::Upright, "{kind}");
        // None of them says anything yet, so it does as well in 8 bits.
        let small = |t: &Tensor| t.dtype == DType::I8;
        assert!(made.tensors.values().any(small), "{kind}");
        for (name, w) in made.tensors.iter().filter(|_| ready) {
            if name.starts_with("Net.Stem.") && name.ends_with("BN.Weight") {
                assert_eq!(w, &knew.tensors[name], "{kind}: {name}");
            }
        }
        let s = Spec {
            input_shape: vec![3, side, side],
            labels: labels(),
            ..Spec::default()
        };
        let model = open(a, &s, &made.write().unwrap()).unwrap();
        assert_eq!((model.width(), model.answers()), (3 * side * side, answers));
        let said = model.ask(&vec![0.5; 2 * model.width()]).unwrap();
        assert!(said.iter().all(|v| v.is_finite()), "{kind}");
        let (one, other) = said.split_at(answers);
        assert_eq!(one, other, "{kind} says the same of the same photo");
    }
}

/// What a network answers is the same to the bit whether it is run as for
/// learning or only asked, which holds much less at a time.
#[test]
fn a_network_that_only_answers_holds_little() {
    for (kind, size, at_most) in [
        ("table-mlp", 5, 1.0),
        ("number-mlp", 5, 1.0),
        ("mnist-mlp", 784, 1.0),
        ("mnist-cnn", 784, 0.9),
        ("photo-cnn", 6_912, 0.9),
        ("photo-table", 6_917, 0.9),
        ("sound", 16_000, 0.3),
        ("photo-mobilenet", 6_912, 0.3),
        ("photo-resnet", 6_912, 0.5),
        ("photo-pretrained", 76_800, 0.5),
    ] {
        let (a, labels) = (lookup(kind).unwrap(), labels());
        let s = Spec {
            input_shape: vec![size],
            labels: labels.into_iter().cycle().take(10).collect(),
            mean: vec![0.5; 5],
            std: vec![2.0; 5],
            target_mean: 3.0,
            target_std: 2.0,
            ..Spec::default()
        };
        let fresh = || {
            let (mut tape, mut rng) = (Tape::new(), Rng::seed_from_u64(7));
            let mut net = Net::fresh(&mut tape, a, &s, &mut rng).unwrap();
            net.set_training(false);
            (tape, net)
        };
        let rows: Vec<f32> = (0..3 * size).map(|i| (i % 251) as f32 / 250.0).collect();
        let ((mut tape, mut net), (mut lean, mut asked)) = (fresh(), fresh());
        let own = tape.memory();
        let x = tape.input_slice(&[3, size], &rows).unwrap();
        let y = net.forward(&mut tape, x).unwrap();
        let want = tape.value(y).unwrap().data();
        for _ in 0..2 {
            let y = asked.answer(&mut lean, &rows).unwrap();
            assert_eq!(lean.value(y).unwrap().data(), want, "{kind}");
        }
        let (all, few) = (tape.memory() - own, lean.memory() - own);
        let share = few as f64 / all as f64;
        println!("{kind}: {all} and {few} bytes, {share:.2} of them");
        assert!(share <= at_most, "{kind}: {few} of {all} bytes");
    }
}

#[test]
fn many_can_ask_at_once() {
    let told = told();
    let file = made_up("sound", &told["sound"].names).write().unwrap();
    let model = open(lookup("sound").unwrap(), &spec("sound"), &file).unwrap();
    let x = asked("sound");
    let want = model.ask(&x).unwrap();
    std::thread::scope(|s| {
        let all: Vec<_> = (0..12)
            .map(|_| s.spawn(|| model.ask(&x).unwrap()))
            .collect();
        for one in all {
            assert_eq!(one.join().unwrap(), want);
        }
    });
    // A long list is answered in turns, and in order.
    let long: Vec<f32> = x.iter().copied().cycle().take(40 * 16_000).collect();
    let said = model.ask(&long).unwrap();
    for (i, pair) in said.chunks(6).enumerate() {
        for (a, b) in pair.iter().zip(&want) {
            assert!((a - b).abs() < 1e-4, "{i}: {a}, not {b}");
        }
    }
}
