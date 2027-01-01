// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models the Go server taught, asked as the page and mimir-one ask them.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::Read;
use std::path::Path;

use base64::prelude::{Engine, BASE64_STANDARD};
use flate2::read::GzDecoder;
use mimir_arch::answer::Cutoff;
use mimir_arch::media::{floats, Shown, PHOTO_SIZE};
use mimir_arch::tensors::{Tensors, SHOWN};
use mimir_device::{Loaded, Model, Question, Runner, NOT_LOADED};
use serde_json::{json, Value};

fn kept(name: &str) -> (Value, Vec<u8>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mimir-arch/testdata/models");
    let read = |file: String| {
        let mut b = Vec::new();
        GzDecoder::new(fs::File::open(dir.join(file)).unwrap())
            .read_to_end(&mut b)
            .unwrap();
        b
    };
    let about = serde_json::from_slice(&read(format!("{name}.json.gz"))).unwrap();
    (about, read(format!("{name}.mim.gz")))
}

/// A kept model as the page describes it, its weights, and its questions.
fn model(name: &str) -> (Value, Vec<u8>, Vec<Value>) {
    let (about, weights) = kept(name);
    let m = json!({
        "id": name, "version": "v1", "architecture": about["arch"], "inputShape": about["shape"],
        "labels": about["labels"], "features": about["features"], "columns": about["columns"],
    });
    let asked = about["asked"].as_array().unwrap().clone();
    (m, weights, asked)
}

#[test]
fn a_model_is_loaded_asked_and_forgotten() {
    let (m, weights, asked) = model("table-boost");
    let id = "table-boost";
    let model = Model::from_json(&m).unwrap();
    assert_eq!(Model::from_json(&model.to_json()).unwrap(), model);
    let q = Question::from_json(&json!({"fields": asked[0]["fields"], "topK": 9})).unwrap();

    let mut r = Runner::default();
    assert_eq!(r.predict(id, &q).unwrap_err().0, NOT_LOADED);
    assert!(r.load(model.clone(), b"not a model").is_err());
    assert_eq!(r.predict(id, &q).unwrap_err().0, NOT_LOADED);
    r.load(model.clone(), &weights).unwrap();
    let a = r.predict(id, &q).unwrap();
    assert_eq!((a.guesses.len(), a.value), (model.labels.len(), None));
    let sum: f32 = a.guesses.iter().map(|g| g.probability).sum();
    assert!((sum - 1.0).abs() < 1e-5, "{a:?}");
    assert!(a.to_json()["guesses"][0]["label"].is_string());

    let says = |v: Value| {
        let q = Question::from_json(&v)?;
        r.predict(id, &q)
    };
    let number = model.columns.iter().find(|c| c.kind == "number").unwrap();
    let e = says(json!({"fields": {&number.name: "old"}}))
        .unwrap_err()
        .0;
    assert!(e.contains("needs a number"), "{e}");
    let e = says(json!({"fields": {"colour of it": "red"}}))
        .unwrap_err()
        .0;
    assert!(e.contains("no column"), "{e}");
    let e = says(json!({"input": [1, 2]})).unwrap_err().0;
    assert!(e.ends_with("numbers; got 2."), "{e}");
    for bad in [
        json!(3),
        json!({"fields": 3}),
        json!({"fields": {"a": 3}}),
        json!({"input": "1"}),
        json!({"input": ["1"]}),
    ] {
        let e = says(bad).unwrap_err().0;
        assert!(e.starts_with("Send a question as JSON"), "{e}");
    }
    r.unload(id);
    assert_eq!(r.predict(id, &q).unwrap_err().0, NOT_LOADED);
}

/// A model is shown a question's photo as those were that it learned from, which
/// its file notes when they weren't shown as the Go server did.
#[test]
fn a_photo_is_shown_as_the_model_learned_them() {
    let (m, weights, asked) = model("photo-cnn");
    let m = Model::from_json(&m).unwrap();
    let mut noted = Tensors::read(&weights).unwrap();
    noted.notes.insert(SHOWN.to_owned(), "1".to_owned());
    let noted = noted.write().unwrap();
    let photo = BASE64_STANDARD.decode(asked[0]["file"].as_str().unwrap());
    let photo = photo.unwrap();

    let mut said = Vec::new();
    for (weights, shown) in [(weights, Shown::AsSaved), (noted, Shown::Upright)] {
        let model = Loaded::open(m.clone(), &weights).unwrap();
        let of_photo = model.ask(&Question {
            photo: photo.clone(),
            ..Question::default()
        });
        let of_numbers = model.ask(&Question {
            input: floats(&shown.photo(&photo, PHOTO_SIZE).unwrap()),
            ..Question::default()
        });
        let guesses = of_photo.unwrap().guesses;
        assert_eq!(guesses, of_numbers.unwrap().guesses, "{shown:?}");
        said.push(guesses);
    }
    assert_ne!(said[0], said[1]);
}

/// A large network comes in 8 bits, a quarter of the size.
#[test]
fn a_model_in_eight_bits_answers_as_it_did() {
    let (m, weights, asked) = model("photo-cnn");
    let m = Model::from_json(&m).unwrap();
    let small = Tensors::read(&weights).unwrap().in_eight_bits();
    let small = small.write().unwrap();
    assert!(small.len() * 3 < weights.len());
    let photo = BASE64_STANDARD.decode(asked[0]["file"].as_str().unwrap());
    let q = Question {
        photo: photo.unwrap(),
        ..Question::default()
    };
    let guesses = |weights| {
        let model = Loaded::open(m.clone(), weights).unwrap();
        model.ask(&q).unwrap().guesses
    };
    for (now, was) in guesses(&small).iter().zip(guesses(&weights)) {
        assert_eq!(now.label, was.label);
        assert!(
            (now.probability - was.probability).abs() < 0.01,
            "{now:?} {was:?}"
        );
    }
}

#[test]
fn a_cut_off_answers_as_the_server_does() {
    let (m, weights, asked) = model("table-linear");
    let mut model = Model::from_json(&m).unwrap();
    assert_eq!(model.labels.len(), 2);
    let label = model.labels[1].clone();
    for percent in [1, 99] {
        let cut = Cutoff {
            label: label.clone(),
            percent,
        };
        model.cutoff = Some(cut.clone());
        let mut r = Runner::default();
        r.load(model.clone(), &weights).unwrap();
        for q in &asked {
            let q = Question::from_json(&json!({"fields": q["fields"]})).unwrap();
            let a = r.predict(&model.id, &q).unwrap();
            let p = a.guesses.iter().find(|g| g.label == label).unwrap();
            assert_eq!(a.guesses[0].label == label, cut.says(p.probability));
        }
    }
}

#[test]
fn a_model_that_cannot_run_here_says_why() {
    let mut r = Runner::default();
    let mut why = |m: Value| r.load(Model::from_json(&m).unwrap(), b"").unwrap_err().0;
    assert_eq!(
        why(json!({"id": "a", "architecture": "nothing"})),
        "This version doesn't know the model type nothing."
    );
    let console = mimir_arch::registry::all()
        .iter()
        .find(|a| a.on_console)
        .unwrap();
    assert!(why(json!({"architecture": console.name})).ends_with("run on the server only."));
    let e = why(json!({"architecture": "table-boost", "inputShape": [1u64 << 40, 1u64 << 40]}));
    assert!(e.contains("too large"), "{e}");
    assert!(Model::from_json(&json!([])).is_err());
    assert!(Model::from_json(&json!({"inputShape": [-1]})).is_err());
}

/// A whole file, as one converted from ONNX, whose answers have no names.
#[test]
fn a_whole_file_answers() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/tiny-cnn.mim");
    let weights = fs::read(path).unwrap();
    let m = Model {
        id: "m".into(),
        architecture: "mim".into(),
        input_shape: vec![3, 16, 16],
        ..Model::default()
    };
    let loaded = Loaded::open(m.clone(), &weights).unwrap();
    let q = Question {
        input: vec![0.1; 768],
        ..Question::default()
    };
    // What the Go mimir-one answers.
    let want = [
        ("3", 0.106_020_994),
        ("1", 0.102_801_08),
        ("8", 0.101_279_61),
    ];
    for _ in 0..2 {
        let got = loaded.ask(&q).unwrap().guesses;
        assert_eq!(got.len(), want.len());
        for (g, (label, p)) in got.iter().zip(want) {
            assert_eq!(g.label, label);
            assert!((g.probability - p).abs() < 1e-6, "{g:?}");
        }
    }
    let other = Model {
        input_shape: vec![7],
        ..m
    };
    assert!(Loaded::open(other, &weights).is_err());
}
