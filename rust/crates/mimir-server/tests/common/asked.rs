// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Order forecasts and models from a history that the Go server taught
//! (testdata/asked_forecasts), kept for a team of a test's own.

use std::collections::HashMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use mimir_server::accounts::service::Accounts;
use mimir_server::visits::service::Visits;
use serde_json::{json, Value};

use super::*;

const DAY: &str = "2026-02-01T00:00:00Z";

fn unzip(name: &str) -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/asked_forecasts");
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(std::fs::File::open(dir.join(name)).unwrap())
        .read_to_end(&mut out)
        .unwrap();
    out
}

pub fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_owned()
}

pub fn list<T: serde::de::DeserializeOwned>(v: &Value) -> Vec<T> {
    serde_json::from_value(v.clone()).unwrap()
}

/// A folder of a test's own, gone after it.
pub struct Folder(pub PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The team, the models and the forecasts the Go server had.
pub struct Home {
    pub db: PgDb,
    pub team: String,
    pub data: Folder,
    pub asked: Value,
    /// The ids of the forecasts and of their models, by the fixture's.
    pub ids: HashMap<String, String>,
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
        piece: 0,
        shown: 0,
    }
}

impl Home {
    pub fn new() -> Home {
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

    pub fn row(&self, key: &str) -> tables::VisitForecast {
        tables::VisitForecast::query()
            .filter(tables::VisitForecast::ID.eq(self.ids[key].clone()))
            .first(&self.db)
            .unwrap()
            .unwrap()
    }

    pub fn core(&self) -> (Core, Visits) {
        let shared = Shared::new(Some(url_of_test()), &self.data.0.display().to_string());
        let c = Core::new(&shared);
        let accounts = Accounts::new(c.db.clone(), c.log.clone(), None);
        let visits = Visits::new(c.db.clone(), None, shared.data.clone(), accounts.recorder());
        (c, visits)
    }
}
