// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a model again: from a newer file of its examples, from its own
//! database, and from its checked answers. The files are checked against
//! what the Go server answered for the same ones (`testdata/renew.json`).

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::io::{Read as _, Write as _};

use base64::Engine as _;
use common::*;
use kinetio_http::Method;
use mimir_server::again::Again;
use mimir_server::quality::check::{LearnsFrom, Relearn};
use mimir_training::jobs::JobStatus;
use serde_json::{json, Value};

/// A team with an admin, an editor and a viewer, and a server.
struct Desk {
    db: PgDb,
    url: String,
    server: Running,
    team: tables::Team,
    admin: String,
    editor: String,
    viewer: String,
}

impl Drop for Desk {
    /// Takes the runs away, so that no other test's queue starts them.
    fn drop(&mut self) {
        let ours = tables::TrainingJob::TEAM_ID.eq(Some(self.team.id.clone()));
        let _ = tables::TrainingJob::query().filter(ours).delete(&self.db);
    }
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

/// A ZIP of files given as `[name, body]`.
fn zipped(files: &Value) -> Vec<u8> {
    let mut zip = mimir_server::templates::zip::Writer::new();
    for f in files.as_array().unwrap() {
        let body = f[1].as_str().unwrap().as_bytes();
        zip.add(f[0].as_str().unwrap(), 0, body, body);
    }
    zip.finish()
}

/// What a case sends: its ZIP, its text, or nothing.
fn file_of(v: &Value) -> Vec<u8> {
    match v.get("Zip") {
        Some(zip) if !zip.is_null() => zipped(zip),
        _ => v["Text"].as_str().unwrap_or_default().into(),
    }
}

/// A table of `n` rows from the `from`th.
fn rows(from: usize, n: usize) -> String {
    let mut out = "width,kind\n".to_owned();
    for i in from..from + n {
        out.push_str(&format!("{}.5,{}\n", i * 3, ["apple", "pear"][i % 2]));
    }
    out
}

impl Desk {
    fn new(name: &str) -> Option<Desk> {
        let url = url_of_test();
        if url.is_empty() {
            return None;
        }
        let db = PgDb::connect(&url).unwrap();
        let team = team(&db, name);
        let person = |role: i32| {
            // Every person here may use all the team's models.
            let u = user(
                &db,
                &team.id,
                &format!("again-{}@example.com", id()),
                role,
                "",
            );
            let key = tables::User::ID.eq(u.id.clone());
            let sets = vec![tables::User::ALL_MODELS.set(true)];
            tables::User::query().filter(key).update(&db, sets).unwrap();
            session(&db, &u).1
        };
        Some(Desk {
            server: server(url.clone()),
            admin: person(3),
            editor: person(2),
            viewer: person(1),
            url,
            db,
            team,
        })
    }

    fn call_as(&self, who: &str, method: &str, req: &Value) -> Result<Value, Value> {
        let headers = [("cookie", who), ("user-agent", CHROME)];
        let (status, body) = call(self.server.addr, method, &req.to_string(), &headers);
        match status == StatusCode::OK {
            true => Ok(json(&body)),
            false => Err(json(&body)),
        }
    }

    fn ask(&self, method: &str, req: Value) -> Value {
        let got = self.call_as(&self.admin, method, &req);
        got.unwrap_or_else(|e| panic!("{method}: {e}"))
    }

    fn renew(&self, model: &str, file: &[u8]) -> Result<Value, Value> {
        let req = json!({"modelId": model, "file": b64(file), "fileName": "newer.csv"});
        self.call_as(&self.admin, "DatasetService/RenewExamples", &req)
    }

    fn table(&self, name: &str, csv: &str) -> Value {
        let made = self.ask(
            "DatasetService/CreateDataset",
            json!({"name": name, "kind": "DATASET_KIND_TABLE", "target": "kind", "csv": b64(csv.as_bytes())}),
        );
        made["dataset"].clone()
    }

    /// A model that learned from a dataset, and the run that taught it.
    fn taught(&self, name: &str, dataset: &Value) -> (tables::MlModel, tables::TrainingJob) {
        let of = dataset["id"].as_str().unwrap();
        let mut run = tables::TrainingJob {
            name: name.into(),
            trained_rows: dataset["rows"].as_str().unwrap().parse().unwrap(),
            epochs: 0,
            batch_size: 0,
            learning_rate: 0.0,
            hold_out: 0.0,
            ..run_on(&self.team.id, of, JobStatus::Succeeded as i32)
        };
        let mut m = model(&self.team.id, &format!("The {name}"), &run.id, &id());
        run.model_id = m.id.clone();
        run.insert(&self.db).unwrap();
        m.insert(&self.db).unwrap();
        (m, run)
    }

    fn run(&self, id: &str) -> tables::TrainingJob {
        let key = tables::TrainingJob::ID.eq(id.to_owned());
        let found = tables::TrainingJob::query().filter(key).first(&self.db);
        found.unwrap().unwrap()
    }

    /// Marks a run as one that has ended.
    fn ended(&self, id: &str) {
        let key = tables::TrainingJob::ID.eq(id.to_owned());
        let sets = vec![tables::TrainingJob::STATUS.set(JobStatus::Succeeded as i32)];
        let ended = tables::TrainingJob::query()
            .filter(key)
            .update(&self.db, sets);
        assert_eq!(ended.unwrap(), 1);
    }

    fn files(&self, model: &str) -> Vec<tables::ExampleFile> {
        let of = tables::ExampleFile::MODEL_ID.eq(model.to_owned());
        let query = tables::ExampleFile::query().filter(of);
        let mut all = query.all(&self.db).unwrap();
        all.sort_by_key(|f| f.create_time);
        all
    }

    fn kept(&self, dataset: &str) -> String {
        let path = test_data().join("datasets").join(format!("{dataset}.csv"));
        std::fs::read_to_string(path).unwrap()
    }

    fn said(&self, action: &str) -> Vec<String> {
        let all = audits(&self.db, &self.team.id).into_iter();
        all.filter(|(a, ..)| a == action).map(|(.., d)| d).collect()
    }
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("no text: {v}"))
}

fn without(v: &mut Value, names: &[&str]) {
    if let Some(all) = v.as_object_mut() {
        all.retain(|k, _| !names.contains(&k.as_str()));
    }
}

/// Whether two answers say the same: numbers may differ in their last
/// digits, and signals that score nothing may be left out or in.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            let (x, y) = (x.as_f64().unwrap(), y.as_f64().unwrap());
            x == y || (x - y).abs() <= 1e-5 * x.abs().max(y.abs()).max(1e-9)
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(p, q)| same(p, q))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.keys()
                .chain(y.keys())
                .all(|k| match (x.get(k), y.get(k)) {
                    (Some(p), Some(q)) => same(p, q),
                    (Some(v), None) | (None, Some(v)) => {
                        k == "score" && v.as_f64().is_some_and(|f| f.abs() < 1e-12)
                    }
                    (None, None) => true,
                })
        }
        _ => a == b,
    }
}

/// The signals by score, then by column: Go's order among equals is chance.
fn settle(v: &mut Value) {
    let signals = v.pointer_mut("/check/dataCheck/pictures/signals");
    if let Some(all) = signals.and_then(Value::as_array_mut) {
        let score = |s: &Value| (s["score"].as_f64().unwrap_or(0.0) * 1e9).round();
        all.sort_by(|a, b| {
            let by_score = score(b).partial_cmp(&score(a)).unwrap();
            by_score.then_with(|| a["column"].as_str().cmp(&b["column"].as_str()))
        });
    }
}

#[test]
fn newer_files_are_taken() {
    let _one = serial();
    let Some(d) = Desk::new("Renewed") else {
        return;
    };
    let groups: Value = serde_json::from_str(include_str!("../testdata/renew.json")).unwrap();
    let mut bad = Vec::new();
    for g in groups.as_array().unwrap() {
        let name = text(&g["Name"]);
        let mut made = json!({"name": name, "kind": g["Kind"]});
        if let Some(target) = g.get("Target") {
            made["target"] = target.clone();
        }
        let field = if g.get("Zip").is_some() {
            "archive"
        } else {
            "csv"
        };
        made[field] = json!(b64(&file_of(g)));
        let made = d.ask("DatasetService/CreateDataset", made);
        let mut data = made["dataset"].clone();
        let dataset = text(&data["id"]).to_owned();
        if let Some(fixes) = g.get("Fixes") {
            let req = json!({"id": dataset, "fixes": fixes});
            data = d.ask("DatasetService/FixDataset", req)["dataset"].clone();
        }
        let (m, _) = d.taught(name, &data);
        for s in g["Steps"].as_array().unwrap() {
            if s["Name"] == "bad use" {
                // The generated enums have no room for a number that is
                // no value of theirs, so it reads as none given.
                continue;
            }
            let req = json!({
                "modelId": m.id,
                "file": b64(&file_of(s)),
                "use": s.get("Use").unwrap_or(&json!(0)),
                "checkOnly": s.get("Real").is_none(),
                "fresh": s.get("Fresh").is_some(),
                "fileName": s.get("File").unwrap_or(&json!("")),
            });
            let got = d.call_as(&d.admin, "DatasetService/RenewExamples", &req);
            let mut want = match s.get("Code") {
                Some(code) => json!({"code": code, "message": s["Err"]}),
                None => s["Said"].clone(),
            };
            let mut got = got.unwrap_or_else(|mut e| {
                without(&mut e, &["details"]);
                e
            });
            if let Some(job) = got.get_mut("job") {
                let new = [
                    "id",
                    "createTime",
                    "createdBy",
                    "datasetId",
                    "baseModelId",
                    "parentId",
                    "nextRunTime",
                ];
                without(job, &new);
                without(
                    &mut job["file"],
                    &["id", "createTime", "createdBy", "jobId"],
                );
            }
            let columns = got.pointer_mut("/check/dataCheck/columns");
            for c in columns.and_then(Value::as_array_mut).into_iter().flatten() {
                // Go's had no count beyond a thousand.
                without(c, &["values"]);
            }
            settle(&mut got);
            settle(&mut want);
            if !same(&got, &want) {
                let what = text(&s["Name"]);
                bad.push(format!("{name}, {what}:\n  got  {got}\n  want {want}"));
            }
            if let Some(want) = s.get("Dataset") {
                let got = d.ask("DatasetService/GetDataset", json!({ "id": dataset }));
                let (mut got, mut want) = (got["dataset"].clone(), want.clone());
                without(
                    &mut got,
                    &["id", "createTime", "createdBy", "architectures"],
                );
                if g.get("Zip").is_some() {
                    // How well a ZIP packs isn't Go's to say.
                    without(&mut got, &["sizeBytes"]);
                    without(&mut want, &["sizeBytes"]);
                }
                if !same(&got, &want) {
                    bad.push(format!("{name} after:\n  got  {got}\n  want {want}"));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} differ:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn shared_examples_are_copied_and_a_waiting_run_gives_way() {
    let _one = serial();
    let Some(d) = Desk::new("Copied") else { return };
    let table = d.table("fruit", &rows(0, 20));
    let dataset = text(&table["id"]);
    let (m, first) = d.taught("fruit", &table);
    let (_other, _) = d.taught("other fruit", &table);
    let before = d.kept(dataset);

    let newer = rows(0, 30);
    let got = d.renew(&m.id, newer.as_bytes()).unwrap();
    assert_eq!(got["ownCopy"], true, "{got}");
    assert!(got.get("replacedWaiting").is_none(), "{got}");
    let job = &got["job"];
    let copy = text(&job["datasetId"]);
    assert_ne!(copy, dataset);
    assert_eq!(job["datasetName"], "The fruit examples");
    assert_eq!(d.kept(copy), newer);
    assert_eq!(d.kept(dataset), before, "the other model's examples");
    let run = d.run(text(&job["id"]));
    assert_eq!(run.base_model_id, m.id);
    assert_eq!(run.parent_id, first.id);
    assert_eq!(run.status, JobStatus::Queued as i32);
    assert_eq!(run.team_id.as_deref(), Some(d.team.id.as_str()));

    // The next one goes into the model's own copy, and only its run waits.
    let last = d.renew(&m.id, rows(0, 40).as_bytes()).unwrap();
    assert!(last.get("ownCopy").is_none(), "{last}");
    assert_eq!(last["replacedWaiting"], true, "{last}");
    assert_eq!(last["job"]["datasetId"], copy);
    let gone = d.run(&run.id);
    assert_eq!(gone.status, JobStatus::Cancelled as i32);
    assert!(
        gone.note.starts_with("A newer file came before"),
        "{}",
        gone.note
    );
    assert!(gone.end_time.is_some());
    // One that has started carries on.
    let key = tables::TrainingJob::ID.eq(text(&last["job"]["id"]).to_owned());
    let sets = vec![tables::TrainingJob::STATUS.set(JobStatus::Running as i32)];
    let started = tables::TrainingJob::query().filter(key).update(&d.db, sets);
    assert_eq!(started.unwrap(), 1);
    let after = d.renew(&m.id, rows(5, 40).as_bytes()).unwrap();
    assert_eq!(after["afterRunning"], true, "{after}");
    assert!(after.get("replacedWaiting").is_none(), "{after}");

    let files = d.files(&m.id);
    let of: Vec<_> = files
        .iter()
        .map(|f| (f.rows, f.file_name.as_str()))
        .collect();
    assert_eq!(
        of,
        [(30, "newer.csv"), (40, "newer.csv"), (40, "newer.csv")]
    );
    assert_eq!(files[0].job_id, run.id);
    assert_eq!(files[0].sha256.len(), 64);
    let audits = d.said("model.renew");
    assert_eq!(audits.len(), 3);
    assert_eq!(audits[0], "newer.csv, replaced the examples, 30 rows");
}

#[test]
fn who_may_renew_and_which_models_can_be() {
    let _one = serial();
    let Some(d) = Desk::new("Refused") else {
        return;
    };
    let table = d.table("fruit", &rows(0, 20));
    let (m, _) = d.taught("fruit", &table);
    let file = rows(0, 30);
    let req = |id: &str| json!({"modelId": id, "file": b64(file.as_bytes())});
    let call = "DatasetService/RenewExamples";
    let why = d.call_as(&d.viewer, call, &req(&m.id)).unwrap_err();
    assert_eq!(why["code"], "permission_denied", "{why}");
    let why = d.call_as(&d.editor, call, &req(&id())).unwrap_err();
    assert_eq!(why["code"], "not_found", "{why}");
    let mut loaded = model(&d.team.id, "loaded", "", &id());
    loaded.insert(&d.db).unwrap();
    let why = d.call_as(&d.editor, call, &req(&loaded.id)).unwrap_err();
    assert_eq!(why["code"], "failed_precondition", "{why}");
    assert!(text(&why["message"]).starts_with("This model was uploaded as a file"));
    assert!(d.call_as(&d.editor, call, &req(&m.id)).is_ok());
    assert!(d.files(&loaded.id).is_empty());
}

#[test]
fn a_model_reads_its_database_again() {
    let _one = serial();
    let Some(d) = Desk::new("Fetched") else {
        return;
    };
    let rows = |n: usize| {
        format!("select n as width, case when n % 2 = 0 then 'apple' else 'pear' end as kind from generate_series(1, {n}) n")
    };
    let made = d.ask(
        "DatasetService/CreateDataset",
        json!({"name": "stock", "kind": "DATASET_KIND_TABLE", "target": "kind", "query": rows(40),
            "connection": {"driver": "postgres", "dsn": with_database(&d.url, "postgres")}}),
    );
    let table = &made["dataset"];
    let (m, first) = d.taught("stock", table);
    let key = tables::TrainingJob::ID.eq(first.id.clone());
    let sets = vec![
        tables::TrainingJob::REPEAT_SECONDS.set(86_400),
        tables::TrainingJob::MIN_NEW_ROWS.set(5),
        tables::TrainingJob::NEXT_RUN.set(Some(Utc::now())),
    ];
    tables::TrainingJob::query()
        .filter(key)
        .update(&d.db, sets)
        .unwrap();
    let call = "ModelService/TeachAgain";

    // A newer file isn't how this one learns.
    let why = d.renew(&m.id, b"width,kind\n1,apple\n").unwrap_err();
    assert!(text(&why["message"]).contains("from a database"), "{why}");
    let got = d
        .call_as(&d.editor, call, &json!({"modelId": m.id}))
        .unwrap();
    assert_eq!(got["rows"], "40", "{got}");
    let run = d.run(text(&got["jobId"]));
    assert_eq!(
        run.note,
        "Taught again by hand, from the rows fetched just now."
    );
    assert_eq!((run.repeat_seconds, run.min_new_rows), (86_400, 5));
    assert_eq!(run.dataset_id, text(&table["id"]));
    assert_eq!(run.base_model_id, m.id);
    let old = d.run(&first.id);
    assert_eq!((old.repeat_seconds, old.next_run), (0, None), "handed over");

    let why = d.call_as(&d.editor, call, &json!({"modelId": m.id}));
    let why = why.unwrap_err();
    assert_eq!(why["code"], "failed_precondition");
    assert_eq!(
        why["message"],
        "The stock is learning already. Wait for that pass to finish, then teach it again if you need to."
    );
    d.ended(&run.id);

    // Only an admin says where the rows come from, and the first ones stay.
    let req = json!({"modelId": m.id, "query": rows(60), "fresh": true});
    let why = d.call_as(&d.editor, call, &req).unwrap_err();
    assert_eq!(why["code"], "permission_denied", "{why}");
    let got = d.call_as(&d.admin, call, &req).unwrap();
    assert_eq!(got["rows"], "60", "{got}");
    let next = d.run(text(&got["jobId"]));
    assert_eq!(next.note, "Taught again by hand, from a changed query.");
    assert!(next.fresh);
    assert_eq!(next.repeat_seconds, 86_400);
    assert_ne!(next.dataset_id, run.dataset_id);
    assert_eq!(d.run(&run.id).repeat_seconds, 0);
    assert_eq!(
        d.said("model.teach_again"),
        [
            "40 rows",
            "60 rows, changed where they come from, from scratch"
        ]
    );
    d.ended(&next.id);
    let broken = json!({"modelId": m.id, "query": "select nope"});
    let why = d.call_as(&d.admin, call, &broken).unwrap_err();
    assert!(text(&why["message"]).contains("nope"), "{why}");

    // A file's model has no database to read.
    let (m, _) = d.taught("fruit", &d.table("fruit", &self::rows(0, 20)));
    let why = d
        .call_as(&d.admin, call, &json!({"modelId": m.id}))
        .unwrap_err();
    assert_eq!(
        why["message"],
        "The fruit learned from a file you uploaded. Upload a newer file to teach it again."
    );
}

/// An answer of model `m` that a person checked.
fn checked(d: &Desk, m: &tables::MlModel, width: &str, truth: &str) {
    checked_about(d, m, json!({ "width": width }), truth);
}

/// The same for a question with these fields.
fn checked_about(d: &Desk, m: &tables::MlModel, fields: Value, truth: &str) {
    tables::Answer {
        id: id(),
        create_time: Utc::now(),
        model_id: m.id.clone(),
        version_id: m.version_id.clone(),
        label: "apple".into(),
        value: 0.0,
        confidence: 0.8,
        fields,
        feedback_time: Some(Utc::now()),
        truth_label: truth.into(),
        truth_value: 0.0,
        correct: truth == "apple",
        shadow_of: String::new(),
        agrees: false,
        looks: None,
    }
    .insert(&d.db)
    .unwrap();
}

#[test]
fn checked_answers_join_the_examples() {
    let _one = serial();
    let Some(d) = Desk::new("Checked") else {
        return;
    };
    let table = d.table("fruit", &rows(0, 20));
    let dataset = text(&table["id"]);
    let (m, _) = d.taught("fruit", &table);
    let teach = |who: &str| {
        let req = json!({"modelId": m.id});
        d.call_as(who, "DatasetService/TeachCheckedAnswers", &req)
    };
    let why = teach(&d.editor).unwrap_err();
    assert!(
        text(&why["message"]).starts_with("None of The fruit's answers from the last 30 days"),
        "{why}"
    );
    checked(&d, &m, "900.5", "pear");
    checked(&d, &m, "0.5", "apple");
    let got = teach(&d.editor).unwrap();
    assert_eq!(
        (&got["answers"], &got["addedRows"]),
        (&json!("2"), &json!("1")),
        "{got}"
    );
    assert_eq!(
        got["job"]["note"],
        "Learned from checked answers.csv (added to the examples)."
    );
    assert_eq!(got["job"]["trainedRows"], "21");
    let kept = d.kept(dataset);
    assert!(kept.ends_with("900.5,pear\n"), "{kept}");
    let why = teach(&d.editor).unwrap_err();
    assert!(
        text(&why["message"]).starts_with("Every checked answer is already"),
        "{why}"
    );
    assert_eq!(teach(&d.viewer).unwrap_err()["code"], "permission_denied");
}

/// Has a model taught its checked answers, as an editor asks for it.
fn teach_checked(d: &Desk, m: &tables::MlModel) -> Result<Value, Value> {
    let req = json!({"modelId": m.id});
    d.call_as(&d.editor, "DatasetService/TeachCheckedAnswers", &req)
}

/// The fixes are made once, on the examples as they came with the checked
/// answers after them: no example comes in again because a fix changed it,
/// and nobody misses a column that a fix left out.
#[test]
fn checked_answers_join_examples_that_have_fixes() {
    let _one = serial();
    let Some(d) = Desk::new("Checked and fixed") else {
        return;
    };
    // Every fifth fruit came without its width, and each in a crate.
    let mut came = "width,crate,kind\n".to_owned();
    for i in 0..20 {
        let width = match i % 5 {
            0 => String::new(),
            _ => format!("{}.5", i * 3),
        };
        came.push_str(&format!("{width},c{i},{}\n", ["apple", "pear"][i % 2]));
    }
    let table = d.table("fruit", &came);
    let dataset = text(&table["id"]);
    let fixed = d.ask(
        "DatasetService/FixDataset",
        json!({"id": dataset, "fixes": [
            {"kind": "fill", "column": "width"}, {"kind": "drop", "column": "crate"}]}),
    );
    let (m, _) = d.taught("fruit", &fixed["dataset"]);
    let rows = d.kept(dataset);
    assert!(
        rows.starts_with("width,kind\n30.5,apple\n3.5,pear\n"),
        "{rows}"
    );
    // One is new. The others are about rows it has: one that no fix changed,
    // and one that came without its width.
    checked(&d, &m, "900.5", "pear");
    checked(&d, &m, "3.5", "pear");
    checked(&d, &m, "", "apple");

    let got = teach_checked(&d, &m).unwrap();
    assert_eq!(
        (&got["answers"], &got["addedRows"]),
        (&json!("3"), &json!("1")),
        "{got}"
    );
    assert_eq!(got["job"]["trainedRows"], "21", "{got}");
    assert!(got.get("ownCopy").is_none(), "{got}");
    let before = d.kept(&format!("{dataset}.before-fixes"));
    assert_eq!(before, came + "900.5,,pear\n");
    // What came without its width keeps the one it got, though the usual one is
    // another now that there is one more.
    let rows = d.kept(dataset);
    assert_eq!(rows.lines().count(), 1 + 21, "{rows}");
    assert!(
        rows.starts_with("width,kind\n30.5,apple\n3.5,pear\n"),
        "{rows}"
    );
    assert!(rows.ends_with("900.5,pear\n"), "{rows}");
    let why = teach_checked(&d, &m).unwrap_err();
    assert!(
        text(&why["message"]).starts_with("Every checked answer is already"),
        "{why}"
    );
}

/// Checked answers are written as the examples are, in plain form: one about
/// an example, asked as people there write it, is no new one. And how they
/// write each column stays known, for the questions that come.
#[test]
fn checked_answers_join_numbers_and_dates_as_people_write_them() {
    let _one = serial();
    let Some(d) = Desk::new("Checked commas") else {
        return;
    };
    let mut came = "width;picked date;kind\n".to_owned();
    for i in 0..20 {
        let (part, kind) = [("5", "apple"), ("141", "pear")][i % 2];
        came.push_str(&format!("{i},{part};{};{kind}\n", 45292 + i));
    }
    let table = d.table("fruit", &came);
    let dataset = text(&table["id"]);
    let (m, _) = d.taught("fruit", &table);
    let rows = d.kept(dataset);
    assert!(
        rows.starts_with("width,picked date,kind\n0.5,2024-01-01,apple\n1.1410,2024-01-02,pear\n"),
        "{rows}"
    );
    let written = || {
        let key = tables::Dataset::ID.eq(dataset.to_owned());
        let found = tables::Dataset::query().filter(key).first(&d.db);
        let columns = found.unwrap().unwrap().columns;
        ["comma", "serial"] == [&columns[0]["reads"], &columns[1]["reads"]]
    };
    assert!(written());
    for (width, picked) in [("7,25", "45400"), ("3,141", "45295")] {
        let asked = json!({"width": width, "picked date": picked});
        checked_about(&d, &m, asked, "pear");
    }
    let got = teach_checked(&d, &m).unwrap();
    assert_eq!(got["addedRows"], "1", "{got}");
    assert_eq!(d.kept(dataset), rows + "7.25,2024-04-18,pear\n");
    assert!(written());
}

/// Answers that wait while a newer file replaces the examples join the rows
/// of that file, and bring none of the ones it replaced back.
#[test]
fn checked_answers_join_what_the_examples_are_by_then() {
    let _one = serial();
    let Some(d) = Desk::new("Checked meanwhile") else {
        return;
    };
    let table = d.table("fruit", &rows(0, 20));
    let (m, _) = d.taught("fruit", &table);
    checked(&d, &m, "900.5", "pear");
    let (shared, newer) = (shared(d.url.clone()), rows(100, 30));
    let run = || kinetio::Runtime::new().unwrap();
    let turn = run().block_on(shared.turns.take(&m.id, Duration::from_secs(20)));
    let taught = std::thread::scope(|s| {
        let taught = s.spawn(|| {
            run().block_on(async {
                let again = Again::new(&Core::new(&shared));
                again.relearn(&m, "").await.map(|r| r.from)
            })
        });
        // Long enough for it to come to where it waits; when it isn't, it
        // finds the newer rows all the same.
        std::thread::sleep(Duration::from_millis(300));
        d.renew(&m.id, newer.as_bytes()).unwrap();
        drop(turn.unwrap());
        taught.join().unwrap()
    });
    assert_eq!(taught.unwrap(), LearnsFrom::Checked(1));
    assert_eq!(d.kept(text(&table["id"])), newer + "900.5,pear\n");
}

#[test]
fn a_long_checked_answer_joins_the_examples_in_full() {
    let _one = serial();
    let Some(d) = Desk::new("Long") else {
        return;
    };
    // One of the answers is a reply of 270 characters. What is kept of it
    // with an answer is cut, and isn't a new kind of answer to learn.
    let reply = "Thank you for your letter. ".repeat(10).trim().to_owned();
    let table = d.table("replies", &rows(0, 20).replace("pear", &reply));
    let (mut m, _) = d.taught("replies", &table);
    m.labels = vec!["apple".into(), reply.clone()];
    m.update(&d.db).unwrap();
    let kept: String = reply.chars().take(200).collect();
    checked(&d, &m, "900.5", &kept);
    d.ask(
        "DatasetService/TeachCheckedAnswers",
        json!({"modelId": m.id}),
    );
    let examples = d.kept(text(&table["id"]));
    assert!(
        examples.ends_with(&format!("900.5,{reply}\n")),
        "{examples}"
    );
}

#[test]
fn an_alert_teaches_a_model_again() {
    let _one = serial();
    let Some(d) = Desk::new("Alerted") else {
        return;
    };
    let (m, _) = d.taught("fruit", &d.table("fruit", &rows(0, 20)));
    let made = d.ask(
        "DatasetService/CreateDataset",
        json!({"name": "stock", "kind": "DATASET_KIND_TABLE",
            "query": "select n, n % 2 as odd from generate_series(1, 30) n",
            "connection": {"driver": "postgres", "dsn": with_database(&d.url, "postgres")}}),
    );
    let (stock, _) = d.taught("stock", &made["dataset"]);
    checked(&d, &m, "900.5", "pear");
    let shared = shared(d.url.clone());
    let why = "it was right 6 times in 10";
    let (first, second, third) = kinetio::Runtime::new().unwrap().block_on(async {
        let again = Again::new(&Core::new(&shared));
        (
            again.relearn(&m, why).await,
            again.relearn(&stock, why).await,
            again.relearn(&stock, why).await,
        )
    });
    let first = first.unwrap();
    assert_eq!(first.from, LearnsFrom::Checked(1));
    assert_eq!(d.run(&first.job).created_by, "mimir");
    let second = second.unwrap();
    assert_eq!(second.from, LearnsFrom::Fetched(30));
    assert_eq!(
        d.run(&second.job).note,
        format!("Taught again on its own, from the rows fetched just now: {why}")
    );
    assert!(third.unwrap_err().message.contains("is learning already"));
}

/// An alert adds the checked answers the same way: to the rows as they came.
#[test]
fn an_alert_adds_nothing_twice_to_examples_that_have_fixes() {
    let _one = serial();
    let Some(d) = Desk::new("Alerted and fixed") else {
        return;
    };
    let mut came = rows(0, 20);
    for width in ["3.5", "12.5", "30.5"] {
        came = came.replace(&format!("\n{width},"), "\n,");
    }
    let table = d.table("fruit", &came);
    let dataset = text(&table["id"]);
    let fixes = json!([{"kind": "fill", "column": "width"}]);
    let req = json!({"id": dataset, "fixes": fixes});
    let fixed = d.ask("DatasetService/FixDataset", req);
    assert_eq!(fixed["dataset"]["fixes"][0]["changed"], "3", "{fixed}");
    let (m, _) = d.taught("fruit", &fixed["dataset"]);
    checked(&d, &m, "900.5", "pear");
    let shared = shared(d.url.clone());
    let taught = kinetio::Runtime::new().unwrap().block_on(async {
        let again = Again::new(&Core::new(&shared));
        again.relearn(&m, "it was right 6 times in 10").await
    });
    let taught = taught.unwrap();
    assert_eq!(taught.from, LearnsFrom::Checked(1));
    assert_eq!(d.run(&taught.job).trained_rows, 21);
    let before = d.kept(&format!("{dataset}.before-fixes"));
    assert_eq!(before, came + "900.5,pear\n");
    assert_eq!(d.kept(dataset).lines().count(), 1 + 21);
}

#[test]
fn an_app_sends_a_newer_file() {
    let _one = serial();
    let Some(d) = Desk::new("Sent") else { return };
    let (m, _) = d.taught("fruit", &d.table("fruit", &rows(0, 20)));
    let editor = user(
        &d.db,
        &d.team.id,
        &format!("app-{}@example.com", id()),
        3,
        "",
    );
    let secret = format!("mimir_{}", id().replace('-', ""));
    let mut key = tables::ApiKey {
        id: id(),
        user_id: editor.id.clone(),
        name: "nightly".into(),
        prefix: secret[..14].into(),
        secret_hash: hash_token(&secret),
        role: 2,
        all_models: true,
        create_time: at("2026-01-03T00:00:00Z"),
        last_used: None,
    };
    key.insert(&d.db).unwrap();
    let bearer = format!("Bearer {secret}");
    let send = |query: &str, body: &[u8], kind: &str| {
        let path = format!("/api/models/{}/examples{query}", m.id);
        let headers = [("authorization", bearer.as_str()), ("content-type", kind)];
        let got = http(d.server.addr, Method::Post, &path, body, &headers);
        (got.status, json(got.text()))
    };
    let path = format!("/api/models/{}/examples", m.id);
    let got = http(d.server.addr, Method::Post, &path, b"a,b\n", &[]);
    assert_eq!(got.status, 401, "{}", got.text());

    let newer = rows(0, 30);
    let (status, said) = send("?use=merge", newer.as_bytes(), "text/csv");
    assert_eq!(
        (status, &said["message"]),
        (400, &json!("use is replace or add."))
    );
    let (status, said) = send("?use=add&check=true", newer.as_bytes(), "text/csv");
    assert_eq!(status, 200, "{said}");
    assert_eq!(said["check"]["duplicates"], "20", "{said}");
    assert_eq!(said["check"]["use"], "FILE_USE_ADD", "{said}");
    assert!(said.get("job").is_none() && d.files(&m.id).is_empty());

    let (status, said) = send("?name=week%201.csv", newer.as_bytes(), "text/csv");
    assert_eq!(status, 200, "{said}");
    assert_eq!(said["job"]["file"]["fileName"], "week 1.csv", "{said}");
    let (status, said) = send("", newer.as_bytes(), "text/csv");
    assert_eq!(
        (status, &said["code"]),
        (412, &json!("failed_precondition")),
        "{said}"
    );

    let part = |head: &str, body: &str| {
        format!("--xYz\r\nContent-Disposition: form-data; {head}\r\n\r\n{body}\r\n")
    };
    let form = part("name=\"file\"; filename=\"week 2.csv\"", &rows(30, 12))
        + &part("name=\"use\"", "add")
        + "--xYz--\r\n";
    let (status, said) = send("", form.as_bytes(), "multipart/form-data; boundary=xYz");
    assert_eq!(status, 200, "{said}");
    let file = &said["job"]["file"];
    assert_eq!(file["fileName"], "week 2.csv", "{said}");
    assert_eq!(
        (&file["rows"], &file["addedRows"]),
        (&json!("42"), &json!("12"))
    );
    assert_eq!(said["replacedWaiting"], true);
    let (status, said) = send("", b"--xYz--\r\n", "multipart/form-data; boundary=xYz");
    assert_eq!(status, 400, "{said}");
    assert_eq!(d.files(&m.id).len(), 2);
    // One too large is refused before it is sent.
    let mut line = std::net::TcpStream::connect(d.server.addr).unwrap();
    line.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let head = format!(
        "POST {path} HTTP/1.1\r\nhost: a\r\nauthorization: {bearer}\r\ncontent-length: 5000000\r\n\r\n"
    );
    line.write_all(head.as_bytes()).unwrap();
    let mut said = [0; 12];
    line.read_exact(&mut said).unwrap();
    assert_eq!(&said, b"HTTP/1.1 413");
}

/// Photos with boxes, and others with outlines, as Go read them
/// (testdata/scenes.json).
fn scene(name: &str) -> Vec<u8> {
    let cases: Vec<Value> = serde_json::from_str(include_str!("../testdata/scenes.json")).unwrap();
    let case = cases.iter().find(|c| c["Name"] == name).unwrap();
    let file = text(&case["File"]);
    base64::engine::general_purpose::STANDARD
        .decode(file)
        .unwrap()
}

#[test]
fn photos_of_things_are_renewed() {
    let _one = serial();
    let Some(d) = Desk::new("Newer scenes") else {
        return;
    };
    let made = d.ask(
        "DatasetService/CreateDataset",
        json!({"name": "Shelf", "kind": "DATASET_KIND_BOXES", "archive": b64(&scene("boxes"))}),
    );
    assert!(made["check"]["answers"].is_array(), "{made}");
    let shelf = &made["dataset"];
    let again = d.ask(
        "DatasetService/CheckDataset",
        json!({"datasetId": shelf["id"]}),
    );
    assert_eq!(again["check"], made["check"]);

    let (m, _) = d.taught("Shelf", shelf);
    let e = d.renew(&m.id, b"a,b\n1,2\n").unwrap_err();
    let want = "This model learns from photos. Upload a ZIP of them, like the first time.";
    assert_eq!(e["message"], want);
    let e = d.renew(&m.id, &scene("boxes")).unwrap_err();
    assert!(text(&e["message"]).starts_with("This is the same file as last time"));

    let newer = scene("masks");
    let got = d.renew(&m.id, &newer).unwrap();
    assert_eq!(got["check"]["use"], "FILE_USE_REPLACE", "{got}");
    assert_eq!(got["check"]["previousFileName"], "Shelf", "{got}");
    assert_eq!(got["job"]["status"], "JOB_STATUS_QUEUED", "{got}");
    let of = text(&got["job"]["datasetId"]);
    let path = test_data().join("datasets").join(format!("{of}.zip"));
    assert_eq!(std::fs::read(path).unwrap(), newer);
}

/// A newer ZIP that was sent ahead is checked as often as somebody asks, and
/// then used, which ends it.
#[test]
fn photos_sent_ahead_are_renewed() {
    let _one = serial();
    let Some(d) = Desk::new("Scenes ahead") else {
        return;
    };
    let made = d.ask(
        "DatasetService/CreateDataset",
        json!({"name": "Shelf", "kind": "DATASET_KIND_BOXES", "archive": b64(&scene("boxes"))}),
    );
    let (m, _) = d.taught("Shelf", &made["dataset"]);
    let newer = scene("masks");
    let headers = [("cookie", d.admin.as_str()), ("user-agent", CHROME)];
    let sent = http(
        d.server.addr,
        Method::Post,
        "/api/uploads",
        &newer,
        &headers,
    );
    assert_eq!(sent.status, 200, "{}", sent.text());
    let upload = json(sent.text())["upload"].clone();
    let renew = |who: &str, look: bool| {
        let req =
            json!({"modelId": m.id, "upload": upload, "fileName": "newer.zip", "checkOnly": look});
        d.call_as(who, "DatasetService/RenewExamples", &req)
    };
    let gone = "That upload isn't here any more";

    // It is there only for whoever sent it.
    let e = renew(&d.editor, true).unwrap_err();
    assert!(text(&e["message"]).starts_with(gone), "{e}");
    let seen = renew(&d.admin, true).unwrap();
    assert!(seen.get("job").is_none(), "{seen}");
    assert_eq!(renew(&d.admin, true).unwrap(), seen);
    let got = renew(&d.admin, false).unwrap();
    assert_eq!(got["check"]["rows"], seen["check"]["rows"], "{got}");
    let of = text(&got["job"]["datasetId"]);
    let path = test_data().join("datasets").join(format!("{of}.zip"));
    assert_eq!(std::fs::read(path).unwrap(), newer);
    for look in [true, false] {
        let e = renew(&d.admin, look).unwrap_err();
        assert!(text(&e["message"]).starts_with(gone), "{e}");
    }
}

#[test]
fn writing_becomes_a_dataset() {
    let _one = serial();
    let Some(d) = Desk::new("Writing") else {
        return;
    };
    let chats = "{\"prompt\":\"a\",\"completion\":\"b\"}\n".repeat(3);
    let made = d.ask(
        "DatasetService/CreateDataset",
        json!({"name": "Chats", "kind": "DATASET_KIND_TEXT", "text": b64(chats.as_bytes())}),
    );
    let set = &made["dataset"];
    assert_eq!(set["rows"], "3", "{made}");
    assert_eq!(set["labels"], json!(["prompts"]));
    assert_eq!(set["architectures"], json!(["language-model"]));
    assert_eq!(d.kept(text(&set["id"])), chats);
    assert_eq!(d.said("dataset.create"), ["3 rows"]);
}
