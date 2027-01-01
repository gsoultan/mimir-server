// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! BenchmarkService against a real database: benchmarks made, read and
//! deleted, which models learned from their rows, and what runs leave out.
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::path::PathBuf;
use std::time::Instant;

use base64::Engine as _;
use common::*;
use mimir_server::benchmarks::store::of_dataset;
use mimir_server::training::Teaching;
use mimir_training::jobs::JobStatus;
use serde_json::{json, Value};
use stormbreaker::driver::postgres::AsyncPgDb;

/// The longest a small run or a score may take on a busy machine.
const LONG: Duration = Duration::from_secs(120);

const SUCCEEDED: i32 = JobStatus::Succeeded as i32;

fn b64(text: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(text)
}

/// Parcels from the `from`th on. Every other one goes far and is late, so that
/// no model gets any wrong.
fn parcels(from: usize, n: usize) -> String {
    let row = |i: usize| {
        let (km, late) = [(i % 9, "no"), (90 + i % 9, "yes")][i % 2];
        format!("{i},{km},{},{late}\n", ["Bandung", "Medan"][i / 2 % 2])
    };
    "id,km,city,late\n".to_owned() + &(from..from + n).map(row).collect::<String>()
}

/// A team with an owner, and a server that teaches and scores for it out of a
/// data folder of its own.
struct School {
    db: PgDb,
    url: String,
    data: PathBuf,
    team: String,
    cookie: String,
    /// What runs, in the order it stops: the calls, then the queue.
    open: Option<(Running, Teaching)>,
}

impl Drop for School {
    fn drop(&mut self) {
        drop(self.open.take());
        let ours = tables::TrainingJob::TEAM_ID.eq(Some(self.team.clone()));
        let _ = tables::TrainingJob::query().filter(ours).delete(&self.db);
        let _ = std::fs::remove_dir_all(&self.data);
    }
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
        let owner = user(&db, &team, &format!("bench-{}@example.com", id()), 4, "");
        let (_, cookie) = session(&db, &owner);
        let data = std::env::temp_dir().join(format!("mimir-rs-bench-{}", id()));
        std::fs::create_dir_all(data.join("datasets")).unwrap();
        let shared = alone(url.clone(), &data);
        let teaching = shared.teacher.start(&shared).unwrap();
        let open = Some((serve(shared), teaching));
        Some(School {
            db,
            url,
            data,
            team,
            cookie,
            open,
        })
    }

    fn ask(&self, method: &str, req: Value) -> Value {
        let headers = [("cookie", self.cookie.as_str()), ("user-agent", CHROME)];
        let addr = self.open.as_ref().unwrap().0.addr;
        let (status, body) = call(addr, method, &req.to_string(), &headers);
        assert_eq!(status, StatusCode::OK, "{method}: {body}");
        json(&body)
    }

    fn table(&self, name: &str, csv: &str) -> String {
        let made = self.ask(
            "DatasetService/CreateDataset",
            json!({"name": name, "kind": "DATASET_KIND_TABLE", "target": "late", "csv": b64(csv)}),
        );
        made["dataset"]["id"].as_str().unwrap().to_owned()
    }

    /// A test of a fifth of a table's rows, or of these.
    fn bench(&self, table: &str, csv: &str) -> tables::Benchmark {
        let made = self.ask(
            "BenchmarkService/CreateBenchmark",
            json!({"name": "June", "datasetId": table, "csv": b64(csv)}),
        );
        let id = made["benchmark"]["id"].as_str().unwrap().to_owned();
        tables::Benchmark::find(&self.db, id).unwrap().unwrap()
    }

    /// A finished run on a table.
    fn run(&self, table: &str, began: DateTime<Utc>, ended: DateTime<Utc>) -> String {
        self.run_with(table, |r| {
            (r.start_time, r.end_time) = (Some(began), Some(ended));
        })
    }

    fn run_with(&self, table: &str, change: impl FnOnce(&mut tables::TrainingJob)) -> String {
        let mut run = run_on(&self.team, table, SUCCEEDED);
        change(&mut run);
        run.insert(&self.db).unwrap();
        run.id
    }

    /// A model whose weights a run made, or somebody uploaded.
    fn model(&self, name: &str, run: &str) -> tables::MlModel {
        let mut m = model(&self.team, name, "table-forest", &["km", "city"]);
        m.job_id = run.into();
        m.sha256 = id().replace('-', "").repeat(2);
        m.insert(&self.db).unwrap();
        m
    }

    /// Weights a model has or had, from this run.
    fn version(&self, m: &tables::MlModel, number: i32, run: &str, kept: DateTime<Utc>) {
        let mut v = tables::ModelVersion {
            id: id(),
            create_time: kept,
            model_id: m.id.clone(),
            number,
            source: 2,
            size_bytes: 10,
            sha256: m.sha256.clone(),
            input_shape: vec![],
            labels: m.labels.clone(),
            features: m.features.clone(),
            columns: json!([]),
            job_id: run.into(),
            accuracy: 0.0,
            note: String::new(),
        };
        v.insert(&self.db).unwrap();
    }

    fn score(&self, b: &tables::Benchmark, m: &tables::MlModel, headline: f64) -> String {
        let mut score = tables::BenchmarkScore {
            id: id(),
            create_time: Utc::now(),
            benchmark_id: b.id.clone(),
            model_id: m.id.clone(),
            weights_sha: m.sha256.clone(),
            status: SUCCEEDED,
            error: String::new(),
            report: json!({"kind": "class", "examples": 12, "accuracy": headline}),
            headline,
            scored_at: Some(Utc::now()),
        };
        score.insert(&self.db).unwrap();
        score.id
    }

    fn page(&self, b: &tables::Benchmark) -> Value {
        self.ask("BenchmarkService/GetBenchmark", json!({ "id": b.id }))
    }

    /// The benchmark as the list of all of them shows it.
    fn listed(&self, b: &tables::Benchmark) -> Value {
        let all = self.ask("BenchmarkService/ListBenchmarks", json!({}));
        let mut all = all["benchmarks"].as_array().unwrap().iter();
        all.find(|v| v["id"] == b.id.as_str()).unwrap().clone()
    }

    /// The names of the models on a benchmark's leaderboard, each with its
    /// rank, or with "learned" when it learned from some of the rows.
    fn places(&self, b: &tables::Benchmark) -> Vec<String> {
        let page = self.page(b);
        let place = |s: &Value| {
            let rank = s["rank"].as_i64().unwrap_or(0);
            let name = s["modelName"].as_str().unwrap();
            match s["learned"].as_bool() {
                Some(true) if rank == 0 => format!("{name} learned"),
                None | Some(false) => format!("{name} {rank}"),
                _ => panic!("{page}"),
            }
        };
        let scores = page["scores"].as_array().map(Vec::as_slice);
        scores.unwrap_or_default().iter().map(place).collect()
    }

    /// Waits until a run is done, and gives it.
    fn finished(&self, run: &str) -> tables::TrainingJob {
        let until = Instant::now() + LONG;
        loop {
            let j = tables::TrainingJob::find(&self.db, run.to_owned());
            let j = j.unwrap().unwrap();
            if j.status == SUCCEEDED {
                return j;
            }
            assert!(j.status < SUCCEEDED, "{}", j.error);
            assert!(Instant::now() < until, "still waiting: {j:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits until a benchmark's scores say this of a model, and gives its
    /// score.
    fn scored(&self, b: &tables::Benchmark, ready: impl Fn(&Value) -> bool) -> Value {
        let until = Instant::now() + LONG;
        loop {
            let page = self.page(b);
            let score = &page["scores"][0];
            assert_ne!(score["status"], "JOB_STATUS_FAILED", "{score}");
            if score["status"] == "JOB_STATUS_SUCCEEDED" && ready(score) {
                return page;
            }
            assert!(Instant::now() < until, "still waiting: {page}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn minutes(n: i64) -> chrono::Duration {
    chrono::Duration::minutes(n)
}

fn model(team: &str, name: &str, arch: &str, features: &[&str]) -> tables::MlModel {
    let now = at("2026-03-01T00:00:00Z");
    tables::MlModel {
        id: id(),
        name: name.into(),
        description: String::new(),
        architecture: arch.into(),
        size_bytes: 10,
        sha256: "0".repeat(64),
        create_time: now,
        update_time: now,
        input_shape: vec![],
        labels: vec!["no".into(), "yes".into()],
        features: features.iter().map(|f| (*f).to_owned()).collect(),
        job_id: String::new(),
        accuracy: 0.0,
        team_id: Some(team.into()),
        worker_id: String::new(),
        columns: serde_json::json!([]),
        instructions: String::new(),
        temperature: 0.0,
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

fn audit(db: &PgDb, team: &str, action: &str) -> Vec<(String, String)> {
    tables::AuditEvent::query()
        .filter(tables::AuditEvent::TEAM_ID.eq(Some(team.to_owned())))
        .filter(tables::AuditEvent::ACTION.eq(action.to_owned()))
        .order_by(tables::AuditEvent::ID.asc())
        .all(db)
        .unwrap()
        .into_iter()
        .map(|e| (e.target, e.detail))
        .collect()
}

#[test]
fn benchmarks_are_made_read_and_deleted() {
    let Ok(url) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
        eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
        return;
    };
    let _one_at_a_time = serial();
    let db = PgDb::connect(&url).unwrap();
    let suffix = id();
    let mut home = tables::Team {
        id: id(),
        name: format!("Benchmarks {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    home.insert(&db).unwrap();
    let admin = user(&db, &home.id, &format!("bm-{suffix}@example.com"), 3, "");
    let viewer = user(&db, &home.id, &format!("bmv-{suffix}@example.com"), 1, "");
    let (_, cookie) = session(&db, &admin);
    let (_, seen) = session(&db, &viewer);
    let mut churn = dataset(&home.id, "churn", 1, "2026-02-01T00:00:00Z");
    churn.insert(&db).unwrap();
    let mut text = dataset(&home.id, "notes", 2, "2026-02-02T00:00:00Z");
    text.insert(&db).unwrap();
    let dir = test_data().join("datasets");
    std::fs::create_dir_all(&dir).unwrap();
    let mut table = String::from("\u{feff} age , plan ,churned\n");
    for i in 0..23 {
        table.push_str(&format!(
            "{},\"gold, {i}\",{}\n",
            20 + i,
            ["yes", "no"][i % 2]
        ));
    }
    std::fs::write(dir.join(format!("{}.csv", churn.id)), &table).unwrap();
    let mut small = dataset(&home.id, "small", 1, "2026-02-03T00:00:00Z");
    small.insert(&db).unwrap();
    std::fs::write(
        dir.join(format!("{}.csv", small.id)),
        "age,churned\n1,yes\n2,no\n3,yes\n4,no\n5,yes\n6,no\n7,yes\n8,no\n9,yes\n10,no\n",
    )
    .unwrap();
    let mut fits = model(&home.id, "forest", "table-forest", &["age", "plan"]);
    fits.insert(&db).unwrap();
    let mut misses = model(&home.id, "other", "table-forest", &["age", "income"]);
    misses.insert(&db).unwrap();

    let rust = server(url.clone());
    let a = rust.addr;
    let as_admin = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let as_viewer = [("cookie", seen.as_str()), ("user-agent", CHROME)];
    let create = |body: String| call(a, "BenchmarkService/CreateBenchmark", &body, &as_admin);

    let (status, body) = create(format!(
        r#"{{"name":"  held out ","description":" a fifth ","datasetId":"{}"}}"#,
        churn.id
    ));
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let b = &v["benchmark"];
    assert_eq!(b["name"], "held out");
    assert_eq!(b["description"], "a fifth");
    assert_eq!(b["datasetName"], "churn");
    assert_eq!(b["target"], "churned");
    assert_eq!(b["kind"], "class");
    assert_eq!(b["rows"], "4");
    assert_eq!(b["metric"], "right answers");
    assert_eq!(b["createdBy"], admin.email.as_str());
    let bench = b["id"].as_str().unwrap().to_owned();
    // The held-out rows, written as Go's csv.Writer writes them.
    let frozen =
        std::fs::read_to_string(test_data().join("benchmarks").join(format!("{bench}.csv")))
            .unwrap();
    let lines: Vec<&str> = frozen.lines().collect();
    assert_eq!(lines.len(), 5, "{frozen}");
    assert_eq!(lines[0], "age,plan,churned");
    assert!(lines[1].contains(",\"gold, "), "{frozen}");
    assert_eq!(
        audit(&db, &home.id, "benchmark.created"),
        [("held out".to_owned(), "4 rows from churn".to_owned())]
    );

    for (body, code, message) in [
        (
            format!(r#"{{"name":"b","datasetId":"{}","share":0.6}}"#, churn.id),
            StatusCode::BAD_REQUEST,
            "Keep between 5% and 50% of the rows aside.",
        ),
        (
            format!(r#"{{"name":"b","datasetId":"{}","share":0.05}}"#, small.id),
            StatusCode::BAD_REQUEST,
            "too few rows to keep any aside",
        ),
        (
            format!(r#"{{"name":"b","datasetId":"{}"}}"#, text.id),
            StatusCode::BAD_REQUEST,
            "Benchmarks are made from a table dataset for now; notes isn't one.",
        ),
        (
            format!(r#"{{"datasetId":"{}"}}"#, churn.id),
            StatusCode::BAD_REQUEST,
            "Give the benchmark a name of up to 100 characters.",
        ),
        (
            format!(
                r#"{{"name":"b","description":"{}","datasetId":"{}"}}"#,
                "é".repeat(501),
                churn.id
            ),
            StatusCode::BAD_REQUEST,
            "Descriptions can be at most 500 characters of text.",
        ),
        (
            r#"{"name":"b","datasetId":"nope"}"#.to_owned(),
            StatusCode::NOT_FOUND,
            "No such dataset.",
        ),
    ] {
        let (status, got) = create(body);
        assert_eq!(status, code, "{got}");
        assert!(got.contains(message), "{got}");
    }

    // Read: the model that fits is a candidate, the other isn't.
    let get = |who: &[(&str, &str)], id: &str| {
        call(
            a,
            "BenchmarkService/GetBenchmark",
            &format!(r#"{{"id":"{id}"}}"#),
            who,
        )
    };
    let (status, body) = get(&as_admin, &bench);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["candidates"].as_array().unwrap().len(), 1, "{body}");
    assert_eq!(v["candidates"][0]["modelName"], "forest");
    assert!(v.get("scores").is_none(), "{body}");
    let (status, body) = get(&as_viewer, &bench);
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");

    // A score: ranked, and the leader shows in the list.
    let mut score = tables::BenchmarkScore {
        id: id(),
        create_time: at("2026-03-02T00:00:00Z"),
        benchmark_id: bench.clone(),
        model_id: fits.id.clone(),
        weights_sha: "abc".into(),
        status: 3,
        error: String::new(),
        report: serde_json::json!({
            "kind": "class", "examples": 4, "accuracy": 0.45893719806763283,
            "classes": [{"label": "no", "support": 1}, {"label": "yes", "support": 3}],
        }),
        headline: 0.45893719806763283,
        scored_at: Some(at("2026-03-02T00:00:01Z")),
    };
    score.insert(&db).unwrap();
    let (status, body) = get(&as_admin, &bench);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(v.get("candidates").is_none(), "{body}");
    assert_eq!(v["scores"][0]["rank"], 1, "{body}");
    assert_eq!(v["scores"][0]["modelName"], "forest");
    // Read exactly, as Go's encoding/json reads it.
    assert!(body.contains(r#""accuracy":0.45893719806763283"#), "{body}");
    assert_eq!(v["benchmark"]["leaderName"], "forest");
    assert_eq!(v["benchmark"]["metric"], "right answers");
    let (status, body) = call(a, "BenchmarkService/ListBenchmarks", "{}", &as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["benchmarks"][0]["scored"], 1, "{body}");
    assert_eq!(v["benchmarks"][0]["leaderHeadline"], 0.45893719806763283);

    // Another team sees nothing; deleting removes the row and the file.
    let mut away = tables::Team {
        id: id(),
        name: format!("Away {suffix}"),
        create_time: at("2026-01-01T00:00:00Z"),
    };
    away.insert(&db).unwrap();
    let stranger = user(&db, &away.id, &format!("bmx-{suffix}@example.com"), 3, "");
    let (_, theirs) = session(&db, &stranger);
    let as_stranger = [("cookie", theirs.as_str()), ("user-agent", CHROME)];
    let (status, body) = get(&as_stranger, &bench);
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert!(body.contains("No such benchmark."), "{body}");
    let delete = |who: &[(&str, &str)]| {
        call(
            a,
            "BenchmarkService/DeleteBenchmark",
            &format!(r#"{{"id":"{bench}"}}"#),
            who,
        )
    };
    assert_eq!(delete(&as_stranger).0, StatusCode::NOT_FOUND);
    assert_eq!(delete(&as_viewer).0, StatusCode::FORBIDDEN);
    let (status, body) = delete(&as_admin);
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!test_data()
        .join("benchmarks")
        .join(format!("{bench}.csv"))
        .exists());
    assert_eq!(delete(&as_admin).0, StatusCode::NOT_FOUND);
    assert_eq!(
        audit(&db, &home.id, "benchmark.deleted"),
        [("held out".to_owned(), String::new())]
    );
}

#[test]
fn models_from_before_a_test_are_marked_and_never_lead() {
    let _one = serial();
    let Some(s) = School::new("Marked") else {
        return;
    };
    let table = s.table("parcels", &parcels(0, 60));
    let b = s.bench(&table, "");
    let made = b.create_time;
    let old = s.run(&table, made - minutes(10), made - minutes(5));
    // A report is large, so nobody reads one for nothing.
    let new = s.run_with(&table, |r| {
        r.start_time = Some(made + minutes(1));
        r.end_time = Some(made + minutes(2));
        r.report = unreadable();
    });
    let other = s.table("other parcels", &parcels(500, 30));
    let other = s.run(&other, made - minutes(10), made - minutes(5));
    let before = s.model("before", &old);
    let after = s.model("after", &new);
    for (m, headline) in [
        (&before, 0.99),
        (&after, 0.8),
        (&s.model("uploaded", ""), 0.7),
        (&s.model("from another table", &other), 0.6),
    ] {
        s.score(&b, m, headline);
    }
    s.model("another before", &old);
    s.model("another after", &new);

    let page = s.page(&b);
    assert_eq!(
        s.places(&b),
        [
            "after 1",
            "uploaded 2",
            "from another table 3",
            "before learned"
        ],
        "{page}"
    );
    let candidate = |name: &str| {
        let mut all = page["candidates"].as_array().unwrap().iter();
        all.find(|c| c["modelName"] == name).unwrap().clone()
    };
    assert_eq!(candidate("another before")["learned"], true, "{page}");
    assert!(candidate("another after").get("learned").is_none());
    for shown in [&page["benchmark"], &s.listed(&b)] {
        assert_eq!(shown["leaderName"], "after", "{shown}");
        assert_eq!(shown["leaderHeadline"], 0.8, "{shown}");
        assert_eq!(shown["scored"], 4, "{shown}");
    }

    // Taught again, it is judged by what it learned from then. Its score is
    // still of the weights it had.
    s.version(&before, 1, &old, made - minutes(5));
    let mut again = before.clone();
    again.sha256 = "ef".repeat(32);
    s.version(&again, 2, &new, made + minutes(2));
    let of = |id: &str| tables::MlModel::query().filter(tables::MlModel::ID.eq(id.to_owned()));
    let sets = vec![
        tables::MlModel::SHA256.set(again.sha256.clone()),
        tables::MlModel::JOB_ID.set(new.clone()),
    ];
    assert_eq!(of(&before.id).update(&s.db, sets).unwrap(), 1);
    assert_eq!(s.places(&b)[3], "before learned");
    type Score = tables::BenchmarkScore;
    let its = Score::query().filter(Score::MODEL_ID.eq(before.id.clone()));
    let sets = vec![Score::WEIGHTS_SHA.set(again.sha256.clone())];
    assert_eq!(its.update(&s.db, sets).unwrap(), 1);
    assert_eq!(s.places(&b)[0], "before 1");

    // Where all of them learned the rows, none is the best.
    let left = s.bench(&table, "");
    s.score(&left, &s.model("older", &old), 0.9);
    assert_eq!(s.places(&left), ["older learned"]);
    for shown in [&s.page(&left)["benchmark"], &s.listed(&left)] {
        assert_eq!(shown["scored"], 1, "{shown}");
        assert!(shown.get("leaderName").is_none(), "{shown}");
        assert!(shown.get("leaderHeadline").is_none(), "{shown}");
    }
}

/// A run that was reading its rows about when a benchmark was made, or that
/// learned from a copy of its table, says itself what it left out.
#[test]
fn a_model_is_judged_by_what_its_run_left_out() {
    let _one = serial();
    let Some(s) = School::new("Judged") else {
        return;
    };
    let table = s.table("parcels", &parcels(0, 60));
    let b = s.bench(&table, "");
    let made = b.create_time;
    let at = |r: &mut tables::TrainingJob, began: i64, ended: i64| {
        r.start_time = Some(made + minutes(began));
        r.end_time = Some(made + minutes(ended));
    };
    let leaves = json!({"kind": "class", "benchmarks": ["gone", b.id]});
    let begun = s.run_with(&table, |r| at(r, -1, 1));
    s.score(&b, &s.model("begun", &begun), 0.9);
    let begun = s.run_with(&table, |r| {
        at(r, -1, 1);
        r.report = leaves.clone();
    });
    s.score(&b, &s.model("begun and told", &begun), 0.8);

    // Both learned from the table, then from a copy each.
    for (name, report) in [("copy", json!({})), ("copy and told", leaves.clone())] {
        let mut m = s.model(name, "");
        s.run_with(&table, |r| {
            at(r, -9, -8);
            r.model_id = m.id.clone();
        });
        let copy = s.table(name, &parcels(0, 70));
        m.job_id = s.run_with(&copy, |r| {
            at(r, 5, 6);
            (r.base_model_id, r.report) = (m.id.clone(), report);
        });
        m.update(&s.db).unwrap();
        s.score(&b, &m, 0.7);
    }

    // The run of these is gone: only the day they were kept is left to go by.
    for (name, kept) in [("gone before", -5), ("gone after", 5)] {
        let m = s.model(name, &id());
        s.version(&m, 1, &m.job_id, made + minutes(kept));
        s.score(&b, &m, 0.6);
    }
    let want = [
        "begun and told 1",
        "copy and told 2",
        "gone after 3",
        "begun learned",
        "copy learned",
        "gone before learned",
    ];
    assert_eq!(s.places(&b), want);
    // The same when it is asked again.
    assert_eq!(s.places(&b), want);
}

#[test]
fn a_test_on_rows_of_its_own_marks_nobody() {
    let _one = serial();
    let Some(s) = School::new("Own rows") else {
        return;
    };
    let table = s.table("parcels", &parcels(0, 60));
    let run = s.run(
        &table,
        at("2026-03-01T00:00:00Z"),
        at("2026-03-01T01:00:00Z"),
    );
    let m = s.model("before", &run);
    let whose = |b: &tables::Benchmark| {
        let key = format!("benchmark_rows:{}", b.id);
        let kept = tables::Setting::find(&s.db, key).unwrap();
        kept.map(|k| k.value)
    };
    let own = s.bench(&table, &parcels(100, 10));
    s.score(&own, &m, 0.9);
    assert_eq!(s.places(&own), ["before 1"]);
    assert_eq!(s.listed(&own)["leaderName"], "before");
    // One of these is in the table.
    let taken = s.bench(&table, &parcels(59, 10));
    s.score(&taken, &m, 0.9);
    assert_eq!(s.places(&taken), ["before learned"]);
    assert_eq!(whose(&own).as_deref(), Some("own"));
    assert_eq!(whose(&taken).as_deref(), Some("taken"));

    // Of benchmarks from before this was written down, it is found out once.
    let frozen = s.bench(&table, "");
    s.score(&frozen, &m, 0.9);
    let forget = |b: &tables::Benchmark| {
        let key = tables::Setting::KEY.eq(format!("benchmark_rows:{}", b.id));
        let gone = tables::Setting::query().filter(key).delete(&s.db);
        assert_eq!(gone.unwrap(), 1);
    };
    for (b, place, says) in [
        (&own, "before 1", "own"),
        (&taken, "before learned", "taken"),
        (&frozen, "before learned", "taken"),
    ] {
        forget(b);
        assert_eq!(s.places(b), [place]);
        assert_eq!(whose(b).as_deref(), Some(says));
    }
    // A table that changed since says nothing of what it had.
    forget(&own);
    let of = tables::Dataset::ID.eq(table.clone());
    let sets = vec![tables::Dataset::REFRESH_TIME.set(Some(own.create_time + minutes(1)))];
    let renewed = tables::Dataset::query().filter(of).update(&s.db, sets);
    assert_eq!(renewed.unwrap(), 1);
    assert_eq!(s.places(&own), ["before learned"]);

    s.ask("BenchmarkService/DeleteBenchmark", json!({ "id": own.id }));
    assert_eq!(whose(&own), None);
}

#[test]
fn a_dataset_shares_benchmarks_with_its_copies() {
    let _one = serial();
    let Some(s) = School::new("Copies") else {
        return;
    };
    let dataset = |name: &str, change: &dyn Fn(&mut tables::Dataset)| {
        let mut d = dataset(&s.team, name, 1, "2026-02-01T00:00:00Z");
        change(&mut d);
        d.insert(&s.db).unwrap();
        d.id
    };
    let bench = |of: &str, day: &str| {
        let mut b = tables::Benchmark {
            id: id(),
            create_time: at(day),
            name: "June".into(),
            team_id: Some(s.team.clone()),
            description: String::new(),
            dataset_id: of.into(),
            target: "churned".into(),
            kind: "class".into(),
            rows: 1,
            created_by: String::new(),
        };
        b.insert(&s.db).unwrap();
        b.id
    };
    let first = dataset("first", &|_| {});
    let copy = dataset("copy", &|_| {});
    let kept = dataset("kept", &|d| d.version_of = first.clone());
    let text = dataset("text", &|d| d.kind = 2);
    let apart = dataset("apart", &|_| {});
    let (one, two) = (id(), id());
    let taught = |table: &str, made: &str, base: &str, status: i32| {
        s.run_with(table, |r| {
            (r.model_id, r.base_model_id) = (made.into(), base.into());
            r.status = status;
        })
    };
    let ran = taught(&first, &one, "", SUCCEEDED);
    // The run that learns from the copy says so from the start.
    taught(&copy, "", &one, JobStatus::Running as i32);
    taught(&text, &one, "", SUCCEEDED);
    // One that made no model yet belongs to none.
    taught(&apart, "", "", JobStatus::Running as i32);
    taught(&first, "", "", JobStatus::Failed as i32);
    let june = bench(&first, "2026-02-02T00:00:00Z");

    let of = |table: &str| -> Vec<String> {
        kinetio::Runtime::new().unwrap().block_on(async {
            let db = AsyncPgDb::connect(&s.url).await.unwrap();
            let found = of_dataset(&db, table).await.unwrap();
            db.close();
            found.into_iter().map(|b| b.id).collect()
        })
    };
    for table in [&first, &copy, &kept] {
        assert_eq!(of(table), [june.as_str()]);
    }
    assert!(of(&apart).is_empty());
    assert!(of(&text).is_empty());

    // A copy of the copy, by another model, and a benchmark of its own.
    let further = dataset("further", &|_| {});
    taught(&copy, &two, "", SUCCEEDED);
    taught(&further, &two, &two, SUCCEEDED);
    let july = bench(&further, "2026-02-03T00:00:00Z");
    for table in [&first, &copy, &kept, &further] {
        assert_eq!(of(table), [june.as_str(), july.as_str()]);
    }

    // The first table goes with its runs. What the last run on its copies left
    // out still tells of its benchmark.
    type J = tables::TrainingJob;
    let gone = J::query().filter(J::DATASET_ID.is_in([first.clone(), copy.clone()]));
    gone.delete(&s.db).unwrap();
    assert_eq!(of(&further), [july.as_str()]);
    let told = s.run_with(&further, |r| {
        r.create_time = at("2026-03-02T00:00:00Z");
        r.report = json!({"kind": "class", "benchmarks": [june, july]});
    });
    assert_ne!(told, ran);
    assert_eq!(of(&further), [june.as_str(), july.as_str()]);
}

/// The whole way of a model whose examples are renewed while another one uses
/// them: it gets a copy of them, and learns none of the test's rows from it.
#[test]
fn a_renewed_copy_leaves_the_test_out_and_makes_the_model_honest() {
    let _one = serial();
    let Some(s) = School::new("Renewed") else {
        return;
    };
    let table = s.table("parcels", &parcels(0, 60));
    let run = s.ask(
        "TrainingService/CreateJob",
        json!({"name": "Late parcels", "architecture": "table-bayes", "datasetId": table, "settings": {}}),
    );
    let run = s.finished(run["job"]["id"].as_str().unwrap());
    assert!(run.report.get("benchmarks").is_none(), "{}", run.report);
    // Another model learned from the same table.
    s.run_with(&table, |r| r.model_id = id());
    let b = s.bench(&table, "");
    assert_eq!(b.rows, 12);
    let asked = s.ask(
        "BenchmarkService/ScoreModels",
        json!({"benchmarkId": b.id, "modelIds": [run.model_id]}),
    );
    assert_eq!(asked["scores"][0]["learned"], true, "{asked}");
    let page = s.scored(&b, |_| true);
    assert_eq!(page["scores"][0]["learned"], true, "{page}");
    assert!(page["scores"][0].get("rank").is_none(), "{page}");
    assert!(page["benchmark"].get("leaderName").is_none(), "{page}");

    let renewed = s.ask(
        "DatasetService/RenewExamples",
        json!({"modelId": run.model_id, "fileName": "newer.csv", "file": b64(&parcels(0, 80))}),
    );
    assert_eq!(renewed["ownCopy"], true, "{renewed}");
    let again = s.finished(renewed["job"]["id"].as_str().unwrap());
    assert_ne!(again.dataset_id, table);
    assert_eq!(again.report["benchmark"], 12, "{}", again.report);
    assert_eq!(again.report["benchmarks"], json!([b.id]));
    // It is scored on the test by itself, and honest now.
    let page = s.scored(&b, |score| score.get("learned").is_none());
    assert_eq!(page["scores"][0]["rank"], 1, "{page}");
    assert_eq!(page["benchmark"]["leaderName"], "Late parcels", "{page}");
}

#[test]
fn a_changed_query_leaves_the_test_out() {
    let _one = serial();
    let Some(s) = School::new("Queried") else {
        return;
    };
    let rows = |n: usize| {
        format!("select n as id, n % 9 + n % 2 * 90 as km, case n % 2 when 1 then 'yes' else 'no' end as late from generate_series(1, {n}) n")
    };
    let made = s.ask(
        "DatasetService/CreateDataset",
        json!({"name": "parcels", "kind": "DATASET_KIND_TABLE", "target": "late", "query": rows(60),
            "connection": {"driver": "postgres", "dsn": with_database(&s.url, "postgres")}}),
    );
    let table = made["dataset"]["id"].as_str().unwrap();
    let run = s.ask(
        "TrainingService/CreateJob",
        json!({"name": "Late parcels", "architecture": "table-bayes", "datasetId": table, "settings": {}}),
    );
    let run = s.finished(run["job"]["id"].as_str().unwrap());
    let b = s.bench(table, "");
    let again = s.ask(
        "ModelService/TeachAgain",
        json!({"modelId": run.model_id, "query": rows(80)}),
    );
    let again = s.finished(again["jobId"].as_str().unwrap());
    assert_ne!(again.dataset_id, table);
    assert_eq!(again.report["benchmark"], 12, "{}", again.report);
    // The first run may have scored what it made, too, if the benchmark was
    // there soon enough: that score was marked.
    let page = s.scored(&b, |score| score.get("learned").is_none());
    assert_eq!(page["scores"][0]["rank"], 1, "{page}");
}
