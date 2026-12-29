// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A model type someone wrote with the worker kit: described, taught and
//! asked like any other, on the worker that runs its code. Needs
//! MIMIR_TEST_DATABASE_URL; without it the test passes untried.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Instant;

use base64::Engine as _;
use common::*;
use mimir_worker::{
    About, Column, EpochResult, Predict, Prediction, Progress, Run, Stop, Train, TrainTask,
    Trained, Why, Worker,
};
use serde_json::{json, Value};

/// Says yes to a number above the mean of those that were yes and no.
struct Above;

fn csv(task: &TrainTask) -> Vec<Vec<&str>> {
    let text = std::str::from_utf8(&task.csv).unwrap();
    text.lines().map(|l| l.split(',').collect()).collect()
}

impl Train for Above {
    fn train(&self, task: &TrainTask, run: &Run) -> Result<Trained, String> {
        let rows = csv(task);
        let (head, rows) = rows.split_first().ok_or("an empty table")?;
        assert_eq!(head[1], task.target);
        let mean = |answer: &str| {
            let of = rows.iter().filter(|r| r[1] == answer);
            let all: Vec<f32> = of.map(|r| r[0].parse().unwrap()).collect();
            all.iter().sum::<f32>() / all.len() as f32
        };
        let line = (mean("yes") + mean("no")) / 2.0;
        let history = vec![EpochResult {
            epoch: 1,
            accuracy: 1.0,
            ..EpochResult::default()
        }];
        run.progress(Progress {
            epoch: 1,
            history: history.clone(),
            ..Progress::default()
        });
        Ok(Trained {
            weights: line.to_le_bytes().to_vec(),
            history,
            input_shape: vec![1, 1],
            labels: vec!["no".to_owned(), "yes".to_owned()],
            features: vec![head[0].to_owned()],
            columns: vec![Column {
                name: head[0].to_owned(),
                kind: "number".to_owned(),
                ..Column::default()
            }],
            ..Trained::default()
        })
    }
}

impl Predict for Above {
    type Loaded = f32;

    fn load(&self, about: &About, weights: Vec<u8>) -> Result<f32, String> {
        assert_eq!(about.labels, ["no", "yes"]);
        let line = weights.try_into().map_err(|_| "not a model of this type")?;
        Ok(f32::from_le_bytes(line))
    }

    fn predict(&self, line: &f32, _: &About, input: &[f32]) -> Result<Prediction, String> {
        let [asked] = input else {
            return Err(format!("it reads 1 number, not {}", input.len()));
        };
        let yes = if asked > line { 0.9 } else { 0.2 };
        Ok(Prediction {
            probabilities: vec![1.0 - yes, yes],
            ..Prediction::default()
        })
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !done() {
        assert!(Instant::now() < end, "still waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn a_model_of_ones_own_is_taught_and_asked() {
    let url = url_of_test();
    if url.is_empty() {
        return;
    }
    let _one = serial();
    let db = PgDb::connect(&url).unwrap();
    let team = team(&db, "Own model").id;
    let owner = user(&db, &team, &format!("own-{}@example.com", id()), 4, "");
    let (_, cookie) = session(&db, &owner);
    let data = std::env::temp_dir().join(format!("mimir-rs-own-{}", id()));
    std::fs::create_dir_all(data.join("datasets")).unwrap();
    let shared = alone(url, &data);
    let teaching = shared.teacher.start(&shared).unwrap();
    let running = serve(shared);
    let addr = running.addr;
    let headers = [("cookie", cookie.as_str()), ("user-agent", CHROME)];
    let ask = |method: &str, req: Value| {
        let (status, body) = call(addr, method, &req.to_string(), &headers);
        assert_eq!(status, StatusCode::OK, "{method}: {body}");
        json(&body)
    };

    let name = format!("above-{}", &id()[24..]);
    ask(
        "ModelService/SaveArchitecture",
        json!({"name": name, "title": "Above", "input": "table", "output": "class"}),
    );
    let made = ask("WorkerService/CreateWorker", json!({ "name": name }));
    let (worker, token) = (made["worker"]["id"].clone(), made["token"].clone());

    let stop = Stop::new();
    let (told, called, kept) = (stop.clone(), name.clone(), data.join("worker"));
    let machine = std::thread::spawn(move || {
        let worker = Worker::new(&format!("http://{addr}"), token.as_str().unwrap())
            .with(|config| config.data = kept)
            .predicts(&called, Above)
            .trains(&called, Above);
        kinetio::block_on(worker.run_until(&told))
    });
    let online = || {
        let list = ask("WorkerService/ListWorkers", json!({}));
        let all = list["workers"].as_array().unwrap().clone();
        all.into_iter().find(|w| w["id"] == worker).unwrap()
    };
    until("the worker to join", || online()["online"] == true);
    let shown = online();
    assert_eq!(shown["architectures"], json!([name]));
    assert_eq!(shown["trains"], true);

    let table: String = (0..60)
        .map(|n| format!("{n},{}\n", if n < 30 { "no" } else { "yes" }))
        .collect();
    let file = base64::engine::general_purpose::STANDARD.encode(format!("size,big\n{table}"));
    let made = ask(
        "DatasetService/CreateDataset",
        json!({"name": "Sizes", "kind": "DATASET_KIND_TABLE", "csv": file, "target": "big"}),
    );
    let made = ask(
        "TrainingService/CreateJob",
        json!({"name": "Above run", "architecture": name, "datasetId": made["dataset"]["id"]}),
    );
    let run = json!({"id": made["job"]["id"]});
    let mut job = Value::Null;
    until("the run", || {
        job = ask("TrainingService/GetJob", run.clone())["job"].take();
        !["JOB_STATUS_QUEUED", "JOB_STATUS_RUNNING"].contains(&job["status"].as_str().unwrap())
    });
    assert_eq!(job["status"], "JOB_STATUS_SUCCEEDED", "{job}");

    let model = &job["modelId"];
    for (size, big) in [("12", "no"), ("50", "yes")] {
        let said = ask(
            "PredictService/Predict",
            json!({"modelId": model, "fields": {"size": size}}),
        );
        assert_eq!(said["guesses"][0]["label"], big, "{said}");
    }

    stop.stop(Why::Asked);
    assert_eq!(machine.join().unwrap(), Ok(Why::Asked));
    until("the worker to leave", || online()["online"] != true);
    drop(running);
    assert!(teaching.finish(mimir_server::training::LEAVE));
    let _ = std::fs::remove_dir_all(&data);
}
