// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Scoring models on benchmarks: each of a benchmark's rows is asked of the
//! model, and how it did is summed up for the leaderboard.
//!
//! A score waits in memory for its turn, so those a stopped server left are
//! marked as failed when it starts (`store::fail_unfinished`).

use crate::log;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kakarot::grpcx;
use kakarot::{Ctx, Endpoint, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::ask::{encode, Files};
use mimir_cluster::Bell;
use mimir_data::schema::parse_number;
use mimir_runtime::{Answer, Cancel};
use mimir_store as tables;
use mimir_training::score::Tally;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::learned::live;
use super::service::{fits, headline, score_proto, BenchmarkService, Benchmarks};
use super::store;
use crate::asking::{self, Engine, Fault, Ready};
use crate::background::insist::{end, insist};
use crate::background::{self, runs::BROKE, Stop};
use crate::csv;
use crate::datasets::store as datasets;
use crate::files::aside;
use crate::models::service::Models;
use crate::scorings::models::{caller, invalid, JOB_QUEUED, NUMBER};
use crate::text::go_quote;
use crate::training::rows::doc;

/// How long scoring one model on one benchmark may take.
const LIMIT: Duration = Duration::from_secs(10 * 60);
const TOO_LONG: &str = "Scoring took longer than 10m0s and was stopped.";

/// How many models are scored at once, so scoring doesn't crowd out
/// predictions.
const AT_ONCE: usize = 2;

/// How many rows are read for the model at a time, which bounds the numbers
/// in memory.
const PAGE: usize = 256;

/// What a benchmark whose file is gone or broken says.
const UNREAD: &str = "The benchmark's rows can't be read.";

/// The turns of a whole process, whichever core scores.
#[derive(Default)]
pub struct Turns {
    taken: AtomicUsize,
    free: Bell,
}

/// A turn, until it is dropped.
struct Mine<'a>(&'a Turns);

impl Turns {
    /// Waits for a turn. Each one before it ends within [`LIMIT`].
    async fn take(&self) -> Mine<'_> {
        loop {
            let heard = self.free.rings();
            let more = |n: usize| (n < AT_ONCE).then_some(n + 1);
            let (set, seen) = (Ordering::AcqRel, Ordering::Acquire);
            if self.taken.try_update(set, seen, more).is_ok() {
                return Mine(self);
            }
            self.free.after(heard).await;
        }
    }
}

impl Drop for Mine<'_> {
    fn drop(&mut self) {
        self.0.taken.fetch_sub(1, Ordering::AcqRel);
        self.0.free.ring();
    }
}

/// One core's part of it.
#[derive(Clone)]
pub struct Scoring {
    pub benchmarks: Benchmarks,
    pub models: Models,
    pub engine: Engine,
    pub turns: Arc<Turns>,
}

impl Scoring {
    /// Adds `ScoreModels` to `svc`.
    pub fn add_calls(&self, svc: &grpcx::Service<BenchmarkService>) {
        let s = self.clone();
        let call =
            async move |ctx: Ctx, req: pb::ScoreModelsRequest| s.score_models(ctx, req).await;
        svc.unary("ScoreModels", Endpoint::new(call));
    }

    /// Queues the models that can take the benchmark, none of them unless they
    /// all can.
    async fn score_models(
        &self,
        ctx: Ctx,
        req: pb::ScoreModelsRequest,
    ) -> Result<pb::ScoreModelsResponse> {
        let p = caller(&ctx)?;
        let db = self.models.db().await?;
        let b = self
            .benchmarks
            .owned(&db, p.team(), &req.benchmark_id)
            .await?;
        if req.model_ids.is_empty() {
            return Err(invalid("Pick at least one model to score."));
        }
        let header = self.benchmarks.header(&b.id).await?;
        let customs = datasets::customs(&db).await?;
        let mut ms: Vec<tables::MlModel> = Vec::new();
        for id in &req.model_ids {
            let m = self.models.get(&db, p, id).await?;
            fits(&b, &header, &m, &customs)
                .map_err(|why| invalid(format!("{} can't take this test: {why}", m.name)))?;
            if !ms.iter().any(|o| o.id == m.id) {
                ms.push(m);
            }
        }
        let mut judge = self.benchmarks.judge(&db);
        let learned = judge.learned(&b, ms.iter().map(live)).await?;
        let mut res = pb::ScoreModelsResponse::default();
        for m in ms {
            let queued = store::queue(&db, &b.id, &m.id, &m.sha256).await?;
            let mut shown = score_proto(&queued, &m, &learned);
            shown.status = crate::scorings::models::job_status(JOB_QUEUED);
            res.scores.push(shown);
            self.later(queued.id, b.clone(), m);
        }
        Ok(res)
    }

    /// Scores a model a run just made on the benchmarks frozen from the
    /// dataset it learned from, or from one that has the same rows, so the
    /// leaderboard keeps up. What goes wrong is logged.
    pub async fn on_benchmarks(&self, db: &AsyncPgDb, j: &tables::TrainingJob) {
        if j.model_id.is_empty() {
            return;
        }
        if let Err(e) = self.queue_all(db, &j.dataset_id, &j.model_id).await {
            log::warn(
                "benchmark: couldn't queue a score",
                &[
                    ("model_id", (&j.model_id).into()),
                    ("error", (&e.message).into()),
                ],
            );
        }
    }

    async fn queue_all(&self, db: &AsyncPgDb, dataset: &str, model: &str) -> Result<()> {
        let of = store::of_dataset(db, dataset).await?;
        if of.is_empty() {
            return Ok(());
        }
        let Some(m) = crate::models::store::model(db, model).await? else {
            return Ok(());
        };
        let customs = datasets::customs(db).await?;
        for b in of.into_iter().filter(|b| b.team_id == m.team_id) {
            // One whose rows can't be read has nothing to score on.
            let Ok(header) = self.benchmarks.header(&b.id).await else {
                continue;
            };
            if fits(&b, &header, &m, &customs).is_err() {
                continue;
            }
            let queued = store::queue(db, &b.id, &m.id, &m.sha256).await?;
            self.later(queued.id, b, m.clone());
        }
        Ok(())
    }

    /// Scores a model on a benchmark once it has a turn, as a task of this
    /// core.
    fn later(&self, id: String, b: tables::Benchmark, m: tables::MlModel) {
        let s = self.clone();
        drop(kinetio::spawn(async move {
            let _turn = s.turns.take().await;
            if let Err(e) = s.run(&id, b, m).await {
                log::warn(
                    "benchmark: couldn't store a score",
                    &[("id", (&id).into()), ("error", (&e.message).into())],
                );
            }
        }));
    }

    /// Scores a model on a benchmark and stores how it went, however long the
    /// database is away.
    async fn run(&self, id: &str, b: tables::Benchmark, m: tables::MlModel) -> Result<()> {
        // It ends with the server, not before.
        let (db, stop) = (self.models.database(), Stop::new());
        let begun = insist(db, &stop, async |db| store::set_running(db, id).await);
        if !begun.await.transpose()?.unwrap_or(false) {
            // The benchmark or the model was deleted meanwhile.
            return Ok(());
        }
        let (s, of) = (self.clone(), b.clone());
        let work = async move { s.score(&of, &m).await };
        let done = background::run("scoring a model on a benchmark", work).await;
        let done = done.unwrap_or_else(|| Err(BROKE.to_owned()));
        let mut done = done.map(|report| (headline(&b, &report), report));
        let write = async |db: &AsyncPgDb, done: &_| store::finish(db, id, done).await;
        // One it won't take is in the log.
        end(db, &stop, &mut done, write).await;
        Ok(())
    }

    /// Asks a model each of a benchmark's rows and sums up how it did, or says
    /// why it couldn't, for people.
    async fn score(
        &self,
        b: &tables::Benchmark,
        m: &tables::MlModel,
    ) -> std::result::Result<Value, String> {
        let until = Instant::now() + LIMIT;
        let db = self.models.db().await.map_err(|e| e.message)?;
        let kind = asking::kind(&db, &m.architecture).await;
        let Some(kind) = kind.map_err(|e| e.message)? else {
            return Err(format!(
                "This model's type ({}) isn't available on this server anymore.",
                m.architecture
            ));
        };
        let ready = Arc::new(Ready::live(self.engine.data(), m, &kind).await);
        let path = store::path(self.engine.data(), &b.id);
        let target = b.target.clone();
        let exam = Arc::new(aside(move || Exam::read(path, &target)).await?);
        let mut tally = Tally::new(&kind, &ready.spec.labels).map_err(|e| e.to_string())?;
        let stop = Cancel::until(until);
        let number = b.kind == NUMBER;
        for from in (0..exam.rows.len()).step_by(PAGE) {
            let (e, r) = (exam.clone(), ready.clone());
            let page = aside(move || e.page(&r, from)).await;
            let answers = self.engine.answer_all(&ready, page.inputs, &stop).await;
            let marked = aside(move || {
                let done = mark(&mut tally, number, answers, &page.truths, until);
                (tally, done)
            });
            let done;
            (tally, done) = marked.await;
            done?;
            if let Some(why) = page.bad {
                return Err(why);
            }
        }
        let mut report = aside(move || tally.report()).await;
        if report.examples == 0 {
            return Err("None of the benchmark's rows has an answer to score.".into());
        }
        report.size_bytes = m.size_bytes;
        Ok(doc(&report))
    }
}

/// Adds answers to the tally, up to the first that failed.
fn mark(
    tally: &mut Tally,
    number: bool,
    answers: Vec<std::result::Result<Answer, Fault>>,
    truths: &[String],
    until: Instant,
) -> std::result::Result<(), String> {
    for (answer, truth) in answers.into_iter().zip(truths) {
        let answer = match answer {
            Ok(a) => a,
            Err(_) if Instant::now() >= until => return Err(TOO_LONG.to_owned()),
            Err(e) => return Err(format!("The model couldn't answer: {e}")),
        };
        if !number {
            let added = tally.label(&answer.output, truth);
            added.map_err(|e| e.to_string())?;
        } else if let (Some(real), Some(guess)) = (parse_number(truth), answer.output.first()) {
            tally.number(f64::from(*guess), real);
        }
    }
    Ok(())
}

/// A benchmark's rows that have an answer. A benchmark holds
/// `MAX_BENCHMARK_ROWS` at most.
struct Exam {
    header: Vec<String>,
    /// Which column is the answer.
    target: usize,
    rows: Vec<Vec<String>>,
}

/// Some rows as a model reads them, and their real answers.
struct Page {
    inputs: Vec<Vec<f32>>,
    truths: Vec<String>,
    /// Why the row after these can't be asked, for people.
    bad: Option<String>,
}

impl Exam {
    fn read(path: PathBuf, target: &str) -> std::result::Result<Exam, String> {
        let b = std::fs::read(path).map_err(|_| UNREAD.to_owned())?;
        let mut r = csv::Reader::new(&b);
        (r.fields_per_record, r.trim_leading_space) = (-1, true);
        let csv::Read::Record(header) = r.read() else {
            return Err(UNREAD.to_owned());
        };
        let Some(at) = header.iter().position(|h| h == target) else {
            return Err(format!("The benchmark has no {} column.", go_quote(target)));
        };
        let answered = |row: &Vec<String>| row.get(at).is_some_and(|v| !v.trim().is_empty());
        let mut rows = Vec::new();
        loop {
            match r.read() {
                csv::Read::Record(row) if answered(&row) => rows.push(row),
                // One that can't be read is passed over.
                csv::Read::Record(_) | csv::Read::Broken(_) => {}
                csv::Read::End => break,
            }
        }
        Ok(Exam {
            header,
            target: at,
            rows,
        })
    }

    /// The [`PAGE`] rows after the first `from`.
    fn page(&self, m: &Ready, from: usize) -> Page {
        let mut page = Page {
            inputs: Vec::new(),
            truths: Vec::new(),
            bad: None,
        };
        let reads: Vec<(usize, &String)> = self
            .header
            .iter()
            .enumerate()
            .filter(|(i, h)| *i != self.target && m.reads(h))
            .collect();
        for row in self.rows.iter().skip(from).take(PAGE) {
            let cell = |(i, h): &(usize, &String)| Some(((*h).clone(), row.get(*i)?.clone()));
            let fields: HashMap<String, String> = reads.iter().filter_map(cell).collect();
            match encode(&m.kind, &m.columns, &m.features, &fields, Files::default()) {
                Ok(x) => page.inputs.push(x),
                Err(e) => {
                    page.bad = Some(asking::reason(&e));
                    break;
                }
            }
            let truth = row.get(self.target).map(|v| v.trim().to_owned());
            page.truths.push(truth.unwrap_or_default());
        }
        page
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn two_are_scored_at_once() {
        kinetio::block_on(async {
            let turns = Turns::default();
            let one = turns.take().await;
            let two = turns.take().await;
            let short = Duration::from_millis(20);
            assert!(kinetio::time::timeout(short, turns.take()).await.is_err());
            drop(one);
            let three = turns.take().await;
            drop((two, three));
            assert_eq!(turns.taken.load(Ordering::Relaxed), 0);
        });
    }

    #[test]
    fn rows_without_an_answer_are_passed_over() {
        let at = std::env::temp_dir().join(format!("mimir-exam-{}", uuid::Uuid::new_v4()));
        let read = |text: &str| {
            std::fs::write(&at, text).unwrap();
            Exam::read(at.clone(), "y")
        };
        let e = read("a,y\n1,no\n2, \n3\nx\"y,no\n4, yes \n").unwrap();
        assert_eq!((e.target, e.rows.len()), (1, 2));
        let first = e.rows.first().unwrap();
        assert_eq!(first, &["1", "no"]);
        assert_eq!(
            read("a,b\n1,2\n").err().unwrap(),
            "The benchmark has no \"y\" column."
        );
        assert_eq!(read("").err().unwrap(), UNREAD);
        std::fs::remove_file(&at).unwrap();
        assert_eq!(Exam::read(at, "y").err().unwrap(), UNREAD);
    }
}
