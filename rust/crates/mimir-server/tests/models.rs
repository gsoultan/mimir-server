// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The model and training-run calls served here, on rows: what each answers,
//! who may make each call, the files a call keeps on disk and the audit events
//! it records. Needs MIMIR_TEST_DATABASE_URL (a database `mimir-server migrate` made); without it the test says so and passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::line::Line;
use common::*;

use mimir_server::{datasets, models::store};
use serde_json::{json, Value};
use stormbreaker::driver::postgres::AsyncPgDb;

/// A model a run on `dataset` taught, as the Go server stores one from
/// before it kept versions: no version row yet.
fn trained(team: &str, name: &str, job: &str) -> tables::MlModel {
    tables::MlModel {
        piece: 0,
        shown: 0,
        id: id(),
        name: name.into(),
        description: String::new(),
        architecture: "table-forest".into(),
        size_bytes: 11,
        sha256: "ab".repeat(32),
        create_time: at("2026-03-01T00:00:00Z"),
        update_time: at("2026-03-02T00:00:00Z"),
        input_shape: vec![1],
        labels: vec!["no".into(), "yes".into()],
        features: vec!["age".into()],
        job_id: job.into(),
        accuracy: 0.75,
        team_id: Some(team.into()),
        worker_id: String::new(),
        columns: serde_json::json!([{"name":"age","kind":"number","fill":40.5,"max":60,"reads":"usual"}]),
        instructions: String::new(),
        temperature: 0.7,
        max_tokens: 256,
        on_device: false,
        version_id: String::new(),
        base_model_id: String::new(),
        trial_version_id: String::new(),
        trial_share: 0,
        trial_shadow: false,
        trial_start: None,
        new_version_share: 0,
        renew_every_seconds: 0,
        renew_use: 0,
        renew_warned_for: None,
        cutoff_label: String::new(),
        cutoff_percent: 0,
        review_below: 0,
        retrain_on_alert: false,
    }
}

fn json(body: &str) -> Value {
    serde_json::from_str(body).unwrap_or_else(|e| panic!("{e}: {body}"))
}

fn message(body: &str) -> String {
    json(body)["message"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn audits(db: &PgDb, team: &str) -> Vec<(String, String, String)> {
    let mut rows = tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.to_owned())))
        .all(db)
        .unwrap();
    rows.sort_by(|a, b| a.time.cmp(&b.time).then(a.id.cmp(&b.id)));
    rows.into_iter()
        .map(|e| (e.action, e.target, e.detail))
        .collect()
}

#[test]
fn models_answer() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut team = tables::Team {
        id: id(),
        name: format!("Models {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    team.insert(&db).unwrap();
    let admin = user(&db, &team.id, &format!("m-{suffix}@example.com"), 3, "");
    let viewer = user(&db, &team.id, &format!("mv-{suffix}@example.com"), 1, "");
    let (_, cookie) = session(&db, &admin);
    let (_, viewer_cookie) = session(&db, &viewer);

    let mut churn = dataset(&team.id, "churn", 1, "2026-02-01T00:00:00Z");
    churn.insert(&db).unwrap();
    let mut run = run_on(&team.id, &churn.id, 3);
    let mut m = trained(&team.id, "churn model", &run.id);
    run.model_id = m.id.clone();
    run.insert(&db).unwrap();
    m.insert(&db).unwrap();
    let models = test_data().join("models");
    std::fs::create_dir_all(models.join("versions")).unwrap();
    std::fs::write(models.join(format!("{}.mim", m.id)), b"weights one").unwrap();

    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let as_viewer = [("cookie", viewer_cookie.as_str()), ("user-agent", CHROME)];
    let model_id = format!(r#"{{"modelId":"{}"}}"#, m.id);

    // Lists and reads: a viewer sees no model it wasn't given.
    let (status, body) = call(a, "ModelService/ListModels", "{}", &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = json(&body);
    assert_eq!(v["models"][0]["name"], "churn model");
    assert_eq!(v["models"][0]["status"], "MODEL_STATUS_READY");
    assert_eq!(v["models"][0]["version"], "ab".repeat(32));
    assert_eq!(v["models"][0]["jobId"], run.id.as_str());
    let (_, body) = call(a, "ModelService/ListModels", "{}", &as_viewer);
    assert_eq!(body, "{}");
    let get = format!(r#"{{"id":"{}"}}"#, m.id);
    let (status, body) = call(a, "ModelService/GetModel", &get, &as_viewer);
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message(&body), format!(r#"No model with id "{}"."#, m.id));
    let (status, body) = call(a, "ModelService/GetModel", r#"{"id":"nope"}"#, &as_admin);
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message(&body), r#"No model with id "nope"."#);
    let (status, _) = call(a, "ModelService/GetModel", &get, &[("user-agent", CHROME)]);
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The architectures: the built-in ones, each once.
    let (status, body) = call(a, "ModelService/ListArchitectures", "{}", &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = json(&body);
    let names: Vec<&str> = v["architectures"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"table-forest"), "{names:?}");
    assert_eq!(
        names.len(),
        names
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
    );

    // Listing the versions keeps the weights it has now as version 1, in
    // a file of its own.
    let (status, body) = call(a, "ModelService/ListModelVersions", &model_id, &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = json(&body);
    let first = v["versions"][0]["id"].as_str().unwrap().to_owned();
    assert_eq!(v["versions"][0]["number"], 1);
    assert_eq!(v["versions"][0]["source"], "MODEL_VERSION_SOURCE_TRAINED");
    assert_eq!(v["versions"][0]["live"], true);
    assert_eq!(v["versions"][0]["createTime"], "2026-03-02T00:00:00Z");
    assert_eq!(
        std::fs::read(models.join("versions").join(format!("{first}.mim"))).unwrap(),
        b"weights one"
    );
    let (_, again) = call(a, "ModelService/ListModelVersions", &model_id, &as_admin);
    assert_eq!(again, body, "the second listing keeps no second version");
    let (status, body) = call(
        a,
        "ModelService/DeleteModelVersion",
        &format!(r#"{{"modelId":"{}","versionId":"{first}"}}"#, m.id),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message(&body).starts_with("The model answers with this version now"));

    // A second version to try on part of the questions.
    let second = id();
    tables::ModelVersion {
        piece: 0,
        shown: 0,
        id: second.clone(),
        create_time: at("2026-03-03T00:00:00Z"),
        model_id: m.id.clone(),
        number: 2,
        source: 3,
        size_bytes: 11,
        sha256: "cd".repeat(32),
        input_shape: vec![1],
        labels: vec!["no".into(), "yes".into()],
        features: vec!["age".into()],
        columns: serde_json::json!([]),
        job_id: String::new(),
        accuracy: 0.5,
        note: "Not put live: it did worse than the version answering then.".into(),
    }
    .insert(&db)
    .unwrap();
    std::fs::write(
        models.join("versions").join(format!("{second}.mim")),
        b"weights two",
    )
    .unwrap();
    let start = |share: i32| {
        format!(
            r#"{{"modelId":"{}","versionId":"{second}","share":{share}}}"#,
            m.id
        )
    };
    let (status, body) = call(a, "ModelService/StartModelTrial", &start(0), &as_admin);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message(&body),
        "Send the share of questions to try it on, from 1 to 99 percent."
    );
    let (status, _) = call(a, "ModelService/StartModelTrial", &start(10), &as_viewer);
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = call(a, "ModelService/StartModelTrial", &start(10), &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(json(&body)["model"]["trial"]["share"], 10);
    let (status, body) = call(a, "ModelService/GetModelTrial", &model_id, &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = json(&body);
    assert_eq!(v["trial"]["versionId"], second.as_str());
    assert_eq!(v["live"]["versionNumber"], 1);
    assert_eq!(v["tried"]["versionNumber"], 2);
    assert_eq!(v["tried"]["heldOutAccuracy"], 0.5);
    let (status, _) = call(
        a,
        "ModelService/DeleteModelVersion",
        &format!(r#"{{"modelId":"{}","versionId":"{second}"}}"#, m.id),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST, "a version on trial stays");

    // Settings of how it answers.
    let cutoff = |label: &str, percent: i32| {
        format!(
            r#"{{"modelId":"{}","label":"{label}","percent":{percent}}}"#,
            m.id
        )
    };
    let (status, body) = call(
        a,
        "ModelService/SetModelCutoff",
        &cutoff("maybe", 70),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message(&body),
        "churn model answers no or yes; say which one the cut-off is for."
    );
    let (status, body) = call(
        a,
        "ModelService/SetModelCutoff",
        &cutoff("yes", 70),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(json(&body)["model"]["cutoff"]["label"], "yes");
    let review = |p: i32| format!(r#"{{"modelId":"{}","percent":{p}}}"#, m.id);
    let (status, body) = call(a, "ModelService/SetReviewBelow", &review(100), &as_admin);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message(&body),
        "Send a percent from 1 to 99, or 0 to send no answers for review."
    );
    let (status, _) = call(a, "ModelService/SetReviewBelow", &review(40), &as_admin);
    assert_eq!(status, StatusCode::OK);
    let share = format!(r#"{{"modelId":"{}","share":30}}"#, m.id);
    let (status, _) = call(a, "ModelService/SetNewVersionShare", &share, &as_admin);
    assert_eq!(status, StatusCode::OK);
    let on = format!(r#"{{"modelId":"{}","on":true}}"#, m.id);
    let (status, _) = call(a, "ModelService/SetRetrainOnAlert", &on, &as_admin);
    assert_eq!(status, StatusCode::OK);
    let row = tables::MlModel::find(&db, m.id.clone()).unwrap().unwrap();
    assert_eq!(
        (
            row.cutoff_label.as_str(),
            row.cutoff_percent,
            row.review_below,
            row.new_version_share,
            row.retrain_on_alert,
            row.trial_share,
        ),
        ("yes", 70, 40, 30, true, 10)
    );

    // Test questions: checked against the model's columns and answers.
    let save = |q: &str| format!(r#"{{"modelId":"{}","testQuestion":{q}}}"#, m.id);
    let (status, body) = call(
        a,
        "ModelService/SaveTestQuestion",
        &save(r#"{"fields":{"x":"1"},"label":"no"}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message(&body), r#"churn model has no column "x"."#);
    let (status, body) = call(
        a,
        "ModelService/SaveTestQuestion",
        &save(r#"{"fields":{"age":" 33 "},"label":"YES","note":"  first "}"#),
        &as_admin,
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = json(&body);
    let q = v["testQuestion"]["id"].as_str().unwrap().to_owned();
    assert_eq!(v["testQuestion"]["fields"]["age"], "33");
    assert_eq!(v["testQuestion"]["label"], "yes");
    assert_eq!(v["testQuestion"]["note"], "first");
    let (_, body) = call(a, "ModelService/ListTestQuestions", &model_id, &as_admin);
    assert_eq!(json(&body)["testQuestions"][0]["id"], q.as_str());
    let delete = format!(r#"{{"modelId":"{}","id":"{q}"}}"#, m.id);
    let (status, _) = call(a, "ModelService/DeleteTestQuestion", &delete, &as_admin);
    assert_eq!(status, StatusCode::OK);
    let (status, body) = call(a, "ModelService/DeleteTestQuestion", &delete, &as_admin);
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message(&body), "No such test question on this model.");

    // Its name, and when to expect a newer file.
    let update = format!(
        r#"{{"id":"{}","name":"  Churn ","description":" guesses churn "}}"#,
        m.id
    );
    let (status, body) = call(a, "ModelService/UpdateModel", &update, &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(json(&body)["model"]["name"], "Churn");
    assert_eq!(json(&body)["model"]["description"], "guesses churn");
    let renew = |every: i64| {
        format!(
            r#"{{"modelId":"{}","everySeconds":{every},"use":"FILE_USE_REPLACE"}}"#,
            m.id
        )
    };
    let (status, body) = call(a, "DatasetService/SetRenewal", &renew(3600), &as_admin);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message(&body),
        "Expect a newer file at most once a day, and at least once a year."
    );
    let (status, body) = call(a, "DatasetService/SetRenewal", &renew(7 * 86400), &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(json(&body)["model"]["renewal"]["everySeconds"], "604800");
    assert_eq!(json(&body)["model"]["renewal"]["use"], "FILE_USE_REPLACE");
    let (status, body) = call(a, "DatasetService/ListExampleFiles", &model_id, &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = json(&body);
    assert_eq!(v["source"], "upload");
    assert_eq!(v["renewable"], true);
    assert_eq!(v["files"][0]["fileName"], "churn");
    assert_eq!(v["files"][0]["versionNumber"], 1);

    // Quality with no answers yet, and the bounds on the days asked for.
    let (status, body) = call(a, "ModelService/GetModelQuality", &model_id, &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, "{}", "no day had answers");
    let days = format!(r#"{{"modelId":"{}","days":400}}"#, m.id);
    let (status, body) = call(a, "ModelService/GetModelQuality", &days, &as_admin);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message(&body), "days must be between 1 and 365.");

    let done = audits(&db, &team.id);
    let actions: Vec<(&str, &str)> = done
        .iter()
        .map(|(a, _, d)| (a.as_str(), d.as_str()))
        .collect();
    assert_eq!(
        actions,
        [
            ("model.trial", "trying version 2 on 10% of questions"),
            ("model.update", "says yes from a 70% chance"),
            ("model.update", "sends answers under 40% sure for review"),
            (
                "model.update",
                "new versions are tried on 30% of questions first"
            ),
            (
                "model.update",
                "is taught again on its own when an alert fires"
            ),
            ("model.update", "saved a test question: age = 33 → yes"),
            ("model.update", "deleted a test question"),
            ("model.update", ""),
            ("model.renewal", "every 168h0m0s, replace"),
        ]
    );

    drop(rust);
    tables::TestQuestion::query()
        .filter(tables::TestQuestion::MODEL_ID.eq(m.id.clone()))
        .delete(&db)
        .unwrap();
    tables::ModelVersion::query()
        .filter(tables::ModelVersion::MODEL_ID.eq(m.id.clone()))
        .delete(&db)
        .unwrap();
    m.delete(&db).unwrap();
    run.delete(&db).unwrap();
    churn.delete(&db).unwrap();
    tables::User::query()
        .filter(tables::User::TEAM_ID.eq(Some(team.id.clone())))
        .delete(&db)
        .unwrap();
    tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.id.clone())))
        .delete(&db)
        .unwrap();
    team.delete(&db).unwrap();
}

#[test]
fn training_runs_answer() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut team = tables::Team {
        id: id(),
        name: format!("Runs {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    team.insert(&db).unwrap();
    let admin = user(&db, &team.id, &format!("r-{suffix}@example.com"), 3, "");
    let viewer = user(&db, &team.id, &format!("rv-{suffix}@example.com"), 1, "");
    let (_, cookie) = session(&db, &admin);
    let (_, viewer_cookie) = session(&db, &viewer);
    let mut churn = dataset(&team.id, "churn", 1, "2026-02-01T00:00:00Z");
    churn.insert(&db).unwrap();
    let mut first = run_on(&team.id, &churn.id, 3);
    first.history = serde_json::json!([{"epoch":1,"loss":0.5,"accuracy":0.8}]);
    first.insert(&db).unwrap();
    let mut second = run_on(&team.id, &churn.id, 4);
    second.name = "weekly".into();
    second.epochs = 3;
    second.create_time = at("2026-03-02T00:00:00Z");
    second.error = "out of memory".into();
    second.insert(&db).unwrap();
    let dir = test_data().join("training").join(&second.id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("checkpoint"), b"x").unwrap();

    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let as_viewer = [("cookie", viewer_cookie.as_str()), ("user-agent", CHROME)];

    let (status, body) = call(a, "TrainingService/ListJobs", "{}", &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = json(&body);
    let names: Vec<&str> = v["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["weekly", "nightly"], "newest first");
    assert_eq!(v["jobs"][1]["accuracy"], 0.8);
    assert_eq!(v["jobs"][1]["datasetName"], "churn");
    assert_eq!(v["jobs"][0]["status"], "JOB_STATUS_FAILED");
    let (status, _) = call(a, "TrainingService/ListJobs", "{}", &as_viewer);
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, body) = call(a, "TrainingService/GetJob", r#"{"id":"nope"}"#, &as_admin);
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message(&body), "No such training run.");

    let ids = format!(r#"{{"ids":["{}","{}"]}}"#, first.id, second.id);
    let (status, body) = call(a, "TrainingService/CompareJobs", &ids, &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = json(&body);
    assert_eq!(v["jobs"].as_array().map(Vec::len), Some(2));
    assert_eq!(v["differs"], serde_json::json!(["epochs"]));
    let one = format!(r#"{{"ids":["{}","{}"]}}"#, first.id, first.id);
    let (status, body) = call(a, "TrainingService/CompareJobs", &one, &as_admin);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message(&body), "Pick at least two runs to compare.");

    // An uploaded file never changes by itself, so it can't repeat.
    let repeat = format!(r#"{{"id":"{}","repeatSeconds":86400}}"#, first.id);
    let (status, body) = call(a, "TrainingService/SetRepeat", &repeat, &as_admin);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(message(&body).starts_with("A file you upload only changes"));
    let short = format!(r#"{{"id":"{}","repeatSeconds":60}}"#, first.id);
    let (_, body) = call(a, "TrainingService/SetRepeat", &short, &as_admin);
    assert_eq!(
        message(&body),
        "Keep learning every hour at most often, and at least every 90 days."
    );

    let study = format!(r#"{{"jobId":"{}"}}"#, first.id);
    let (status, body) = call(a, "TrainingService/GetStudy", &study, &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        json(&body)["whyNot"],
        "Finding out needs at least 25 examples."
    );

    // Deleting a run takes its folder of checkpoints with it.
    let delete = format!(r#"{{"id":"{}"}}"#, second.id);
    let (status, _) = call(a, "TrainingService/DeleteJob", &delete, &as_viewer);
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = call(a, "TrainingService/DeleteJob", &delete, &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!dir.exists());
    assert!(tables::TrainingJob::find(&db, second.id.clone())
        .unwrap()
        .is_none());
    let (status, body) = call(a, "TrainingService/DeleteJob", &delete, &as_admin);
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message(&body), "No such training run.");

    // A running one stays.
    let mut busy = run_on(&team.id, &churn.id, 2);
    busy.insert(&db).unwrap();
    let (status, body) = call(
        a,
        "TrainingService/DeleteJob",
        &format!(r#"{{"id":"{}"}}"#, busy.id),
        &as_admin,
    );
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message(&body), "Stop the run before deleting it.");
    assert!(tables::TrainingJob::find(&db, busy.id.clone())
        .unwrap()
        .is_some());

    let done = audits(&db, &team.id);
    assert_eq!(
        done,
        [(
            "training.delete".to_owned(),
            "weekly".to_owned(),
            String::new()
        )]
    );

    drop(rust);
    for j in [&first, &busy] {
        j.delete(&db).unwrap();
    }
    churn.delete(&db).unwrap();
    tables::User::query()
        .filter(tables::User::TEAM_ID.eq(Some(team.id.clone())))
        .delete(&db)
        .unwrap();
    tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.id.clone())))
        .delete(&db)
        .unwrap();
    team.delete(&db).unwrap();
}

/// A run's report is large and its own page alone shows it, so a list of runs
/// leaves it in the database, as it does all of a dataset but its name.
#[test]
fn runs_are_listed_without_their_reports() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Lists");
    let admin = user(&db, &team.id, &format!("li-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &admin);
    let mut churn = dataset(&team.id, "churn", 1, "2026-02-01T00:00:00Z");
    churn.sample = unreadable();
    churn.insert(&db).unwrap();
    let mut m = trained(&team.id, "churn model", "");
    m.insert(&db).unwrap();
    // Each column with something of its own in it.
    let some = |s: &str| Some(at(s));
    let mut run = tables::TrainingJob {
        description: "every night".into(),
        epochs: 7,
        error: "none".into(),
        epoch: 5,
        step: 6,
        steps_per_epoch: 8,
        history: serde_json::json!([{"epoch": 1, "loss": 0.5, "accuracy": 0.8}]),
        model_id: m.id.clone(),
        worker: "w1".into(),
        created_by: "ann@example.com".into(),
        start_time: some("2026-03-01T00:00:01Z"),
        end_time: some("2026-03-01T00:00:02Z"),
        repeat_seconds: 86400,
        next_run: some("2100-03-01T00:00:03Z"),
        parent_id: "p1".into(),
        base_model_id: m.id.clone(),
        note: "a note".into(),
        run_on: "server".into(),
        layers: "8,4".into(),
        min_new_rows: 9,
        trained_rows: 10,
        check_time: some("2026-03-01T00:00:04Z"),
        check_note: "checked".into(),
        report: unreadable(),
        start_from: "s1".into(),
        balance: true,
        rules: "r1".into(),
        groups: 2,
        also: "a1".into(),
        days_off: serde_json::json!(["2026-03-01"]),
        workers: 3,
        fresh: true,
        forecast_id: "f1".into(),
        learn_all: true,
        keep_together: "customer".into(),
        accuracy: Some(0.9),
        ..run_on(&team.id, &churn.id, 3)
    };
    run.insert(&db).unwrap();
    // A study of it isn't in the list.
    let mut study = run_on(&team.id, &churn.id, 3);
    study.study_of = run.id.clone();
    study.insert(&db).unwrap();

    kinetio::Runtime::new().unwrap().block_on(async {
        let pg = AsyncPgDb::connect(&url).await.unwrap();
        assert!(store::job(&pg, &run.id).await.is_err(), "it can be read");
        let mut shown = run.clone();
        shown.report = Value::Null;
        let listed = store::jobs(&pg, &team.id).await.unwrap();
        assert_eq!(listed, [shown.clone()]);
        assert_eq!(store::passes_of(&pg, &m.id).await.unwrap(), [shown]);
        let rows = datasets::store::row_counts(&pg, &team.id).await.unwrap();
        assert_eq!(rows.get(&churn.id), Some(&3));
    });
    let rust = server(url);
    let who = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    for (asked, passes) in [("{}", Some(1)), (r#"{"brief": true}"#, None)] {
        let (status, body) = call(rust.addr, "TrainingService/ListJobs", asked, &who);
        assert_eq!(status, StatusCode::OK, "{body}");
        let v = json(&body);
        assert_eq!(v["jobs"].as_array().map(Vec::len), Some(1));
        assert_eq!(v["jobs"][0]["datasetName"], "churn");
        // That of the model it made, not of its last pass.
        assert_eq!(v["jobs"][0]["accuracy"], 0.9);
        assert_eq!(v["jobs"][0]["history"].as_array().map(Vec::len), passes);
    }
}

/// What a list answers, and its entries: those of `what`.
fn listed(
    addr: SocketAddr,
    (method, what): (&str, &str),
    brief: bool,
    who: &str,
) -> (StatusCode, Vec<Value>) {
    let who = [("cookie", who), ("user-agent", CHROME)];
    let body = json!({"brief": brief}).to_string();
    let (status, body) = call(addr, method, &body, &who);
    let all = json(&body)[what].as_array().cloned();
    (status, all.unwrap_or_default())
}

const MODELS: (&str, &str) = ("ModelService/ListModels", "models");
const JOBS: (&str, &str) = ("TrainingService/ListJobs", "jobs");

/// These entries without some of their fields.
fn without(mut all: Vec<Value>, fields: &[&str]) -> Vec<Value> {
    for one in &mut all {
        for field in fields {
            one.as_object_mut().unwrap().remove(*field);
        }
    }
    all
}

/// A column with this many towns to choose from, each of some twenty bytes.
fn towns(many: usize) -> Value {
    let towns: Vec<String> = (0..many).map(|n| format!("Town number {n:06}")).collect();
    json!([{"name": "town", "kind": "choice", "values": towns}])
}

/// The names of these models as a list has them: the newest first.
fn newest_first<'a>(models: impl IntoIterator<Item = &'a tables::MlModel>) -> Vec<&'a str> {
    let mut all: Vec<_> = models.into_iter().collect();
    all.sort_by(|a, b| (b.create_time, &b.id).cmp(&(a.create_time, &a.id)));
    all.into_iter().map(|m| m.name.as_str()).collect()
}

fn names(models: &[Value]) -> Vec<&str> {
    models.iter().map(|m| m["name"].as_str().unwrap()).collect()
}

/// A page that lists models shows what each is called, how well it does and
/// how it is set up. The values that its columns may have can take a hundred
/// kilobytes: they stay in the database.
#[test]
fn models_are_listed_in_brief_without_their_columns() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Brief");
    let admin = user(&db, &team.id, &format!("br-{}@example.com", id()), 3, "");
    let viewer = user(&db, &team.id, &format!("bv-{}@example.com", id()), 1, "");
    let ((_, admin), (_, looks)) = (session(&db, &admin), session(&db, &viewer));
    let some = |s: &str| Some(at(s));
    let named = |name: &str, made: &str| tables::MlModel {
        create_time: at(made),
        columns: towns(5_000),
        ..trained(&team.id, name, "")
    };
    let plain = named("Plain", "2026-03-01T00:00:00Z");
    // Everything there is to set.
    let set = tables::MlModel {
        description: "guesses towns".into(),
        job_id: id(),
        worker_id: id(),
        on_device: true,
        version_id: id(),
        trial_version_id: id(),
        trial_share: 10,
        trial_shadow: true,
        trial_start: some("2026-03-04T00:00:00Z"),
        new_version_share: 20,
        renew_every_seconds: 604_800,
        renew_use: 2,
        renew_warned_for: some("2026-03-05T00:00:00Z"),
        cutoff_label: "yes".into(),
        cutoff_percent: 70,
        review_below: 40,
        retrain_on_alert: true,
        ..named("Set up", "2026-03-01T00:00:00Z")
    };
    let writer = tables::MlModel {
        architecture: "language-model".into(),
        instructions: "Be kind.".into(),
        ..named("Writer", "2026-02-01T00:00:00Z")
    };
    let tuned = tables::MlModel {
        base_model_id: writer.id.clone(),
        ..tables::MlModel {
            architecture: "language-model".into(),
            ..named("Tuned", "2026-04-01T00:00:00Z")
        }
    };
    let mut all = [plain, set, writer, tuned];
    tables::MlModel::insert_many(&mut all, &db).unwrap();
    // The viewer may use the one that is set up, and the one that started
    // from a model they don't see.
    for m in [&all[1], &all[3]] {
        let (user_id, model_id) = (viewer.id.clone(), m.id.clone());
        let mut may = tables::UserModel { user_id, model_id };
        may.insert(&db).unwrap();
    }

    let line = Line::to(&url);
    let rust = server(line.url());
    let list = |who: &str, brief: bool| listed(rust.addr, MODELS, brief, who);
    let ok = StatusCode::OK;
    let mut seen = Vec::new();
    for (who, theirs) in [
        (&admin, newest_first(&all)),
        (&looks, newest_first([&all[1], &all[3]])),
    ] {
        let (status, whole) = list(who, false);
        assert_eq!((status, names(&whole)), (ok, theirs));
        for m in &whole {
            assert_eq!(m["columns"][0]["values"].as_array().unwrap().len(), 5_000);
            assert!(m["features"].is_array());
        }
        assert_eq!(whole[0]["baseModelName"], "Writer");
        line.came();
        let (status, brief) = list(who, true);
        let came = line.came();
        assert_eq!(status, ok);
        assert_eq!(brief, without(whole, &["columns", "features"]));
        assert!(came.bytes < 20 << 10, "{came:?}");
        seen.push(brief);
    }
    tables::MlModel::query()
        .filter(tables::MlModel::TEAM_ID.eq(Some(team.id.clone())))
        .update(&db, vec![tables::MlModel::COLUMNS.set(unreadable())])
        .unwrap();
    assert_eq!(list(&admin, true), (ok, seen.remove(0)));
    assert_eq!(list(&admin, false).0, StatusCode::INTERNAL_SERVER_ERROR);
    // Whoever reminds people of newer files looks through those of all teams.
    let on = kinetio::Runtime::new().unwrap();
    let waiting = on.block_on(async {
        let pg = AsyncPgDb::connect(&url).await.unwrap();
        store::renewing(&pg).await.unwrap()
    });
    let ours = waiting.iter().filter(|m| m.team_id == all[0].team_id);
    assert_eq!(ours.map(|m| &m.name).collect::<Vec<_>>(), ["Set up"]);
}

/// Each version of a model has the values its columns may have too. The page
/// of the model lists what became of each, and leaves those where they are.
#[test]
fn versions_are_listed_without_their_columns() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Versions");
    let admin = user(&db, &team.id, &format!("ve-{}@example.com", id()), 3, "");
    let (_, admin) = session(&db, &admin);
    let mut m = trained(&team.id, "churn", "");
    let version = |number: i32| tables::ModelVersion {
        piece: 0,
        shown: 0,
        id: id(),
        create_time: at("2026-03-03T00:00:00Z") + chrono::Duration::days(number.into()),
        model_id: m.id.clone(),
        number,
        source: 2,
        size_bytes: 10 + i64::from(number),
        sha256: "cd".repeat(32),
        input_shape: vec![1],
        labels: vec!["no".into(), "yes".into()],
        features: vec!["age".into()],
        columns: unreadable(),
        job_id: format!("run-{number}"),
        accuracy: 0.5,
        note: format!("The number {number}."),
    };
    let mut all: Vec<_> = (1..=3).map(version).collect();
    m.version_id = all[1].id.clone();
    m.insert(&db).unwrap();
    tables::ModelVersion::insert_many(&mut all, &db).unwrap();

    let rust = server(url);
    let who = [("cookie", admin.as_str()), ("user-agent", CHROME)];
    let of = json!({"modelId": m.id}).to_string();
    let (status, body) = call(rust.addr, "ModelService/ListModelVersions", &of, &who);
    assert_eq!(status, StatusCode::OK, "{body}");
    let line = |v: &tables::ModelVersion, day: &str| {
        json!({"id": v.id, "number": v.number, "source": "MODEL_VERSION_SOURCE_TRAINED",
            "createTime": day, "sizeBytes": v.size_bytes.to_string(), "sha256": v.sha256,
            "accuracy": 0.5, "jobId": v.job_id, "note": v.note})
    };
    let mut want = json!([
        line(&all[2], "2026-03-06T00:00:00Z"),
        line(&all[1], "2026-03-05T00:00:00Z"),
        line(&all[0], "2026-03-04T00:00:00Z"),
    ]);
    want[1]["live"] = json!(true);
    assert_eq!(json(&body)["versions"], want);
}

/// Who asks for the columns of all models gets them, and the server holds the
/// rows of a few at a time.
#[test]
fn whole_models_are_listed_a_few_at_a_time() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Whole");
    let admin = user(&db, &team.id, &format!("wh-{}@example.com", id()), 3, "");
    let viewer = user(&db, &team.id, &format!("wv-{}@example.com", id()), 1, "");
    let ((_, admin), (_, looks)) = (session(&db, &admin), session(&db, &viewer));
    // Two of them made at the same time, each time.
    let one = |n: i64| {
        let mut m = trained(&team.id, &format!("Model {n}"), "");
        m.create_time += chrono::Duration::minutes(n / 2);
        m.columns = towns(1_000);
        m
    };
    let mut all: Vec<_> = (0..45).map(one).collect();
    tables::MlModel::insert_many(&mut all, &db).unwrap();
    let theirs = [&all[40], &all[3], &all[21]];
    for m in theirs {
        let (user_id, model_id) = (viewer.id.clone(), m.id.clone());
        let mut may = tables::UserModel { user_id, model_id };
        may.insert(&db).unwrap();
    }

    let line = Line::to(&url);
    let rust = server(line.url());
    let row = all[0].columns.to_string().len();
    let (status, whole) = listed(rust.addr, MODELS, false, &admin);
    let came = line.came();
    assert_eq!(
        (status, names(&whole)),
        (StatusCode::OK, newest_first(&all))
    );
    assert!(came.bytes > 45 * row, "{came:?} of {row} each");
    assert!(came.most < 25 * row, "{came:?} of {row} each");
    let who = [("cookie", admin.as_str()), ("user-agent", CHROME)];
    for m in whole.iter().step_by(8) {
        let body = json!({"id": m["id"]}).to_string();
        let (status, body) = call(rust.addr, "ModelService/GetModel", &body, &who);
        assert_eq!((status, &json(&body)["model"]), (StatusCode::OK, m));
    }
    line.came();
    let (status, whole) = listed(rust.addr, MODELS, false, &looks);
    let came = line.came();
    assert_eq!(
        (status, names(&whole)),
        (StatusCode::OK, newest_first(theirs))
    );
    assert!(came.bytes < 5 * row, "{came:?} of {row} each");
}

/// The page of the training runs asks every few seconds while one learns. How
/// well each did comes from its history, which can take many kilobytes: none
/// is sent, and that of a run that is over is read once.
#[test]
fn runs_are_listed_in_brief_with_how_well_they_did() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Runs");
    let admin = user(&db, &team.id, &format!("ru-{}@example.com", id()), 3, "");
    let (_, admin) = session(&db, &admin);
    let mut churn = dataset(&team.id, "churn", 1, "2026-02-01T00:00:00Z");
    churn.insert(&db).unwrap();
    // The passes of a run whose last one did this well.
    let passes = |many: i32, last: f64| -> Value {
        let pass = |n: i32| {
            let accuracy = if n == many { last } else { 0.5 };
            json!({"epoch": n, "loss": 1.0 / f64::from(n), "accuracy": accuracy,
                "val_loss": 1.25 / f64::from(n), "millis": 1200})
        };
        (1..=many).map(pass).collect()
    };
    let run = |minutes: i32, status: i32, history: Value, end: Option<&str>| {
        let mut r = run_on(&team.id, &churn.id, status);
        r.create_time += chrono::Duration::minutes(minutes.into());
        (r.history, r.end_time) = (history, end.map(at));
        r.insert(&db).unwrap();
        r
    };
    // Thirty that are over, whether they went well, failed or were stopped.
    let did = |n: i32| 0.6 + f64::from(n) / 100.0;
    let over = |n: i32| {
        run(
            n,
            3 + n % 3,
            passes(200, did(n)),
            Some("2026-03-02T10:00:00Z"),
        )
    };
    let ended: Vec<_> = (0..30).map(over).collect();
    let mut learns = run(40, 2, passes(3, 0.7), None);
    run(50, 1, json!([]), None);

    let line = Line::to(&url);
    let rust = server(line.url());
    let list = |brief: bool| {
        let (status, all) = listed(rust.addr, JOBS, brief, &admin);
        assert_eq!(status, StatusCode::OK);
        all
    };
    let whole = list(false);
    assert_eq!(whole.len(), 32);
    for (n, j) in (0..30).rev().zip(&whole[2..]) {
        assert_eq!(j["history"].as_array().unwrap().len(), 200);
        assert_eq!(j["accuracy"], did(n), "{n}");
    }
    let whole = without(whole, &["history"]);
    line.came();
    assert_eq!(list(true), whole);
    let (one, came) = (ended[0].history.to_string().len(), line.came());
    assert!(came.bytes > 30 * one, "{came:?} of {one} each");
    assert!(came.most < 13 * one, "{came:?} of {one} each");
    // Those of the runs that are over stay where they are from now on.
    tables::TrainingJob::query()
        .filter(tables::TrainingJob::ID.is_in(ended.iter().map(|r| r.id.clone())))
        .update(&db, vec![tables::TrainingJob::HISTORY.set(unreadable())])
        .unwrap();
    assert_eq!(list(true), whole);
    let came = line.came();
    assert!(came.bytes < 40 << 10, "{came:?}");

    // One that learns gets better with each pass, and so when it is over and
    // is taken up again.
    let (first, second) = (
        Some(at("2026-03-03T10:00:00Z")),
        Some(at("2026-03-03T11:00:00Z")),
    );
    for (n, (status, end)) in (4..).zip([(2, None), (3, first), (2, None), (3, second)]) {
        (learns.status, learns.end_time) = (status, end);
        learns.history = passes(n, did(n));
        learns.update(&db).unwrap();
        assert_eq!(list(true)[1]["accuracy"], did(n), "after {n} passes");
    }
}

/// A model that reads its examples from a database shows what its newest pass
/// read there. Of the passes that asks for one word: which dataset it was.
#[test]
fn the_newest_pass_tells_where_the_examples_come_from() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Passes");
    let owner = user(&db, &team.id, &format!("pa-{}@example.com", id()), 4, "");
    let (_, owner) = session(&db, &owner);
    let orders = |query: &str| {
        let mut d = dataset(&team.id, "orders", 1, "2026-02-01T00:00:00Z");
        (d.driver, d.source_query) = ("postgres".into(), query.into());
        d.insert(&db).unwrap();
        d
    };
    let (first, second, third) = (orders("select 1"), orders("select 2"), orders("select 3"));
    let mut taught = run_on(&team.id, &first.id, 3);
    taught.insert(&db).unwrap();
    let mut m = trained(&team.id, "reorder", &taught.id);
    m.version_id = id();
    m.insert(&db).unwrap();
    for (days, d) in [(2, &third), (1, &second)] {
        let mut pass = run_on(&team.id, &d.id, 3);
        pass.create_time += chrono::Duration::days(days);
        pass.base_model_id = m.id.clone();
        (pass.history, pass.report) = (unreadable(), unreadable());
        pass.insert(&db).unwrap();
    }
    let rust = server(url);
    let who = [("cookie", owner.as_str()), ("user-agent", CHROME)];
    let body = json!({"modelId": m.id}).to_string();
    let (status, body) = call(rust.addr, "DatasetService/ListExampleFiles", &body, &who);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = json(&body);
    assert_eq!(
        (&v["source"], &v["query"]),
        (&json!("database"), &json!("select 3"))
    );
}

/// A page of what models did names them, and needs nothing else of them.
#[test]
fn scorings_name_their_models_without_reading_them() {
    let url = url_of_test();
    if url.is_empty() {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    }
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Named");
    let admin = user(&db, &team.id, &format!("nm-{}@example.com", id()), 3, "");
    let (_, admin) = session(&db, &admin);
    let mut m = trained(&team.id, "Churn", "");
    m.columns = unreadable();
    m.insert(&db).unwrap();
    let mut done = tables::Scoring {
        id: id(),
        create_time: at("2026-03-01T00:00:00Z"),
        name: "March".into(),
        team_id: Some(team.id.clone()),
        model_id: m.id.clone(),
        dataset_id: String::new(),
        driver: String::new(),
        dsn: String::new(),
        source_query: String::new(),
        status: 3,
        error: String::new(),
        rows: 2,
        done: 2,
        failed: 0,
        columns: vec!["age".into(), "predicted".into()],
        result_bytes: 30,
        version_id: String::new(),
        created_by: String::new(),
        start_time: None,
        end_time: None,
        repeat_seconds: 0,
        next_run: None,
        runs: 1,
        connection_id: String::new(),
    };
    done.insert(&db).unwrap();
    let rust = server(url);
    let who = [("cookie", admin.as_str()), ("user-agent", CHROME)];
    let (status, body) = call(rust.addr, "ScoringService/ListScorings", "{}", &who);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = json(&body);
    assert_eq!(v["scorings"].as_array().map(Vec::len), Some(1), "{v}");
    assert_eq!(v["scorings"][0]["modelName"], "Churn");
}
