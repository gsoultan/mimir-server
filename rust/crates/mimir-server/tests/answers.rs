// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Asking models through the API, against a real database: the models are
//! ones the Go server taught, and their answers its own. Needs
//! MIMIR_TEST_DATABASE_URL; without it each test passes untried. With
//! MIMIR_GO, the address of a Go server on the same database and data
//! folder, every call is made to both and the answers compared.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

mod common;
mod taught;

use base64::prelude::{Engine as _, BASE64_STANDARD};
use common::*;
use serde_json::{json, Value};
use taught::{both, both_near, taught, version, Taught};

struct Bench {
    db: PgDb,
    s: Running,
    team: tables::Team,
    /// Someone who may do everything, signed in.
    who: String,
}

fn bench() -> Option<Bench> {
    let url = url_of_test();
    if url.is_empty() {
        return None;
    }
    let db = PgDb::connect(&url).unwrap();
    let team = team(&db, "Answers");
    let u = user(&db, &team.id, &format!("ask-{}@example.com", id()), 3, "");
    let (_, who) = session(&db, &u);
    let s = server(url);
    Some(Bench { db, s, team, who })
}

impl Bench {
    fn taught(&self, name: &str) -> Option<Taught> {
        taught(&self.db, &self.team.id, name)
    }

    /// The same model, taking the words of its columns for one another.
    fn other_reading(&self, name: &str) -> Taught {
        let mut t = self.taught(name).unwrap();
        for c in t.row.columns.as_array_mut().unwrap() {
            if let Some(words) = c["values"].as_array_mut() {
                words.reverse();
            }
        }
        t.row.update(&self.db).unwrap();
        t
    }

    /// A call answered as the Go server answers it.
    fn call(&self, method: &str, body: Value) -> (u16, Value) {
        both(self.s.addr, method, &body, &self.who)
    }

    /// A call to this server alone.
    fn ours(&self, method: &str, body: Value) -> Value {
        let signed = taught::signed(&self.who);
        let (status, body) = call(self.s.addr, method, &body.to_string(), &signed);
        assert_eq!(status.as_u16(), 200, "{method}: {body}");
        json(&body)
    }

    /// A call answered as the Go server answers it, but for rounding.
    fn told(&self, method: &str, body: Value) -> Value {
        let (status, body) = both_near(self.s.addr, method, &body, &self.who, 1e-4);
        assert_eq!(status, 200, "{method}: {body}");
        body
    }

    fn refused(&self, method: &str, body: Value) -> String {
        let (status, body) = self.call(method, body);
        assert_ne!(status, 200, "{body}");
        body["message"].as_str().unwrap().to_owned()
    }
}

fn numbers(v: &Value) -> Vec<f64> {
    let all = v.as_array().map(Vec::as_slice).unwrap_or_default();
    all.iter().map(|v| v.as_f64().unwrap()).collect()
}

/// How far apart the two servers' answers may be: little more than
/// rounding, but for nearest neighbours, whose distances Go takes as the
/// difference of two larger numbers, and photos and sounds, which the two
/// read a shade apart.
fn allowed(t: &Taught) -> f64 {
    match t.row.architecture.as_str() {
        "number-knn" | "table-knn" => 1e-2,
        _ if t.asked.iter().any(|q| !q.file.is_empty()) => 5e-2,
        _ => 2e-4,
    }
}

/// Whether numbers are those the Go code gave.
fn near(got: &[f64], want: &[f32], allowed: f64) -> bool {
    let close = |(a, b): (&f64, &f32)| {
        let b = f64::from(*b);
        (a - b).abs() <= allowed * b.abs().max(1.0)
    };
    got.len() == want.len() && got.iter().zip(want).all(close)
}

#[test]
fn every_kind_answers_as_the_go_code_does() {
    let Some(b) = bench() else { return };
    for name in taught::names() {
        let Some(t) = b.taught(&name) else { continue };
        if !t.known {
            eprintln!("{name}: not asked, this server can't open it yet");
            continue;
        }
        let ask = "PredictService/Predict";
        for (i, q) in t.asked.iter().enumerate().take(6) {
            let body = q.body(&t.row.id, t.sound);
            let (status, a) = both_near(b.s.addr, ask, &body, &b.who, allowed(&t));
            let blank = |v: &Value| v.as_str().unwrap_or("").trim().is_empty();
            if t.answers == "details" && q.fields.as_object().unwrap().values().all(blank) {
                assert_eq!(status, 400, "{name}: {a}");
                continue;
            }
            assert_eq!(status, 200, "{name}: {a}");
            let said = &a["output"]["values"];
            match t.answers.as_str() {
                "outline" => assert!(!a["outline"]["classes"].is_null(), "{name}"),
                "details" => assert!(!a["details"].is_null(), "{name}"),
                "class" => assert!(!a["guesses"].is_null(), "{name}"),
                _ => assert!(
                    near(&numbers(said), &q.output, allowed(&t)),
                    "{name} question {i}: {said} is not {:?}",
                    q.output
                ),
            }
            // The numbers themselves, sent as they are, get the same.
            if i == 0 && !q.input.is_empty() && t.answers != "details" {
                let raw = json!({"modelId": t.row.id, "topK": 2, "input": {"values": q.input}});
                let (status, r) = both_near(b.s.addr, ask, &raw, &b.who, allowed(&t));
                assert_eq!(status, 200, "{name}: {r}");
                assert!(taught::same(&r["output"], &a["output"]), "{name}");
            }
        }
    }
}

#[test]
fn a_question_that_doesnt_fit_says_why() {
    let Some(b) = bench() else { return };
    let ask = "PredictService/Predict";
    let table = b.taught("table-knn").unwrap();
    let id = &table.row.id;
    let gone = b.refused(ask, json!({"modelId": "nope"}));
    assert_eq!(gone, r#"No model with id "nope"."#);
    b.refused(ask, json!({"modelId": common::id()}));
    assert_eq!(
        b.refused(ask, json!({"modelId": id, "topK": 101})),
        "top_k must be between 1 and 100."
    );
    b.refused(ask, json!({"modelId": id, "topK": -1}));
    let short = b.refused(ask, json!({"modelId": id, "input": {"values": [1, 2]}}));
    assert!(short.starts_with("Send "), "{short}");
    let photo = b.taught("photo-cnn").unwrap().row.id;
    b.refused(ask, json!({"modelId": photo}));
    b.refused(ask, json!({"modelId": photo, "fields": {"a": "b"}}));
    b.refused(ask, json!({"modelId": photo, "photo": "bm8gcGhvdG8="}));

    // Kinds asked another way, and one whose type is gone.
    let mut row = tables::MlModel {
        architecture: "gone-kind".into(),
        ..model(&b.team.id, "Old", "", "")
    };
    row.insert(&b.db).unwrap();
    assert_eq!(
        b.refused(ask, json!({"modelId": row.id})),
        "This model's type (gone-kind) isn't available on this server anymore."
    );
    for kind in [
        "language-model",
        "speech-to-text",
        "photo-search",
        "text-embedding",
        "reranker",
    ] {
        let mut row = tables::MlModel {
            architecture: kind.into(),
            ..model(&b.team.id, kind, "", "")
        };
        row.insert(&b.db).unwrap();
        b.refused(ask, json!({"modelId": row.id}));
    }

    // Weights that are no model, and none at all.
    taught::put(&row.id, b"weights");
    b.refused(ask, json!({"modelId": row.id}));
    let mut lost = tables::MlModel {
        architecture: table.row.architecture.clone(),
        columns: table.row.columns.clone(),
        features: table.row.features.clone(),
        input_shape: table.row.input_shape.clone(),
        labels: table.row.labels.clone(),
        ..model(&b.team.id, "Lost", "", "")
    };
    lost.insert(&b.db).unwrap();
    let why = b.refused(ask, json!({"modelId": lost.id}));
    assert_eq!(why, "Something went wrong on the server. Please try again.");
    // Someone else's model reads as missing.
    let other = team(&b.db, "Others");
    let theirs = taught(&b.db, &other.id, "table-knn").unwrap().row.id;
    let hidden = b.refused(ask, json!({"modelId": theirs}));
    assert_eq!(hidden, format!("No model with id \"{theirs}\"."));
}

#[test]
fn details_are_pulled_out_of_text() {
    let Some(b) = bench() else { return };
    let ask = "PredictService/Predict";
    let Some(t) = b.taught("pull-details") else {
        return;
    };
    let id = &t.row.id;
    let text = &t.row.columns[0]["name"];
    let text = text.as_str().unwrap();
    let missing = format!("Send the text to pull details out of in the {text} field.");
    let with = |s: &str| json!({"modelId": id, "fields": {text: s}});
    assert_eq!(b.refused(ask, json!({"modelId": id})), missing);
    assert_eq!(b.refused(ask, with(" \n")), missing);
    assert_eq!(
        b.refused(ask, with(&"word ".repeat(14_000))),
        "The text is 68 KB; send at most 64 KB."
    );
    // Placed on a worker that is gone, it answers all the same.
    let mut placed = t.row.clone();
    placed.worker_id = common::id();
    placed.update(&b.db).unwrap();
    let (status, a) = b.call(ask, with("nothing to find"));
    assert_eq!(status, 200, "{a}");
    assert_eq!(a["details"].as_array().unwrap().len(), t.row.labels.len());
    let q = t.asked.iter().find(|q| !q.fields[text].is_null()).unwrap();
    let (_, a) = b.call(ask, q.body(id, false));
    let found = a["details"][0]["text"].as_str().unwrap_or("");
    assert_eq!(a["predictionId"].is_null(), found.is_empty(), "{a}");
}

/// The models of tables that pick a label or answer with a number.
fn explained(b: &Bench) -> impl Iterator<Item = Taught> + '_ {
    let all = taught::names().into_iter().filter_map(|n| b.taught(&n));
    all.filter(|t| {
        let table = t
            .asked
            .iter()
            .all(|q| q.file.is_empty() && !q.fields.is_null());
        table && t.known && ["class", "number"].contains(&t.answers.as_str())
    })
}

#[test]
fn answers_are_explained_by_their_columns() {
    let Some(b) = bench() else { return };
    let explain = "PredictService/Explain";
    let mut told = 0;
    for t in explained(&b) {
        let (id, name) = (&t.row.id, &t.row.name);
        for q in t.asked.iter().take(2) {
            let body = json!({"modelId": id, "fields": q.fields});
            let (status, x) = both_near(b.s.addr, explain, &body, &b.who, allowed(&t));
            if status != 200 {
                continue;
            }
            told += 1;
            let of = |v: &Value| v.as_f64().unwrap_or(0.0);
            let moved = x["contributions"].as_array().cloned().unwrap_or_default();
            let sum: f64 = moved.iter().map(|c| of(&c["effect"])).sum();
            let (value, typical) = (of(&x["value"]), of(&x["typical"]));
            let off = (value - typical - sum).abs();
            assert!(off < 1e-4 * value.abs().max(1.0), "{name}: {x}");
        }
    }
    assert!(told > 10, "{told}");
    let t = b.taught("table-forest").unwrap();
    let q = &t.asked[0];
    let ask = |label: &str| json!({"modelId": t.row.id, "fields": q.fields, "label": label});
    let x = b.told(explain, ask(t.row.labels.last().unwrap()));
    assert_eq!(x["label"], json!(t.row.labels.last().unwrap()));
    let why = b.refused(explain, ask("no such"));
    assert!(why.contains("doesn't answer \"no such\""), "{why}");
    for name in ["photo-cnn", "several-numbers", "put-in-order"] {
        let t = b.taught(name).unwrap();
        b.refused(explain, json!({"modelId": t.row.id}));
        b.refused("PredictService/FindFlips", json!({"modelId": t.row.id}));
    }
    let mut old = b.taught("table-knn").unwrap().row;
    old.columns = json!([]);
    old.update(&b.db).unwrap();
    let why = b.refused(explain, json!({"modelId": old.id}));
    assert!(why.contains("before the server kept"), "{why}");
}

#[test]
fn a_model_is_explained_by_what_it_was_asked() {
    let Some(b) = bench() else { return };
    let explain = "PredictService/ExplainModel";
    let mut t = b.taught("table-knn").unwrap();
    let body = json!({"modelId": t.row.id});
    let none = b.refused(explain, body.clone());
    assert!(none.starts_with("There are no rows"), "{none}");

    // The examples it learned from, before it was asked anything.
    let data = common::dataset(&b.team.id, "Examples", 1, "2026-03-01T00:00:00Z");
    let mut data = data;
    data.insert(&b.db).unwrap();
    let mut job = run_on(&b.team.id, &data.id, 3);
    job.insert(&b.db).unwrap();
    t.row.job_id = job.id.clone();
    t.row.update(&b.db).unwrap();
    let names: Vec<&str> = t.asked[0]
        .fields
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let mut csv = format!("\u{feff}{}\n", names.join(","));
    for q in t.asked.iter().take(8) {
        let cell = |n: &&str| format!("\"{}\"", q.fields[*n].as_str().unwrap_or(""));
        let cells: Vec<String> = names.iter().map(cell).collect();
        csv += &format!("{}\n", cells.join(","));
    }
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{}.csv", data.id)), csv).unwrap();
    // This server remembers the model for a moment.
    std::thread::sleep(Duration::from_secs(3));
    let (status, x) = both_near(b.s.addr, explain, &body, &b.who, allowed(&t));
    assert_eq!(status, 200, "{x}");
    assert_eq!(x["source"], json!("examples"), "{x}");
    let columns = x["columns"].as_array().unwrap();
    assert_eq!(columns.len(), t.row.columns.as_array().unwrap().len());
    let share = columns.iter().map(|c| c["share"].as_f64().unwrap_or(0.0));
    assert!((share.sum::<f64>() - 1.0).abs() < 1e-6, "{x}");
}

#[test]
fn the_smallest_changes_that_flip_an_answer_are_found() {
    let Some(b) = bench() else { return };
    let find = "PredictService/FindFlips";
    let mut found = 0;
    for t in explained(&b) {
        for q in t.asked.iter().take(2) {
            let body = json!({"modelId": t.row.id, "fields": q.fields});
            let (status, f) = both_near(b.s.addr, find, &body, &b.who, allowed(&t));
            for flip in f["flips"].as_array().into_iter().flatten() {
                assert_eq!(status, 200);
                found += 1;
                assert_ne!(flip["label"], f["label"], "{f}");
                // Asked again with the changes made, the answer is another.
                let mut fields = q.fields.clone();
                for c in flip["changes"].as_array().unwrap() {
                    fields[c["column"].as_str().unwrap()] = c["to"].clone();
                }
                let ask = json!({"modelId": t.row.id, "fields": fields});
                let a = b.ours("PredictService/Predict", ask);
                assert_eq!(a["guesses"][0]["label"], flip["label"], "{a} {f}");
            }
        }
    }
    assert!(found > 5, "{found}");
}

#[test]
fn a_browser_gets_the_models_it_may_have() {
    let Some(b) = bench() else { return };
    let get = "ModelService/GetDeviceModel";
    let mut t = b.taught("table-knn").unwrap();
    let ask = json!({"id": t.row.id});
    let no = b.refused(get, ask.clone());
    assert!(
        no.starts_with("This model runs on the server only."),
        "{no}"
    );
    t.row.on_device = true;
    t.row.update(&b.db).unwrap();
    let (_, m) = b.call(get, ask.clone());
    let weights = BASE64_STANDARD
        .decode(m["weights"].as_str().unwrap())
        .unwrap();
    assert_eq!(taught::sum(&weights), t.row.sha256);
    assert_eq!(m["model"]["id"], json!(t.row.id));
    let refusals = [
        ("language-model", 1, "Language models"),
        ("speech-to-text", 1, "Speech to text models"),
        ("pull-details", 1, "Models that pull details"),
        ("table-knn", 60 << 20, "This model is 60 MB"),
    ];
    for (kind, size, why) in refusals {
        t.row.architecture = kind.into();
        t.row.size_bytes = size;
        t.row.update(&b.db).unwrap();
        let no = b.refused(get, ask.clone());
        assert!(no.starts_with(why), "{no}");
    }
}

#[test]
fn an_example_is_picked_of_a_photo_tables_rows() {
    let Some(b) = bench() else { return };
    let (Some(mut t), Some(zip)) = (b.taught("photo-table"), taught::file("photo-table.data.gz"))
    else {
        return;
    };
    let about = taught::file("photo-table.json.gz").unwrap();
    let about: Value = serde_json::from_slice(&about).unwrap();
    let mut data = dataset(&b.team.id, "Photos", 4, "2026-03-01T00:00:00Z");
    data.target = about["target"].as_str().unwrap().into();
    data.insert(&b.db).unwrap();
    let mut job = run_on(&b.team.id, &data.id, 3);
    job.insert(&b.db).unwrap();
    t.row.job_id = job.id.clone();
    t.row.update(&b.db).unwrap();
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{}.zip", data.id));
    std::fs::write(&file, zip).unwrap();
    let get = "ModelService/GetModelExample";
    let ask = json!({"modelId": t.row.id});
    let e = b.ours(get, ask.clone());
    let answer = json!(e["answer"].as_str().unwrap());
    assert!(json!(t.row.labels).as_array().unwrap().contains(&answer));
    let columns = t.row.columns.as_array().unwrap();
    let read: Vec<&str> = columns
        .iter()
        .filter(|c| c["kind"] != "photo")
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    let fields = e["fields"].as_object().unwrap();
    assert!(!fields.is_empty() && fields.keys().all(|k| read.contains(&k.as_str())));
    std::fs::write(&file, b"no zip").unwrap();
    let why = b.refused(get, ask);
    assert_eq!(why, "Something went wrong on the server. Please try again.");
}

#[test]
fn a_model_on_a_worker_that_is_gone_says_so() {
    let Some(b) = bench() else { return };
    let ask = "PredictService/Predict";
    let mut t = b.taught("table-knn").unwrap();
    t.row.worker_id = common::id();
    t.row.update(&b.db).unwrap();
    let why = b.refused(ask, json!({"modelId": t.row.id}));
    assert_eq!(why, "This model runs on a worker that was removed, which is offline or full right now. Wait for it, or change where the model runs on its page.");
}

#[test]
fn known_answers_come_before_the_model() {
    let Some(b) = bench() else { return };
    let ask = "PredictService/Predict";
    let t = b.taught("table-knn").unwrap();
    let id = &t.row.id;
    let q = &t.asked[0];
    let fields = q.fields.as_object().unwrap();
    let (column, value) = fields.iter().find(|(_, v)| v.as_str() != Some("")).unwrap();
    let label = t.row.labels.last().unwrap();
    let was = b.ours(ask, q.body(id, false));
    assert!(was["knownAnswerId"].is_null());

    // Wrong ones are refused as Go refuses them.
    let save = "ModelService/SaveKnownAnswer";
    let known =
        |m: Value, label: &str| json!({"modelId": id, "knownAnswer": {"match": m, "label": label}});
    b.refused(save, known(json!({}), label));
    b.refused(save, known(json!({"no such": "1"}), label));
    b.refused(save, known(json!({column: value}), "no such label"));
    b.refused(save, known(json!({column: "x".repeat(1001)}), label));
    let mut changed = known(json!({column: value}), label);
    changed["knownAnswer"]["id"] = json!("nope");
    assert_eq!(
        b.refused(save, changed),
        "No such known answer on this model."
    );

    let k = b.ours(save, known(json!({column: value}), label));
    let kid = k["knownAnswer"]["id"].as_str().unwrap();
    let a = b.ours(ask, q.body(id, false));
    assert_eq!(a["knownAnswerId"], json!(kid), "{a}");
    assert_eq!(a["guesses"], json!([{"label": label, "probability": 1}]));
    assert!(a["predictionId"].is_null());
    // Changed, it keeps its place; deleted, the model answers again.
    let mut other = known(json!({column: value}), &t.row.labels[0]);
    other["knownAnswer"]["id"] = json!(kid);
    other["knownAnswer"]["note"] = json!(" as Ann said ");
    let k = b.ours(save, other);
    assert_eq!(k["knownAnswer"]["note"], json!("as Ann said"));
    let a = b.ours(ask, q.body(id, false));
    assert_eq!(a["guesses"][0]["label"], json!(t.row.labels[0]));
    let delete = json!({"modelId": id, "id": kid});
    b.ours("ModelService/DeleteKnownAnswer", delete.clone());
    b.refused("ModelService/DeleteKnownAnswer", delete);
    let again = b.ours(ask, q.body(id, false));
    assert!(taught::same(&again, &was), "{again} is not {was}");
    let audits = audits(&b.db, &b.team.id);
    let said = format!(
        "saved a known answer: {column} = {} → {label}",
        value.as_str().unwrap()
    );
    assert!(audits.iter().any(|(_, _, d)| *d == said), "{audits:?}");
    assert!(audits.iter().any(|(_, _, d)| d == "deleted a known answer"));
}

#[test]
fn versions_take_the_models_test_questions() {
    let Some(b) = bench() else { return };
    let mut t = b.taught("number-knn").unwrap();
    let other = b.other_reading("number-knn");
    let live = version(&b.db, &t.row.id, 1, &t);
    let old = version(&b.db, &t.row.id, 2, &other);
    t.row.version_id = live.id.clone();
    t.row.update(&b.db).unwrap();
    let id = &t.row.id;
    for (i, q) in t.asked.iter().take(4).enumerate() {
        let off = if i == 3 { 1000.0 } else { 0.0 };
        let question = json!({"fields": q.fields, "value": f64::from(q.output[0]) + off});
        let save = json!({"modelId": id, "testQuestion": question});
        b.ours("ModelService/SaveTestQuestion", save);
    }
    let run = "ModelService/RunTestQuestions";
    let (status, r) = b.call(run, json!({"modelId": id}));
    assert_eq!(status, 200, "{r}");
    let score = |r: &Value| {
        (
            r["right"].clone(),
            r["total"].clone(),
            r["versionNumber"].clone(),
        )
    };
    assert_eq!(score(&r), (json!(3), json!(4), json!(1)), "{r}");
    let (_, r) = b.call(run, json!({"modelId": id, "versionId": old.id}));
    assert_eq!(r["versionNumber"], json!(2), "{r}");
    assert_eq!(r["results"].as_array().unwrap().len(), 4);
    b.refused(run, json!({"modelId": id, "versionId": "nope"}));
}

#[test]
fn a_version_on_trial_answers_its_share() {
    let Some(b) = bench() else { return };
    let ask = "PredictService/Predict";
    let mut t = b.taught("number-knn").unwrap();
    let other = b.other_reading("number-knn");
    let live = version(&b.db, &t.row.id, 1, &t);
    let tried = version(&b.db, &t.row.id, 2, &other);
    t.row.version_id = live.id.clone();
    t.row.update(&b.db).unwrap();
    let id = &t.row.id;
    let answers = |i: usize, of: &Taught| {
        let body = t.asked[i].body(&of.row.id, false);
        b.ours(ask, body)["value"].clone()
    };
    // A question the two answer differently.
    let mut all = 0..t.asked.len();
    let i = all
        .find(|i| answers(*i, &t) != answers(*i, &other))
        .unwrap();
    let (q, ours, theirs) = (&t.asked[i], answers(i, &t), answers(i, &other));
    let answer = |of: &Taught| answers(i, of);

    let start =
        |shadow: bool| json!({"modelId": id, "versionId": tried.id, "share": 50, "shadow": shadow});
    b.ours("ModelService/StartModelTrial", start(false));
    let said: Vec<Value> = (0..60).map(|_| answer(&t)).collect();
    let by_theirs = said.iter().filter(|v| **v == theirs).count();
    assert!((10..50).contains(&by_theirs), "{by_theirs} of 60");
    assert!(said.iter().all(|v| *v == ours || *v == theirs));

    // Stopped, the live version answers all; a second stop changes nothing.
    let stop = "ModelService/StopModelTrial";
    for _ in 0..2 {
        let m = b.ours(stop, json!({"modelId": id}));
        assert!(m["model"]["trial"].is_null(), "{m}");
    }
    assert!((0..20).all(|_| answer(&t) == ours));

    // In a shadow trial the live version answers, and the other's answer
    // to the same question is kept beside it.
    b.ours("ModelService/StartModelTrial", start(true));
    let a = b.ours(ask, q.body(id, false));
    assert_eq!(a["value"], ours);
    let live_id = a["predictionId"].as_str().unwrap().to_owned();
    let mut shadow = None;
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(50));
        let cores = Database::new(Some(url_of_test()));
        kinetio::Runtime::new().unwrap().block_on(async {
            ANSWERS.flush(&cores.get().await.unwrap()).await.unwrap();
        });
        let kept = tables::Answer::query()
            .filter(tables::Answer::SHADOW_OF.eq(live_id.clone()))
            .all(&b.db)
            .unwrap();
        shadow = kept.into_iter().next();
        if shadow.is_some() {
            break;
        }
    }
    let shadow = shadow.expect("a shadow answer");
    assert_eq!(shadow.version_id, tried.id);
    assert!((shadow.value - theirs.as_f64().unwrap()).abs() < 1e-3);
    let details: Vec<String> = audits(&b.db, &b.team.id).into_iter().map(|a| a.2).collect();
    assert!(
        details.contains(&"stopped the trial".to_owned()),
        "{details:?}"
    );
}
