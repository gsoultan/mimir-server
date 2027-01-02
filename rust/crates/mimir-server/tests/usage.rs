// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.
//! What the server counts: predictions against the limits, answers and
//! the feedback on them, and the alerts and passes that come of it. Needs
//! MIMIR_TEST_DATABASE_URL; without it each test passes untried.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;
mod stub;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::future::Future;
use std::pin::{pin, Pin};
use std::sync::Mutex;
use std::time::Instant;

use chrono::{DateTime, Duration as Days};
use common::*;
use kakarot::{Code, Error};
use mimir_cluster::{Stop as Told, Why};
use mimir_server::alerts::Notifier;
use mimir_server::auth::{Access, ApiKey, Hidden, Principal, User};
use mimir_server::background::Stop;
use mimir_server::quality::answers::{Answer, Answers};
use mimir_server::quality::check::{Checks, LearnsFrom, Local, Relearn, Relearning};
use mimir_server::quality::looks;
use mimir_server::quality::store as answers;
use mimir_server::settings::{store as kept, Telegram, KEY_TELEGRAM};
use mimir_server::usage::{self, month, Denied, Limits, Meter};
use stormbreaker::driver::postgres::{AsyncPgDb, PgTx};
use stormbreaker::shard::Unsharded;
use stormbreaker::{Database as _, Select};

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

fn principal(u: &tables::User, key: Option<(&str, &str)>) -> Principal {
    let access = Access {
        role: u.role,
        all_models: true,
        model_ids: Vec::new(),
    };
    let user = User {
        id: u.id.clone(),
        email: u.email.clone(),
        name: u.name.clone(),
        access: access.clone(),
        disabled: false,
        created: u.create_time,
        last_sign_in: None,
        two_factor: false,
        team_id: u.team_id.clone().unwrap_or_default(),
        password_hash: Hidden(String::new()),
        totp_secret: Hidden(String::new()),
        totp_pending: Hidden(String::new()),
    };
    let key = key.map(|(id, name)| ApiKey {
        id: id.into(),
        user_id: u.id.clone(),
        name: name.into(),
        prefix: String::new(),
        access: access.clone(),
        created: u.create_time,
        last_used: None,
    });
    Principal::new(user, key, None, access)
}

async fn limit(pg: &AsyncPgDb, meter: &Meter, json: &str) {
    kept::set(pg, None, usage::KEY_LIMITS, json).await.unwrap();
    meter.changed();
}

/// Holds the row `which` finds until what this gives goes: whatever writes
/// to it meanwhile waits, as it would for a busy database.
fn hold<M: Model<Shard = Unsharded>>(db: &PgDb, which: Select<M>) -> PgTx {
    let tx = db.begin().unwrap();
    assert!(which.for_update().first(&tx).unwrap().is_some());
    tx
}

/// Whether `work`, which was begun if it wasn't yet, still has to wait.
async fn waits<F: Future>(work: Pin<&mut F>) -> bool {
    let moment = Duration::from_millis(50);
    kinetio::time::timeout(moment, work).await.is_err()
}

/// Asks again and again whether `done`, for five seconds at most.
async fn until(mut done: impl AsyncFnMut() -> bool) {
    let all = async {
        while !done().await {
            kinetio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let most = Duration::from_secs(5);
    kinetio::time::timeout(most, all).await.expect("in time");
}

/// A person's predictions of this month that are written.
async fn written(pg: &AsyncPgDb, who: &tables::User) -> i64 {
    let now = month(Utc::now());
    usage::store::user_usage(pg, &now, &who.id).await.unwrap()
}

fn refused(r: Result<(), Denied>) -> usage::Refused {
    match r {
        Err(Denied::Limit(r)) => r,
        other => panic!("expected a limit, got {other:?}"),
    }
}

#[test]
fn counts_are_written_while_the_last_calls_are_answered() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let t = team(&db, "Leaving");
        let ann = user(&db, &t.id, &format!("ann-{}@example.com", id()), 2, "");
        let (meter, web) = (Meter::new(), principal(&ann, None));
        limit(&pg, &meter, "{}").await;
        let (leaving, stop) = (Told::new(), Stop::new());
        let began = Instant::now();
        let more = async |_: &AsyncPgDb| Ok(());
        let (word, end) = (leaving.clone(), stop.clone());
        let writer = kinetio::spawn(usage::run(cores, meter.clone(), word, end, more));

        // The server is told to stop: what was asked so far is written, and
        // so is what comes of the calls that are still being answered.
        meter.admit(&pg, &web).await.unwrap();
        leaving.stop(Why::Asked);
        until(async || written(&pg, &ann).await == 1).await;
        meter.admit(&pg, &web).await.unwrap();
        until(async || written(&pg, &ann).await == 2).await;
        assert!(began.elapsed() < usage::FLUSH_EVERY);

        // The last of it on the way out.
        meter.admit(&pg, &web).await.unwrap();
        stop.stop();
        writer.await.unwrap();
        assert_eq!(written(&pg, &ann).await, 3);
    });
}

#[test]
fn predictions_keep_to_the_limits_and_are_counted() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let t = team(&db, "Usage");
        let ann = user(&db, &t.id, &format!("ann-{}@example.com", id()), 2, "");
        let meter = Meter::new();
        let web = principal(&ann, None);
        let app = principal(&ann, Some(("key-1", "shop")));

        // No limits by default.
        limit(&pg, &meter, "{}").await;
        for _ in 0..5 {
            meter.admit(&pg, &web).await.unwrap();
        }
        // A minute's allowance is the key's own; the person on the web has
        // theirs.
        limit(&pg, &meter, r#"{"per_minute":3}"#).await;
        for _ in 0..3 {
            meter.admit(&pg, &app).await.unwrap();
        }
        let r = refused(meter.admit(&pg, &app).await);
        assert!(r.retry_after.is_some(), "{r:?}");
        meter.admit(&pg, &web).await.unwrap();

        // A month's is the person's, their keys' included: nine so far,
        // some written and some not.
        meter.flush(&pg).await.unwrap();
        meter.admit(&pg, &app).await.unwrap_err();
        limit(&pg, &meter, r#"{"per_month":10}"#).await;
        meter.admit(&pg, &web).await.unwrap();
        for p in [&web, &app] {
            let r = refused(meter.admit(&pg, p).await);
            assert!(
                r.message
                    .starts_with("This month's 10 predictions are used up. They reset on 1 "),
                "{r:?}"
            );
        }
        // Another server knows of them once they are written.
        meter.flush(&pg).await.unwrap();
        refused(Meter::new().admit(&pg, &web).await);
        let now = month(Utc::now());
        assert_eq!(
            usage::store::user_usage(&pg, &now, &ann.id).await.unwrap(),
            10
        );
        let rows = usage::store::list(&pg, &now, usage::store::Whose::Team(&t.id))
            .await
            .unwrap();
        let by: Vec<(&str, i64)> = rows
            .iter()
            .map(|r| (r.usage.key_name.as_str(), r.usage.predictions))
            .collect();
        assert_eq!(by, [("", 7), ("shop", 3)]);
        limit(&pg, &meter, "{}").await;

        // Counts of someone deleted since don't hold up the others'.
        let gone = user(&db, &t.id, &format!("gone-{}@example.com", id()), 2, "");
        meter.admit(&pg, &principal(&gone, None)).await.unwrap();
        meter.admit(&pg, &web).await.unwrap();
        tables::User::query()
            .filter(tables::User::ID.eq(gone.id.clone()))
            .delete(&db)
            .unwrap();
        meter.flush(&pg).await.unwrap();
        assert_eq!(
            usage::store::user_usage(&pg, &now, &ann.id).await.unwrap(),
            11
        );
    });
}

#[test]
fn a_monthly_limit_counts_what_came_before_it() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let t = team(&db, "Usage");
        let ann = user(&db, &t.id, &format!("mid-{}@example.com", id()), 2, "");
        let web = principal(&ann, None);
        let app = principal(&ann, Some(("key-2", "shop")));
        limit(&pg, &Meter::new(), "{}").await;
        // Three before the server started again, two since, the last of them
        // not written yet. Nobody had a limit then.
        let before = Meter::new();
        for p in [&web, &web, &app] {
            before.admit(&pg, p).await.unwrap();
        }
        before.flush(&pg).await.unwrap();
        let meter = Meter::new();
        meter.admit(&pg, &web).await.unwrap();
        meter.flush(&pg).await.unwrap();
        meter.admit(&pg, &web).await.unwrap();

        limit(&pg, &meter, r#"{"per_month":6}"#).await;
        meter.admit(&pg, &web).await.unwrap();
        refused(meter.admit(&pg, &app).await);
        // Once they are written they count as before, and no more than once.
        meter.flush(&pg).await.unwrap();
        assert_eq!(written(&pg, &ann).await, 6);
        refused(meter.admit(&pg, &web).await);
        limit(&pg, &meter, r#"{"per_month":8}"#).await;
        meter.admit(&pg, &app).await.unwrap();
        meter.admit(&pg, &web).await.unwrap();
        refused(meter.admit(&pg, &web).await);
        limit(&pg, &meter, "{}").await;
    });
}

#[test]
fn predictions_being_written_count_once() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let t = team(&db, "Usage");
        let ann = user(&db, &t.id, &format!("once-{}@example.com", id()), 2, "");
        let web = principal(&ann, None);
        let meter = Meter::new();
        limit(&pg, &meter, "{}").await;
        for _ in 0..3 {
            meter.admit(&pg, &web).await.unwrap();
        }
        limit(&pg, &meter, r#"{"per_month":4}"#).await;
        let row = tables::User::query().filter(tables::User::ID.eq(ann.id.clone()));
        let held = hold(&db, row);
        let mut flush = pin!(meter.flush(&pg));
        assert!(waits(flush.as_mut()).await);
        // The three are on their way: they wait here no longer, and can't be
        // read there yet. So the fourth waits for them before it is counted.
        let mut fourth = pin!(meter.admit(&pg, &web));
        assert!(waits(fourth.as_mut()).await);
        drop(held);
        flush.await.unwrap();
        fourth.await.unwrap();
        refused(meter.admit(&pg, &web).await);
        assert_eq!(written(&pg, &ann).await, 3);
        meter.flush(&pg).await.unwrap();
        assert_eq!(written(&pg, &ann).await, 4);
        limit(&pg, &meter, "{}").await;
    });
}

#[test]
fn counts_are_written_though_whoever_asked_leaves() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let t = team(&db, "Usage");
        let ann = user(&db, &t.id, &format!("left-{}@example.com", id()), 2, "");
        limit(&pg, &Meter::new(), "{}").await;
        let meter = Meter::new();
        meter.admit(&pg, &principal(&ann, None)).await.unwrap();
        let row = tables::User::query().filter(tables::User::ID.eq(ann.id.clone()));
        let held = hold(&db, row);
        {
            let mut flush = pin!(meter.flush(&pg));
            assert!(waits(flush.as_mut()).await);
        }
        drop(held);
        // Nobody flushes again: that one goes on by itself.
        until(async || written(&pg, &ann).await > 0).await;
        meter.flush(&pg).await.unwrap();
        assert_eq!(written(&pg, &ann).await, 1);
    });
}

#[test]
fn new_limits_hold_though_whoever_set_them_leaves() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let meter = Meter::new();
        limit(&pg, &meter, "{}").await;
        assert_eq!(meter.limits(&pg).await.unwrap(), Limits::default());
        let new = Limits {
            per_minute: 7,
            ..Limits::default()
        };
        type S = tables::Setting;
        let row = S::query().filter(S::KEY.eq(usage::KEY_LIMITS.to_owned()));
        let held = hold(&db, row);
        {
            let mut set = pin!(meter.set_limits(&pg, new));
            assert!(waits(set.as_mut()).await);
        }
        drop(held);
        until(async || meter.limits(&pg).await.unwrap() == new).await;
        limit(&pg, &meter, "{}").await;
    });
}

#[test]
fn many_threads_count_into_one_meter() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let t = team(&db, "Usage");
        let ann = user(&db, &t.id, &format!("many-{}@example.com", id()), 2, "");
        limit(&pg, &Meter::new(), "{}").await;
        let meter = Meter::new();
        std::thread::scope(|s| {
            for _ in 0..4 {
                let (meter, ann) = (meter.clone(), &ann);
                s.spawn(move || {
                    kinetio::Runtime::new().unwrap().block_on(async move {
                        let pg = AsyncPgDb::connect(&url_of_test()).await.unwrap();
                        let p = principal(ann, None);
                        for i in 0..200 {
                            meter.admit(&pg, &p).await.unwrap();
                            if i % 50 == 0 {
                                meter.flush(&pg).await.unwrap();
                            }
                        }
                    });
                });
            }
        });
        meter.flush(&pg).await.unwrap();
        let n = usage::store::user_usage(&pg, &month(Utc::now()), &ann.id)
            .await
            .unwrap();
        assert_eq!(n, 800);
    });
}

#[test]
fn counts_are_written_when_it_stops() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let t = team(&db, "Usage");
        let ann = user(&db, &t.id, &format!("stop-{}@example.com", id()), 2, "");
        limit(&pg, &Meter::new(), "{}").await;
        let (meter, kept) = (Meter::new(), Answers::new());
        let stop = Stop::new();
        let going = kinetio::spawn(usage::run(
            cores.clone(),
            meter.clone(),
            Told::new(),
            stop.clone(),
            async move |pg: &AsyncPgDb| kept.flush(pg).await,
        ));
        meter.admit(&pg, &principal(&ann, None)).await.unwrap();
        stop.stop();
        kinetio::time::timeout(Duration::from_secs(5), going)
            .await
            .unwrap()
            .unwrap();
        let n = usage::store::user_usage(&pg, &month(Utc::now()), &ann.id)
            .await
            .unwrap();
        assert_eq!(n, 1);
    });
}

#[test]
fn training_runs_at_once_have_a_limit() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let t = team(&db, "Usage");
        let ann = user(&db, &t.id, &format!("t_{}@example.com", id()), 2, "");
        let p = principal(&ann, None);
        let meter = Meter::new();
        limit(&pg, &meter, r#"{"training_at_once":2}"#).await;
        let mut ds = dataset(&t.id, "d", 1, "2026-02-01T00:00:00Z");
        ds.insert(&db).unwrap();
        for (by, status) in [
            (ann.email.clone(), 1),
            (ann.email.clone(), 3),
            (ann.email.replace("t_", "tx"), 1),
        ] {
            let mut j = run_on(&t.id, &ds.id, status);
            j.created_by = by;
            j.insert(&db).unwrap();
        }
        meter.check_training(&pg, &p).await.unwrap();
        let mut j = run_on(&t.id, &ds.id, 2);
        j.created_by = format!("shop ({})", ann.email);
        j.insert(&db).unwrap();
        let e = meter.check_training(&pg, &p).await.unwrap_err();
        assert_eq!(e.message, "You already have 2 training run(s) waiting or learning, the most allowed at once. Wait for one to finish or stop one.");
        limit(&pg, &meter, "{}").await;
        meter.check_training(&pg, &p).await.unwrap();
    });
}

#[test]
fn limits_and_usage_answer() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one = serial();
    let db = PgDb::connect(&url).unwrap();
    let t = team(&db, "Usage");
    let owner = user(&db, &t.id, &format!("own-{}@example.com", id()), 4, "");
    let editor = user(&db, &t.id, &format!("ed-{}@example.com", id()), 2, "");
    let (_, own) = session(&db, &owner);
    let (_, ed) = session(&db, &editor);
    let rust = server(url);
    let call = |method: &str, body: &str, cookie: &str| {
        call(
            rust.addr,
            method,
            body,
            &[("cookie", cookie), ("user-agent", CHROME)],
        )
    };
    let update = "SettingsService/UpdateLimits";
    let (status, body) = call(update, r#"{"limits":{"predictionsPerMinute":-1}}"#, &own);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        field(&body, "message"),
        "Predictions a minute: 0 for no limit, or up to 1,000,000."
    );
    let limits = r#"{"limits":{"predictionsPerMinute":60,"predictionsPerMonth":"500","trainingRunsPerPerson":2}}"#;
    let (status, body) = call(update, limits, &ed);
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = call(update, limits, &own);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(json(&body), json(limits));
    assert_eq!(
        audits(&db, &t.id).last().unwrap(),
        &(
            "settings.limits".into(),
            String::new(),
            "60 a minute, 500 a month, 2 training runs at once".into()
        )
    );

    // An editor sees their own counts, still in memory a moment ago.
    kinetio::Runtime::new().unwrap().block_on(async {
        let pg = AsyncPgDb::connect(&url_of_test()).await.unwrap();
        METER.admit(&pg, &principal(&editor, None)).await.unwrap();
    });
    let usage = "SettingsService/GetUsage";
    let (status, body) = call(usage, "{}", &ed);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v = json(&body);
    assert_eq!((&v["total"], &v["limit"]), (&"1".into(), &"500".into()));
    assert_eq!(v["month"], month(Utc::now()));
    assert_eq!(v["rows"][0]["email"], editor.email);
    assert_eq!(v["rows"].as_array().unwrap().len(), 1);
    let (_, body) = call(usage, "{}", &own);
    assert!(body.contains(&editor.email));
    let (status, body) = call(usage, r#"{"month":"October"}"#, &own);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(field(&body, "message"), "Month looks like 2026-10.");
    let (status, body) = call(update, r#"{"limits":{}}"#, &own);
    assert_eq!(status, StatusCode::OK, "{body}");

    // A test alert says why it couldn't be sent.
    let test = "SettingsService/SendTestAlert";
    let (status, body) = call(test, r#"{"channel":"pigeon"}"#, &own);
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(field(&body, "message"), "Pick email or telegram.");
    let (status, body) = call(test, r#"{"channel":"telegram"}"#, &own);
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        field(&body, "message"),
        "Couldn't send it: telegram alerts need a bot token and a chat id"
    );
}

fn answer(m: &tables::MlModel, label: &str, age: &str) -> Answer {
    Answer {
        model_id: m.id.clone(),
        version_id: m.version_id.clone(),
        time: Utc::now(),
        label: label.into(),
        confidence: 0.6,
        fields: BTreeMap::from([("age".to_owned(), age.to_owned())]),
        ..Answer::default()
    }
}

/// A team with a table model, and its examples on disk.
fn taught(db: &PgDb, name: &str) -> (tables::Team, tables::MlModel) {
    let t = team(db, name);
    let mut ds = dataset(&t.id, name, 1, "2026-02-01T00:00:00Z");
    ds.insert(db).unwrap();
    let mut rows = String::from("age,churned\n");
    for i in 0..200 {
        rows.push_str(&format!("{},{}\n", 20 + i % 40, ["no", "yes"][i % 2]));
    }
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{}.csv", ds.id)), rows).unwrap();
    let mut j = run_on(&t.id, &ds.id, 3);
    let mut m = model(&t.id, name, &j.id, &id());
    j.model_id = m.id.clone();
    j.insert(db).unwrap();
    m.insert(db).unwrap();
    (t, m)
}

#[test]
fn answers_are_kept_judged_and_listed_for_review() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one = serial();
    let db = PgDb::connect(&url).unwrap();
    let (t, m) = taught(&db, "Feedback");
    let ann = user(&db, &t.id, &format!("fb-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &ann);
    let rust = server(url);
    let ask = |method: &str, body: &str| {
        call(
            rust.addr,
            method,
            body,
            &[("cookie", cookie.as_str()), ("user-agent", CHROME)],
        )
    };
    let first = ANSWERS.keep(answer(&m, "yes", "30")).unwrap();
    let mut copy = answer(&m, "no", "30");
    copy.shadow_of = first.clone();
    let shadow = ANSWERS.keep(copy).unwrap();
    ANSWERS.keep(answer(&m, "no", "41")).unwrap();
    // An answer of a model that is gone doesn't hold up the others.
    let mut lost = m.clone();
    lost.id = id();
    ANSWERS.keep(answer(&lost, "no", "41")).unwrap();

    let send = |id: &str, rest: &str| {
        ask(
            "PredictService/SendFeedback",
            &format!(r#"{{"predictionId":"{id}"{rest}}}"#),
        )
    };
    // Feedback right after the prediction, before it was written.
    let (status, body) = send(&first, "");
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        field(&body, "message"),
        "Send the right answer as label, one of: no, yes."
    );
    let (_, body) = send(&first, r#","label":"maybe""#);
    assert_eq!(
        json(&body)["message"],
        r#""maybe" isn't one of Feedback's answers: no, yes."#
    );
    let (status, body) = send(&first, r#","label":"yes""#);
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, r#"{"correct":true}"#)
    );
    for gone in [shadow.as_str(), "nope", &id()] {
        let (status, body) = send(gone, r#","label":"yes""#);
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }
    let days = || {
        tables::AnswerDay::query()
            .filter(tables::AnswerDay::MODEL_ID.eq(m.id.clone()))
            .first(&db)
            .unwrap()
            .map(|d| (d.answers, d.feedback, d.correct))
    };
    assert_eq!(days(), Some((2, 1, 1)));
    let judged = tables::Answer::find(&db, shadow).unwrap().unwrap();
    assert_eq!(
        (judged.truth_label.as_str(), judged.correct),
        ("yes", false)
    );
    // Sent again, it takes the first one's place.
    let (_, body) = send(&first, r#","label":"no""#);
    assert_eq!(body, "{}");
    assert_eq!(days(), Some((2, 1, 0)));

    let reviews = format!(r#"{{"modelId":"{}"}}"#, m.id);
    let (_, body) = ask("ModelService/ListReviews", &reviews);
    assert_eq!(json(&body), json(r#"{"checked":"1"}"#));
    let below = format!(r#"{{"modelId":"{}","percent":70}}"#, m.id);
    let (status, body) = ask("ModelService/SetReviewBelow", &below);
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, body) = ask("ModelService/ListReviews", &reviews);
    let v = json(&body);
    assert_eq!((&v["waiting"], &v["checked"]), (&"1".into(), &"1".into()));
    assert_eq!(v["answers"][0]["fields"], json(r#"{"age":"41"}"#));
}

/// The review page says how many checked answers the model can learn from.
/// There are thousands, each with its question, and the database counts them.
#[test]
fn checked_answers_are_counted_without_reading_them() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = Passing::new(&db, "Counted");
    let mut m = model(&team.id, "Counted", "", "");
    m.insert(&db).unwrap();
    // Two answers a minute, some of them kept without their question.
    let row = |n: i64| {
        let time = at("2026-03-01T00:00:00Z") + Days::minutes(n / 2);
        let question = match n % 5 {
            3 => serde_json::json!({}),
            _ => serde_json::json!({"age": "30"}),
        };
        tables::Answer {
            id: id(),
            create_time: time,
            model_id: m.id.clone(),
            version_id: String::new(),
            label: "yes".into(),
            value: 0.0,
            confidence: 0.9,
            fields: question,
            feedback_time: Some(time),
            truth_label: "yes".into(),
            truth_value: 0.0,
            correct: true,
            shadow_of: String::new(),
            agrees: false,
            looks: None,
        }
    };
    let mut all: Vec<_> = (0..230).map(row).collect();
    // One no one has checked, and what a version on trial said.
    let unchecked = tables::Answer {
        feedback_time: None,
        ..row(5)
    };
    let tried = tables::Answer {
        shadow_of: all[6].id.clone(),
        ..row(6)
    };
    all.extend([unchecked, tried]);
    tables::Answer::insert_many(&mut all, &db).unwrap();
    let on = kinetio::Runtime::new().unwrap();
    on.block_on(async {
        let pg = AsyncPgDb::connect(&url).await.unwrap();
        for limit in (0..=13).chain([99, 100, 101, 229, 230, 5_000]) {
            let read = answers::checked(&pg, &m.id, limit).await.unwrap();
            let counted = answers::count_checked(&pg, &m.id, limit).await;
            assert_eq!(counted.unwrap(), read.len() as i64, "of {limit}");
        }
        tables::Answer::query()
            .filter(tables::Answer::ID.eq(all[4].id.clone()))
            .update(&db, vec![tables::Answer::FIELDS.set(unreadable())])
            .unwrap();
        let read = answers::checked(&pg, &m.id, 5_000).await;
        assert!(read.is_err(), "it can be read");
    });
    let ann = user(&db, &team.id, &format!("co-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &ann);
    let rust = server(url);
    let who = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let of = format!(r#"{{"modelId":"{}"}}"#, m.id);
    let (status, body) = call(rust.addr, "ModelService/ListReviews", &of, &who);
    let told = (status, body.as_str());
    assert_eq!(told, (StatusCode::OK, r#"{"checked":"184"}"#));
}

#[test]
fn a_flush_that_fails_or_stops_keeps_the_answers() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let (_, m) = taught(&db, "Kept");
        let q = Answers::new();
        let a = q.keep(answer(&m, "yes", "30")).unwrap();
        let nowhere = AsyncPgDb::connect("postgres://nobody:x@127.0.0.1:1/none").await;
        if let Ok(nowhere) = nowhere {
            q.flush(&nowhere).await.unwrap_err();
        }
        assert!(q.waits(&a));
        // Dropped part way: nothing is lost, nothing counted twice.
        for micros in [0, 200, 1000, 4000] {
            let _ = kinetio::time::timeout(Duration::from_micros(micros), q.flush(&pg)).await;
        }
        q.flush(&pg).await.unwrap();
        assert!(!q.waits(&a));
        assert!(answers::get(&pg, &a).await.unwrap().is_some());
        let days = answers::days(&pg, Utc::now()).await.unwrap();
        let day = days.iter().find(|d| d.model_id == m.id).unwrap();
        assert_eq!(day.answers, 1);
    });
}

/// One statement for each number of answers would be kept for the next time
/// by the program and the database, and take hundreds of megabytes.
#[test]
fn any_number_of_answers_is_stored_with_the_same_few_statements() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let (_, m) = taught(&db, "Flushed");
        let statements = stormbreaker::cache::compiled_shapes_of::<tables::Answer>;
        let before = statements();
        for n in 1..=40 {
            let named = |_| Answer {
                id: id(),
                ..answer(&m, "yes", "40")
            };
            let some: Vec<Answer> = (0..n).map(named).collect();
            answers::add(&pg, &some).await.unwrap();
            // Those of a flush tried again are there already.
            answers::add(&pg, &some).await.unwrap();
        }
        let days = answers::days(&pg, Utc::now()).await.unwrap();
        let day = days.iter().find(|d| d.model_id == m.id).unwrap();
        assert_eq!(day.answers, 820);
        // 1, 4 and 16 written at once, and looked for by 1, 4, 16 and 64.
        let new = statements() - before;
        assert!(new <= 7, "{new} statements");
    });
}

/// The query for a model's own row, which a flush of its answers locks.
fn row_of(m: &tables::MlModel) -> Select<tables::MlModel> {
    tables::MlModel::query().filter(tables::MlModel::ID.eq(m.id.clone()))
}

#[test]
fn an_answer_the_database_wont_take_holds_up_no_others() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let (_, m) = taught(&db, "Refused");
        let q = Answers::new();
        // Two of nine have a NUL where none is expected, which PostgreSQL's
        // text can't hold.
        let bad = |i: usize| i % 4 == 1;
        let ids: Vec<String> = (0..9)
            .map(|i| {
                let mut a = answer(&m, "yes", "30");
                if bad(i) {
                    a.version_id.push('\0');
                }
                q.keep(a).unwrap()
            })
            .collect();
        q.flush(&pg).await.unwrap();
        for (i, id) in ids.iter().enumerate() {
            let stored = answers::get(&pg, id).await.unwrap().is_some();
            assert_eq!(stored, !bad(i), "answer {i}");
            assert!(!q.waits(id), "answer {i}");
        }
        let days = answers::days(&pg, Utc::now()).await.unwrap();
        let day = days.iter().find(|d| d.model_id == m.id).unwrap();
        assert_eq!(day.answers, 7);
    });
}

#[test]
fn only_what_an_answer_holds_has_it_let_go() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let (_, m) = taught(&db, "Unfit");
        // Given to the table as they are, past what makes answers fit it.
        let nul = "\0".to_owned();
        let (mut long, mut version, mut cell) = (
            answer(&m, &"x".repeat(201), "30"),
            answer(&m, "yes", "30"),
            answer(&m, "yes", &nul),
        );
        version.version_id = nul;
        for a in [&mut long, &mut version, &mut cell] {
            a.id = id();
            let e = answers::add(&pg, std::slice::from_ref(a)).await;
            let e = e.unwrap_err();
            assert!(answers::refused(&e), "{e}");
        }
        // One that can't be reached refuses nothing: answers wait for it.
        let nowhere = AsyncPgDb::connect("postgres://nobody:x@127.0.0.1:1/none").await;
        let e = nowhere.err().unwrap();
        assert!(!answers::refused(&e), "{e}");
    });
}

#[test]
fn an_answer_being_written_is_waited_for() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let (_, m) = taught(&db, "Writing");
        let q = Answers::new();
        let a = q.keep(answer(&m, "yes", "30")).unwrap();
        let held = hold(&db, row_of(&m));
        let mut first = pin!(q.flush(&pg));
        assert!(waits(first.as_mut()).await);
        // It is on its way and not stored, so it still counts as waiting,
        // and another flush returns only once it is there.
        assert!(q.waits(&a));
        let mut second = pin!(q.flush(&pg));
        assert!(waits(second.as_mut()).await);
        drop(held);
        first.await.unwrap();
        second.await.unwrap();
        assert!(!q.waits(&a));
        assert!(answers::get(&pg, &a).await.unwrap().is_some());
    });
}

#[test]
fn answers_are_stored_though_whoever_asked_leaves() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let (_, m) = taught(&db, "Left");
        let q = Answers::new();
        let a = q.keep(answer(&m, "yes", "30")).unwrap();
        let held = hold(&db, row_of(&m));
        {
            let mut flush = pin!(q.flush(&pg));
            assert!(waits(flush.as_mut()).await);
        }
        drop(held);
        // Nobody flushes again: that one goes on by itself.
        until(async || answers::get(&pg, &a).await.unwrap().is_some()).await;
    });
}

#[test]
fn feedback_on_an_answer_being_written_is_taken() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one = serial();
    let db = PgDb::connect(&url).unwrap();
    let (t, m) = taught(&db, "Hurried");
    let ann = user(&db, &t.id, &format!("hu-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &ann);
    let rust = server(url.clone());
    let a = ANSWERS.keep(answer(&m, "yes", "30")).unwrap();
    let held = hold(&db, row_of(&m));
    let (begun, begins) = mpsc::channel();
    let (say, said) = mpsc::channel();
    std::thread::scope(|s| {
        // The flush every five seconds, on another core.
        s.spawn(|| {
            kinetio::Runtime::new().unwrap().block_on(async {
                let pg = AsyncPgDb::connect(&url).await.unwrap();
                let mut flush = pin!(ANSWERS.flush(&pg));
                assert!(waits(flush.as_mut()).await);
                begun.send(()).unwrap();
                flush.await.unwrap();
            });
        });
        begins.recv_timeout(Duration::from_secs(10)).unwrap();
        s.spawn(|| {
            let body = format!(r#"{{"predictionId":"{a}","label":"yes"}}"#);
            let who = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
            let got = call(rust.addr, "PredictService/SendFeedback", &body, &who);
            say.send(got).unwrap();
        });
        let early = said.recv_timeout(Duration::from_millis(200));
        assert!(early.is_err(), "before it was stored: {early:?}");
        drop(held);
        let (status, body) = said.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            (status, body.as_str()),
            (StatusCode::OK, r#"{"correct":true}"#)
        );
    });
}

#[test]
fn long_answers_and_odd_characters_are_kept_and_judged() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one = serial();
    let db = PgDb::connect(&url).unwrap();
    let (t, mut m) = taught(&db, "Replies");
    // A ready-made reply of 270 characters is one of its answers.
    let reply = "Thank you for your letter. ".repeat(10);
    m.labels = vec!["no".into(), reply.clone()];
    m.review_below = 70;
    m.update(&db).unwrap();
    let ann = user(&db, &t.id, &format!("re-{}@example.com", id()), 3, "");
    let (_, cookie) = session(&db, &ann);
    let rust = server(url);
    let ask = |method: &str, body: serde_json::Value| {
        let who = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
        let (status, body) = call(rust.addr, method, &body.to_string(), &who);
        assert_eq!(status, StatusCode::OK, "{body}");
        json(&body)
    };
    let first = ANSWERS.keep(answer(&m, &reply, "3\x000")).unwrap();
    let second = ANSWERS.keep(answer(&m, &reply, "30")).unwrap();
    let reviews = ask(
        "ModelService/ListReviews",
        serde_json::json!({"modelId": m.id}),
    );
    assert_eq!(reviews["waiting"], "2");
    let kept: String = reply.chars().take(200).collect();
    for a in reviews["answers"].as_array().unwrap() {
        assert_eq!(a["label"], kept);
        assert_eq!(a["fields"], json(r#"{"age":"30"}"#));
    }
    // The right answer in full, as an app knows it, and as the review page
    // was given it.
    for (id, label) in [(first, reply), (second, kept)] {
        let right = serde_json::json!({"predictionId": id, "label": label});
        let got = ask("PredictService/SendFeedback", right);
        assert_eq!(got, json(r#"{"correct":true}"#));
    }
}

/// Remembers why it was asked, and answers as told.
#[derive(Default)]
struct Teacher {
    asked: RefCell<Vec<String>>,
    refuse: Option<Error>,
}

impl Relearn for Teacher {
    fn relearn<'a>(
        &'a self,
        m: &'a tables::MlModel,
        why: &'a str,
    ) -> Local<'a, Result<Relearning, Error>> {
        self.asked.borrow_mut().push(format!("{}: {why}", m.name));
        Box::pin(async {
            match &self.refuse {
                Some(e) => Err(Error::new(Code::INVALID, e.message.clone())),
                None => Ok(Relearning {
                    job: "run-1".into(),
                    from: LearnsFrom::Checked(12),
                }),
            }
        })
    }
}

/// The events queued for a team's one webhook, oldest first.
fn events(db: &PgDb, hook: &str) -> Vec<serde_json::Value> {
    let mut rows = tables::Delivery::query()
        .filter(tables::Delivery::WEBHOOK_ID.eq(hook.to_owned()))
        .all(db)
        .unwrap();
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    rows.iter().map(|d| json(&d.payload)).collect()
}

fn webhook(db: &PgDb, team: &str) -> tables::Webhook {
    let mut w = tables::Webhook {
        id: id(),
        name: "w".into(),
        url: "https://example.com/hook".into(),
        secret: "s".into(),
        events: vec![],
        enabled: true,
        create_time: Utc::now(),
        team_id: Some(team.into()),
    };
    w.insert(db).unwrap();
    w
}

#[test]
fn a_model_that_gets_worse_is_told_once_a_day_and_taught_again() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        // Only this model's days, whatever a run before this one left.
        for d in tables::AnswerDay::query().all(&db).unwrap() {
            tables::AnswerDay::query()
                .filter(tables::AnswerDay::MODEL_ID.eq(d.model_id))
                .delete(&db)
                .unwrap();
        }
        let (t, mut m) = taught(&db, "Worse");
        m.retrain_on_alert = true;
        m.update(&db).unwrap();
        let hook = webhook(&db, &t.id);
        let mut day = tables::AnswerDay {
            model_id: m.id.clone(),
            day: mimir_server::models::store::day(Utc::now()),
            answers: 80,
            feedback: 40,
            correct: 20,
        };
        day.insert(&db).unwrap();
        // The alert goes to a stand-in for Telegram.
        let said: Arc<Mutex<Vec<String>>> = Arc::default();
        let heard = said.clone();
        let addr = stub::serve(move |r| {
            heard
                .lock()
                .unwrap()
                .push(String::from_utf8_lossy(&r.body).into_owned());
            stub::Say::ok(r#"{"ok":true}"#)
        });
        let secrets = Some(SecretBox::new(&KEY));
        let bot = Telegram {
            enabled: true,
            bot_token: "t".into(),
            chat_id: "c".into(),
        };
        kept::set(&pg, secrets.as_ref(), KEY_TELEGRAM, &bot.to_json())
            .await
            .unwrap();
        let notifier =
            Notifier::new(cores.clone(), secrets.clone()).telegram_at(&format!("http://{addr}"));
        let teacher = Rc::new(Teacher::default());
        let checks = Checks::new(
            cores.clone(),
            test_data().display().to_string(),
            Some(notifier),
            teacher.clone(),
            |_| None,
        );
        let now = Utc::now();
        checks.quality(now).await.unwrap();
        checks.quality(now).await.unwrap(); // once a day
        assert_eq!(
            *teacher.asked.borrow(),
            ["Worse: it got 50% right in the last week, against 90% when it was trained."]
        );
        let e = events(&db, &hook.id);
        assert_eq!(e.len(), 1);
        assert_eq!(e[0]["type"], "model.accuracy_dropped");
        assert_eq!(
            e[0]["data"],
            serde_json::json!({
                "accuracy": 0.9,
                "model": {"id": m.id, "name": "Worse", "architecture": "table-forest", "version_id": m.version_id},
                "retrain": {"job_id": "run-1", "note": "It is being taught again on its own, with 12 checked answers added to its examples. The new version goes live only if it does at least as well."},
                "week": {"answers": 80, "feedback": 40, "accuracy": 0.5},
            })
        );
        let ours: Vec<String> = said
            .lock()
            .unwrap()
            .iter()
            .filter(|b| b.contains("Worse"))
            .cloned()
            .collect();
        assert_eq!(ours.len(), 1);
        assert_eq!(
            json(&ours[0])["text"],
            "Accuracy dropped: Worse\n\nWorse got 50% of the last week's answers right, by the feedback apps sent on 40 of them. It got 90% right when it was trained.\n\nIt is being taught again on its own, with 12 checked answers added to its examples. The new version goes live only if it does at least as well."
        );
        // Tomorrow it is told again, and waits to be taught.
        checks.quality(now + Days::days(1)).await.unwrap();
        assert_eq!(teacher.asked.borrow().len(), 1);
        let e = events(&db, &hook.id);
        let note = e[1]["data"]["retrain"]["note"].as_str().unwrap();
        assert!(
            note.starts_with("It was taught again on its own on "),
            "{note}"
        );
        kept::set(&pg, secrets.as_ref(), KEY_TELEGRAM, "")
            .await
            .unwrap();
        tables::AnswerDay::query()
            .filter(tables::AnswerDay::MODEL_ID.eq(m.id.clone()))
            .delete(&db)
            .unwrap();
    });
}

#[test]
fn questions_unlike_the_examples_are_told_once_a_week() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let (t, mut m) = taught(&db, "Changed");
        m.retrain_on_alert = true;
        m.update(&db).unwrap();
        let hook = webhook(&db, &t.id);
        let q = Answers::new();
        for i in 0..120 {
            q.keep(answer(&m, "yes", &(100 + i % 9).to_string()));
        }
        q.flush(&pg).await.unwrap();
        let teacher = Rc::new(Teacher {
            refuse: Some(Error::new(Code::INVALID, "Its examples are gone.")),
            ..Teacher::default()
        });
        let checks = Checks::new(
            cores.clone(),
            test_data().display().to_string(),
            None,
            teacher.clone(),
            |_| None,
        );
        let now = Utc::now();
        checks.questions(now).await.unwrap();
        checks.questions(now + Days::hours(1)).await.unwrap();
        let e = events(&db, &hook.id);
        assert_eq!(e.len(), 1, "told once: {e:?}");
        assert_eq!(e[0]["type"], "model.data_changed");
        assert_eq!(e[0]["data"]["questions"], 120);
        assert_eq!(e[0]["data"]["columns"][0]["column"], "age");
        assert_eq!(
            e[0]["data"]["columns"][0]["summary"],
            "Mostly 24 to 55 in the examples it learned from; mostly 100 to 108 in recent questions."
        );
        assert_eq!(
            e[0]["data"]["retrain"]["note"],
            "It is set to be taught again on its own, but couldn't be: Its examples are gone."
        );
        assert_eq!(
            *teacher.asked.borrow(),
            ["Changed: the questions it gets look different from what it learned from, in age."]
        );
        let kept = tables::DataCheck::find(&db, m.id.clone()).unwrap().unwrap();
        assert_eq!((kept.questions, kept.alert_columns.len()), (120, 1));
        assert_eq!(kept.changes[0]["a_lot"], true);
    });
}

/// A photo of stripes, lighter or darker, as a PNG.
fn striped(light: u8) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let dot = |x, _| image::Rgb([light + 30 * u8::from(x / 12 % 2 == 0); 3]);
    image::RgbImage::from_fn(96, 96, dot)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// A team with a photo model, and its 80 examples on disk.
fn taught_photos(db: &PgDb, name: &str) -> (tables::Team, tables::MlModel) {
    let t = team(db, name);
    let mut ds = dataset(&t.id, name, 3, "2026-02-01T00:00:00Z");
    ds.insert(db).unwrap();
    let mut zip = mimir_server::templates::zip::Writer::new();
    for i in 0..80 {
        let b = striped(100 + i);
        zip.add(
            &format!("{}/{i}.png", ["no", "yes"][usize::from(i % 2)]),
            0,
            &b,
            &b,
        );
    }
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{}.zip", ds.id)), zip.finish()).unwrap();
    let mut j = run_on(&t.id, &ds.id, 3);
    let mut m = model(&t.id, name, &j.id, &id());
    m.architecture = "photo-cnn".into();
    m.features = Vec::new();
    m.columns = serde_json::json!([]);
    m.shown = mimir_arch::media::Shown::Upright.number();
    j.model_id = m.id.clone();
    j.insert(db).unwrap();
    m.insert(db).unwrap();
    (t, m)
}

/// An answer about a photo of these stripes.
fn seen(m: &tables::MlModel, light: u8, confidence: f64, time: DateTime<Utc>) -> Answer {
    let kind = mimir_arch::lookup(&m.architecture).unwrap();
    let photo = mimir_arch::media::photo_of(&striped(light), kind.photo_size()).unwrap();
    Answer {
        confidence,
        time,
        fields: BTreeMap::new(),
        looks: looks::kept(kind, &mimir_arch::media::floats(&photo)),
        ..answer(m, "yes", "")
    }
}

#[test]
fn photos_unlike_the_examples_and_unsure_answers_are_told() {
    with_db(|db, cores| async move {
        let pg = cores.get().await.unwrap();
        let checks = Checks::new(
            cores.clone(),
            test_data().display().to_string(),
            None,
            Rc::new(Teacher::default()),
            |_| None,
        );
        let now = Utc::now();
        let changes = |m: &tables::MlModel| {
            let kept = tables::DataCheck::find(&db, m.id.clone()).unwrap();
            let kept = kept.unwrap();
            (kept.questions, kept.changes.as_array().unwrap().clone())
        };

        // Photos like the examples say nothing; darker ones do.
        let (t, m) = taught_photos(&db, "Dark");
        let hook = webhook(&db, &t.id);
        let q = Answers::new();
        for i in 0..160 {
            q.keep(seen(&m, 100 + i % 80, 0.9, now - Days::days(8)));
        }
        q.flush(&pg).await.unwrap();
        checks.questions(now - Days::days(7)).await.unwrap();
        assert_eq!(changes(&m), (160, vec![]));
        for i in 0..120 {
            q.keep(seen(&m, 20 + i % 40, 0.9, now));
        }
        q.flush(&pg).await.unwrap();
        checks.questions(now).await.unwrap();
        checks.questions(now + Days::hours(1)).await.unwrap();
        let (asked, told) = changes(&m);
        assert_eq!(asked, 120);
        assert_eq!(told[0]["of"], "photo", "{told:?}");
        assert_eq!(told[0]["column"], "light");
        assert_eq!(told[0]["way"], "less");
        let e = events(&db, &hook.id);
        assert_eq!(e.len(), 1, "told once: {e:?}");
        assert_eq!(e[0]["type"], "model.data_changed");
        assert_eq!(
            e[0]["data"]["columns"][0]["summary"],
            "Darker than the examples: 21% on average, against 61%."
        );

        // Photos like the examples, but it is much less sure of them than it
        // was of the first ones.
        let (t, m) = taught_photos(&db, "Unsure");
        let hook = webhook(&db, &t.id);
        for i in 0..400_u32 {
            let sure = 0.9 + f64::from(i % 10) / 100.0;
            q.keep(seen(&m, 100 + (i % 80) as u8, sure, now - Days::days(8)));
        }
        q.flush(&pg).await.unwrap();
        checks.questions(now - Days::days(7)).await.unwrap();
        assert_eq!(changes(&m), (400, vec![]));
        for i in 0..120 {
            let sure = 0.5 + f64::from(i % 20) / 100.0;
            q.keep(seen(&m, 100 + i % 80, sure, now));
        }
        q.flush(&pg).await.unwrap();
        checks.questions(now).await.unwrap();
        let (_, told) = changes(&m);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(
            (&told[0]["of"], &told[0]["column"]),
            (&"answers".into(), &"sure".into())
        );
        let e = events(&db, &hook.id);
        assert_eq!(
            e[0]["data"]["columns"][0]["summary"],
            "It is less sure of its answers than it was at first: 60% on average, against 95%."
        );
    });
}
