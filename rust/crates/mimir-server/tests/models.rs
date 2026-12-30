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

use common::*;

use mimir_server::{datasets, models::store};
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

/// A model a run on `dataset` taught, as the Go server stores one from
/// before it kept versions: no version row yet.
fn trained(team: &str, name: &str, job: &str) -> tables::MlModel {
    tables::MlModel {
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
    let (status, body) = call(rust.addr, "TrainingService/ListJobs", "{}", &who);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = json(&body);
    assert_eq!(v["jobs"].as_array().map(Vec::len), Some(1));
    assert_eq!(v["jobs"][0]["datasetName"], "churn");
    assert_eq!(v["jobs"][0]["accuracy"], 0.8);
    assert_eq!(v["jobs"][0]["history"].as_array().map(Vec::len), Some(1));
}
