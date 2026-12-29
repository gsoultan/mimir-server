// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching over the API of a server that teaches: runs queued, watched,
//! stopped, taken up again after a restart, and what they leave behind.
//! Needs MIMIR_TEST_DATABASE_URL; without it each test passes untried.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use base64::Engine as _;
use common::line::Line;
use common::*;
use mimir_server::templates::jpeg::{self, Rgba};
use mimir_server::templates::zip::Writer;
use mimir_server::training::models::StoredModels;
use mimir_server::training::side::Side;
use mimir_server::training::{rows, Teaching, LEAVE};
use mimir_training::jobs::{self, Job};
use mimir_training::Models as _;
use serde_json::{json, Value};

/// The longest a small run may take on a busy machine.
const LONG: Duration = Duration::from_secs(300);

/// A team with an owner, and a server that teaches for it out of a data
/// folder of its own.
struct School {
    db: PgDb,
    url: String,
    data: PathBuf,
    cookie: String,
    team: String,
    addr: SocketAddr,
    /// What runs, in the order it stops: the calls, then the queue.
    open: Option<(Running, Teaching)>,
}

impl School {
    /// None without a test database.
    fn new(name: &str) -> Option<School> {
        let url = url_of_test();
        if url.is_empty() {
            return None;
        }
        let db = PgDb::connect(&url).unwrap();
        let team = team(&db, name).id;
        let owner = user(&db, &team, &format!("teach-{}@example.com", id()), 4, "");
        let (_, cookie) = session(&db, &owner);
        let data = std::env::temp_dir().join(format!("mimir-rs-school-{}", id()));
        std::fs::create_dir_all(data.join("datasets")).unwrap();
        let mut school = School {
            db,
            url,
            data,
            cookie,
            team,
            addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            open: None,
        };
        school.start();
        Some(school)
    }

    fn start(&mut self) {
        let shared = alone(self.url.clone(), &self.data);
        let teaching = shared.teacher.start(&shared).unwrap();
        let calls = serve(shared);
        self.addr = calls.addr;
        self.open = Some((calls, teaching));
    }

    /// Stops the server as a signal would, and says whether the queue
    /// ended in time.
    fn stop(&mut self) -> bool {
        let (calls, teaching) = self.open.take().unwrap();
        drop(calls);
        teaching.finish(LEAVE)
    }

    fn call(&self, method: &str, req: &Value) -> Result<Value, Value> {
        let headers = [("cookie", self.cookie.as_str()), ("user-agent", CHROME)];
        let (status, body) = call(self.addr, method, &req.to_string(), &headers);
        match status == StatusCode::OK {
            true => Ok(json(&body)),
            false => Err(json(&body)),
        }
    }

    /// Uploads a table and gives the dataset's id.
    fn table(&self, name: &str, csv: &str, target: &str) -> String {
        let file = base64::engine::general_purpose::STANDARD.encode(csv);
        let made = self.call(
            "DatasetService/CreateDataset",
            &json!({"name": name, "kind": "DATASET_KIND_TABLE", "csv": file, "target": target}),
        );
        made.unwrap()["dataset"]["id"].as_str().unwrap().to_owned()
    }

    fn queue(&self, dataset: &str, arch: &str, settings: Value) -> Result<String, Value> {
        let made = self.call(
            "TrainingService/CreateJob",
            &json!({"name": format!("{arch} run"), "architecture": arch, "datasetId": dataset, "settings": settings}),
        )?;
        Ok(made["job"]["id"].as_str().unwrap().to_owned())
    }

    fn job(&self, id: &str) -> Value {
        let got = self.call("TrainingService/GetJob", &json!({ "id": id }));
        got.unwrap()["job"].take()
    }

    /// Waits until `ready` says so of a run, and gives it.
    fn wait(&self, id: &str, ready: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + LONG;
        loop {
            let j = self.job(id);
            if ready(&j) {
                return j;
            }
            assert!(Instant::now() < until, "still waiting: {j}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// What the audit log says of this, once it does: a run is over a
    /// moment before the log says so.
    fn told(&self, what: &str) -> String {
        let until = Instant::now() + LONG;
        loop {
            let said = audits(&self.db, &self.team);
            if let Some(a) = said.into_iter().find(|a| a.0 == what) {
                return a.2;
            }
            assert!(Instant::now() < until, "nothing said of {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn finished(&self, id: &str) -> Value {
        let j = self.wait(id, |j| {
            !["JOB_STATUS_QUEUED", "JOB_STATUS_RUNNING"].contains(&j["status"].as_str().unwrap())
        });
        assert_eq!(j["status"], "JOB_STATUS_SUCCEEDED", "{j}");
        j
    }
}

impl Drop for School {
    fn drop(&mut self) {
        drop(self.open.take());
        let _ = std::fs::remove_dir_all(&self.data);
    }
}

/// Asks a model, as the console does.
fn asked(school: &School, model: &str, what: Value) -> Value {
    let mut req = what;
    req["modelId"] = json!(model);
    school.call("PredictService/Predict", &req).unwrap()
}

/// Loans paid back by those who earn enough.
fn loans(rows: usize) -> String {
    let mut csv = String::from("income,age,city,paid\n");
    for i in 0..rows {
        let income = 1000 + (i * 7919) % 9000;
        let paid = if income > 5000 { "yes" } else { "no" };
        let city = ["Jakarta", "Bandung", "Medan"][i % 3];
        writeln!(csv, "{income},{},{city},{paid}", 20 + (i * 31) % 50).unwrap();
    }
    csv
}

#[test]
fn a_table_model_is_taught_and_kept() {
    let _one = serial();
    let Some(school) = School::new("Teach a table") else {
        return;
    };
    let loans = school.table("Loans", &loans(300), "paid");
    let run = school.queue(&loans, "table-boost", json!({})).unwrap();
    let j = school.finished(&run);
    let model = j["modelId"].as_str().unwrap();
    assert!(j["report"].is_object(), "{j}");

    let kept = tables::MlModel::find(&school.db, model.to_owned())
        .unwrap()
        .unwrap();
    assert_eq!(kept.team_id.as_deref(), Some(school.team.as_str()));
    assert_eq!(kept.job_id, run);
    assert!(kept.accuracy > 0.9, "{}", kept.accuracy);
    assert_eq!(kept.labels, ["no", "yes"]);
    let file = school.data.join("models").join(format!("{model}.mim"));
    assert_eq!(
        std::fs::metadata(file).unwrap().len(),
        kept.size_bytes as u64
    );

    assert_eq!(
        school.told("training.create"),
        "Boosted trees on Loans, 1 epochs"
    );
    assert!(school.told("training.succeeded").ends_with("% right"));

    // It is a table with enough rows to study, and one study at a time.
    let study = |school: &School| {
        let made = school.call("TrainingService/StartStudy", &json!({ "jobId": run }));
        made.unwrap()["study"]["id"].as_str().unwrap().to_owned()
    };
    let first = study(&school);
    let studied = school.finished(&first);
    assert_eq!(studied["modelId"].as_str().unwrap_or(""), "");
    let got = school.call("TrainingService/GetStudy", &json!({ "jobId": run }));
    assert_eq!(got.unwrap()["study"]["id"], first);

    // Its pace is what another run is guessed from.
    let guess = school.call(
        "TrainingService/EstimateJob",
        &json!({"architecture": "table-boost", "datasetId": loans}),
    );
    let guess = guess.unwrap();
    assert_eq!(guess["estimates"][0]["where"], "here", "{guess}");
    assert_eq!(guess["estimates"][0]["runs"], 1, "{guess}");
    assert_eq!(guess["rows"], "300");
    assert!(guess["memory"]["need"].is_string(), "{guess}");
}

/// What homes of a size sell for.
fn homes(rows: usize) -> String {
    let mut csv = String::from("size,rooms,price\n");
    for i in 0..rows {
        let (size, rooms) = (30 + (i * 37) % 200, 1 + i % 5);
        writeln!(csv, "{size},{rooms},{}", size * 1000 + rooms * 500).unwrap();
    }
    csv
}

/// Reviews that say how they like it.
fn reviews(rows: usize) -> String {
    let mut csv = String::from("review,liked\n");
    let (good, bad) = (
        ["great", "lovely", "tasty", "perfect"],
        ["awful", "cold", "slow", "broken"],
    );
    for i in 0..rows {
        let (words, liked) = if i % 2 == 0 {
            (good, "yes")
        } else {
            (bad, "no")
        };
        let what = ["soup", "phone", "room"][i % 3];
        let (a, b) = (words[i / 2 % 4], words[i / 5 % 4]);
        writeln!(csv, "the {what} was {a} and {b},{liked}").unwrap();
    }
    csv
}

/// A photo of one colour, a little different each time.
fn photo(of: [u8; 3], i: usize) -> Vec<u8> {
    let mut m = Rgba::new(32, 32);
    for x in 0..32 {
        for y in 0..32 {
            let shade = |c: u8| c.saturating_sub(((x * 3 + y * 5 + i * 11) % 40) as u8);
            m.set(x, y, [shade(of[0]), shade(of[1]), shade(of[2]), 255]);
        }
    }
    jpeg::encode(&m, 90)
}

const RED: [u8; 3] = [230, 40, 40];
const BLUE: [u8; 3] = [40, 40, 230];

#[test]
fn a_new_model_is_scored_on_its_benchmarks_and_asked() {
    let _one = serial();
    let Some(school) = School::new("Score a model") else {
        return;
    };
    let loans = school.table("Loans", &loans(400), "paid");
    let made = school.call(
        "BenchmarkService/CreateBenchmark",
        &json!({"name": "Fair test", "datasetId": loans}),
    );
    let bench = made.unwrap()["benchmark"]["id"].take();
    let run = school.queue(&loans, "table-boost", json!({})).unwrap();
    let model = school.finished(&run)["modelId"].take();
    let scored = || {
        let until = Instant::now() + LONG;
        loop {
            let got = school.call("BenchmarkService/GetBenchmark", &json!({ "id": bench }));
            let got = got.unwrap();
            let score = &got["scores"][0];
            match score["status"].as_str() {
                Some("JOB_STATUS_SUCCEEDED") => return score.clone(),
                Some("JOB_STATUS_FAILED") => panic!("{score}"),
                _ => assert!(Instant::now() < until, "not scored: {got}"),
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let by_itself = scored();
    assert_eq!(by_itself["modelId"], model);
    assert!(by_itself["headline"].as_f64().unwrap() > 0.9, "{by_itself}");
    assert_eq!(by_itself["report"]["examples"], "80", "{by_itself}");

    let again = school.call(
        "BenchmarkService/ScoreModels",
        &json!({"benchmarkId": bench, "modelIds": [model, model]}),
    );
    let again = again.unwrap();
    assert_eq!(again["scores"].as_array().unwrap().len(), 1, "{again}");
    assert_eq!(again["scores"][0]["status"], "JOB_STATUS_QUEUED");
    assert_eq!(scored()["headline"], by_itself["headline"]);

    let model = model.as_str().unwrap();
    for (income, paid) in [("9500", "yes"), ("1200", "no")] {
        let said = asked(
            &school,
            model,
            json!({"fields": {"income": income, "age": "30", "city": "Medan"}}),
        );
        assert_eq!(said["guesses"][0]["label"], paid, "{said}");
    }
}

#[test]
fn numbers_words_and_photos_are_taught_and_asked() {
    let _one = serial();
    let Some(school) = School::new("Teach the rest") else {
        return;
    };
    let homes = school.table("Homes", &homes(400), "price");
    let run = school.queue(&homes, "number-boost", json!({})).unwrap();
    let model = school.finished(&run)["modelId"].take();
    let home = json!({"fields": {"size": "100", "rooms": "3"}});
    let said = asked(&school, model.as_str().unwrap(), home);
    assert_eq!(said["number"], true, "{said}");
    let price = said["value"].as_f64().unwrap();
    assert!((85_000.0..118_000.0).contains(&price), "{said}");

    let reviews = school.table("Reviews", &reviews(200), "liked");
    let run = school.queue(&reviews, "text-mlp", json!({})).unwrap();
    let model = school.finished(&run)["modelId"].take();
    for (words, liked) in [
        ("the soup was tasty and great", "yes"),
        ("the room was cold and awful", "no"),
    ] {
        let review = json!({"fields": {"review": words}});
        let said = asked(&school, model.as_str().unwrap(), review);
        assert_eq!(said["guesses"][0]["label"], liked, "{said}");
    }

    let mut zip = Writer::new();
    for (name, of) in [("red", RED), ("blue", BLUE)] {
        for i in 0..24 {
            let b = photo(of, i);
            zip.add(&format!("{name}/{i}.jpg"), 0, &b, &b);
        }
    }
    let zip = base64::engine::general_purpose::STANDARD.encode(zip.finish());
    let made = school.call(
        "DatasetService/CreateDataset",
        &json!({"name": "Colours", "kind": "DATASET_KIND_PHOTOS", "archive": zip}),
    );
    let colours = made.unwrap()["dataset"]["id"].take();
    let few = json!({"epochs": 2, "batchSize": 8});
    let run = school
        .queue(colours.as_str().unwrap(), "photo-cnn", few)
        .unwrap();
    let j = school.finished(&run);
    let model = j["modelId"].as_str().unwrap();
    for (name, of) in [("red", RED), ("blue", BLUE)] {
        let photo = base64::engine::general_purpose::STANDARD.encode(photo(of, 99));
        let said = asked(&school, model, json!({ "photo": photo }));
        assert_eq!(said["guesses"][0]["label"], name, "{said}");
    }
}

#[test]
fn rows_are_made_up_like_a_tables_own() {
    let _one = serial();
    let Some(school) = School::new("Make rows") else {
        return;
    };
    let loans = school.table("Loans", &loans(200), "paid");
    let make = |rows: &str| {
        let req = json!({"datasetId": loans, "rows": rows});
        school.call("DatasetService/MakeRows", &req)
    };
    assert_eq!(
        make("5").unwrap_err()["message"],
        "Make between 10 and 1000000 rows."
    );
    let made = make("90").unwrap();
    assert_eq!(made["dataset"]["name"], "Loans (made up)", "{made}");
    assert_eq!(made["dataset"]["madeFrom"], loans);
    assert_eq!(made["dataset"]["rows"], "90");
    assert_eq!(made["dataset"]["target"], "paid");
    assert_eq!(made["check"]["answerColumn"], "paid");
    assert_eq!(
        school.told("dataset.make_rows"),
        "90 rows made up like Loans"
    );
}

#[test]
fn a_run_is_refused_for_what_is_wrong_with_it() {
    let _one = serial();
    let Some(school) = School::new("Refuse a run") else {
        return;
    };
    let loans = school.table("Loans", &loans(40), "paid");
    let why = |arch: &str, settings: Value| {
        let e = school.queue(&loans, arch, settings).unwrap_err();
        e["message"].as_str().unwrap().to_owned()
    };
    assert_eq!(
        why("nothing", json!({})),
        "Unknown model type \"nothing\". Pick one from the list."
    );
    assert!(why("mnist-cnn", json!({}))
        .ends_with("can't learn from Loans. Pick a model type that fits these examples."));
    assert_eq!(
        why("table-mlp", json!({"epochs": 2000})),
        "Passes over the examples must be between 1 and 1000."
    );
    let schedule = school.call(
        "TrainingService/CreateJob",
        &json!({"name": "r", "architecture": "table-boost", "datasetId": loans, "repeatSeconds": "3600"}),
    );
    assert!(schedule.unwrap_err()["message"]
        .as_str()
        .unwrap()
        .starts_with("A file you upload only changes"));
    let gone = school.call("TrainingService/CancelJob", &json!({"id": id()}));
    assert_eq!(gone.unwrap_err()["code"], "not_found");
}

#[test]
fn a_long_run_is_watched_and_stopped() {
    let _one = serial();
    let Some(school) = School::new("Stop a run") else {
        return;
    };
    let loans = school.table("Loans", &loans(3000), "paid");
    let long = json!({"epochs": 1000, "batchSize": 4});
    let run = school.queue(&loans, "table-mlp", long).unwrap();
    let j = school.wait(&run, |j| !j["history"].as_array().is_none_or(Vec::is_empty));
    assert_eq!(j["status"], "JOB_STATUS_RUNNING", "{j}");
    assert!(j["history"][0]["valLoss"].is_number(), "{j}");

    let stop = |id: &str| school.call("TrainingService/CancelJob", &json!({ "id": id }));
    stop(&run).unwrap();
    let j = school.wait(&run, |j| j["status"] != "JOB_STATUS_RUNNING");
    assert_eq!(j["status"], "JOB_STATUS_CANCELLED", "{j}");
    assert_eq!(
        stop(&run).unwrap_err()["message"],
        "This run is already over."
    );

    // It is taken up again, and stopped again.
    let again = school
        .call("TrainingService/ResumeJob", &json!({ "id": run }))
        .unwrap();
    assert_eq!(again["job"]["status"], "JOB_STATUS_QUEUED");
    school.wait(&run, |j| j["status"] == "JOB_STATUS_RUNNING");
    stop(&run).unwrap();
    school.wait(&run, |j| j["status"] == "JOB_STATUS_CANCELLED");
}

#[test]
fn a_run_goes_on_after_the_server_stops() {
    let _one = serial();
    let Some(mut school) = School::new("Go on") else {
        return;
    };
    let loans = school.table("Loans", &loans(1000), "paid");
    let run = school
        .queue(&loans, "table-mlp", json!({"epochs": 12, "batchSize": 8}))
        .unwrap();
    let passes = |j: &Value| j["history"].as_array().map_or(0, Vec::len);
    school.wait(&run, |j| passes(j) >= 2);
    assert!(school.stop(), "the queue took too long to stop");
    let left = tables::TrainingJob::find(&school.db, run.clone())
        .unwrap()
        .unwrap();
    let before = left.history.as_array().unwrap().clone();
    assert!(left.end_time.is_none(), "{left:?}");
    assert!((2..12).contains(&before.len()), "{}", before.len());

    school.start();
    let j = school.finished(&run);
    let kept = tables::TrainingJob::find(&school.db, run).unwrap().unwrap();
    let after = kept.history.as_array().unwrap();
    assert!(passes(&j) >= before.len(), "{j}");
    let had = &after[..before.len() - 1];
    assert_eq!(had, &before[..before.len() - 1], "it went on, not over");
}

#[test]
fn a_run_that_ends_while_the_database_is_away_is_kept() {
    let _one = serial();
    let Some(mut school) = School::new("Away") else {
        return;
    };
    let line = Line::to(&school.url);
    school.stop();
    school.url = line.url();
    school.start();
    let loans = school.table("Loans", &loans(400), "paid");
    let run = school
        .queue(&loans, "table-mlp", json!({"epochs": 12, "batchSize": 8}))
        .unwrap();
    school.wait(&run, |j| !j["history"].as_array().is_none_or(Vec::is_empty));
    line.cut();
    // It learns on, ends, and waits to say so.
    std::thread::sleep(Duration::from_secs(3));
    let left = tables::TrainingJob::find(&school.db, run.clone()).unwrap();
    assert_eq!(left.unwrap().status, 2, "nobody could say that it ended");
    line.mend();
    let j = school.finished(&run);
    school.told("training.succeeded");
    let made = tables::MlModel::query()
        .filter(tables::MlModel::JOB_ID.eq(run.clone()))
        .all(&school.db)
        .unwrap();
    let ids: Vec<_> = made.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, [j["modelId"].as_str().unwrap()], "one model");
    assert!(school.data.join(format!("models/{}.mim", ids[0])).exists());
    assert!(!school.data.join("training").join(&run).exists());
}

#[test]
fn what_a_run_made_is_stored_once() {
    let _one = serial();
    let Some(mut school) = School::new("Once") else {
        return;
    };
    let data = school.data.display().to_string();
    let loans = school.table("Loans", &loans(60), "paid");
    school.stop();
    let (side, thread) = Side::start(alone(school.url.clone(), &school.data)).unwrap();
    let side = Arc::new(side);
    let models = StoredModels {
        side: side.clone(),
        data: data.clone(),
    };
    // Asked for again as when the answer to the first try was lost, or the
    // server stopped before the run was marked as done.
    let m = jobs::Model {
        name: "Once".into(),
        architecture: "table-mlp".into(),
        job_id: id(),
        team_id: school.team.clone(),
        ..jobs::Model::default()
    };
    let made = models.create(&m, b"first").unwrap();
    assert_eq!(models.create(&m, b"again").unwrap(), made);
    let file = school.data.join(format!("models/{made}.mim"));
    assert_eq!(std::fs::read(&file).unwrap(), b"first");
    let pass = jobs::Model { job_id: id(), ..m };
    let version = |b: &[u8]| models.add_version(&made, &pass, b, true, "").unwrap();
    let second = version(b"second");
    assert_eq!(second.number, 2);
    assert_eq!(version(b"twice"), second);
    assert_eq!(std::fs::read(&file).unwrap(), b"second");
    let files = std::fs::read_dir(school.data.join("models")).unwrap();
    let spare = files.filter(|f| {
        let name = f.as_ref().unwrap().file_name();
        name.to_string_lossy().starts_with(".upload-")
    });
    assert_eq!(spare.count(), 0, "what isn't used is removed");

    // The next pass is queued once, whoever asks for it.
    let keeps = Job {
        name: "Keeps".into(),
        architecture: "table-mlp".into(),
        dataset_id: loans,
        team_id: school.team.clone(),
        repeat_seconds: 3600,
        ..Job::default()
    };
    kinetio::Runtime::new().unwrap().block_on(async {
        let db = Database::new(Some(school.url.clone())).get().await.unwrap();
        let first = rows::create(&db, keeps.clone(), "").await.unwrap();
        let next = || rows::row_of(keeps.clone(), "");
        let (one, two) = (next(), next());
        let hand = async |next| rows::hand_over(&db, &first.id, next).await.unwrap();
        assert_eq!(hand(one.clone()).await.unwrap().id, one.id);
        assert_eq!(hand(one.clone()).await.unwrap().id, one.id);
        assert!(hand(two.clone()).await.is_none());
        let left = rows::job(&db, &first.id).await.unwrap();
        assert_eq!((left.repeat_seconds, left.next_run), (0, None));
        assert!(rows::job(&db, &two.id).await.is_err());
        for id in [first.id, one.id] {
            let q = tables::TrainingJob::query();
            let q = q.filter(tables::TrainingJob::ID.eq(id));
            q.delete_async(&db).await.unwrap();
        }
    });
    side.end();
    thread.join().unwrap();
}

#[test]
fn a_kind_is_advised_and_tried() {
    let _one = serial();
    let Some(school) = School::new("Advise") else {
        return;
    };
    let loans = school.table("Loans", &loans(400), "paid");
    let ask = json!({"datasetId": loans, "goal": "best"});
    let advice = school.call("TrainingService/AdviseKind", &ask).unwrap();
    assert_eq!(advice["profile"]["rows"], "400");
    assert!(advice["test"].is_null() && !advice["kinds"].as_array().unwrap().is_empty());

    let test = school.call("TrainingService/QuickTest", &ask).unwrap()["test"].take();
    assert_eq!(test["tries"].as_array().unwrap().len(), 6, "{test}");
    let advice = school.call("TrainingService/AdviseKind", &ask).unwrap();
    assert_eq!(advice["test"], test, "the test is kept");
    let code = advice["kinds"][0]["reasons"][0]["code"].as_str().unwrap();
    assert!(code.starts_with("test_"), "{advice}");
}

#[test]
fn the_setting_says_who_teaches() {
    let _one = serial();
    let Some(mut school) = School::new("Settings") else {
        return;
    };
    let loans = school.table("Loans", &loans(60), "paid");
    let set = |school: &School, v: Value| {
        let set = school.call("SettingsService/UpdateTraining", &v);
        set.unwrap()["training"].take()
    };
    let too_many = school.call(
        "SettingsService/UpdateTraining",
        &json!({"trainHere": true, "groupWorkers": 17}),
    );
    assert_eq!(
        too_many.unwrap_err()["message"],
        "A run can train on 1 to 16 workers together."
    );
    let off = set(
        &school,
        json!({"trainHere": false, "groupWorkers": 2, "stopOnBadData": true}),
    );
    assert_eq!(
        off,
        json!({"canTrainHere": true, "groupWorkers": 2, "stopOnBadData": true})
    );
    let run = school.queue(&loans, "table-boost", json!({})).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(school.job(&run)["status"], "JOB_STATUS_QUEUED");

    // The next start remembers it, and a change wakes the queue.
    school.stop();
    school.start();
    let all = school
        .call("SettingsService/GetSettings", &json!({}))
        .unwrap();
    assert_eq!(all["training"], off, "{all}");
    assert!(
        all["retention"].is_object() && all["security"].is_object(),
        "{all}"
    );
    set(
        &school,
        json!({"trainHere": true, "groupWorkers": 1, "stopOnBadData": false}),
    );
    school.finished(&run);
}

/// A new model is scored on the tests frozen from its examples, can be
/// scored again, and is checked across the groups of a column.
#[test]
fn a_taught_model_is_scored_and_checked_across_groups() {
    let _one = serial();
    let Some(s) = School::new("Scores") else {
        return;
    };
    let mut csv = String::from("region,spend,churned\n");
    for i in 0..200 {
        // In the east the answer says nothing of what was spent.
        let east = i % 4 == 0;
        let spend = i * 37 % 100;
        let yes = if east { i % 8 == 0 } else { spend < 50 };
        let (region, churned) = (["west", "east"][usize::from(east)], ["no", "yes"]);
        let _ = writeln!(csv, "{region},{spend},{}", churned[usize::from(yes)]);
    }
    let table = s.table("churn", &csv, "churned");
    let frozen = s.call(
        "BenchmarkService/CreateBenchmark",
        &json!({"name": "held out", "datasetId": table, "share": 0.2}),
    );
    let bench = frozen.unwrap()["benchmark"].take();
    assert_eq!(bench["rows"], "40");
    let test = json!({"id": bench["id"]});
    let run = s.queue(&table, "table-forest", json!({"holdOut": 0.25}));
    let run = run.unwrap();
    let model = s.finished(&run)["modelId"].take();

    let scored = || {
        let until = Instant::now() + LONG;
        loop {
            let v = s.call("BenchmarkService/GetBenchmark", &test).unwrap();
            let score = v["scores"][0].clone();
            let done = ["JOB_STATUS_SUCCEEDED", "JOB_STATUS_FAILED"];
            if done.iter().any(|d| score["status"] == *d) {
                assert_eq!(score["status"], done[0], "{score}");
                return score;
            }
            assert!(Instant::now() < until, "still waiting: {v}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let first = scored();
    assert_eq!(first["modelId"], model);
    assert_eq!(first["report"]["examples"], "40", "{first}");
    assert!(first["headline"].as_f64().unwrap() > 0.6, "{first}");
    let ask = |models: Value| {
        let req = json!({"benchmarkId": bench["id"], "modelIds": models});
        s.call("BenchmarkService/ScoreModels", &req)
    };
    let queued = ask(json!([model, model])).unwrap();
    assert_eq!(queued["scores"].as_array().unwrap().len(), 1, "{queued}");
    assert_eq!(queued["scores"][0]["status"], "JOB_STATUS_QUEUED");
    let again = scored();
    assert_eq!(again["id"], first["id"], "a model keeps its row");
    assert_eq!(again["headline"], first["headline"]);
    let none = ask(json!([])).unwrap_err();
    assert_eq!(none["message"], "Pick at least one model to score.");

    let check = |column: &str| {
        let req = json!({"modelId": model, "column": column});
        s.call("ModelService/CheckGroups", &req)
    };
    let got = check("").unwrap();
    assert_eq!(got["column"], "region", "{got}");
    assert_eq!(got["columns"], json!(["region", "spend"]));
    let names: Vec<&Value> = got["groups"].as_array().unwrap().iter().collect();
    assert_eq!(names.len(), 2, "{got}");
    let rows = names.iter().map(|g| g["rows"].as_i64().unwrap());
    assert_eq!(rows.sum::<i64>(), got["rows"].as_i64().unwrap());
    assert_eq!(check("spend").unwrap()["banded"], true);
    let gone = check("colour").unwrap_err();
    assert_eq!(
        gone["message"],
        "The examples have no \"colour\" column to split by."
    );

    // The rows are a quarter of those the run read: of all 200, or of the ones
    // that fit its memory, as its report says. Then a few are copies of rows it
    // learned from, which aren't scored.
    assert_eq!(got["rows"], 50);
    let mut job = tables::TrainingJob::find(&s.db, run).unwrap().unwrap();
    job.report["left"] = json!(80);
    job.update(&s.db).unwrap();
    let fewer = check("").unwrap()["rows"].as_i64().unwrap();
    assert!((20..=30).contains(&fewer), "{fewer} rows");
}

/// What the database holds of a run, its model and the model's version,
/// without ids and times.
fn stored(school: &School, run: &str) -> Value {
    let db = &school.db;
    let mut j = tables::TrainingJob::find(db, run.to_owned())
        .unwrap()
        .unwrap();
    let m = tables::MlModel::find(db, j.model_id.clone())
        .unwrap()
        .unwrap();
    let of = tables::ModelVersion::MODEL_ID.eq(m.id.clone());
    let v = tables::ModelVersion::query().filter(of).all(db).unwrap();
    assert_eq!(v.len(), 1);
    let v = &v[0];
    assert_eq!((&v.id, &v.sha256), (&m.version_id, &m.sha256));
    assert_eq!((&v.job_id, &m.job_id), (&j.id, &j.id));
    assert!(j.start_time.is_some() && j.end_time >= j.start_time);
    for pass in j.history.as_array_mut().unwrap() {
        assert!(pass.as_object_mut().unwrap().remove("millis").is_some());
    }
    let report = j.report.as_object_mut().unwrap();
    report.remove("ms_per_example");
    json!({
        "job": {
            "name": j.name, "description": j.description, "architecture": j.architecture,
            "epochs": j.epochs, "batch_size": j.batch_size, "learning_rate": j.learning_rate,
            "hold_out": j.hold_out, "status": j.status, "error": j.error, "epoch": j.epoch,
            "step": j.step, "steps_per_epoch": j.steps_per_epoch, "history": j.history,
            "worker": j.worker, "repeat_seconds": j.repeat_seconds, "note": j.note,
            "run_on": j.run_on, "layers": j.layers, "min_new_rows": j.min_new_rows,
            "trained_rows": j.trained_rows, "check_note": j.check_note, "report": j.report,
            "start_from": j.start_from, "balance": j.balance, "rules": j.rules,
        },
        "model": {
            "name": m.name, "description": m.description, "architecture": m.architecture,
            "size_bytes": m.size_bytes, "input_shape": m.input_shape, "labels": m.labels,
            "features": m.features, "accuracy": m.accuracy, "worker_id": m.worker_id,
            "columns": m.columns, "instructions": m.instructions, "temperature": m.temperature,
            "max_tokens": m.max_tokens, "on_device": m.on_device, "base_model_id": m.base_model_id,
        },
        "version": {
            "number": v.number, "source": v.source, "size_bytes": v.size_bytes,
            "input_shape": v.input_shape, "labels": v.labels, "features": v.features,
            "columns": v.columns, "accuracy": v.accuracy, "note": v.note,
        },
    })
}

/// What a run learns by itself: the two servers start networks from other
/// weights and grow trees in another order, so only the kind of value is the
/// same.
const LEARNED: [&str; 22] = [
    "loss",
    "val_loss",
    "log_loss",
    "mae",
    "mae_low",
    "mae_high",
    "mape",
    "rmse",
    "accuracy_low",
    "accuracy_high",
    "size_bytes",
    "learned",
    "confusion",
    "curves",
    "drawn",
    "trees",
    "weights",
    "guess",
    "precision",
    "recall",
    "f1",
    "macro_f1",
];

/// How good it became. Three passes of a network end 0.3 apart from one run
/// to the next on the Go server too; how near the two are after a whole run
/// is tried in mimir-training.
const SCORES: [&str; 5] = ["accuracy", "balanced_accuracy", "auc", "r2", "within10"];

/// The kind of a value, for one that is learned.
fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "nothing",
        Value::Bool(_) => "yes or no",
        Value::Number(_) => "a number",
        Value::String(_) => "text",
        Value::Array(_) => "a list",
        Value::Object(_) => "a map",
    }
}

/// The real answers of a report's points, in order of size: which comes
/// first follows the shuffling.
fn reals(points: &Value) -> Vec<f64> {
    let points = points.as_array().map_or(&[][..], Vec::as_slice);
    let mut reals: Vec<f64> = points.iter().filter_map(|p| p["real"].as_f64()).collect();
    reals.sort_by(f64::total_cmp);
    reals
}

/// Where `got` isn't what `want` is, with numbers up to `off` apart.
fn apart(at: &str, got: &Value, want: &Value, off: f64, out: &mut Vec<String>) {
    match (got, want) {
        (Value::Object(g), Value::Object(w)) => {
            for k in g.keys().chain(w.keys().filter(|k| !g.contains_key(*k))) {
                let null = Value::Null;
                let (g, w) = (g.get(k).unwrap_or(&null), w.get(k).unwrap_or(&null));
                let at = format!("{at}.{k}");
                match k.as_str() {
                    k if LEARNED.contains(&k) => {
                        if kind(g) != kind(w) {
                            out.push(format!("{at}: {}, want {}", kind(g), kind(w)));
                        }
                    }
                    k if SCORES.contains(&k) => apart(&at, g, w, 0.3, out),
                    "points" => {
                        if reals(g) != reals(w) {
                            out.push(format!("{at}: other answers"));
                        }
                    }
                    _ => apart(&at, g, w, off, out),
                }
            }
        }
        (Value::Array(g), Value::Array(w)) if g.len() == w.len() => {
            for (i, (g, w)) in g.iter().zip(w).enumerate() {
                apart(&format!("{at}[{i}]"), g, w, off, out);
            }
        }
        (Value::Number(g), Value::Number(w)) => {
            let (g, w) = (g.as_f64().unwrap(), w.as_f64().unwrap());
            if (g - w).abs() > off * w.abs().max(1.0) {
                out.push(format!("{at}: {g}, want {w}"));
            }
        }
        (g, w) if g == w => {}
        (g, w) => out.push(format!("{at}: {g}, want {w}")),
    }
}

/// The runs, models and versions of the same data are what version 0.7, the
/// last one written in Go, kept of them (testdata/taught.json), but for what
/// was learned.
#[test]
fn what_is_stored_is_what_version_0_7_stored() {
    let _one = serial();
    let Some(school) = School::new("Stored") else {
        return;
    };
    let loans = school.table("Loans", &loans(300), "paid");
    let homes = school.table("Homes", &homes(300), "price");
    let mut got = serde_json::Map::new();
    for (of, arch, settings) in [
        (&loans, "table-boost", json!({})),
        (&loans, "table-linear", json!({"balance": true})),
        (
            &loans,
            "table-mlp",
            json!({"epochs": 3, "layers": [{"kind": "dense", "units": 16}]}),
        ),
        (&homes, "number-boost", json!({"holdOut": 0.3})),
        (&homes, "number-forest", json!({})),
        (&homes, "number-mlp", json!({"epochs": 3})),
    ] {
        let run = school.queue(of, arch, settings).unwrap();
        school.finished(&run);
        got.insert(arch.to_owned(), stored(&school, &run));
    }
    let got = Value::Object(got);
    let file = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/taught.json");
    let want: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    let mut wrong = Vec::new();
    apart("", &got, &want, 1e-6, &mut wrong);
    assert!(
        wrong.is_empty(),
        "{} apart:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}
