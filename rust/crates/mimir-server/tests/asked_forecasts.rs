// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Order forecasts and models from a history asked about the rows of a
//! list, against the Go server's own answers to the same questions, with
//! the models it taught (testdata/asked_forecasts). Needs
//! MIMIR_TEST_DATABASE_URL; without it each test says so and passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use common::*;
use mimir_runtime::Cancel;
use mimir_server::accounts::service::Accounts;
use mimir_server::visits::asking::{ForecastAsker, Histories};
use mimir_server::visits::service::Visits;
use serde_json::{json, Value};

const DAY: &str = "2026-02-01T00:00:00Z";

fn unzip(name: &str) -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/asked_forecasts");
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(std::fs::File::open(dir.join(name)).unwrap())
        .read_to_end(&mut out)
        .unwrap();
    out
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

fn list<T: serde::de::DeserializeOwned>(v: &Value) -> Vec<T> {
    serde_json::from_value(v.clone()).unwrap()
}

/// A folder of a test's own, gone after it.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The team, the models and the forecasts the Go server had.
struct Home {
    db: PgDb,
    team: String,
    data: Folder,
    asked: Value,
    /// The ids of the forecasts and of their models, by the fixture's.
    ids: HashMap<String, String>,
}

fn model(team: &str, m: &Value) -> tables::MlModel {
    tables::MlModel {
        id: id(),
        name: text(&m["name"]),
        description: String::new(),
        architecture: text(&m["architecture"]),
        size_bytes: 10,
        sha256: text(&m["sha256"]),
        create_time: at(DAY),
        update_time: at(DAY),
        input_shape: list(&m["input_shape"]),
        labels: list(&m["labels"]),
        features: list(&m["features"]),
        job_id: String::new(),
        accuracy: 0.0,
        team_id: Some(team.into()),
        worker_id: String::new(),
        columns: m["columns"].clone(),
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

impl Home {
    fn new() -> Home {
        let db = PgDb::connect(&url_of_test()).unwrap();
        let mut team = tables::Team {
            id: id(),
            name: format!("Asked {}", id()),
            create_time: at(DAY),
        };
        team.insert(&db).unwrap();
        let data = Folder(std::env::temp_dir().join(format!("mimir-asked-{}", id())));
        for dir in ["models", "visit_forecasts"] {
            std::fs::create_dir_all(data.0.join(dir)).unwrap();
        }
        let mut h = Home {
            db,
            team: team.id,
            data,
            asked: serde_json::from_slice(&unzip("asked.json.gz")).unwrap(),
            ids: HashMap::new(),
        };
        h.add_models();
        h.add_forecasts();
        h
    }

    fn add_models(&mut self) {
        for (key, m) in self.asked["models"].as_object().unwrap() {
            let mut row = model(&self.team, m);
            row.insert(&self.db).unwrap();
            let file = self.data.0.join(format!("models/{}.mim", row.id));
            std::fs::write(file, unzip(&format!("{key}.mim.gz"))).unwrap();
            self.ids.insert(key.clone(), row.id);
        }
    }

    fn add_forecasts(&mut self) {
        let mut made = Vec::new();
        for (key, f) in self.asked["forecasts"].as_object().unwrap() {
            let mut row = self.forecast(f);
            row.insert(&self.db).unwrap();
            let from_history = f["spec"].as_object().is_some_and(|s| !s.is_empty());
            let files = if from_history { "history" } else { "orders" };
            for (what, csv) in self.asked[files].as_object().unwrap() {
                let file = format!("visit_forecasts/{}.{what}.csv", row.id);
                std::fs::write(self.data.0.join(file), text(csv)).unwrap();
            }
            made.push((key.clone(), row.id));
        }
        self.ids.extend(made);
    }

    fn forecast(&self, f: &Value) -> tables::VisitForecast {
        let of = |k: &str| {
            let key = text(&f[k]);
            self.ids.get(&key).cloned().unwrap_or_default()
        };
        let days = |k: &str| f[k].as_i64().unwrap();
        tables::VisitForecast {
            id: id(),
            create_time: at(DAY),
            name: text(&f["name"]),
            team_id: Some(self.team.clone()),
            driver: String::new(),
            dsn: String::new(),
            orders_query: String::new(),
            visits_query: String::new(),
            findings: f["findings"].clone(),
            chance_job_id: String::new(),
            amount_job_id: String::new(),
            chance_model_id: of("chance"),
            amount_model_id: of("amount"),
            error: String::new(),
            created_by: "vo@example.com".into(),
            taught_at: Some(at(DAY)),
            teaches: 1,
            repeat_seconds: 0,
            next_run: None,
            history_months: days("history_months"),
            proof: json!({}),
            connection_id: String::new(),
            promos_query: String::new(),
            days_off_query: String::new(),
            question: text(&f["question"]),
            recent_days: days("recent_days"),
            longer_days: days("longer_days"),
            average_days: days("average_days"),
            ahead_days: days("ahead_days"),
            spec: f["spec"].clone(),
        }
    }

    fn row(&self, key: &str) -> tables::VisitForecast {
        tables::VisitForecast::query()
            .filter(tables::VisitForecast::ID.eq(self.ids[key].clone()))
            .first(&self.db)
            .unwrap()
            .unwrap()
    }

    fn core(&self) -> (Core, Visits) {
        let shared = Shared::new(Some(url_of_test()), &self.data.0.display().to_string());
        let c = Core::new(&shared);
        let accounts = Accounts::new(c.db.clone(), c.log.clone(), None);
        let visits = Visits::new(c.db.clone(), None, shared.data.clone(), accounts.recorder());
        (c, visits)
    }
}

/// The columns and rows of a list.
fn table(csv: &str) -> (Vec<String>, Vec<Vec<String>>) {
    let mut lines = csv
        .lines()
        .map(|l| l.split(',').map(str::to_owned).collect::<Vec<_>>());
    (lines.next().unwrap(), lines.collect())
}

/// Whether two cells say the same, numbers to within a rounding: the last
/// place of a model's float32 answer may differ with the machine, which
/// can tip an amount of money, a whole number, to the next one, and what
/// is expected of them, up to 1.6 times the amount, with it.
fn same(a: &str, b: &str) -> bool {
    let (Ok(x), Ok(y)) = (a.parse::<f64>(), b.parse::<f64>()) else {
        return a == b;
    };
    let last = if y.abs() < 1000.0 { 1.5e-4 } else { 1.6 };
    (x - y).abs() <= f64::max(last, 2e-6 * y.abs())
}

fn check(q: &Value, header: &[String], asker: &ForecastAsker, got: &[mimir_server::asking::Cells]) {
    let columns: Vec<String> = list(&q["columns"]);
    // A question's columns take its name: "Q", then "Q chance".
    let named = asker.added.iter().enumerate().map(|(i, c)| match i {
        0 => "Q".to_owned(),
        i if i + 1 == asker.added.len() => c.clone(),
        _ => format!("Q {c}"),
    });
    let mine: Vec<String> = header.iter().cloned().chain(named).collect();
    assert_eq!(mine, columns, "{q}");
    let rows: Vec<Vec<String>> = list(&q["rows"]);
    assert_eq!(got.len(), rows.len());
    for (g, want) in got.iter().zip(&rows) {
        let want = &want[header.len()..];
        // Go puts the question's name before what went wrong.
        let cells = g.cells.iter().enumerate().map(|(i, c)| match i {
            i if i + 1 == g.cells.len() && !c.is_empty() => format!("Q: {c}"),
            _ => c.clone(),
        });
        let cells: Vec<String> = cells.collect();
        assert_eq!(cells.len(), want.len());
        assert!(
            cells.iter().zip(want).all(|(a, b)| same(a, b)),
            "{cells:?} for {want:?} of {}",
            q["forecast"]
        );
        assert_eq!(g.bad, !cells.last().unwrap().is_empty());
    }
}

#[test]
fn rows_are_answered_as_go_answers_them() {
    if url_of_test().is_empty() {
        eprintln!("skipped: MIMIR_TEST_DATABASE_URL is not set");
        return;
    }
    let h = Home::new();
    kinetio::try_block_on(async {
        let (c, visits) = h.core();
        let db = c.db.get().await.unwrap();
        let kept = Histories::default();
        let today = h.asked["today"].as_i64().unwrap();
        let mut answered = 0;
        for q in h.asked["asks"].as_array().unwrap() {
            let (header, rows) = table(q["csv"].as_str().unwrap());
            let matches: Vec<(String, String)> = q["matches"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.clone(), text(v)))
                .collect();
            let key = q["forecast"].as_str().unwrap();
            let f = kept.get(&visits, &h.row(key)).await.unwrap();
            let asker = match f.asker_on(today, "Q", &header, &matches) {
                Ok(a) => a,
                Err(why) => {
                    assert_eq!(Some(why.as_str()), q["error"].as_str(), "{q}");
                    continue;
                }
            };
            let engine = c.shelf.engine();
            let got = asker
                .ask(engine, &c.shelf, &db, &rows, &Cancel::new())
                .await;
            check(q, &header, &asker, &got);
            answered += got.len();

            let stop = Cancel::new();
            stop.cancel();
            let got = asker.ask(engine, &c.shelf, &db, &rows, &stop).await;
            assert_eq!(got.len(), rows.len());
            for g in got {
                assert_eq!(g.cells.last().unwrap(), "stopped");
                assert!(g.bad && g.cells.len() == asker.added.len());
            }
        }
        assert!(answered > 100, "{answered}");
    })
    .unwrap();
}

#[test]
fn a_forecast_is_read_once_and_again_when_it_was_taught() {
    if url_of_test().is_empty() {
        eprintln!("skipped: MIMIR_TEST_DATABASE_URL is not set");
        return;
    }
    let h = Home::new();
    kinetio::try_block_on(async {
        let (_, visits) = h.core();
        let kept = Arc::new(Histories::default());
        let row = h.row("chance");
        // Several at once wait for one reading.
        let mut going = Vec::new();
        for _ in 0..4 {
            let (kept, visits, row) = (kept.clone(), visits.clone(), row.clone());
            going.push(kinetio::spawn(async move {
                kept.get(&visits, &row).await.unwrap()
            }));
        }
        let mut read = Vec::new();
        for g in going {
            read.push(g.await.unwrap());
        }
        for f in &read {
            assert!(Arc::ptr_eq(f, &read[0]));
        }
        let again = kept.get(&visits, &row).await.unwrap();
        assert!(Arc::ptr_eq(&again, &read[0]));
        // Whoever gives up doesn't keep the others waiting.
        let taught = tables::VisitForecast {
            taught_at: Some(at("2026-03-01T00:00:00Z")),
            ..row.clone()
        };
        let brief = Duration::from_nanos(1);
        assert!(kinetio::time::timeout(brief, kept.get(&visits, &taught))
            .await
            .is_err());
        let fresh = kept.get(&visits, &taught).await.unwrap();
        assert!(!Arc::ptr_eq(&fresh, &read[0]));

        // What stands in the way is told in words.
        let untaught = tables::VisitForecast {
            chance_model_id: String::new(),
            taught_at: None,
            ..h.row("chance")
        };
        let why = |r: Result<_, String>| r.err().unwrap();
        assert_eq!(
            why(kept.get(&visits, &untaught).await),
            "Small will order isn't taught yet. Teach it, and use it once its model is made."
        );
        let mut both = h.row("both");
        both.amount_model_id = id();
        assert_eq!(
            why(kept.get(&visits, &both).await),
            "A model of the visit forecast Small orders was deleted. Teach it again."
        );
        both.amount_model_id = String::new();
        assert_eq!(
            why(kept.get(&visits, &both).await),
            "The visit forecast Small orders isn't taught yet. Teach it, and plan once both of its models are made."
        );
        let gone = h.data.0.join(format!("visit_forecasts/{}.log-0.csv", h.ids["yes"]));
        std::fs::remove_file(gone).unwrap();
        assert_eq!(
            why(kept.get(&visits, &h.row("yes")).await),
            "The uploaded invoices are gone. Make the model again with the files."
        );
    })
    .unwrap();
}
