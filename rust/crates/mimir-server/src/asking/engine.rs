// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The engine: the loaded models of this process and the workers' pool.

use std::collections::HashMap;
use std::fmt;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use kinetio::future::{select, Either};
use kinetio::sync::oneshot;
use kinetio::time::sleep_until;
use mimir_arch::registry::output;
use mimir_cluster::{Pool, Question};
use mimir_runtime::{Answer, Cache, Cancel, Reply};

use super::model::Ready;
use super::pullers::Pullers;
use crate::files;
use crate::workers::warm::weights;

/// How many bytes of models stay loaded.
pub const DEFAULT_CACHE_BYTES: u64 = 4 << 30;
/// How long one answer may take, loading the model included.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// How many questions of one list wait for a model of this process at once:
/// enough to answer them many at a time, few enough for the last of them to
/// be in time.
const HERE_AT_ONCE: usize = 256;
/// How many of them workers are sent at once.
const AWAY_AT_ONCE: usize = 16;

/// What an engine is made of.
pub struct Options {
    /// The data folder, whose models/ holds the weights.
    pub data: String,
    /// Whether this process runs models itself, or leaves them all to
    /// workers.
    pub local: bool,
    /// How long one answer may take.
    pub timeout: Duration,
    /// How many bytes of models stay loaded; 0 for no limit.
    pub cache_bytes: u64,
    /// The connected workers; none when this server takes none.
    pub pool: Option<Pool>,
}

impl Options {
    /// A server that runs its own models, with the usual limits.
    pub fn here(data: impl Into<String>) -> Options {
        Options {
            data: data.into(),
            local: true,
            timeout: DEFAULT_TIMEOUT,
            cache_bytes: DEFAULT_CACHE_BYTES,
            pool: None,
        }
    }
}

/// Those who wait for one load to end.
type Waiting = Vec<oneshot::Sender<()>>;

struct Inner {
    data: String,
    local: bool,
    timeout: Duration,
    cache: Cache,
    pool: Option<Pool>,
    /// The loads going on, by model and weights: whoever needs one waits
    /// for it without a thread of its own.
    loading: Mutex<HashMap<(String, String), Waiting>>,
    pullers: Pullers,
}

/// The models of this server, shared by all its cores.
#[derive(Clone)]
pub struct Engine(Arc<Inner>);

/// Why a model gave no answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    /// The model here couldn't answer.
    Model(mimir_runtime::Error),
    /// A worker couldn't.
    Worker {
        name: String,
        error: mimir_cluster::Error,
    },
    /// Nothing that can run it is there.
    Nobody,
    /// It took longer than it may.
    TimedOut,
}

impl fmt::Display for Fault {
    /// What people are told.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Fault::Model(e) => e.fmt(f),
            Fault::Worker { error, .. } => error.fmt(f),
            Fault::Nobody => f.write_str("no worker that can run it is connected"),
            Fault::TimedOut => f.write_str("context deadline exceeded"),
        }
    }
}

impl std::error::Error for Fault {}

impl From<mimir_runtime::Error> for Fault {
    fn from(e: mimir_runtime::Error) -> Fault {
        match e {
            mimir_runtime::Error::DeadlineExceeded => Fault::TimedOut,
            e => Fault::Model(e),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Takes questions back when whoever asked them is gone: the word to stop
/// is given when this is dropped.
pub struct Stopping(pub Cancel);

impl Drop for Stopping {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// Lets go those who wait for a load, however it ended.
struct Loading<'a> {
    engine: &'a Engine,
    key: (String, String),
}

impl Drop for Loading<'_> {
    fn drop(&mut self) {
        // Dropped, the senders wake whoever waits on them.
        let waiting = lock(&self.engine.0.loading).remove(&self.key);
        drop(waiting);
    }
}

impl Engine {
    pub fn new(o: Options) -> Engine {
        Engine(Arc::new(Inner {
            data: o.data,
            local: o.local,
            timeout: if o.timeout.is_zero() {
                DEFAULT_TIMEOUT
            } else {
                o.timeout
            },
            cache: Cache::new(o.cache_bytes),
            pool: o.pool,
            loading: Mutex::default(),
            pullers: Pullers::default(),
        }))
    }

    /// The models loaded here.
    pub fn cache(&self) -> &Cache {
        &self.0.cache
    }

    pub fn pool(&self) -> Option<&Pool> {
        self.0.pool.as_ref()
    }

    /// Whether this process runs models itself.
    pub fn local(&self) -> bool {
        self.0.local
    }

    /// The models that pull details out of text, read so far.
    pub(super) fn pullers(&self) -> &Pullers {
        &self.0.pullers
    }

    /// The data folder.
    pub fn data(&self) -> &str {
        &self.0.data
    }

    /// How long one answer may take.
    pub fn timeout(&self) -> Duration {
        self.0.timeout
    }

    /// The pool, when it is the one to ask this model: this server runs no
    /// models itself, or the model runs on one worker, or it is a person's
    /// own code, which only workers run.
    fn away(&self, m: &Ready) -> Option<&Pool> {
        let away = !self.0.local || m.pinned() || m.kind.custom;
        self.0.pool.as_ref().filter(|_| away)
    }

    /// Whether this process may run the model.
    fn may_run(&self, m: &Ready) -> bool {
        self.0.local && !m.pinned() && !m.kind.custom
    }

    /// The model's answer to one question, its numbers as
    /// `mimir_arch::ask::encode` lays them out, by `until`.
    pub async fn answer(
        &self,
        m: &Ready,
        input: Vec<f32>,
        until: Instant,
    ) -> Result<Answer, Fault> {
        if let Some(pool) = self.away(m) {
            // Boxed: it is large, and every question answered here would make
            // room for it.
            if let Some(a) = Box::pin(self.there(pool, m, &input, until)).await? {
                return Ok(a);
            }
        }
        if !self.may_run(m) {
            return Err(Fault::Nobody);
        }
        let asking = Stopping(Cancel::until(until));
        let reply = self.ask(m, &input, &asking.0).await?;
        by(until, reply).await
    }

    /// Asks a worker; `None` when none of them can run it.
    async fn there(
        &self,
        pool: &Pool,
        m: &Ready,
        input: &[f32],
        until: Instant,
    ) -> Result<Option<Answer>, Fault> {
        let shape: Vec<i64> = m
            .spec
            .input_shape
            .iter()
            .map(|&d| i64::try_from(d).unwrap_or(i64::MAX))
            .collect();
        let q = Question {
            model_id: &m.key,
            version: &m.weights,
            worker_id: &m.worker_id,
            architecture: &m.kind.name,
            input_shape: &shape,
            labels: &m.spec.labels,
            input,
        };
        let weights = async || weights(m.file.clone()).await;
        match pool.predict(&q, until, weights).await {
            Ok(a) => Ok(a.map(|a| Answer {
                output: a.output,
                probability: a.probabilities,
            })),
            Err(f) if f.error == mimir_cluster::Error::TimedOut => Err(Fault::TimedOut),
            Err(f) => Err(Fault::Worker {
                name: f.worker,
                error: f.error,
            }),
        }
    }

    /// Hands the question to the model here, loading it first when it isn't
    /// in memory.
    async fn ask(&self, m: &Ready, input: &[f32], cancel: &Cancel) -> Result<Asked, Fault> {
        // Another model may push this one out between its loading and the
        // question, though hardly twice in a row.
        for _ in 0..3 {
            let asked = self.0.cache.ask(cancel, &m.key, &m.weights, &m.spec, input);
            match asked {
                Some(reply) => return Ok(Asked::Waiting(reply?)),
                None => Box::pin(self.load(m, cancel)).await?,
            }
        }
        let (engine, m, input, cancel) = (self.clone(), m.clone(), input.to_vec(), cancel.clone());
        let answer = files::aside(move || {
            let file = || mimir_runtime::open_weights(&m.file);
            engine
                .0
                .cache
                .predict(&cancel, &m.key, &m.weights, &m.kind, &m.spec, &file, input)
        });
        Ok(Asked::Done(answer.await?))
    }

    /// Loads the model into this process on a thread that may block. Those
    /// who need the same one meanwhile wait for the same load.
    pub async fn load(&self, m: &Ready, cancel: &Cancel) -> Result<(), Fault> {
        if m.kind.answers == output::DETAILS {
            // It isn't run from the cache; the log says if it can't be read.
            let _ = self.puller(m).await;
            return Ok(());
        }
        let key = (m.key.clone(), m.weights.clone());
        if let Some(ended) = self.going(&key) {
            // What the load came to, the next ask finds out.
            let ended = async {
                let _ = ended.await;
            };
            return match cancel.deadline() {
                None => {
                    ended.await;
                    Ok(())
                }
                Some(until) => by_time(until, ended).await.ok_or(Fault::TimedOut),
            };
        }
        let _done = Loading { engine: self, key };
        let (engine, m, cancel) = (self.clone(), m.clone(), cancel.clone());
        files::aside(move || {
            let file = || mimir_runtime::open_weights(&m.file);
            let (cache, spec) = (&engine.0.cache, &m.spec);
            cache.load(&cancel, &m.key, &m.weights, &m.kind, spec, &file)
        })
        .await?;
        Ok(())
    }

    /// The end of the load of this model that is going on; `None` when there
    /// was none, which marks one as begun.
    fn going(&self, key: &(String, String)) -> Option<oneshot::Receiver<()>> {
        let mut loading = lock(&self.0.loading);
        if let Some(waiting) = loading.get_mut(key) {
            let (tx, rx) = oneshot::channel();
            waiting.push(tx);
            return Some(rx);
        }
        loading.insert(key.clone(), Vec::new());
        None
    }

    /// The model's answers to many questions, in their order, each within
    /// the engine's time. `stop` ends it early: the questions left answer
    /// [`mimir_runtime::Error::Cancelled`].
    pub async fn answer_all(
        &self,
        m: &Ready,
        inputs: impl IntoIterator<Item = Vec<f32>>,
        stop: &Cancel,
    ) -> Vec<Result<Answer, Fault>> {
        let mut out = Vec::new();
        let at_once = self.at_once(m);
        let mut left = inputs.into_iter().peekable();
        while left.peek().is_some() {
            let some: Vec<Vec<f32>> = left.by_ref().take(at_once).collect();
            if stop.is_cancelled() {
                out.extend(some.iter().map(|_| Err(cancelled())));
                continue;
            }
            if self.away(m).is_none() && self.may_run(m) {
                self.many_here(m, some, stop, &mut out).await;
            } else {
                let until = Instant::now() + self.0.timeout;
                let asked = some.into_iter().map(|x| self.answer(m, x, until));
                out.extend(all(asked).await);
            }
        }
        out
    }

    /// How many questions of one list wait for this model at once.
    fn at_once(&self, m: &Ready) -> usize {
        if self.away(m).is_some() {
            AWAY_AT_ONCE
        } else {
            HERE_AT_ONCE
        }
    }

    /// The model's answers to the parts of one question, in their order. They
    /// are worth nothing without each other, so nothing more is asked once one
    /// of them has no answer: that fault is then the whole question's.
    pub async fn answer_parts(
        &self,
        m: &Ready,
        parts: impl IntoIterator<Item = Vec<f32>>,
        stop: &Cancel,
    ) -> Result<Vec<Answer>, Fault> {
        let mut out = Vec::new();
        let mut left = parts.into_iter().peekable();
        while left.peek().is_some() {
            let some = left.by_ref().take(self.at_once(m));
            for a in self.answer_all(m, some, stop).await {
                out.push(a?);
            }
        }
        Ok(out)
    }

    /// [`Engine::answer_all`] of a model of this process: all of them are
    /// handed over before the first answer is awaited, so that the model
    /// takes them together.
    async fn many_here(
        &self,
        m: &Ready,
        inputs: Vec<Vec<f32>>,
        stop: &Cancel,
        out: &mut Vec<Result<Answer, Fault>>,
    ) {
        let until = Instant::now() + self.0.timeout;
        let asking = Stopping(Cancel::until(until));
        let mut waiting = Vec::with_capacity(inputs.len());
        for x in &inputs {
            waiting.push(self.ask(m, x, &asking.0).await);
        }
        for w in waiting {
            if stop.is_cancelled() {
                out.push(Err(cancelled()));
                continue;
            }
            out.push(match w {
                Ok(asked) => by(until, asked).await,
                Err(e) => Err(e),
            });
        }
    }

    /// Lets go of a model whose weights changed or that was deleted.
    pub fn forget(&self, key: &str) {
        self.0.cache.forget(key);
        self.0.pullers.forget(key);
        if let Some(pool) = &self.0.pool {
            pool.forget(key, "");
        }
    }
}

fn cancelled() -> Fault {
    Fault::Model(mimir_runtime::Error::Cancelled)
}

/// A question handed over: answered already, or being worked on.
enum Asked {
    Done(Answer),
    Waiting(Reply),
}

/// The answer to `asked` if it comes by `until`.
async fn by(until: Instant, asked: Asked) -> Result<Answer, Fault> {
    let reply = match asked {
        Asked::Done(a) => return Ok(a),
        Asked::Waiting(r) => r,
    };
    match by_time(until, reply).await {
        Some(out) => Ok(Answer::new(out?)),
        None => Err(Fault::TimedOut),
    }
}

/// What `work` gives if it is done by `until`.
async fn by_time<F: std::future::Future>(until: Instant, work: F) -> Option<F::Output> {
    match select(pin!(work), pin!(sleep_until(until))).await {
        Either::Left(done) => Some(done),
        Either::Right(()) => None,
    }
}

/// Runs futures together and gives what they come to, in their order.
pub(crate) async fn all<F: std::future::Future>(
    futures: impl Iterator<Item = F>,
) -> Vec<F::Output> {
    use std::task::Poll;
    let mut going: Vec<_> = futures.map(|f| Some(Box::pin(f))).collect();
    let mut out: Vec<Option<F::Output>> = going.iter().map(|_| None).collect();
    std::future::poll_fn(move |cx| {
        let mut left = false;
        for (f, o) in going.iter_mut().zip(&mut out) {
            let Some(fut) = f else { continue };
            match fut.as_mut().poll(cx) {
                Poll::Ready(done) => (*f, *o) = (None, Some(done)),
                Poll::Pending => left = true,
            }
        }
        if left {
            return Poll::Pending;
        }
        Poll::Ready(out.iter_mut().filter_map(Option::take).collect())
    })
    .await
}
