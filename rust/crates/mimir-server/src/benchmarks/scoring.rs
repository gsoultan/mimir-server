// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Scoring models on benchmarks: `ScoreModels`, and the scores a model a
//! run just made gets by itself. A model is asked each of a benchmark's
//! examples as a person would ask it, a few benchmarks at a time.
//!
//! What a server was still scoring when it stopped is marked as failed at
//! its next start ([`super::store::fail_unfinished`]).

use std::collections::HashMap;
use std::sync::LazyLock;
use std::time::Duration;

use kakarot::{grpcx, Ctx, Result};
use kinetio::time::timeout;
use mimir_api::mimir::v1 as pb;
use mimir_arch::ask::{encode, Files};
use mimir_data::schema::parse_number;
use mimir_runtime::Cancel;
use mimir_store as tables;
use mimir_training::jobs::JobStatus;
use mimir_training::score::Tally;
use mimir_training::Report;
use serde_json::Value;
use stormbreaker::aio::AsyncCrud as _;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::{Assign, Model as _};

use super::service::{self, fits, metric, score_proto, BenchmarkService};
use super::store;
use crate::accounts::store::new_id;
use crate::app::Core;
use crate::asking::{kind, reason, Engine, Ready};
use crate::auth::internal;
use crate::background::caught;
use crate::background::runs::BROKE;
use crate::csv;
use crate::datasets::store::customs;
use crate::db::Database;
use crate::predict::places::Places;
use crate::scorings::models::{self, caller, endpoint, invalid, NUMBER};
use crate::text::go_quote;
use crate::training::rows::doc;
use crate::{files, log};

/// How many scores are worked out at once, so that a big benchmark doesn't
/// crowd out the questions people ask. Go's `scoreSlots`.
const AT_ONCE: usize = 2;

/// How long one score may take. Go's `scoreTimeout`.
const LONGEST: Duration = Duration::from_secs(10 * 60);

/// How many examples are asked together.
const PAGE: usize = 128;

const UNREAD: &str = "The benchmark's rows can't be read.";

/// The places the cores and the teacher share.
static PLACES: LazyLock<Places> = LazyLock::new(|| Places::new(AT_ONCE));

type Score = tables::BenchmarkScore;

/// What models are scored with, on one core.
#[derive(Clone)]
pub struct Scoring {
    db: Database,
    engine: Engine,
}

impl Scoring {
    pub fn of(core: &Core) -> Scoring {
        Scoring {
            db: core.db.clone(),
            engine: core.shelf.engine().clone(),
        }
    }

    pub fn add_calls(self, svc: &grpcx::Service<BenchmarkService>) {
        let s = std::rc::Rc::new(self);
        svc.unary("ScoreModels", endpoint(&s, Scoring::score_models));
    }

    /// Go's `ScoreModels`: queues a score for each model asked for.
    async fn score_models(
        &self,
        ctx: Ctx,
        req: pb::ScoreModelsRequest,
    ) -> Result<pb::ScoreModelsResponse> {
        let p = caller(&ctx)?;
        let db = self.db.get().await.map_err(|e| internal("database", e))?;
        let b = service::owned(&db, p.team(), &req.benchmark_id).await?;
        if req.model_ids.is_empty() {
            return Err(invalid("Pick at least one model to score."));
        }
        let header = service::header(self.engine.data(), &b.id).await?;
        let customs = customs(&db).await?;
        let mut asked: Vec<tables::MlModel> = Vec::new();
        for id in &req.model_ids {
            let m = models::owned(&db, p, id).await?;
            if let Err(why) = fits(&b, &header, &m, &customs) {
                return Err(invalid(format!("{} can't take this test: {why}", m.name)));
            }
            if !asked.iter().any(|o| o.id == m.id) {
                asked.push(m);
            }
        }
        let mut out = pb::ScoreModelsResponse::default();
        for m in asked {
            let waiting = queue(&db, &b.id, &m).await?;
            out.scores.push(score_proto(&waiting, &m));
            self.later(waiting.id, b.clone(), m);
        }
        Ok(out)
    }

    /// Scores the model run `j` just made on the benchmarks frozen from the
    /// dataset it learned from, so that the leaderboard keeps up. Go's
    /// `ScoreOnBenchmarks`.
    pub async fn after(
        &self,
        db: &AsyncPgDb,
        j: &tables::TrainingJob,
        m: &tables::MlModel,
    ) -> Result<()> {
        let of = store::of_dataset(db, &j.dataset_id).await?;
        if of.is_empty() {
            return Ok(());
        }
        let customs = customs(db).await?;
        for b in of {
            if b.team_id != m.team_id {
                continue;
            }
            let Ok(header) = service::header(self.engine.data(), &b.id).await else {
                continue;
            };
            if fits(&b, &header, m, &customs).is_err() {
                continue;
            }
            match queue(db, &b.id, m).await {
                Ok(waiting) => self.later(waiting.id, b, m.clone()),
                Err(e) => warn("benchmark: couldn't queue a score", &b, m, &e.message),
            }
        }
        Ok(())
    }

    /// Works a score out on this core's time, once there is a place.
    fn later(&self, id: String, b: tables::Benchmark, m: tables::MlModel) {
        let s = self.clone();
        drop(kinetio::spawn(async move {
            let _place = PLACES.take().await;
            if let Err(e) = s.work_out(&id, &b, &m).await {
                warn("benchmark: couldn't store a score", &b, &m, &e.message);
            }
        }));
    }

    async fn work_out(&self, id: &str, b: &tables::Benchmark, m: &tables::MlModel) -> Result<()> {
        let db = self.db.get().await.map_err(|e| internal("database", e))?;
        let running = vec![Score::STATUS.set(JobStatus::Running as i32)];
        if !change(&db, id, running).await? {
            return Ok(()); // deleted meanwhile
        }
        let scored = timeout(LONGEST, self.score(&db, b, m));
        let scored = caught("scoring a model on a benchmark", scored).await;
        let sets = match scored {
            Some(Ok(Ok(r))) => {
                let r = doc(&r);
                vec![
                    Score::STATUS.set(JobStatus::Succeeded as i32),
                    Score::HEADLINE.set(headline(b, &r)),
                    Score::REPORT.set(r),
                    Score::ERROR.set(String::new()),
                ]
            }
            Some(Ok(Err(why))) => failed(why),
            Some(Err(_)) => failed("Scoring took longer than 10m0s and was stopped.".into()),
            None => failed(BROKE.into()),
        };
        let at = Score::SCORED_AT.set(Some(store::now()));
        let db = self.db.get().await.map_err(|e| internal("database", e))?;
        change(&db, id, sets.into_iter().chain([at]).collect()).await?;
        Ok(())
    }

    /// Asks the model each of the benchmark's examples and sums up how it
    /// did; the error says why it couldn't, for people.
    async fn score(
        &self,
        db: &AsyncPgDb,
        b: &tables::Benchmark,
        m: &tables::MlModel,
    ) -> Result<Report, String> {
        let Ok(Some(kind)) = kind(db, &m.architecture).await else {
            return Err(format!(
                "This model's type ({}) isn't available on this server anymore.",
                m.architecture
            ));
        };
        let ready = Ready::live(self.engine.data(), m, &kind);
        let table = files::read(store::path(self.engine.data(), &b.id)).await;
        let table = table.map_err(|_| UNREAD)?;
        let target = b.target.clone();
        let read = files::work(table.len(), move || examples(&table, &target));
        let mut left = read.await?;
        let mut tally = Tally::new(&kind, &ready.spec.labels).map_err(|e| e.to_string())?;
        let stop = Cancel::new();
        while !left.rows.is_empty() {
            let rest = left.rows.split_off(left.rows.len().min(PAGE));
            let page = std::mem::replace(&mut left.rows, rest);
            let (header, m) = (left.header.clone(), ready.clone());
            let read = files::aside(move || questions(&m, &header, page));
            // One that can't be read ends it, once those before were asked.
            let (inputs, wants, unread) = read.await;
            let answers = self.engine.answer_all(&ready, inputs, &stop).await;
            for (answer, want) in answers.into_iter().zip(wants) {
                let a = answer.map_err(|e| format!("The model couldn't answer: {e}"))?;
                if b.kind != NUMBER {
                    let added = tally.label(&a.output, &want);
                    added.map_err(|e| e.to_string())?;
                } else if let (Some(&v), Some(want)) = (a.output.first(), parse_number(&want)) {
                    tally.number(f64::from(v), want);
                }
            }
            if let Some(why) = unread {
                return Err(why);
            }
        }
        let mut r = tally.report();
        if r.examples == 0 {
            return Err("None of the benchmark's rows has an answer to score.".into());
        }
        r.size_bytes = m.size_bytes;
        Ok(r)
    }
}

/// A benchmark's examples: what its columns are called, and of each
/// example its row and its real answer.
#[derive(Debug, Default)]
struct Examples {
    header: Vec<String>,
    rows: Vec<(Vec<String>, String)>,
}

/// The examples in a benchmark's `table` that have an answer. A benchmark
/// holds ten thousand rows at most.
fn examples(table: &[u8], target: &str) -> Result<Examples, String> {
    let mut r = csv::Reader::new(table);
    r.trim_leading_space = true;
    r.fields_per_record = -1;
    let csv::Read::Record(header) = r.read() else {
        return Err(UNREAD.to_owned());
    };
    let Some(at) = header.iter().position(|h| h == target) else {
        return Err(format!("The benchmark has no {} column.", go_quote(target)));
    };
    let mut rows = Vec::new();
    loop {
        let mut row = match r.read() {
            csv::Read::Record(row) => row,
            csv::Read::Broken(_) => continue,
            csv::Read::End => return Ok(Examples { header, rows }),
        };
        // The answer goes, so that the model is never shown it.
        let real = row.get_mut(at).map(std::mem::take).unwrap_or_default();
        let real = real.trim();
        if !real.is_empty() {
            rows.push((row, real.to_owned()));
        }
    }
}

/// Examples as the model is asked them, with their real answers, up to the
/// first it can't be asked and why.
fn questions(
    m: &Ready,
    header: &[String],
    page: Vec<(Vec<String>, String)>,
) -> (Vec<Vec<f32>>, Vec<String>, Option<String>) {
    let (mut inputs, mut wants) = (Vec::new(), Vec::new());
    for (row, want) in page {
        let fields: HashMap<String, String> = header
            .iter()
            .zip(&row)
            .filter(|(h, _)| m.reads(h))
            .map(|(h, cell)| (h.clone(), cell.clone()))
            .collect();
        match encode(&m.kind, &m.columns, &m.features, &fields, Files::default()) {
            Ok(x) => {
                inputs.push(x);
                wants.push(want);
            }
            Err(e) => return (inputs, wants, Some(reason(&e))),
        }
    }
    (inputs, wants, None)
}

/// Marks a model as waiting to be scored on a benchmark, with the weights
/// it has now. One scored before keeps its row, started over. Go's
/// `QueueScore`.
async fn queue(db: &AsyncPgDb, benchmark: &str, m: &tables::MlModel) -> Result<Score> {
    let mut row = Score {
        id: new_id(),
        create_time: store::now(),
        benchmark_id: benchmark.to_owned(),
        model_id: m.id.clone(),
        weights_sha: m.sha256.clone(),
        status: JobStatus::Queued as i32,
        error: String::new(),
        report: Value::Object(serde_json::Map::new()),
        headline: 0.0,
        scored_at: None,
    };
    let failed = |e| internal("queue score", e);
    // An upsert can't name a key of two columns as what it conflicts on.
    match row.insert_async(db).await {
        Ok(()) => return Ok(row),
        Err(e) if is_taken(&e) => {}
        Err(e) => return Err(failed(e)),
    }
    let before = Score::query()
        .filter(Score::BENCHMARK_ID.eq(benchmark.to_owned()))
        .filter(Score::MODEL_ID.eq(m.id.clone()))
        .first_async(db)
        .await
        .map_err(failed)?;
    let Some(before) = before else {
        return Err(internal("queue score", "deleted meanwhile"));
    };
    row.id = before.id;
    let sets = vec![
        Score::CREATE_TIME.set(row.create_time),
        Score::WEIGHTS_SHA.set(row.weights_sha.clone()),
        Score::STATUS.set(row.status),
        Score::ERROR.set(String::new()),
        Score::REPORT.set(row.report.clone()),
        Score::HEADLINE.set(0.0),
        Score::SCORED_AT.set(None),
    ];
    change(db, &row.id, sets).await?;
    Ok(row)
}

fn is_taken(e: &stormbreaker::Error) -> bool {
    use stormbreaker::{ConstraintKind, Error};
    matches!(e, Error::Constraint(c) if matches!(c.kind, ConstraintKind::Unique))
}

/// Changes a score; false when there is none any more.
async fn change(db: &AsyncPgDb, id: &str, sets: Vec<Assign<Score>>) -> Result<bool> {
    let changed = Score::query()
        .filter(Score::ID.eq(id.to_owned()))
        .update_async(db, sets)
        .await;
    changed
        .map(|n| n > 0)
        .map_err(|e| internal("update score", e))
}

fn failed(why: String) -> Vec<Assign<Score>> {
    vec![
        Score::STATUS.set(JobStatus::Failed as i32),
        Score::ERROR.set(why),
    ]
}

/// The one number of a report its benchmark is ranked by. Go's
/// `headlineOf`.
fn headline(b: &tables::Benchmark, report: &Value) -> f64 {
    let part = match metric(b, Some(report)).0 {
        _ if b.kind == NUMBER => "mae",
        name if name.starts_with("balanced") => "macro_f1",
        _ => "accuracy",
    };
    report[part].as_f64().unwrap_or_default()
}

fn warn(what: &str, b: &tables::Benchmark, m: &tables::MlModel, why: &str) {
    let of = [
        ("benchmark_id", b.id.as_str().into()),
        ("model_id", m.id.as_str().into()),
        ("error", why.into()),
    ];
    log::warn(what, &of);
}
