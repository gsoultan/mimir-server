// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models made from files, replaced and deleted, also when whoever asked
//! leaves part way, and the model types people describe. Needs
//! MIMIR_TEST_DATABASE_URL (a database `mimir-server migrate` made);
//! without it the tests say so and pass.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::io::Read;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use common::leaving::{answered, leave_everywhere, shortly, soon};
use common::*;
use ferrostat::random::Rng;
use ferrostat::tensor::Tape;
use kinetio_http::Method;
use mimir_arch::kinds::network::Net;
use mimir_arch::Spec;
use mimir_server::models::create::Intake;
use mimir_server::models::keep;
use mimir_server::models::signature::Rules;
use serde_json::{json, Value};
use stormbreaker::driver::postgres::AsyncPgDb;

/// A team of the test's own, and an admin of it.
struct Team {
    db: PgDb,
    team: String,
    admin: tables::User,
    cookie: String,
}

impl Team {
    fn new(url: &str) -> Team {
        let db = PgDb::connect(url).unwrap();
        let suffix = id();
        let mut team = tables::Team {
            id: id(),
            name: format!("Making {suffix}"),
            create_time: at("2026-01-01T00:00:00Z"),
        };
        team.insert(&db).unwrap();
        let admin = user(&db, &team.id, &format!("mk-{suffix}@example.com"), 3, "");
        let (_, cookie) = session(&db, &admin);
        Team {
            db,
            team: team.id,
            admin,
            cookie,
        }
    }

    /// Someone else of the team, an editor, and their cookie.
    fn editor(&self) -> String {
        let u = user(
            &self.db,
            &self.team,
            &format!("ed-{}@example.com", id()),
            2,
            "",
        );
        session(&self.db, &u).1
    }

    fn call(&self, a: SocketAddr, method: &str, body: &Value) -> (StatusCode, Value) {
        call_as(a, &self.cookie, method, body)
    }

    /// The answer of a call that must work.
    fn ok(&self, a: SocketAddr, method: &str, body: &Value) -> Value {
        let (status, v) = self.call(a, method, body);
        assert_eq!(status, StatusCode::OK, "{method}: {v}");
        v
    }

    /// Why a call is refused, and how.
    fn no(&self, a: SocketAddr, method: &str, body: &Value) -> (StatusCode, String) {
        let (status, v) = self.call(a, method, body);
        assert_ne!(status, StatusCode::OK, "{method}: {v}");
        (status, v["message"].as_str().unwrap_or_default().to_owned())
    }

    /// The last thing in the team's log.
    fn last(&self) -> (String, String, String) {
        let mut rows = tables::AuditEvent::query()
            .filter(tables::AuditEvent::TEAM_ID.eq(Some(self.team.clone())))
            .all(&self.db)
            .unwrap();
        rows.sort_by(|a, b| a.time.cmp(&b.time).then(a.id.cmp(&b.id)));
        let e = rows.pop().unwrap();
        (e.action, e.target, e.detail)
    }

    fn model(&self, id: &str) -> Option<tables::MlModel> {
        tables::MlModel::query()
            .filter(tables::MlModel::ID.eq(id.to_owned()))
            .first(&self.db)
            .unwrap()
    }

    /// Sends a file ahead and gives the upload's id.
    fn send(&self, a: SocketAddr, b: &[u8]) -> String {
        let headers = [("cookie", self.cookie.as_str()), ("user-agent", CHROME)];
        let got = http(a, Method::Post, "/api/uploads", b, &headers);
        assert_eq!(got.status, 200, "{}", got.text());
        let v: Value = serde_json::from_str(got.text()).unwrap();
        v["upload"].as_str().unwrap().to_owned()
    }
}

fn call_as(a: SocketAddr, cookie: &str, method: &str, body: &Value) -> (StatusCode, Value) {
    let headers = [("cookie", cookie), ("user-agent", CHROME)];
    let (status, body) = call(a, method, &body.to_string(), &headers);
    let v = serde_json::from_str(&body).unwrap_or_else(|e| panic!("{e}: {body}"));
    (status, v)
}

/// The test's database, or that there is none.
fn database() -> Option<String> {
    let url = std::env::var("MIMIR_TEST_DATABASE_URL").ok();
    if url.is_none() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
    }
    url
}

/// A file of the Go converter's tests.
fn test_file(name: &str) -> Vec<u8> {
    let at = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../testdata/models")
        .join(name);
    std::fs::read(at).unwrap()
}

/// The weights of a model that reads digits and never learned to.
fn digits() -> Vec<u8> {
    let a = mimir_arch::lookup("mnist-mlp").unwrap();
    let spec = Spec {
        input_shape: a.input_shape.clone(),
        labels: a.labels.clone(),
        ..Spec::default()
    };
    let mut tape = Tape::new();
    let net = Net::fresh(&mut tape, a, &spec, &mut Rng::seed_from_u64(1)).unwrap();
    net.save(&tape).unwrap().write().unwrap()
}

fn live(id: &str) -> std::path::PathBuf {
    test_data().join("models").join(format!("{id}.mim"))
}

fn kept(id: &str) -> std::path::PathBuf {
    let versions = test_data().join("models").join("versions");
    versions.join(format!("{id}.mim"))
}

/// Files still being written, or that nobody took away.
fn unfinished() -> usize {
    let folder = std::fs::read_dir(test_data().join("models")).unwrap();
    folder
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".upload-"))
        .count()
}

#[test]
fn models_are_made_from_files() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let t = Team::new(&url);
    let server = server(url);
    let a = server.addr;
    let make = "ModelService/CreateModel";
    let left = unfinished();

    // What isn't taken.
    let no = |body: Value| {
        let (status, why) = t.no(a, make, &body);
        assert_eq!(status, StatusCode::BAD_REQUEST, "{why}");
        why
    };
    assert_eq!(
        no(json!({"name": " ", "architecture": "mim"})),
        "Give the model a name of up to 100 characters."
    );
    assert_eq!(
        no(json!({"name": "m", "architecture": "gpt"})),
        r#"Unknown model type "gpt". Pick one from the list of model types."#
    );
    assert!(no(json!({"name": "m", "architecture": "table-forest"}))
        .ends_with(" models are taught from a dataset here rather than uploaded. Choose Teach a new model."));
    assert_eq!(
        no(json!({"name": "m", "architecture": "mim"})),
        "The model file is empty."
    );
    assert_eq!(
        no(json!({"name": "m", "architecture": "mim", "weights": "aGVsbG8=", "upload": "x"})),
        "Send the model file or an upload, not both."
    );
    assert_eq!(
        no(json!({"name": "m", "architecture": "mim", "upload": "x"})),
        "That upload isn't here any more: an upload can be used once, within an hour of sending it. Send the file again."
    );
    assert_eq!(
        no(json!({"name": "m", "architecture": "mim", "weights": "aGVsbG8="})),
        "This file can't be used here: this isn't a .mim, ONNX or GGUF model file, or a ZIP of a Hugging Face model folder."
    );
    assert_eq!(unfinished(), left);

    // Weights of a type the server builds.
    let b = digits();
    let v = t.ok(
        a,
        make,
        &json!({"name": " digits ", "description": "d", "architecture": "mnist-mlp", "weights": STANDARD.encode(&b)}),
    );
    let m = t.model(v["model"]["id"].as_str().unwrap()).unwrap();
    assert_eq!((m.name.as_str(), m.description.as_str()), ("digits", "d"));
    assert_eq!(m.size_bytes, i64::try_from(b.len()).unwrap());
    assert_eq!(m.team_id.as_deref(), Some(t.team.as_str()));
    assert_eq!((m.temperature, m.max_tokens), (0.7, 256));
    assert_eq!(std::fs::read(live(&m.id)).unwrap(), b);
    assert_eq!(std::fs::read(kept(&m.version_id)).unwrap(), b);
    assert_eq!(v["model"]["version"], m.sha256.as_str());
    assert_eq!(v["model"]["labels"][9], "9");
    let last = t.last();
    assert_eq!(
        (last.0.as_str(), last.1.as_str(), last.2.as_str()),
        ("model.create", "digits", "Handwritten digits (small)")
    );
    let versions = t.ok(
        a,
        "ModelService/ListModelVersions",
        &json!({"modelId": m.id}),
    );
    assert_eq!(versions["versions"][0]["number"], 1);
    assert_eq!(versions["versions"][0]["live"], true);
    assert_eq!(
        versions["versions"][0]["source"],
        "MODEL_VERSION_SOURCE_UPLOADED"
    );

    // Whole models, in the message and sent ahead, whatever they are sent
    // as: the file says what it is.
    let whole = [
        (
            "tiny-cnn.onnx",
            "mim",
            "Mimir Model file, converted from ONNX",
        ),
        (
            "tiny-llama.gguf",
            "language-model",
            "Language model, converted from GGUF",
        ),
        (
            "tiny-whisper.zip",
            "speech-to-text",
            "Speech to text, converted from a Hugging Face folder",
        ),
        (
            "tiny-clip.zip",
            "photo-search",
            "Photo search by words, converted from a Hugging Face folder",
        ),
        ("tiny-embed.mim", "text-embedding", "Document search"),
        ("tiny-rerank.mim", "reranker", "Search re-ranker"),
    ];
    for (i, (file, kind, detail)) in whole.into_iter().enumerate() {
        let b = test_file(file);
        let mut req = json!({"name": file, "architecture": "mim"});
        if i % 2 == 0 {
            req["weights"] = STANDARD.encode(&b).into();
        } else {
            req["upload"] = t.send(a, &b).into();
        }
        let v = t.ok(a, make, &req);
        let m = t.model(v["model"]["id"].as_str().unwrap()).unwrap();
        assert_eq!(m.architecture, kind, "{file}");
        let on_disk = std::fs::read(live(&m.id)).unwrap();
        assert!(on_disk.starts_with(b"MIM\0"), "{file}");
        assert_eq!(m.size_bytes, i64::try_from(on_disk.len()).unwrap());
        assert_eq!(
            m.sha256,
            mimir_server::models::weights::Sum::of(&on_disk).sha256
        );
        if file.ends_with(".mim") {
            assert_eq!(on_disk, b, "{file}");
        }
        assert_eq!(t.last().2, detail);
        if let Some(upload) = req["upload"].as_str() {
            // Once only.
            let again = json!({"name": "again", "architecture": "mim", "upload": upload});
            assert!(no(again).starts_with("That upload isn't here any more"));
        }
        if kind == "mim" {
            assert_eq!(v["model"]["inputShape"], json!(["3", "16", "16"]), "{v}");
        }
        t.ok(a, "ModelService/DeleteModel", &json!({"id": m.id}));
        assert!(!live(&m.id).exists() && !kept(&m.version_id).exists());
        assert_eq!(t.last().0, "model.delete");
    }
    assert_eq!(unfinished(), left);
}

#[test]
fn a_version_is_put_live_and_a_model_deleted() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let t = Team::new(&url);
    let server = server(url);
    let a = server.addr;
    let weights = STANDARD.encode(digits());
    let new = json!({"name": "digits", "architecture": "mnist-mlp", "weights": weights});
    let v = t.ok(a, "ModelService/CreateModel", &new);
    let m = t.model(v["model"]["id"].as_str().unwrap()).unwrap();

    // Another version, which it tries.
    let mut second = tables::ModelVersion {
        piece: 0,
        shown: 0,
        id: id(),
        create_time: Utc::now(),
        model_id: m.id.clone(),
        number: 2,
        source: 2,
        size_bytes: 7,
        sha256: "cd".repeat(32),
        input_shape: vec![1, 28, 28],
        labels: vec!["a".into()],
        features: vec!["f".into()],
        columns: json!([{"name": "f", "kind": "number"}]),
        job_id: "job".into(),
        accuracy: 0.5,
        note: String::new(),
    };
    second.insert(&t.db).unwrap();
    std::fs::write(kept(&second.id), b"seconds").unwrap();
    let trial = json!({"modelId": m.id, "versionId": second.id, "share": 10});
    t.ok(a, "ModelService/StartModelTrial", &trial);

    let using = "ModelService/UseModelVersion";
    let to = |version: &str| json!({"modelId": m.id, "versionId": version});
    let (status, why) = t.no(a, using, &to("nope"));
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(why, r#"No version with id "nope"."#);
    // The one it has changes nothing.
    t.ok(a, using, &to(&m.version_id));
    assert_eq!(t.model(&m.id).unwrap().trial_version_id, second.id);

    t.ok(a, using, &to(&second.id));
    let now = t.model(&m.id).unwrap();
    assert_eq!(now.version_id, second.id);
    assert_eq!(
        (now.size_bytes, now.sha256.as_str()),
        (7, second.sha256.as_str())
    );
    assert_eq!(
        (now.features, now.job_id.as_str()),
        (second.features.clone(), "job")
    );
    assert_eq!(now.columns, second.columns);
    assert_eq!((now.trial_version_id.as_str(), now.trial_share), ("", 0));
    assert!(now.trial_start.is_none());
    assert_eq!(std::fs::read(live(&m.id)).unwrap(), b"seconds");
    assert_eq!(
        t.last(),
        (
            "model.version".into(),
            "digits".into(),
            "now answers with version 2".into()
        )
    );
    // And back: the first is still whole.
    t.ok(a, using, &to(&m.version_id));
    assert_eq!(std::fs::read(live(&m.id)).unwrap(), digits());

    // One that was deleted since it was looked up isn't put live.
    let deleted = tables::ModelVersion {
        id: id(),
        ..second.clone()
    };
    let why = kinetio::Runtime::new().unwrap().block_on(async {
        let db = AsyncPgDb::connect(&url_of_test()).await.unwrap();
        let data = test_data().display().to_string();
        keep::use_version(&db, &data, &deleted).await.unwrap_err()
    });
    let gone = format!(r#"No version with id "{}"."#, deleted.id);
    assert_eq!(why.message, gone);
    assert_eq!(t.model(&m.id).unwrap().version_id, m.version_id);
    assert_eq!(std::fs::read(live(&m.id)).unwrap(), digits());

    // A model others run on stays.
    let mut tune = tables::MlModel {
        id: id(),
        name: "tuned".into(),
        base_model_id: m.id.clone(),
        version_id: String::new(),
        ..t.model(&m.id).unwrap()
    };
    tune.insert(&t.db).unwrap();
    let gone = json!({"id": m.id});
    let (status, why) = t.no(a, "ModelService/DeleteModel", &gone);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        why,
        "digits has fine-tunes that run on it, such as tuned. Delete them first."
    );
    t.ok(a, "ModelService/DeleteModel", &json!({"id": tune.id}));

    // What is only about it goes with it.
    let mut found = tables::Collection {
        id: id(),
        create_time: Utc::now(),
        name: "papers".into(),
        team_id: Some(t.team.clone()),
        embedding_model_id: m.id.clone(),
        language_model_id: String::new(),
        instructions: String::new(),
        created_by: String::new(),
        kind: "documents".into(),
        speech_model_id: String::new(),
        rerank_model_id: String::new(),
    };
    found.insert(&t.db).unwrap();
    let papers = test_data().join("documents").join(&found.id);
    std::fs::create_dir_all(&papers).unwrap();
    std::fs::write(papers.join("one"), b"text").unwrap();
    t.ok(a, "ModelService/DeleteModel", &gone);
    assert!(t.model(&m.id).is_none());
    for path in [live(&m.id), kept(&m.version_id), kept(&second.id), papers] {
        assert!(!path.exists(), "{}", path.display());
    }
    let (status, why) = t.no(a, "ModelService/DeleteModel", &gone);
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(why, format!(r#"No model with id "{}"."#, m.id));
}

#[test]
fn people_describe_their_own_model_types() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let t = Team::new(&url);
    let server = server(url);
    let a = server.addr;
    let save = "ModelService/SaveArchitecture";
    let name = format!("mine-{}", id().get(..13).unwrap());
    let ours = |output: &str, items: i32| json!({"name": name, "title": " My net ", "input": "tensor", "output": output, "items": items});

    let (status, why) = t.no(a, save, &json!({"name": "My Net"}));
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(why.starts_with("Name it in lower case letters"));
    let (_, why) = t.no(
        a,
        save,
        &json!({"name": "mim", "input": "table", "output": "class"}),
    );
    assert_eq!(why, "mim is a built-in model type. Pick another name.");
    let (_, why) = t.no(a, save, &ours("ranked", 101));
    assert_eq!(why, "A ranked list has 1 to 100 items.");

    let v = t.ok(a, save, &ours("class", 7));
    assert_eq!(v["architecture"]["title"], "My net");
    assert_eq!(v["architecture"]["custom"], true);
    assert_eq!(v["architecture"]["trainable"], true);
    assert!(v["architecture"]["items"].is_null(), "{v}");
    assert_eq!(t.last().2, "reads tensor, answers class");

    // Someone else may use it, not change it.
    let other = t.editor();
    let (status, v) = call_as(a, &other, save, &ours("number", 0));
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        v["message"],
        format!("{name} was described by someone else. Ask them or an owner to change it, or pick another name.")
    );

    // Its models are kept as they are, reading and answering what the
    // person says.
    let make = "ModelService/CreateModel";
    let mut new = json!({"name": "n", "architecture": name, "weights": "aGVsbG8="});
    let (_, why) = t.no(a, make, &new);
    assert_eq!(why, "Say how many numbers the model reads.");
    new["inputShape"] = json!([4]);
    new["labels"] = json!(["yes ", "no"]);
    let v = t.ok(a, make, &new);
    let m = t.model(v["model"]["id"].as_str().unwrap()).unwrap();
    assert_eq!(
        (m.input_shape, m.labels),
        (vec![4], vec!["yes".into(), "no".into()])
    );
    assert_eq!(std::fs::read(live(&m.id)).unwrap(), b"hello");

    let gone = json!({"name": name});
    let (status, why) = t.no(a, "ModelService/DeleteArchitecture", &gone);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        why,
        format!("Models of type {name} still exist. Delete them first.")
    );
    t.ok(a, "ModelService/DeleteModel", &json!({"id": m.id}));
    t.ok(a, "ModelService/DeleteArchitecture", &gone);
    let (status, why) = t.no(a, "ModelService/DeleteArchitecture", &gone);
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        why,
        format!(r#"No model type called "{name}" was described."#)
    );
    assert_ne!(t.admin.id, "");
}

#[test]
fn unsigned_files_are_refused_where_signatures_are_asked_for() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let t = Team::new(&url);
    let server = server_with(url, |s| {
        s.intake = Arc::new(Intake::new(Rules {
            keys: vec![[7; 32]],
            required: true,
        }));
    });
    let a = server.addr;
    let make = "ModelService/CreateModel";
    let weights =
        |b: &[u8]| json!({"name": "m", "architecture": "mim", "weights": STANDARD.encode(b)});
    let (_, why) = t.no(a, make, &weights(&test_file("tiny-cnn.onnx")));
    assert_eq!(why, "This server takes only signed .mim files, and a ONNX model can't carry a signature. Convert it to a .mim file, sign it with mim-sign, and upload that.");
    let (_, why) = t.no(a, make, &weights(&test_file("tiny-embed.mim")));
    assert_eq!(why, "This server takes only signed models, and this .mim file isn't signed. Sign it with mim-sign using a key this server trusts, then upload it again.");
    let mut digits = weights(&digits());
    digits["architecture"] = "mnist-mlp".into();
    let (_, why) = t.no(a, make, &digits);
    assert!(why.contains("this .mim file isn't signed"), "{why}");
}

/// The files of a ZIP in its directory's order, with their names.
fn unzipped(b: &[u8]) -> Vec<(String, Vec<u8>)> {
    let two = |at: usize| usize::from(u16::from_le_bytes(b[at..at + 2].try_into().unwrap()));
    let four = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) as usize;
    let end = b.len() - 22;
    let mut at = four(end + 16);
    let mut files = Vec::new();
    for _ in 0..two(end + 10) {
        let name = String::from_utf8(b[at + 46..at + 46 + two(at + 28)].to_vec()).unwrap();
        let (packed, start) = (four(at + 20), four(at + 42));
        let data = start + 30 + two(start + 26) + two(start + 28);
        let mut out = Vec::new();
        flate2::read::DeflateDecoder::new(&b[data..data + packed])
            .read_to_end(&mut out)
            .unwrap();
        assert_eq!(out.len(), four(at + 24));
        files.push((name, out));
        at += 46 + two(at + 28) + two(at + 30) + two(at + 32);
    }
    files
}

#[test]
fn a_model_is_packed_to_run_on_its_own() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let t = Team::new(&url);
    let other = Team::new(&url);
    let server = server(url);
    let a = server.addr;
    let weights = digits();
    let v = t.ok(
        a,
        "ModelService/CreateModel",
        &json!({"name": "My Digits", "description": "reads", "architecture": "mnist-mlp", "weights": STANDARD.encode(&weights)}),
    );
    let id = v["model"]["id"].as_str().unwrap();
    // What it answers with is packed, whatever is under its own name.
    std::fs::remove_file(live(id)).unwrap();
    std::fs::write(live(id), b"another version's").unwrap();
    let get = |id: &str, query: &str, cookie: &str| {
        let headers = [("cookie", cookie), ("user-agent", CHROME)];
        let path = format!("/api/models/{id}/standalone{query}");
        http(a, Method::Get, &path, b"", &headers)
    };
    let refused = |got: &Got, status: u16, why: &str| {
        assert_eq!(got.status, status, "{}", got.text());
        let v: Value = serde_json::from_str(got.text()).unwrap();
        assert_eq!(v["message"], why);
    };
    refused(
        &get(id, "?for=amiga", &t.cookie),
        400,
        "Pick where it will run: docker, linux-amd64, linux-arm64, windows-amd64, darwin-arm64 or darwin-amd64.",
    );
    assert_eq!(get(id, "?for=docker", "").status, 401);
    refused(
        &get("nope", "?for=docker", &t.cookie),
        404,
        "No model with id \"nope\".",
    );
    assert_eq!(get(id, "?for=docker", &other.cookie).status, 404);

    let got = get(id, "?for=windows-amd64", &t.cookie);
    assert_eq!(got.status, 200);
    assert_eq!(got.header("content-type"), "application/zip");
    assert_eq!(
        got.header("content-disposition"),
        "attachment; filename=\"my-digits-windows-amd64.zip\""
    );
    let files = unzipped(&got.body);
    let names: Vec<&str> = files.iter().map(|f| f.0.as_str()).collect();
    assert_eq!(
        names,
        [
            "my-digits/model.json",
            "my-digits/model.mim",
            "my-digits/README.txt"
        ]
    );
    // mimir-one reads it, and answers with it.
    let folder = std::env::temp_dir().join(format!("mimir-pack-{}", id));
    std::fs::create_dir_all(&folder).unwrap();
    for (name, bytes) in &files {
        std::fs::write(folder.join(name.split_once('/').unwrap().1), bytes).unwrap();
    }
    let pack = mimir_one::Pack::read(&folder).unwrap();
    std::fs::remove_dir_all(folder).unwrap();
    assert_eq!(
        (pack.name.as_str(), pack.description.as_str()),
        ("My Digits", "reads")
    );
    assert_eq!(pack.model.id, id);
    assert_eq!(pack.model.version, v["model"]["version"]);
    assert_eq!(pack.weights, weights);
    let model = mimir_device::Loaded::open(pack.model, &pack.weights).unwrap();
    let question = mimir_device::Question {
        input: vec![0.5; 784],
        ..Default::default()
    };
    assert!(!model.ask(&question).unwrap().guesses.is_empty());
}

/// The row says which weights a model answers with. The file under the model's
/// own name is for one from before versions had files, or whose folder was put
/// back by hand.
#[test]
fn a_model_answers_with_the_version_its_row_names() {
    let data = std::env::temp_dir().join(format!("mimir-names-{}", id()));
    let versions = data.join("models").join("versions");
    std::fs::create_dir_all(&versions).unwrap();
    let folder = data.display().to_string();
    let file = |m: &tables::MlModel| {
        let runtime = kinetio::Runtime::new().unwrap();
        runtime.block_on(keep::live_weights(&folder, m))
    };
    let mut m = model("", "Names", "", "second");
    let own = data.join("models").join(format!("{}.mim", m.id));
    std::fs::write(&own, b"weights").unwrap();
    assert_eq!(file(&m), own);
    let second = versions.join("second.mim");
    std::fs::write(&second, b"weights").unwrap();
    assert_eq!(file(&m), second);
    m.version_id.clear();
    assert_eq!(file(&m), own);
    std::fs::remove_dir_all(&data).unwrap();
}

/// A model has its files and its rows, or none of them, and the file under its
/// name is of the version that is live, wherever whoever made it or changed it
/// leaves.
#[test]
fn a_model_is_whole_though_whoever_changes_it_leaves() {
    let Some(url) = database() else { return };
    let _one_at_a_time = serial();
    let t = Team::new(&url);
    let data = std::env::temp_dir().join(format!("mimir-whole-{}", id()));
    let versions = data.join("models").join("versions");
    std::fs::create_dir_all(&versions).unwrap();
    let front = app::front(&Core::serving(&alone(url, &data)));
    let rows = || {
        let theirs = tables::MlModel::TEAM_ID.eq(Some(t.team.clone()));
        let models = tables::MlModel::query().filter(theirs);
        let models = models.pluck(&t.db, tables::MlModel::ID).unwrap();
        let theirs = tables::ModelVersion::MODEL_ID.is_in(models.clone());
        let versions = tables::ModelVersion::query().filter(theirs);
        let versions = versions.pluck(&t.db, tables::ModelVersion::ID).unwrap();
        [models, versions].map(BTreeSet::from_iter)
    };
    let files = || {
        ["models", "models/versions"].map(|folder| {
            let all = std::fs::read_dir(data.join(folder)).unwrap();
            let names = all.map(|f| f.unwrap().file_name().into_string().unwrap());
            let id = |name: String| name.strip_suffix(".mim").map(str::to_owned);
            names.filter_map(id).collect::<BTreeSet<_>>()
        })
    };
    // Once the changes whose callers left are done.
    let whole = async || {
        let whole = soon(|| rows() == files()).await;
        assert!(whole, "{:?} for {:?}", files(), rows());
    };
    let read = |file: String| std::fs::read(data.join(file)).unwrap();
    kinetio::Runtime::new().unwrap().block_on(async {
        let ranker = STANDARD.encode(test_file("tiny-rerank.mim"));
        let new = json!({"name": "ranker", "architecture": "mim", "weights": ranker});
        let stayed = Cell::new(0);
        let make = async || {
            let make = "ModelService/CreateModel";
            let made = answered(&front, &t.cookie, make, &new).await;
            stayed.set(stayed.get() + 1);
            made["model"]["id"].as_str().unwrap().to_owned()
        };
        let made = leave_everywhere(&make, async || {
            let list = "ModelService/ListModels";
            answered(&front, &t.cookie, list, &json!({})).await;
            shortly(|| rows()[0].len() > stayed.get()).await
        })
        .await;
        whole().await;

        let m = t.model(&made).unwrap();
        let mut second = tables::ModelVersion {
            piece: 0,
            shown: 0,
            id: id(),
            create_time: Utc::now(),
            model_id: m.id.clone(),
            number: 2,
            source: 2,
            size_bytes: 7,
            sha256: "cd".repeat(32),
            input_shape: vec![],
            labels: vec![],
            features: vec![],
            columns: json!([]),
            job_id: String::new(),
            accuracy: 0.0,
            note: String::new(),
        };
        second.insert(&t.db).unwrap();
        std::fs::write(versions.join(format!("{}.mim", second.id)), b"seconds").unwrap();
        let live = || t.model(&m.id).unwrap().version_id;
        let agree = || {
            let version = format!("models/versions/{}.mim", live());
            read(format!("models/{}.mim", m.id)) == read(version)
        };
        let using = async |version: &str| {
            let ask = json!({"modelId": m.id, "versionId": version});
            answered(&front, &t.cookie, "ModelService/UseModelVersion", &ask).await;
        };
        leave_everywhere(
            async || using(&second.id).await,
            async || {
                assert!(soon(agree).await, "answers with {}", live());
                let switched = live() == second.id;
                using(&m.version_id).await;
                switched
            },
        )
        .await;
        assert_eq!(live(), second.id);
        assert!(agree());

        let one = RefCell::new(made);
        let delete = async || {
            let one = json!({"id": *one.borrow()});
            answered(&front, &t.cookie, "ModelService/DeleteModel", &one).await;
        };
        leave_everywhere(delete, async || {
            let left = one.replace(make().await);
            shortly(|| t.model(&left).is_none()).await
        })
        .await;
        whole().await;
    });
    std::fs::remove_dir_all(&data).unwrap();
}
