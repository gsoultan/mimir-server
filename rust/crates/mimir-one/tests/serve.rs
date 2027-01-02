// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A pack read from its folder and asked over HTTP.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use base64::prelude::{Engine, BASE64_STANDARD};
use flate2::read::GzDecoder;
use kinetio_http::client::Client;
use kinetio_http::{serve_on, Config, Shutdown};
use mimir_one::{App, Pack, INFO_FILE, MAX_QUESTION, WEIGHTS_FILE};
use serde_json::{json, Value};

fn unzip(name: &str) -> Vec<u8> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mimir-arch/testdata/models");
    let mut b = Vec::new();
    GzDecoder::new(fs::File::open(dir.join(name)).unwrap())
        .read_to_end(&mut b)
        .unwrap();
    b
}

/// A folder with a kept model's pack in it, and what the Go server was
/// asked of the model.
fn pack(name: &str, folder: &str) -> (PathBuf, Vec<Value>) {
    let about: Value = serde_json::from_slice(&unzip(&format!("{name}.json.gz"))).unwrap();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(folder);
    fs::create_dir_all(&dir).unwrap();
    let info = json!({"name": "Who leaves?", "model": {
        "id": "m1", "version": "v1", "architecture": about["arch"], "inputShape": about["shape"],
        "labels": about["labels"], "features": about["features"], "columns": about["columns"],
    }});
    fs::write(dir.join(INFO_FILE), info.to_string()).unwrap();
    fs::write(dir.join(WEIGHTS_FILE), unzip(&format!("{name}.mim.gz"))).unwrap();
    (dir, about["asked"].as_array().unwrap().clone())
}

/// Serves app on a free port while f runs, which gets its address.
fn serving<F: AsyncFnOnce(String) + Send + 'static>(app: App, f: F) {
    let stop = Shutdown::new();
    let (tx, rx) = mpsc::channel();
    let handle = stop.clone();
    let server = std::thread::spawn(move || {
        kinetio::Runtime::new().unwrap().block_on(async move {
            let listener = kinetio::net::TcpListener::bind("127.0.0.1:0").unwrap();
            tx.send(listener.local_addr().unwrap()).unwrap();
            let mut config = Config::default();
            config.max_body_size = MAX_QUESTION;
            serve_on(listener, app.router(), config, Some(handle))
                .await
                .unwrap();
        });
    });
    let addr = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    kinetio::Runtime::new()
        .unwrap()
        .block_on(f(format!("http://{addr}")));
    stop.shutdown();
    server.join().unwrap();
}

#[test]
fn a_pack_answers_over_http() {
    let (dir, asked) = pack("table-linear", "one-table");
    let app = App::new(Pack::read(&dir).unwrap(), "secret").unwrap();
    serving(app, async move |url| {
        let client = Client::new();
        let ask = async |token: &str, body: Value| {
            let r = client
                .post(&format!("{url}/predict"))
                .header("authorization", &format!("Bearer {token}"))
                .body(body.to_string())
                .send()
                .await
                .unwrap();
            let v: Value = serde_json::from_slice(r.body()).unwrap();
            (r.status().as_u16(), v)
        };
        let ok = client.get(&format!("{url}/healthz")).send().await.unwrap();
        assert_eq!(ok.body(), b"ok\n");
        let about = client.get(&format!("{url}/")).send().await.unwrap();
        assert_eq!(about.status().as_u16(), 401);
        let about = client
            .get(&format!("{url}/"))
            .header("authorization", "Bearer secret")
            .send()
            .await
            .unwrap();
        let about: Value = serde_json::from_slice(about.body()).unwrap();
        assert_eq!(about["name"], "Who leaves?");
        assert_eq!(about["type"], "table-linear");
        assert!(!about["columns"].as_array().unwrap().is_empty());

        let q = json!({"fields": asked[0]["fields"]});
        assert_eq!(ask("secre", q.clone()).await.0, 401);
        let (code, a) = ask("secret", q).await;
        assert_eq!((code, a["guesses"].as_array().unwrap().len()), (200, 2));
        let (code, a) = ask("secret", json!({"fields": {"nothing like it": "1"}})).await;
        assert_eq!(code, 400);
        assert!(a["error"].as_str().unwrap().contains("no column"));
        assert_eq!(ask("secret", json!({"photo": "?"})).await.0, 400);
        assert_eq!(ask("secret", json!("hello")).await.0, 400);
        let gone = client.get(&format!("{url}/predict")).send().await.unwrap();
        assert_eq!(gone.status().as_u16(), 405);
    });
}

#[test]
fn a_photo_is_sent_as_base64() {
    let (dir, asked) = pack("photo-cnn", "one-photo");
    let app = App::new(Pack::read(&dir).unwrap(), "").unwrap();
    serving(app, async move |url| {
        let client = Client::new();
        for q in asked {
            let photo = q["file"].as_str().unwrap();
            assert!(BASE64_STANDARD.decode(photo).is_ok());
            let r = client
                .post(&format!("{url}/predict"))
                .body(json!({"photo": photo, "topK": 1}).to_string())
                .send()
                .await
                .unwrap();
            let a: Value = serde_json::from_slice(r.body()).unwrap();
            assert_eq!(r.status().as_u16(), 200, "{a}");
            let [guess] = a["guesses"].as_array().unwrap().as_slice() else {
                panic!("not one guess: {a}");
            };
            // As sure as the Go server was.
            let said = q["output"].as_array().unwrap().iter();
            let said: Vec<f64> = said.map(|v| v.as_f64().unwrap()).collect();
            let all: f64 = said.iter().map(|v| v.exp()).sum();
            let most = said.iter().fold(f64::MIN, |a, b| a.max(*b)).exp() / all;
            let sure = guess["probability"].as_f64().unwrap();
            assert!((sure - most).abs() < 1e-4, "{a} where Go said {most}");
        }
    });
}

#[test]
fn a_folder_without_a_pack_says_what_is_missing() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("one-none");
    fs::create_dir_all(&dir).unwrap();
    let why = || Pack::read(&dir).unwrap_err().0;
    assert!(why().starts_with("no model.json in"));
    fs::write(dir.join(INFO_FILE), "{").unwrap();
    assert!(why().starts_with("model.json isn't readable"));
    fs::write(dir.join(INFO_FILE), r#"{"model": {}}"#).unwrap();
    assert_eq!(why(), "model.json doesn't name a model");
    fs::remove_file(dir.join(INFO_FILE)).unwrap();
}
