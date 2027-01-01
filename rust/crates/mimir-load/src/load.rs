// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The callers, each sending its next request as soon as the last is
//! answered, spread over a thread per core.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use kinetio::time::{sleep, timeout};
use kinetio_http::client::Client;
use kinetio_http::grpc::{Channel, Status};
use kinetio_http::protobuf::Message;
use mimir_api::mimir::v1 as api;
use mimir_data::gorand::{Pcg, Rand};

use crate::call::{connections, Caller, Failed};
use crate::prepare::stamp;
use crate::say::{lock, Chats, Recorder};
use crate::teach::Pool;

const PREDICT: &str = "PredictService/Predict";

/// What the chats ask.
const ASKED: [&str; 4] = [
    "Write a short story about a lighthouse keeper.",
    "Explain how a bicycle stays upright.",
    "List five things to pack for a hike.",
    "What makes bread rise?",
];

/// One caller.
#[derive(Clone)]
pub enum Part {
    /// Asks a model the same question over and over.
    Predict {
        app: Caller,
        question: Arc<[u8]>,
        went: Arc<Recorder>,
    },
    /// Looks at the lists of models and runs, a second each.
    Browse {
        session: Caller,
        went: Arc<Recorder>,
    },
    /// Chats with a language model.
    Chat {
        app: Caller,
        model: String,
        tokens: usize,
        went: Arc<Chats>,
    },
    /// Asks the models runs make during the load, a table row at a time.
    PredictTrained {
        app: Caller,
        pool: Arc<Pool>,
        went: Arc<Recorder>,
        /// Questions to a model deleted as they were sent.
        missed: Arc<AtomicUsize>,
    },
}

/// Runs parts for a while, on as many threads as the machine has cores.
pub fn start(parts: Vec<Part>, during: Duration) -> Vec<JoinHandle<()>> {
    let threads = mimir_os::cpus::count();
    (0..threads.min(parts.len()))
        .map(|t| {
            let mine: Vec<Part> = parts.iter().skip(t).step_by(threads).cloned().collect();
            std::thread::spawn(move || {
                let run = kinetio::try_block_on(async move {
                    let http = connections();
                    let mut all = kinetio::JoinSet::new();
                    for part in mine {
                        let http = http.clone();
                        all.spawn(async move {
                            // Ending drops the request in flight, which is
                            // then counted nowhere.
                            let _ = timeout(during, part.go(&http)).await;
                        });
                    }
                    all.join_all().await;
                });
                if let Err(e) = run {
                    eprintln!("a thread of callers didn't start: {e}");
                }
            })
        })
        .collect()
}

/// A question of made up numbers for a model.
pub fn question(m: &api::Model) -> api::PredictRequest {
    let n: i64 = m.input_shape.iter().product();
    let mut r = luck();
    let values = (0..n.max(0)).map(|_| r.float64() as f32).collect();
    api::PredictRequest {
        model_id: m.id.clone(),
        input: Some(api::Tensor {
            values,
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// Random numbers, others each time.
pub fn luck() -> Rand {
    let n = stamp();
    Rand::new(Pcg::new(n as u64, std::process::id().into()))
}

/// A made up row with the columns m reads.
fn row(m: &api::Model, r: &mut Rand) -> HashMap<String, String> {
    m.columns
        .iter()
        .filter_map(|c| {
            let v = match c.values.len() {
                0 if c.kind == "number" => format!("{:.3}", r.norm_float64()),
                0 => return None,
                n => c.values.get(r.int_n(n))?.clone(),
            };
            Some((c.name.clone(), v))
        })
        .collect()
}

/// A line to chat over, on which each chat says who asks.
pub async fn line(app: &Caller) -> Result<Channel, Failed> {
    let to = Channel::connect(app.server()).await.map_err(failed)?;
    match app.proof() {
        Some((name, value)) => to.with_metadata(name, value).map_err(failed),
        None => Ok(to),
    }
}

fn failed(s: Status) -> Failed {
    // NotFound as Connect spells it, not_found.
    let mut code = String::new();
    for c in format!("{:?}", s.code()).chars() {
        if c.is_ascii_uppercase() && !code.is_empty() {
            code.push('_');
        }
        code.push(c.to_ascii_lowercase());
    }
    Failed {
        code,
        message: s.message().to_owned(),
    }
}

/// Asks a language model and reads its whole answer: how long the first
/// piece took, and how many tokens there were.
pub async fn chat(
    to: &Channel,
    model: &str,
    asked: &str,
    tokens: usize,
) -> Result<(Duration, i32), Failed> {
    let q = api::ChatRequest {
        model_id: model.to_owned(),
        messages: vec![api::ChatMessage {
            role: "user".into(),
            content: asked.to_owned(),
        }],
        max_tokens: tokens as i32,
        temperature: Some(0.8),
        ..Default::default()
    };
    let start = Instant::now();
    let mut said = to
        .server_streaming::<_, api::ChatResponse>("/mimir.v1.PredictService/Chat", &q)
        .await
        .map_err(failed)?;
    let (mut first, mut n) = (None, 0);
    while let Some(piece) = said.message().await.map_err(failed)? {
        first.get_or_insert_with(|| start.elapsed());
        if piece.done {
            n = piece.generated_tokens;
        }
    }
    Ok((first.unwrap_or_default(), n))
}

impl Part {
    async fn go(self, http: &Client) {
        match self {
            Part::Predict {
                app,
                question,
                went,
            } => loop {
                let start = Instant::now();
                let r = app
                    .send::<api::PredictResponse>(http, PREDICT, question.to_vec())
                    .await;
                went.add(start.elapsed(), &r);
                breathe(&r).await;
            },
            Part::Browse { session, went } => loop {
                let start = Instant::now();
                let r = browse(&session, http).await;
                went.add(start.elapsed(), &r);
                // People look at a page for a while before the next.
                sleep(Duration::from_secs(1)).await;
            },
            Part::Chat {
                app,
                model,
                tokens,
                went,
            } => {
                let mut r = luck();
                let to = loop {
                    let to = line(&app).await;
                    breathe(&to).await;
                    if let Ok(to) = to {
                        break to;
                    }
                };
                loop {
                    let start = Instant::now();
                    let asked = ASKED.get(r.int_n(ASKED.len())).copied().unwrap_or("Hello");
                    let got = chat(&to, &model, asked, tokens).await;
                    breathe(&got).await;
                    let mut now = lock(&went.0);
                    match got {
                        Ok((first, n)) => {
                            now.first.push(first);
                            now.whole.push(start.elapsed());
                            now.tokens += i64::from(n);
                        }
                        Err(e) => *now.errors.entry(e.to_string()).or_default() += 1,
                    }
                }
            }
            Part::PredictTrained {
                app,
                pool,
                went,
                missed,
            } => {
                let mut r = luck();
                loop {
                    let Some(m) = pool.pick(&mut r) else {
                        sleep(Duration::from_secs(1)).await;
                        continue;
                    };
                    let q = api::PredictRequest {
                        model_id: m.id.clone(),
                        fields: row(&m, &mut r),
                        ..Default::default()
                    };
                    let start = Instant::now();
                    let got = app
                        .send::<api::PredictResponse>(http, PREDICT, q.encode_to_vec())
                        .await;
                    if matches!(&got, Err(e) if e.code == "not_found") {
                        // Deleted between the pick and the answer.
                        missed.fetch_add(1, Ordering::Relaxed);
                        continue;
                    }
                    went.add(start.elapsed(), &got);
                    breathe(&got).await;
                }
            }
        }
    }
}

/// Waits a moment after a call nothing answered, so a server that is down
/// isn't asked as fast as the machine can.
async fn breathe<T>(went: &Result<T, Failed>) {
    if matches!(went, Err(e) if e.code.is_empty() || e.code == "unavailable") {
        sleep(Duration::from_millis(100)).await;
    }
}

/// Looks at the lists as the web app does.
async fn browse(session: &Caller, http: &Client) -> Result<(), Failed> {
    let q = api::ListModelsRequest { brief: true };
    let _: api::ListModelsResponse = session.call(http, "ModelService/ListModels", &q).await?;
    let q = api::ListJobsRequest { brief: true };
    let _: api::ListJobsResponse = session.call(http, "TrainingService/ListJobs", &q).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_fit_the_model() {
        let column = |name: &str, kind: &str, values: &[&str]| api::Column {
            name: name.into(),
            kind: kind.into(),
            values: values.iter().map(|&v| v.to_owned()).collect(),
            ..Default::default()
        };
        let m = api::Model {
            id: "m1".into(),
            input_shape: vec![2, 3],
            columns: vec![
                column("n", "number", &[]),
                column("plan", "category", &["free", "team"]),
                column("note", "text", &[]),
            ],
            ..Default::default()
        };
        let q = question(&m);
        assert_eq!(q.input.map(|t| t.values.len()), Some(6));
        let r = row(&m, &mut luck());
        assert_eq!(r.len(), 2);
        assert!(r.get("n").is_some_and(|v| v.parse::<f64>().is_ok()));
        assert!(r.get("plan").is_some_and(|v| v == "free" || v == "team"));
    }
}
