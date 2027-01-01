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
use std::sync::Arc;
use std::time::Duration;

use common::line::Line;
use common::taught::{csv_of, taught};
use common::*;
use mimir_server::accounts::service::Accounts;
use mimir_server::app::Shared;
use mimir_server::asking::{Engine, Options, Shelf};
use mimir_server::background::runs::Runs;
use mimir_server::background::start::{Loops, FINISH};
use mimir_server::background::{Queue, Stop};
use mimir_server::memguard::Guard;
use mimir_server::models::reminders;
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
        // Refused before a packet leaves, should anything try it.
        url: "http://127.0.0.1:1/hook".into(),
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
        assert!(!left(".part"));
        // The result it replaced goes once the new one is recorded.
        until(|| !left(".csv.prev")).await;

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

/// Scorings of a query's rows, read when they run: a few that are answered, and
/// more than a server of a gigabyte takes.
#[test]
fn a_scoring_reads_its_query() {
    let _guard = Guard::new(1 << 30, "tests").rules();
    with_db(|db, cores| async move {
        clear_scorings(&db);
        let t = team(&db, "Queries");
        let spend = taught(&db, &t.id, "Spend", "number-linear");
        let data = test_data().display().to_string();
        std::fs::create_dir_all(scorings::dir(&data)).unwrap();

        let list = |cells: &[String], quote: &str| {
            let cell = |c: &String| format!("{quote}{}{quote}", c.replace(quote, &quote.repeat(2)));
            cells.iter().map(cell).collect::<Vec<_>>().join(", ")
        };
        let rows = spend.asked.iter().map(|(cells, _)| list(cells, "'"));
        let rows: Vec<String> = rows.map(|cells| format!("({cells})")).collect();
        let names = list(&spend.header, "\"");
        let few = format!("select * from (values {}) t ({names})", rows.join(", "));
        let many = "select n, repeat('x', 8000) as note from generate_series(1, 9000) n";
        // The server's own database is refused, so another one is asked.
        let dsn = with_database(&url_of_test(), "postgres");
        let [few, many] = [&few, many].map(|query| {
            let mut sc = scoring(&t.id, &spend.model.id, "asked");
            let place = format!("scorings.dsn:{}", sc.id);
            sc.dsn = SecretBox::new(&KEY).seal(&dsn, &place).unwrap();
            (sc.driver, sc.source_query) = ("postgres".into(), query.into());
            sc.insert(&db).unwrap();
            sc.id
        });

        let stop = Stop::new();
        let runner = kinetio::spawn(runner::run(
            runs_with(&cores),
            Queue::new(),
            stop.clone(),
            Duration::from_secs(60),
        ));
        let read = |id: &str| tables::Scoring::find(&db, id.to_owned()).unwrap().unwrap();
        until(|| read(&few).status > 2 && read(&many).status > 2).await;
        stop.stop();
        runner.await.unwrap();

        let done = read(&few);
        assert_eq!((done.status, &*done.error, done.failed), (3, "", 0));
        let result = std::fs::read(scorings::result_path(&data, &few)).unwrap();
        let (_, mut answered) = Held::open(result).unwrap();
        let answered = answered.page(2000).await;
        assert_eq!(answered.len(), spend.asked.len());
        for (row, (cells, _)) in answered.iter().zip(&spend.asked) {
            assert_eq!(row[..cells.len()], cells[..]);
        }
        let refused = read(&many);
        let why = "The query gives more than 64 MB. Pick fewer rows or columns.";
        assert_eq!((refused.status, &*refused.error), (4, why));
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
        // Should the server go down now, these two are what it did.
        let tries = |i: usize| std::fs::read_to_string(scorings::tries_path(&data, &all[i])).ok();
        assert_eq!([tries(0), tries(1)], [Some("1".into()), Some("1".into())]);
        assert_eq!(tries(2), None);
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
        assert!(queue::reset(&pg, Vec::new()).await.unwrap() >= 2);
        assert_eq!([status(&all[1]), status(&all[2])], [1, 1]);
        assert!(queue::requeue(&pg, &all[0]).await.unwrap());
        assert!(!queue::requeue(&pg, &all[0]).await.unwrap());
        assert!(!temp(1) && !temp(2));
        assert!((0..3).all(|i| tries(i).is_none()));
        clear_scorings(&db);
        for id in &all {
            let _ = std::fs::remove_file(scorings::input_path(&data, id));
        }
    });
}

/// The server went down three times while it answered this one, and would again.
#[test]
fn a_scoring_the_server_keeps_going_down_with_fails() {
    with_db(|db, cores| async move {
        clear_scorings(&db);
        let pg = cores.get().await.unwrap();
        let t = team(&db, "Down");
        let asked = taught(&db, &t.id, "Asked", "table-forest");
        let data = test_data().display().to_string();
        std::fs::create_dir_all(scorings::dir(&data)).unwrap();
        let rows: Vec<Vec<String>> = asked.asked.iter().map(|(r, _)| r.clone()).collect();
        let mut sc = scoring(&t.id, &asked.model.id, "Big");
        sc.insert(&db).unwrap();
        let list = scorings::input_path(&data, &sc.id);
        std::fs::write(&list, csv_of(&asked.header, &rows)).unwrap();
        let tries = scorings::tries_path(&data, &sc.id);
        let (waiting, stop) = (Queue::new(), Stop::new());
        let runner = kinetio::spawn(runner::run(
            runs_with(&cores),
            waiting.clone(),
            stop.clone(),
            Duration::from_secs(60),
        ));
        // As a server that is killed leaves it, and the next one finds it.
        let read = || {
            let s = tables::Scoring::find(&db, sc.id.clone()).unwrap();
            s.unwrap()
        };
        let after = async |times: &str| {
            std::fs::write(&tries, times).unwrap();
            assert!(queue::requeue(&pg, &sc.id).await.unwrap() || read().status == 1);
            waiting.kick();
            until(|| read().status > 2).await;
            assert!(!tries.exists());
            read()
        };
        // A training run that did it twice is given up by now.
        let twice = after("2").await;
        assert_eq!((twice.status, twice.error.as_str()), (3, ""));
        let often = after("3").await;
        assert_eq!(often.status, 4);
        let says = "The server stopped three times during this, so it wasn't tried again.";
        assert!(often.error.starts_with(says), "{}", often.error);
        // Whoever runs it again has it tried.
        assert!(queue::requeue(&pg, &sc.id).await.unwrap());
        waiting.kick();
        until(|| read().status > 2).await;
        assert_eq!(read().status, 3);
        stop.stop();
        runner.await.unwrap();
        // Its files go with it.
        std::fs::write(&tries, "1").unwrap();
        assert!(scorings::delete(&pg, &data, &sc.id).await.unwrap());
        assert!(!tries.exists() && !list.exists());
    });
}

#[test]
fn a_scoring_that_ends_while_the_database_is_away_is_kept() {
    with_db(|db, _| async move {
        clear_scorings(&db);
        let t = team(&db, "Away");
        let churn = taught(&db, &t.id, "Away", "number-linear");
        let data = test_data().display().to_string();
        std::fs::create_dir_all(scorings::dir(&data)).unwrap();
        // Enough rows that it is still at them when the line is cut.
        let rows: Vec<Vec<String>> = (0..60_000)
            .map(|i| churn.asked[i % churn.asked.len()].0.clone())
            .collect();
        let mut sc = scoring(&t.id, &churn.model.id, "away");
        sc.insert(&db).unwrap();
        let input = scorings::input_path(&data, &sc.id);
        std::fs::write(&input, csv_of(&churn.header, &rows)).unwrap();

        let line = Line::to(&url_of_test());
        let (waiting, stop) = (Queue::new(), Stop::new());
        let runner = kinetio::spawn(runner::run(
            runs_with(&Database::new(Some(line.url()))),
            waiting.clone(),
            stop.clone(),
            Duration::from_secs(60),
        ));
        let read = || tables::Scoring::find(&db, sc.id.clone()).unwrap().unwrap();
        until(|| scorings::temp_path(&data, &sc.id).exists()).await;
        line.cut();
        let result = scorings::result_path(&data, &sc.id);
        until(|| result.exists()).await;
        kinetio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(read().status, 2, "nobody could say that it ended");
        assert_eq!(waiting.ids(), [sc.id.clone()], "it isn't over yet");
        line.mend();
        until(|| read().status != 2).await;
        let done = read();
        assert_eq!((done.status, done.error.as_str()), (3, ""));
        assert_eq!((done.done, done.runs), (60_000, 1));
        let kept = std::fs::metadata(&result).unwrap().len();
        assert_eq!(i64::try_from(kept).unwrap(), done.result_bytes);
        stop.stop();
        runner.await.unwrap();

        // A second try whose first was stored, its answer lost, is told so,
        // and changes nothing.
        let pg = Database::new(Some(url_of_test())).get().await.unwrap();
        let none = queue::Results::default();
        assert!(queue::finish(&pg, &sc.id, &Ok(none)).await.unwrap());
        assert!(!queue::finish(&pg, &sc.id, &Err("late".into()))
            .await
            .unwrap());
        assert_eq!(read(), done);
        let _ = std::fs::remove_file(input);
        let _ = std::fs::remove_file(result);
    });
}

#[test]
fn a_scoring_claimed_with_the_answer_lost_waits_again() {
    with_db(|db, _| async move {
        clear_scorings(&db);
        let t = team(&db, "Lost");
        let churn = taught(&db, &t.id, "Lost", "number-linear");
        let data = test_data().display().to_string();
        std::fs::create_dir_all(scorings::dir(&data)).unwrap();
        let line = Line::to(&url_of_test());
        line.cut();
        let (waiting, stop) = (Queue::new(), Stop::new());
        let runner = kinetio::spawn(runner::run(
            runs_with(&Database::new(Some(line.url()))),
            waiting.clone(),
            stop.clone(),
            Duration::from_secs(60),
        ));
        // Marked running by a claim nobody heard back from.
        let mut sc = scoring(&t.id, &churn.model.id, "lost");
        sc.status = 2;
        sc.insert(&db).unwrap();
        let input = scorings::input_path(&data, &sc.id);
        std::fs::write(&input, csv_of(&churn.header, &[churn.asked[0].0.clone()])).unwrap();
        // The failed look before this one has it look again soon.
        kinetio::time::sleep(Duration::from_millis(200)).await;
        line.mend();
        let status = || {
            let s = tables::Scoring::find(&db, sc.id.clone()).unwrap();
            s.unwrap().status
        };
        until(|| status() == 3).await;
        stop.stop();
        runner.await.unwrap();
        let _ = std::fs::remove_file(input);
        let _ = std::fs::remove_file(scorings::result_path(&data, &sc.id));
    });
}

/// A model that should get a newer file every ten days, whose first
/// examples came at the start of March.
fn renewing(db: &PgDb, team: &str, name: &str) -> tables::MlModel {
    let mut d = dataset(team, name, 1, "2026-03-01T00:00:00Z");
    d.insert(db).unwrap();
    let mut job = run_on(team, &d.id, 3);
    job.insert(db).unwrap();
    let mut m = model(team, name, &job.id, "v1");
    m.renew_every_seconds = 10 * 24 * 3600;
    m.insert(db).unwrap();
    m
}

fn file_for(db: &PgDb, model: &str, sent: &str) {
    let mut f = tables::ExampleFile {
        id: id(),
        create_time: at(sent),
        model_id: model.into(),
        dataset_id: String::new(),
        job_id: String::new(),
        file_name: "newer.csv".into(),
        sha256: "0".repeat(64),
        use_: 1,
        rows: 1,
        added_rows: 0,
        duplicates: 0,
        created_by: String::new(),
    };
    f.insert(db).unwrap();
}

#[test]
fn a_late_file_is_told_once() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let t = team(&db, "Late");
        let hook = webhook(&db, &t.id);
        let late = renewing(&db, &t.id, "late");
        let fed = renewing(&db, &t.id, "fed");
        file_for(&db, &fed.id, "2026-03-09T00:00:00Z");
        let mut never = model(&t.id, "never", &late.job_id, "v1");
        never.insert(&db).unwrap();
        let look = async |when: &str| {
            reminders::remind(&pg, at(when)).await.unwrap();
            told(&db, &hook.id)
        };
        // Due, but not late until two days after.
        assert!(look("2026-03-12T23:00:00Z").await.is_empty());
        let first = look("2026-03-13T01:00:00Z").await;
        assert_eq!(
            first,
            [(
                "model.file_due".to_owned(),
                serde_json::json!({
                    "model_id": late.id, "name": "late",
                    "due": "2026-03-11T00:00:00Z", "every_seconds": 864_000,
                })
            )]
        );
        assert_eq!(look("2026-03-14T00:00:00Z").await.len(), 1);
        // The other's comes later, by the file it was sent.
        let both = look("2026-03-22T00:00:00Z").await;
        assert_eq!(both.len(), 2);
        assert_eq!(both[1].1["name"], "fed");
        assert_eq!(both[1].1["due"], "2026-03-19T00:00:00Z");
        // A newer file for the first starts it over.
        file_for(&db, &late.id, "2026-03-22T00:00:00Z");
        assert_eq!(look("2026-04-02T00:00:00Z").await.len(), 2);
        assert_eq!(look("2026-04-04T00:00:00Z").await.len(), 3);
        // As the loop looks, by today's clock: told already.
        let stop = Stop::new();
        let looks = kinetio::spawn(reminders::run(
            cores.clone(),
            stop.clone(),
            Duration::from_millis(5),
        ));
        kinetio::time::sleep(Duration::from_millis(100)).await;
        stop.stop();
        looks.await.unwrap();
        for m in [&late, &fed, &never] {
            tables::MlModel::query()
                .filter(tables::MlModel::ID.eq(m.id.clone()))
                .delete(&db)
                .unwrap();
        }
    });
}

#[test]
fn a_server_on_its_own_starts_its_loops_and_ends_them() {
    with_db(|db, _| async move {
        clear_scorings(&db);
        // Events other tests left aren't to be sent.
        tables::Delivery::query()
            .filter(tables::Delivery::STATUS.ge(0))
            .delete(&db)
            .unwrap();
        let t = team(&db, "Alone");
        let hook = webhook(&db, &t.id);
        let spend = taught(&db, &t.id, "Alone", "number-linear");
        let data = test_data().display().to_string();
        std::fs::create_dir_all(scorings::dir(&data)).unwrap();
        // One a stopped server left running, and one that comes later.
        let rows = [spend.asked[0].0.clone()];
        let queued = |name: &str, status: i32| {
            let mut sc = scoring(&t.id, &spend.model.id, name);
            sc.status = status;
            let file = scorings::input_path(&data, &sc.id);
            std::fs::write(file, csv_of(&spend.header, &rows)).unwrap();
            sc.insert(&db).unwrap();
            sc.id
        };
        let left = queued("left", 2);
        let mut bench = tables::Benchmark {
            id: id(),
            create_time: at("2026-03-01T00:00:00Z"),
            name: id(),
            team_id: Some(t.id.clone()),
            description: String::new(),
            dataset_id: String::new(),
            target: "spend".into(),
            kind: "number".into(),
            rows: 1,
            created_by: String::new(),
        };
        bench.insert(&db).unwrap();
        let mut score = tables::BenchmarkScore {
            id: id(),
            create_time: at("2026-03-02T00:00:00Z"),
            benchmark_id: bench.id.clone(),
            model_id: spend.model.id.clone(),
            weights_sha: String::new(),
            status: 2,
            error: String::new(),
            report: serde_json::json!({}),
            headline: 0.0,
            scored_at: None,
        };
        score.insert(&db).unwrap();

        let shared = Shared::new(Some(url_of_test()), &data);
        let loops = Loops::start(&shared).unwrap();
        let status = |id: &str| {
            let s = tables::Scoring::find(&db, id.to_owned()).unwrap();
            s.unwrap().status
        };
        until(|| status(&left) == 3).await;
        let later = queued("later", 1);
        shared.scorings.kick();
        until(|| status(&later) == 3).await;
        let closed = || {
            let s = tables::BenchmarkScore::find(&db, score.id.clone()).unwrap();
            s.unwrap()
        };
        until(|| closed().status == 4).await;
        assert_eq!(
            closed().error,
            "The server stopped before this score was finished. Score it again."
        );
        // What was queued for a webhook is on its way at once.
        until(|| {
            let sent = tables::Delivery::query()
                .filter(tables::Delivery::WEBHOOK_ID.eq(hook.id.clone()))
                .all(&db)
                .unwrap();
            sent.len() == 2 && sent.iter().any(|d| d.attempts > 0)
        })
        .await;
        let began = std::time::Instant::now();
        loops.finish(FINISH);
        assert!(began.elapsed() < FINISH / 2);
        // Nothing runs any more.
        let after = queued("after", 1);
        shared.scorings.kick();
        kinetio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(status(&after), 1);
        clear_scorings(&db);
    });
}
