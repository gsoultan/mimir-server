// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching the kinds that see and hear on what the Go server's fixtures
//! were taught on, and doing about as well as they did. The slow ones run
//! with `cargo test -- --ignored`. Without the fixtures they pass over.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::{data, Upload};
use ferrostat::nn::optim::{schedule, Optimizer};
use ferrostat::random::Rng;
use ferrostat::tensor::{Tape, Tensor};
use ferrostat::train::{cross_entropy, Trainer};
use mimir_arch::kinds::network::{build, Net};
use mimir_arch::{lookup, media, Module, Spec, Unwatched};
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{is_photo_name, is_sound_name};
use mimir_teach::boxes::Sees;
use mimir_teach::{boxes, masks};

#[test]
#[ignore = "takes a minute"]
fn learns_to_find_things() {
    let Some(zip) = data("find-things") else {
        return;
    };
    let got = boxes::find(&Upload::unzip(&zip), 0.2, Sees::default(), &Unwatched).unwrap();
    let report = got.report.unwrap();
    println!("precision {} {report:?}", got.accuracy);
    assert_eq!(got.labels, ["blue", "yellow"]);
    assert_eq!(report.examples, 4);
    assert_eq!(report.size_bytes, got.file.len() as i64);
}

#[test]
#[ignore = "takes a minute"]
fn learns_to_outline_things() {
    let Some(zip) = data("outline-things") else {
        return;
    };
    let got = masks::outline(&Upload::unzip(&zip), 0.2, Sees::default(), &Unwatched).unwrap();
    println!("overlap {}", got.accuracy);
    assert_eq!(got.labels, ["yellow", "blue"]);
    // The Go server's lay 0.9555 on the real ones.
    assert!(got.accuracy > 0.9, "{}", got.accuracy);
}

/// Photos or sounds and what each is, shuffled, a fifth of them aside.
struct Lessons {
    labels: Vec<String>,
    shape: Vec<usize>,
    taught: (Vec<f32>, Vec<usize>),
    held: (Vec<f32>, Vec<usize>),
}

fn lessons(zip: &[u8], shape: &[usize]) -> Lessons {
    let upload = Upload::unzip(zip);
    let sounds = shape.len() == 1;
    let folders = upload.folders(if sounds { is_sound_name } else { is_photo_name });
    let mut all = Vec::new();
    for (class, names) in folders.values().enumerate() {
        for name in names {
            let b = &upload.0[name];
            let x = if sounds {
                media::sound_floats(&media::sound(b).unwrap())
            } else {
                media::floats(&media::photo(b).unwrap())
            };
            all.push((x, class));
        }
    }
    Rand::new(Pcg::new(42, 0)).shuffle(&mut all);
    let taught = all.split_off(all.len() / 5);
    let together = |rows: Vec<(Vec<f32>, usize)>| {
        let classes = rows.iter().map(|r| r.1).collect();
        (rows.into_iter().flat_map(|r| r.0).collect(), classes)
    };
    Lessons {
        labels: folders.into_keys().collect(),
        shape: shape.to_vec(),
        taught: together(taught),
        held: together(all),
    }
}

/// How a network does on some examples: its loss, and the share it gets
/// right.
fn judged(model: &dyn Module, (x, y): &(Vec<f32>, Vec<usize>)) -> (f64, f64) {
    let out = model.ask(x).unwrap();
    let (mut loss, mut right) = (0.0, 0.0);
    for (row, &class) in out.chunks(out.len() / y.len()).zip(y) {
        let row: Vec<f64> = row.iter().map(|&v| f64::from(v)).collect();
        let sum: f64 = row.iter().map(|v| v.exp()).sum();
        loss += sum.ln() - row[class];
        right += f64::from(u8::from(row.iter().all(|&v| v <= row[class])));
    }
    (loss / y.len() as f64, right / y.len() as f64)
}

/// Teaches a network so many passes as the fixture was, and says the share
/// of the examples kept aside that its best pass gets right, answered by
/// the file it makes.
fn taught(kind: &str, l: &Lessons, passes: usize) -> f64 {
    assert!(l.labels.len() > 1, "one answer is no question");
    let a = lookup(kind).unwrap();
    let spec = Spec {
        input_shape: l.shape.clone(),
        labels: l.labels.clone(),
        ..Spec::default()
    };
    let mut tape = Tape::new();
    let mut net = Net::fresh(&mut tape, a, &spec, &mut Rng::seed_from_u64(42)).unwrap();
    let (x, y) = l.taught.clone();
    let x = Tensor::from_vec(&[y.len(), net.width()], x).unwrap();
    let rows = ferrostat::data::Tensors::new(x, y).unwrap();
    let mut rows = rows.batch(32).shuffle(42);
    let mut opt = Optimizer::adamw(0.005).weight_decay(0.01);
    let mut best = (f64::INFINITY, 0.0);
    for pass in 0..passes {
        let told = Trainer::new(cross_entropy)
            .epochs(1)
            .schedule(|_| schedule::cosine(0.005, 0.005 / 20.0, passes, pass))
            .precise_batch_norm(50)
            .fit(&mut net, &mut tape, &mut opt, &mut rows)
            .unwrap();
        let file = net.save(&tape).unwrap().write().unwrap();
        let model = build(a, &spec, &mimir_arch::Tensors::read(&file).unwrap()).unwrap();
        let now = judged(&*model, &l.held);
        println!("{kind}: loss {} and {now:?} aside", told[0].loss);
        if now.0 <= best.0 {
            best = now;
        }
    }
    best.1
}

#[test]
fn learns_sounds() {
    let Some(zip) = data("sound") else { return };
    let l = lessons(&zip, &[media::SOUND_SAMPLES]);
    assert_eq!(l.labels, ["hum", "whistle"]);
    // The Go server's got 6 of 8 right.
    assert!(taught("sound", &l, 3) >= 0.75);
}

#[test]
#[ignore = "takes a minute"]
fn learns_photos() {
    let Some(zip) = data("photo-cnn") else { return };
    let l = lessons(&zip, &[3, 48, 48]);
    assert_eq!(l.labels, ["bad_wrap", "leaning", "ok"]);
    for kind in ["photo-resnet", "photo-mobilenet"] {
        // The Go server's got all 36 right.
        assert!(taught(kind, &l, 3) >= 0.95, "{kind}");
    }
}
