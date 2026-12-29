// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The queues worked through in the background, against a real database,
//! with models the Go server taught. Needs MIMIR_TEST_DATABASE_URL;
//! without it each test passes untried.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::future::Future;
use std::io::Read as _;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use mimir_server::accounts::service::Accounts;
use mimir_server::asking::{Engine, Options, Shelf};
use mimir_server::background::runs::Runs;
use mimir_server::background::{Queue, Stop};
use mimir_server::rows::Held;
use mimir_server::scorings::{queue, runner, store as scorings};

/// Runs `work` on a core with the test database, unless there is none.
fn with_db<F: Future<Output = ()>>(work: impl FnOnce(PgDb, Database) -> F) {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one = serial();
    let db = PgDb::connect(&url).unwrap();
    kinetio::Runtime::new()
        .unwrap()
        .block_on(work(db, Database::new(Some(url))));
}

fn unzipped(name: &str) -> Vec<u8> {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../mimir-arch/testdata/models");
    let file = std::fs::File::open(format!("{dir}/{name}.gz")).unwrap();
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(file)
        .read_to_end(&mut out)
        .unwrap();
    out
}

/// A model Go taught, stored as the server keeps one, with the questions Go
/// asked it.
struct Taught {
    model: tables::MlModel,
    header: Vec<String>,
    /// Each question's cells and the number or numbers Go answered.
    asked: Vec<(Vec<String>, Vec<f32>)>,
}

fn taught(db: &PgDb, team: &str, name: &str, kind: &str) -> Taught {
    let about: serde_json::Value =
        serde_json::from_slice(&unzipped(&format!("{kind}.json"))).unwrap();
    let list = |k: &str| serde_json::from_value(about[k].clone()).unwrap();
    let mut m = model(team, name, "", "v7");
    m.architecture = about["arch"].as_str().unwrap().into();
    m.features = list("features");
    m.labels = list("labels");
    m.columns = about["columns"].clone();
    m.input_shape = serde_json::from_value(about["shape"].clone()).unwrap();
    m.insert(db).unwrap();
    let dir = test_data().join("models");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join(format!("{}.mim", m.id)),
        unzipped(&format!("{kind}.mim")),
    )
    .unwrap();
    let columns = about["columns"].as_array().unwrap();
    let header: Vec<String> = columns
        .iter()
        .map(|c| c["name"].as_str().unwrap().to_owned())
        .collect();
    let asked = about["asked"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|q| {
            let cell = |h: &String| q["fields"][h].as_str().unwrap_or("").to_owned();
            let output = serde_json::from_value(q["output"].clone()).ok()?;
            Some((header.iter().map(cell).collect(), output))
        })
        .collect();
    Taught {
        model: m,
        header,
        asked,
    }
}

fn csv_of(header: &[String], rows: &[Vec<String>]) -> String {
    mimir_server::csv::write_all(header, rows)
}

fn runs_with(db: &Database) -> Runs {
    let data = test_data().display().to_string();
    let engine = Engine::new(Options::here(data.clone()));
    Runs {
        db: db.clone(),
        secrets: Some(SecretBox::new(&KEY)),
        data,
        record: Accounts::new(db.clone(), db.clone(), None).recorder(),
        notifier: None,
        shelf: Shelf::new(engine, Arc::default()),
    }
}

fn webhook(db: &PgDb, team: &str) -> tables::Webhook {
    let mut w = tables::Webhook {
        id: id(),
        name: "w".into(),
        url: "https://example.com/hook".into(),
        secret: "s".into(),
        events: vec![],
        enabled: true,
        create_time: chrono::Utc::now(),
        team_id: Some(team.into()),
    };
    w.insert(db).unwrap();
    w
}

/// What a webhook was told, each event's kind and data.
fn told(db: &PgDb, hook: &str) -> Vec<(String, serde_json::Value)> {
    let mut rows = tables::Delivery::query()
        .filter(tables::Delivery::WEBHOOK_ID.eq(hook.to_owned()))
        .all(db)
        .unwrap();
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    rows.iter()
        .map(|d| {
            let e = json(&d.payload);
            (e["type"].as_str().unwrap().to_owned(), e["data"].clone())
        })
        .collect()
}

/// Waits until `done`, a little at a time, for ten seconds at most.
async fn until(mut done: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        kinetio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("it didn't happen in time");
}

fn scoring(team: &str, model: &str, name: &str) -> tables::Scoring {
    tables::Scoring {
        id: id(),
        create_time: chrono::Utc::now(),
        name: name.into(),
        team_id: Some(team.into()),
        model_id: model.into(),
        dataset_id: String::new(),
        driver: String::new(),
        dsn: String::new(),
        source_query: String::new(),
        status: 1,
        error: "old".into(),
        rows: 9,
        done: 9,
        failed: 9,
        columns: vec![],
        result_bytes: 0,
        version_id: String::new(),
        created_by: "a@example.com".into(),
        start_time: None,
        end_time: None,
        repeat_seconds: 0,
        next_run: None,
        runs: 0,
        connection_id: String::new(),
    }
}

/// Clears what runs before this one left waiting.
fn clear_scorings(db: &PgDb) {
    tables::Scoring::query()
        .filter(tables::Scoring::STATUS.le(2))
        .delete(db)
        .unwrap();
}

#[test]
fn waiting_scorings_are_answered_and_told() {
    with_db(|db, cores| async move {
        clear_scorings(&db);
        let t = team(&db, "Runners");
        let hook = webhook(&db, &t.id);
        let churn = taught(&db, &t.id, "Spend", "number-linear");
        let m = &churn.model;
        let data = test_data().display().to_string();
        std::fs::create_dir_all(scorings::dir(&data)).unwrap();

        // An upload with a column already named predicted, a cell that
        // isn't a number, a short row, and more rows than one page.
        let mut header = churn.header.clone();
        header.push("predicted".into());
        let mut rows: Vec<Vec<String>> = (0..1200)
            .map(|i| churn.asked[i % churn.asked.len()].0.clone())
            .collect();
        rows.iter_mut().for_each(|r| r.push("mine".into()));
        rows[1][0] = "old".into();
        rows[2].truncate(3);
        let sent = format!("\u{feff}{}", csv_of(&header, &rows).replace(',', ";"));
        let mut upload = scoring(&t.id, &m.id, "uploaded");
        upload.repeat_seconds = 3600;
        upload.insert(&db).unwrap();
        std::fs::write(scorings::input_path(&data, &upload.id), &sent).unwrap();
        std::fs::write(scorings::result_path(&data, &upload.id), "last run").unwrap();
        // One whose model reads none of its columns, one whose rows are
        // gone, and one that isn't due.
        let mut other = scoring(&t.id, &m.id, "others");
        other.insert(&db).unwrap();
        std::fs::write(scorings::input_path(&data, &other.id), "a,b\n1,2\n").unwrap();
        let mut gone = scoring(&t.id, &m.id, "gone");
        gone.insert(&db).unwrap();
        let mut due = scoring(&t.id, &m.id, "due");
        due.status = 3;
        due.driver = "postgres".into();
        due.repeat_seconds = 3600;
        due.next_run = Some(chrono::Utc::now() + chrono::Duration::hours(1));
        due.insert(&db).unwrap();

        let (waiting, stop) = (Queue::new(), Stop::new());
        let runner = kinetio::spawn(runner::run(
            runs_with(&cores),
            waiting.clone(),
            stop.clone(),
            Duration::from_secs(60),
        ));
        let read = |id: &str| tables::Scoring::find(&db, id.to_owned()).unwrap().unwrap();
        until(|| {
            [&upload, &other, &gone]
                .iter()
                .all(|s| read(&s.id).status > 2)
        })
        .await;
        let done = read(&upload.id);
        assert_eq!((done.status, done.error.as_str()), (3, ""));
        assert_eq!((done.rows, done.done, done.failed), (1200, 1200, 1));
        assert_eq!((done.runs, done.version_id.as_str()), (1, "v7"));
        header.extend(["predicted_2".into(), "problem".into()]);
        assert_eq!(done.columns, header);
        let next = done.next_run.unwrap() - done.end_time.unwrap();
        assert_eq!(next.num_seconds(), 3600);
        let result = std::fs::read(scorings::result_path(&data, &upload.id)).unwrap();
        assert_eq!(i64::try_from(result.len()).unwrap(), done.result_bytes);
        let (got, mut answered) = Held::open(result).unwrap();
        assert_eq!(got, header);
        let answered = answered.page(2000).await;
        assert_eq!(answered.len(), 1200);
        let wide = churn.header.len();
        for (i, row) in answered.iter().enumerate() {
            assert_eq!(row.len(), wide + 3, "row {i}");
            if i == 1 {
                let why = format!("{} needs a number; \"old\" isn't one.", header[0]);
                assert_eq!(row[wide + 1..], [String::new(), why]);
                continue;
            }
            assert_eq!(row[wide + 2], "", "row {i}");
            if i != 2 {
                assert_eq!(row[wide], "mine");
                let want = churn.asked[i % churn.asked.len()].1[0];
                let said: f32 = row[wide + 1].parse().unwrap();
                let off = (said - want).abs() / want.abs().max(1.0);
                assert!(off < 1e-3, "row {i}: {said}, not {want}");
            }
        }
        assert_eq!(
            read(&other.id).error,
            format!(
                "None of the columns is one Spend reads. It reads {}.",
                churn.header.join(", ")
            )
        );
        assert_eq!(
            read(&gone.id).error,
            "The uploaded rows are gone. Make a new scoring with the file."
        );
        assert_eq!(read(&due.id).status, 3);
        let left = |end: &str| {
            scorings::dir(&data)
                .join(format!("{}{end}", upload.id))
                .exists()
        };
        assert!(left(".in.csv"), "an upload is kept");
        assert!(!left(".part") && !left(".csv.prev"));

        // The repeating one is due: its database can't be reached.
        tables::Scoring::query()
            .filter(tables::Scoring::ID.eq(due.id.clone()))
            .update(
                &db,
                vec![tables::Scoring::NEXT_RUN.set(Some(chrono::Utc::now()))],
            )
            .unwrap();
        waiting.kick();
        until(|| read(&due.id).status == 4).await;
        assert_eq!(
            read(&due.id).error,
            "The query didn't give rows: the connection is empty"
        );
        until(|| told(&db, &hook.id).len() == 4).await;
        stop.stop();
        runner.await.unwrap();

        let events = told(&db, &hook.id);
        let kind = |name: &str| {
            let e = events.iter().find(|e| e.1["name"] == name).unwrap();
            (e.0.as_str(), e.1["error"].as_str().unwrap().to_owned())
        };
        assert_eq!(kind("uploaded"), ("scoring.finished", String::new()));
        assert_eq!(kind("gone").0, "scoring.failed");
        let e = events.iter().find(|e| e.1["name"] == "uploaded").unwrap();
        assert_eq!(
            e.1,
            serde_json::json!({
                "id": upload.id, "name": "uploaded", "model_id": m.id, "model": "Spend",
                "status": "succeeded", "rows": 1200, "done": 1200, "failed": 1, "error": "",
            })
        );
        let log = audits(&db, &t.id);
        assert!(log.contains(&(
            "scoring.finished".into(),
            "uploaded".into(),
            "1200 rows, 1 not answered".into()
        )));
    });
}

#[test]
fn a_scoring_is_cancelled_or_waits_again_after_a_stop() {
    with_db(|db, cores| async move {
        clear_scorings(&db);
        let pg = cores.get().await.unwrap();
        let t = team(&db, "Stopped");
        let slow = taught(&db, &t.id, "Slow", "table-forest");
        let m = &slow.model;
        let data = test_data().display().to_string();
        std::fs::create_dir_all(scorings::dir(&data)).unwrap();
        // Enough rows to be busy with until it is cut short.
        let rows: Vec<Vec<String>> = (0..400_000)
            .map(|i| slow.asked[i % slow.asked.len()].0.clone())
            .collect();
        let big = csv_of(&slow.header, &rows);
        let mut all = Vec::new();
        for name in ["one", "two", "three"] {
            let mut sc = scoring(&t.id, &m.id, name);
            sc.insert(&db).unwrap();
            std::fs::write(scorings::input_path(&data, &sc.id), &big).unwrap();
            all.push(sc.id);
        }
        let (waiting, stop) = (Queue::new(), Stop::new());
        let runner = kinetio::spawn(runner::run(
            runs_with(&cores),
            waiting.clone(),
            stop.clone(),
            Duration::from_secs(60),
        ));
        let status = |id: &str| {
            let s = tables::Scoring::find(&db, id.to_owned()).unwrap();
            s.unwrap().status
        };
        let temp = |i: usize| {
            let kept = std::fs::metadata(scorings::temp_path(&data, &all[i]));
            kept.is_ok_and(|m| m.len() > 0)
        };
        // Two at a time.
        until(|| temp(0) && temp(1)).await;
        assert_eq!(
            [status(&all[0]), status(&all[1]), status(&all[2])],
            [2, 2, 1]
        );
        // Cancelling one makes room for the third.
        assert!(queue::cancel(&pg, &all[0]).await.unwrap());
        assert!(!queue::cancel(&pg, &all[0]).await.unwrap());
        waiting.cut(&all[0]);
        until(|| temp(2)).await;
        assert_eq!(status(&all[0]), 5);
        assert!(!temp(0));
        // The rest wait again once the server is back.
        stop.stop();
        runner.await.unwrap();
        assert_eq!([status(&all[1]), status(&all[2])], [2, 2]);
        assert!(queue::reset(&pg).await.unwrap() >= 2);
        assert_eq!([status(&all[1]), status(&all[2])], [1, 1]);
        assert!(queue::requeue(&pg, &all[0]).await.unwrap());
        assert!(!queue::requeue(&pg, &all[0]).await.unwrap());
        assert!(!temp(1) && !temp(2));
        clear_scorings(&db);
        for id in &all {
            let _ = std::fs::remove_file(scorings::input_path(&data, id));
        }
    });
}
