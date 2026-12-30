// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! One model over HTTP, without the rest of the server: no database, no web
//! app, no accounts. The server writes a pack, a folder of [`INFO_FILE`] and
//! [`WEIGHTS_FILE`]; [`Pack::read`] reads it and [`App`] answers with it.

use std::fmt;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use base64::prelude::{Engine, BASE64_STANDARD};
use kinetio_http::routing::{get, post};
use kinetio_http::{Request, Response, Router, StatusCode};
use mimir_device::{Answer, Loaded, Model, Question};
use mimir_os::cpus;
use serde_json::{json, Value};

/// What a pack says of its model, as JSON.
pub const INFO_FILE: &str = "model.json";
/// The model's stored file.
pub const WEIGHTS_FILE: &str = "model.mim";

/// The most bytes of a question: room for a photo or a short sound.
pub const MAX_QUESTION: usize = 32 << 20;

/// A question that takes longer than this many microseconds is answered
/// beside the cores that serve, so they go on answering others.
const LONG: u64 = 500;

/// Why a pack can't be read or its model can't be loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// A model and what is known of it, as the server packed them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pack {
    pub name: String,
    pub description: String,
    pub model: Model,
    pub weights: Vec<u8>,
}

impl Pack {
    /// Reads the pack in folder dir.
    pub fn read(dir: &Path) -> Result<Pack, Error> {
        let read = |file: &str| {
            fs::read(dir.join(file))
                .map_err(|e| Error(format!("no {file} in {}: {e}", dir.display())))
        };
        let bad = |why: String| Error(format!("{INFO_FILE} isn't readable: {why}"));
        let info: Value =
            serde_json::from_slice(&read(INFO_FILE)?).map_err(|e| bad(e.to_string()))?;
        let model = Model::from_json(&info["model"]).map_err(|e| bad(e.0))?;
        if model.id.is_empty() || model.architecture.is_empty() {
            return Err(Error(format!("{INFO_FILE} doesn't name a model")));
        }
        let text = |k: &str| info[k].as_str().unwrap_or("").to_owned();
        Ok(Pack {
            name: text("name"),
            description: text("description"),
            model,
            weights: read(WEIGHTS_FILE)?,
        })
    }
}

/// The model in memory and how it answers over HTTP. Every core has a copy
/// of the one App.
#[derive(Clone)]
pub struct App(Arc<Inner>);

struct Inner {
    about: String,
    token: String,
    model: Loaded,
    /// How long the last answer took one thread, in microseconds.
    took: AtomicU64,
    /// Held while a photo, a sound or a long question is answered, so that it
    /// is one at a time: a photo unpacked may take half a gigabyte, which a
    /// small machine has once, and a long answer uses all its CPUs by itself.
    turn: Mutex<()>,
}

fn reply(status: StatusCode, v: &Value) -> Response {
    Response::json(format!("{v}\n")).status(status)
}

fn refuse(status: StatusCode, why: &str) -> Response {
    reply(status, &json!({ "error": why }))
}

/// Whether two secrets are the same, in a time that doesn't say how much of
/// them is.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (a, b)| d | (a ^ b)) == 0
}

/// Reads a question as sent, its photo and sound as base64.
fn question(body: &[u8]) -> Result<Question, String> {
    let v: Value =
        serde_json::from_slice(body).map_err(|e| format!("Send a question as JSON: {e}"))?;
    let mut q = Question::from_json(&v).map_err(|e| e.0)?;
    let file = |k: &str| match &v[k] {
        Value::Null => Ok(Vec::new()),
        f => f
            .as_str()
            .and_then(|f| BASE64_STANDARD.decode(f).ok())
            .ok_or_else(|| format!("Send a question as JSON: {k} isn't base64.")),
    };
    q.photo = file("photo")?;
    q.sound = file("sound")?;
    Ok(q)
}

impl App {
    /// Loads the pack's model. When token is set, questions must send it as
    /// a bearer token.
    pub fn new(p: Pack, token: &str) -> Result<App, Error> {
        let columns: Vec<Value> = p
            .model
            .columns
            .iter()
            .map(|c| {
                let mut v = json!({"name": c.name, "kind": c.kind});
                if !c.values.is_empty() {
                    v["values"] = json!(c.values);
                }
                v
            })
            .collect();
        let about = json!({
            "name": p.name, "description": p.description, "type": p.model.architecture,
            "columns": columns, "answers": p.model.labels, "ask": "POST /predict",
        });
        let model = Loaded::open(p.model, &p.weights).map_err(|e| Error(e.0))?;
        Ok(App(Arc::new(Inner {
            about: format!("{about}\n"),
            token: token.to_owned(),
            model,
            took: AtomicU64::new(0),
            turn: Mutex::new(()),
        })))
    }

    /// What it answers to, for one core.
    pub fn router(&self) -> Router {
        let (about, predict) = (self.clone(), self.clone());
        Router::new()
            .route(
                "/healthz",
                get(async |_: Request<'_>| Response::text("ok\n")),
            )
            .route("/", get(async move |req: Request<'_>| about.about(&req)))
            .route(
                "/predict",
                post(async move |req: Request<'_>| predict.predict(&req).await),
            )
    }

    /// Refuses a request without the token, when one is required.
    fn refused(&self, req: &Request<'_>) -> Option<Response> {
        let want = self.0.token.as_bytes();
        let sent = req
            .header("authorization")
            .and_then(|h| h.strip_prefix("Bearer "));
        if want.is_empty() || sent.is_some_and(|t| same(t.as_bytes(), want)) {
            return None;
        }
        Some(refuse(
            StatusCode::UNAUTHORIZED,
            "Send Authorization: Bearer <token>.",
        ))
    }

    fn about(&self, req: &Request<'_>) -> Response {
        self.refused(req)
            .unwrap_or_else(|| Response::json(self.0.about.clone()))
    }

    async fn predict(&self, req: &Request<'_>) -> Response {
        if let Some(no) = self.refused(req) {
            return no;
        }
        let q = match question(req.body()) {
            Ok(q) => q,
            Err(why) => return refuse(StatusCode::BAD_REQUEST, &why),
        };
        match self.answer(q).await {
            Ok(a) => reply(StatusCode::OK, &a.to_json()),
            Err(why) => refuse(StatusCode::BAD_REQUEST, &why),
        }
    }

    async fn answer(&self, q: Question) -> Result<Answer, String> {
        let long = self.0.took.load(Ordering::Relaxed) > LONG
            || !q.photo.is_empty()
            || !q.sound.is_empty();
        if !long {
            return self.ask(&q);
        }
        let app = self.clone();
        cpus::aside(move || {
            let _turn = app.0.turn.lock().unwrap_or_else(PoisonError::into_inner);
            app.ask(&q)
        })
        .await
    }

    fn ask(&self, q: &Question) -> Result<Answer, String> {
        let before = Duration::from_micros(self.0.took.load(Ordering::Relaxed));
        let (a, took) = cpus::compute(before, || self.0.model.ask(q));
        let took = u64::try_from(took.as_micros()).unwrap_or(u64::MAX);
        self.0.took.store(took, Ordering::Relaxed);
        a.map_err(|e| e.0)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::Read;
    use std::pin::pin;

    use flate2::read::GzDecoder;
    use kinetio::time::timeout;

    use super::*;

    fn unzip(name: &str) -> Vec<u8> {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mimir-arch/testdata/models");
        let mut b = Vec::new();
        let file = fs::File::open(dir.join(name)).unwrap();
        GzDecoder::new(file).read_to_end(&mut b).unwrap();
        b
    }

    #[test]
    #[allow(clippy::await_holding_lock)] // the turn another question has
    fn photos_are_answered_one_at_a_time() {
        let about: Value = serde_json::from_slice(&unzip("photo-cnn.json.gz")).unwrap();
        let model = json!({
            "id": "m1", "version": "v1", "architecture": about["arch"], "inputShape": about["shape"],
            "labels": about["labels"], "features": about["features"], "columns": about["columns"],
        });
        let app = App::new(
            Pack {
                model: Model::from_json(&model).unwrap(),
                weights: unzip("photo-cnn.mim.gz"),
                ..Pack::default()
            },
            "",
        )
        .unwrap();
        let photo = json!({"photo": about["asked"][0]["file"]}).to_string();
        kinetio::block_on(async {
            let turn = app.0.turn.lock().unwrap();
            let mut asked = pin!(app.answer(question(photo.as_bytes()).unwrap()));
            let soon = Duration::from_millis(30);
            assert!(timeout(soon, asked.as_mut()).await.is_err());
            drop(turn);
            let answer = timeout(Duration::from_secs(20), asked).await.unwrap();
            assert!(!answer.unwrap().guesses.is_empty());
        });
    }
}
