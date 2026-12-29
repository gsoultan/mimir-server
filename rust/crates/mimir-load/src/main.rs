// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Puts a running server under realistic traffic and reports how it held
//! up: requests a second, how long they took, errors, and the server's
//! memory from /metrics while it ran.
//!
//! It sets the server up (or signs in to it), makes -teams teams each with
//! an admin, an API key and the models it predicts with, and then for
//! -duration runs, all at once:
//!
//! - predictions: -predict callers per team and model, each sending the
//!   next request as soon as the last is answered;
//! - chat: -chat callers streaming answers from a language model (-lm, a
//!   GGUF or .mim file), with the time to the first token and tokens a
//!   second;
//! - training: -train jobs on a generated table, started at the beginning,
//!   so predictions and chat share the machine with them;
//! - the console: -browse callers per team listing models and runs signed
//!   in, as people with the web app open do.
//!
//! For the whole stack, it also starts workers of its own (-train-workers
//! and -serve-workers, run from -worker-bin), splits runs across them
//! (-group), keeps -train runs going all the time (-churn) with
//! -predict-trained callers asking the models they make, follows
//! -keep-learning jobs on a database table, and kills a worker every
//! -kill-every. -report-every prints how each stretch went, so a long soak
//! shows whether memory or times creep up.
//!
//! Each part is off when its count is 0. Point it at a server started
//! against an empty database, or one it set up before (same -owner-email
//! and -password):
//!
//! ```sh
//! MIMIR_SETUP_TOKEN=loadtest-setup-token ./bin/mimir-server -data /tmp/d -database-url postgres://...
//! mimir-load -server http://localhost:8080 -setup-token loadtest-setup-token -teams 8 -predict 4 -duration 1m
//! ```

mod call;
mod config;
mod fleet;
mod load;
mod prepare;
mod report;
mod say;
mod teach;

use std::future::Future;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kinetio::future::join;
use kinetio::time::timeout;
use kinetio_http::protobuf::Message;
use mimir_api::mimir::v1 as api;

use config::Config;
use fleet::Fleet;
use load::Part;
use report::Report;

fn main() -> ExitCode {
    let c = match Config::read(std::env::args().skip(1), |name| std::env::var(name).ok()) {
        Ok(Some(c)) => c,
        Ok(None) => {
            print!("{}", Config::usage());
            return ExitCode::SUCCESS;
        }
        Err(why) => {
            eprintln!("mimir-load: {why}\n{}", Config::usage());
            return ExitCode::from(2);
        }
    };
    // The load is all this program does, so what it reads stays for good.
    let c: &'static Config = Box::leak(Box::new(c));
    let ended = kinetio::try_block_on(run(c)).map_err(|e| e.to_string());
    match ended.and_then(|r| r) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("mimir-load: {why}");
            ExitCode::FAILURE
        }
    }
}

async fn run(c: &'static Config) -> Result<(), String> {
    let http = call::connections();
    let own = prepare::owner(&http, c).await?;
    // Workers first: a -role console answers nothing itself, so the teams'
    // models need somewhere to run before they are warmed.
    let fleet = if c.train_workers + c.serve_workers > 0 {
        Some(Fleet::start(&http, &own, c).await?)
    } else {
        None
    };
    // They are stopped however the load ends.
    let went = under_load(&http, &own, c, fleet.as_ref()).await;
    if let Some(f) = &fleet {
        f.stop(&http, &own).await;
    }
    went
}

async fn under_load(
    http: &kinetio_http::client::Client,
    own: &call::Caller,
    c: &'static Config,
    fleet: Option<&Fleet>,
) -> Result<(), String> {
    prepare::training(http, own, c).await?;
    eprintln!("preparing {} teams", c.teams);
    let all: &'static Report = Box::leak(Box::default());
    let mut parts = Vec::new();
    for i in 0..c.teams {
        let t = prepare::team(http, own, c, i)
            .await
            .map_err(|e| format!("team {i}: {e}"))?;
        for m in &t.models {
            // Every model is warmed once, so loading isn't counted.
            let q = load::question(m);
            let _: api::PredictResponse = t
                .app
                .call(http, "PredictService/Predict", &q)
                .await
                .map_err(|e| format!("warm {}: {e}", m.name))?;
            let part = Part::Predict {
                app: t.app.clone(),
                question: q.encode_to_vec().into(),
                went: all.part(&format!("predict {}", m.architecture)),
            };
            parts.extend(std::iter::repeat_n(part, c.predict));
        }
        let part = Part::Browse {
            session: t.session,
            went: all.part("console list"),
        };
        parts.extend(std::iter::repeat_n(part, c.browse));
    }
    if !c.lm.is_empty() && c.chat > 0 {
        let (model, app) = prepare::language_model(http, own, c)
            .await
            .map_err(|e| format!("language model: {e}"))?;
        let part = Part::Chat {
            app,
            model,
            tokens: c.chat_tokens,
            went: all.chats.clone(),
        };
        parts.extend(std::iter::repeat_n(part, c.chat));
    }
    let mut jobs = Vec::new();
    if c.train > 0 && !c.churn {
        jobs = teach::start(http, own, c)
            .await
            .map_err(|e| format!("training: {e}"))?;
    }
    let mut keepers = Vec::new();
    if c.keep_learning > 0 {
        keepers = teach::keep_learning(http, own, c)
            .await
            .map_err(|e| format!("keep learning: {e}"))?;
    }
    let pool = Arc::new(teach::Pool::default());
    let missed = Arc::new(AtomicUsize::new(0));
    if c.predict_trained > 0 {
        // The owner's key: the models runs make are the owner's.
        let part = Part::PredictTrained {
            app: prepare::key(http, own, "load trained").await?,
            pool: pool.clone(),
            went: all.part("predict trained"),
            missed: missed.clone(),
        };
        parts.extend(std::iter::repeat_n(part, c.predict_trained));
    }

    eprintln!("running for {}", say::spell(c.duration));
    let start = Instant::now();
    let threads = load::start(parts, c.duration);
    let flying = teach::Flying::default();
    let churning = async {
        if c.churn && c.train > 0 {
            teach::churn(http, own, c, &flying, &pool, &all.runs).await;
        }
    };
    let watching = async {
        if !keepers.is_empty() {
            teach::watch(http, own, &keepers, &pool, &all.runs).await;
        }
    };
    let killing = async {
        if let Some(f) = fleet {
            f.churn(c.kill_every).await;
        }
    };
    join(
        join(until(c.duration, churning), until(c.duration, watching)),
        join(
            until(c.duration, killing),
            join(
                until(c.duration, all.sample(http, c, fleet)),
                until(c.duration, all.stretches(c, start, fleet)),
            ),
        ),
    )
    .await;
    // The callers stop on time too, at the end of what they are doing.
    for t in threads {
        let _ = t.join();
    }
    let elapsed = start.elapsed();
    flying.cancel(http, own).await;
    let trained = teach::progress(http, own, &jobs).await;
    print!("{}", all.whole(c, elapsed, &trained));
    let n = missed.load(Ordering::Relaxed);
    if n > 0 {
        println!("predictions to a model deleted as they were sent (not counted above): {n}");
    }
    if let Some(f) = fleet {
        println!("workers:\n{}", f.lines().join("\n"));
    }
    Ok(())
}

/// Runs work for so long, and drops it where it is then.
async fn until(time: Duration, work: impl Future<Output = ()>) {
    let _ = timeout(time, work).await;
}
