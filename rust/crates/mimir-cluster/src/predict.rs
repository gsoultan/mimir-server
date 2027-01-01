// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Answering with a model on a worker, and handing workers their models.

use std::future::{poll_fn, Future};
use std::pin::{pin, Pin};
use std::sync::Arc;
use std::task::Poll;
use std::time::Instant;

use kinetio::time::sleep_until;
use kinetio_http::protobuf::Message;
use mimir_api::mimir::v1 as pb;
use mimir_os::cpus;
use mimir_trace::Span;
use pb::link_request::Body as Reply;
use pb::link_response::Body as Order;

use crate::error::{size, Error, Failed};
use crate::parcel::{Field, Kind, Parcel, LARGE};
use crate::pool::{Has, Pool, Slot, Want, Work};
use crate::room::Need;
use crate::train::MAX_TASK_BYTES;

/// The field of a `PredictTask` and of a `LoadTask` that holds the weights.
const WEIGHTS: u32 = 5;

/// A model's file: one that is mapped, or its bytes.
pub trait Weights: AsRef<[u8]> + Send + Sync + 'static {}

impl<T: AsRef<[u8]> + Send + Sync + 'static> Weights for T {}

/// A question for a model.
#[derive(Debug, Clone, Copy)]
pub struct Question<'a> {
    pub model_id: &'a str,
    /// The model's version: it changes when the model is taught again
    /// under the same id.
    pub version: &'a str,
    /// The only worker it may run on, or "" for any.
    pub worker_id: &'a str,
    pub architecture: &'a str,
    pub input_shape: &'a [i64],
    pub labels: &'a [String],
    pub input: &'a [f32],
}

/// A worker's answer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Answer {
    pub output: Vec<f32>,
    pub probabilities: Vec<f32>,
    /// The worker that gave it.
    pub worker: String,
}

/// A model to hand to workers ahead of any question.
#[derive(Debug, Clone, Copy)]
pub struct Handout<'a> {
    pub model_id: &'a str,
    pub version: &'a str,
    /// The only worker it runs on, or "" for any.
    pub worker_id: &'a str,
    pub architecture: &'a str,
    pub input_shape: &'a [i64],
    pub labels: &'a [String],
}

fn spec(input_shape: &[i64], labels: &[String]) -> pb::ModelSpec {
    pb::ModelSpec {
        input_shape: input_shape.to_vec(),
        labels: labels.to_vec(),
        ..pb::ModelSpec::default()
    }
}

/// A model's file, unless it is too large to send. The worker would end its
/// link over it, and with that everything else it does, each time anew.
fn fitting<B: Weights>(file: B) -> Result<Arc<B>, Error> {
    if file.as_ref().len() > MAX_TASK_BYTES {
        let why = "this model's file is over 1 GB, which is too large to send to a worker. Run the model on the console instead";
        return Err(Error::Failed(why.to_owned()));
    }
    Ok(Arc::new(file))
}

/// Writes out `task`, which brings a worker the weights in `file`, once
/// there is memory for that, until `deadline` at most. A core has another
/// thread do it when they are large. This is the only copy made of them.
async fn pack<B: Weights>(
    pool: &Pool,
    (kind, need): (Kind, Need),
    task_id: String,
    task: impl Message + Send + 'static,
    file: Arc<B>,
    deadline: Instant,
) -> Result<Parcel, Error> {
    let bytes = (*file).as_ref().len();
    let room = pool.room().wait(bytes, need, deadline).await?;
    let write = move || {
        let weights = Field::Bytes(WEIGHTS, (*file).as_ref());
        let parcel = Parcel::pack(kind, &task_id, &task, &[weights]);
        drop(room); // it is in use from here on, and measured
        parcel
    };
    if bytes < LARGE {
        write()
    } else {
        cpus::aside(write).await
    }
}

/// Why a worker wasn't sent a model, for whoever asked it something.
fn unsent(why: Error) -> Error {
    match why {
        Error::NoRoom(_) => Error::LowMemory("the console".to_owned()),
        Error::OverBudget { need, most } => Error::Failed(format!("sending it this model takes about {} of the console's memory, which can spare {} at most. Give the console more memory, or raise -memory-limit", size(need), size(most))),
        why => why,
    }
}

/// `work`, or [`Error::TimedOut`] once `deadline` is past.
async fn by<T>(
    deadline: Instant,
    work: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    match kinetio::future::select(pin!(work), pin!(sleep_until(deadline))).await {
        kinetio::future::Either::Left(done) => done,
        kinetio::future::Either::Right(()) => Err(Error::TimedOut),
    }
}

/// Ends the span of a task handed to a worker, naming the one that took it
/// if one did.
pub(crate) fn end<'a, T>(
    mut span: Span,
    ended: &'a Result<Option<T>, Failed>,
    worker: impl FnOnce(&'a T) -> &'a str,
) {
    let worker = match ended {
        Ok(None) => "",
        Ok(Some(done)) => worker(done),
        Err(failed) => failed.worker.as_str(),
    };
    span.set("mimir.ran_on_worker", !matches!(ended, Ok(None)));
    if !worker.is_empty() {
        span.set("mimir.worker", worker);
    }
    if let Err(failed) = ended {
        span.broke(&failed.error);
    }
}

impl Pool {
    /// Asks a worker the question, until `deadline`. `None` when no
    /// connected worker runs the architecture. `weights` reads the
    /// model's file; it is only called for a worker that lacks it.
    ///
    /// A question whose worker drops off before answering is asked once
    /// more of another, when the model may run on any: a question changes
    /// nothing, so asking twice is safe.
    pub async fn predict<B: Weights>(
        &self,
        question: &Question<'_>,
        deadline: Instant,
        weights: impl AsyncFn() -> Result<B, String>,
    ) -> Result<Option<Answer>, Failed> {
        let about = [
            ("mimir.model_id", question.model_id.into()),
            ("mimir.architecture", question.architecture.into()),
        ];
        let span = mimir_trace::start("worker predict", &about);
        let asked = span
            .around(self.ask_twice(question, deadline, weights))
            .await;
        end(span, &asked, |answer| &answer.worker);
        asked
    }

    async fn ask_twice<B: Weights>(
        &self,
        question: &Question<'_>,
        deadline: Instant,
        weights: impl AsyncFn() -> Result<B, String>,
    ) -> Result<Option<Answer>, Failed> {
        let first = self.ask(question, deadline, &weights).await;
        let lost = matches!(&first, Err(f) if f.error == Error::LinkLost);
        if !lost || !question.worker_id.is_empty() || Instant::now() >= deadline {
            return first;
        }
        // With no other worker to ask, the lost link is the answer.
        match self.ask(question, deadline, &weights).await {
            Ok(None) => first,
            second => second,
        }
    }

    async fn ask<B: Weights>(
        &self,
        q: &Question<'_>,
        deadline: Instant,
        weights: &impl AsyncFn() -> Result<B, String>,
    ) -> Result<Option<Answer>, Failed> {
        let want = Want {
            architecture: q.architecture,
            train: false,
            worker_id: q.worker_id,
        };
        let work = || Work::Predict {
            model_id: q.model_id.to_owned(),
        };
        let slot = by(deadline, async { Ok(self.reserve_wait(&want, work).await) });
        let Some(mut slot) = slot.await.map_err(|error| Failed {
            worker: String::new(),
            error,
        })?
        else {
            return Ok(None);
        };
        let answer = self.ask_on(&mut slot, q, deadline, weights).await;
        let worker = std::mem::take(&mut slot.worker);
        match answer {
            Ok(answer) => Ok(Some(Answer { worker, ..answer })),
            Err(error) => Err(Failed { worker, error }),
        }
    }

    /// Asks the worker of `slot`, until `deadline`. The question names the
    /// version to answer with, so that a worker with another one asks for
    /// the weights. They ride along when it isn't thought to have them.
    /// While they are on their way to it already, any version will do: it
    /// answers with the one it has, or asks, rather than loading the same
    /// weights twice.
    async fn ask_on<B: Weights>(
        &self,
        slot: &mut Slot,
        q: &Question<'_>,
        deadline: Instant,
        weights: &impl AsyncFn() -> Result<B, String>,
    ) -> Result<Answer, Error> {
        let has = self.has(slot.link, q.model_id, q.version);
        let mut need = has == Has::No;
        for _ in 0..2 {
            let mut task = predict_task(slot.id(), q);
            // It is known to have them only once it has answered with them.
            let unsure = need || has == Has::Perhaps;
            let sending = unsure.then(|| self.sending(slot.link, q.model_id, q.version));
            let parcel = if need {
                let read = async { weights().await.map_err(Error::Weights) };
                let file = fitting(by(deadline, read).await?)?;
                let what = (Kind::Predict, Need::Now);
                let made = pack(self, what, slot.id(), task, file, deadline);
                made.await.map_err(unsent)?
            } else {
                if has == Has::Soon {
                    task.version.clear();
                }
                Order::Predict(task).into()
            };
            let asked = async {
                slot.start(parcel).await?;
                slot.reply().await
            };
            let reply = by(deadline, asked).await?;
            slot.done();
            let Reply::PredictResult(result) = reply else {
                return Err(Error::Failed("unexpected reply".to_owned()));
            };
            if result.need_weights {
                if need {
                    break;
                }
                need = true; // it lost them, or has another version
                continue;
            }
            if !result.error.is_empty() {
                return Err(Error::Failed(result.error));
            }
            if let Some(sending) = sending {
                sending.arrived();
            }
            return Ok(Answer {
                output: result.output.map(|t| t.values).unwrap_or_default(),
                probabilities: result.probabilities.map(|t| t.values).unwrap_or_default(),
                worker: String::new(),
            });
        }
        Err(Error::Failed("it keeps asking for the weights".to_owned()))
    }

    /// Hands a model to every connected worker that can answer for it and
    /// doesn't hold this version yet, so the first question after a run is
    /// as quick as the rest. A worker keeps answering with the version it
    /// has until the new one is loaded. Those for which there isn't memory
    /// yet wait for the ones before them. It returns how many took it and
    /// the first failure, which leaves that worker to be sent the weights
    /// with its first question.
    pub async fn warm<B: Weights>(
        &self,
        model: &Handout<'_>,
        deadline: Instant,
        weights: impl AsyncFnOnce() -> Result<B, String>,
    ) -> (usize, Option<Failed>) {
        let mut slots = self.cold(
            model.architecture,
            model.worker_id,
            model.model_id,
            model.version,
        );
        if slots.is_empty() {
            return (0, None);
        }
        let file = weights().await.map_err(Error::Weights);
        let file = match file.and_then(fitting) {
            Ok(file) => file,
            Err(error) => {
                let failed = Failed {
                    worker: String::new(),
                    error,
                };
                return (0, Some(failed));
            }
        };
        let handouts: Vec<_> = slots
            .iter_mut()
            .map(|slot| hand(self, slot, model, file.clone(), deadline))
            .collect();
        drop(file); // whoever writes it out last frees it
        let mut took = 0;
        let mut first = None;
        for done in together(handouts).await {
            match done {
                Ok(()) => took += 1,
                Err(failed) => first = first.or(Some(failed)),
            }
        }
        (took, first)
    }
}

fn predict_task(task_id: String, q: &Question<'_>) -> pb::PredictTask {
    pb::PredictTask {
        task_id,
        model_id: q.model_id.to_owned(),
        architecture: q.architecture.to_owned(),
        spec: Some(spec(q.input_shape, q.labels)),
        weights: Vec::new(),
        input: Some(pb::Tensor {
            shape: q.input_shape.to_vec(),
            values: q.input.to_vec(),
        }),
        trace: mimir_trace::inject(),
        version: q.version.to_owned(),
    }
}

/// Sends one worker a model and waits for it to load it.
async fn hand<B: Weights>(
    pool: &Pool,
    slot: &mut Slot,
    model: &Handout<'_>,
    file: Arc<B>,
    deadline: Instant,
) -> Result<(), Failed> {
    let task = pb::LoadTask {
        task_id: slot.id(),
        model_id: model.model_id.to_owned(),
        architecture: model.architecture.to_owned(),
        spec: Some(spec(model.input_shape, model.labels)),
        weights: Vec::new(),
        version: model.version.to_owned(),
    };
    let load = async {
        let what = (Kind::Load, Need::Later);
        let parcel = pack(pool, what, slot.id(), task, file, deadline).await?;
        let loading = async {
            slot.start(parcel).await?;
            slot.reply().await
        };
        match by(deadline, loading).await? {
            Reply::LoadResult(r) if r.error.is_empty() => Ok(()),
            Reply::LoadResult(r) => Err(Error::Failed(r.error)),
            _ => Err(Error::Failed("unexpected reply".to_owned())),
        }
    };
    let done = load.await;
    match done {
        Ok(()) => {
            slot.loaded();
            Ok(())
        }
        Err(error) => Err(Failed {
            worker: slot.worker.clone(),
            error,
        }),
    }
}

/// Runs the futures side by side on this task; their outputs, in order.
pub(crate) async fn together<F: Future>(futures: impl IntoIterator<Item = F>) -> Vec<F::Output> {
    let mut running: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut done: Vec<Option<F::Output>> = running.iter().map(|_| None).collect();
    poll_fn(|cx| {
        let mut left = false;
        for (future, out) in running.iter_mut().zip(&mut done) {
            if out.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(v) => *out = Some(v),
                    Poll::Pending => left = true,
                }
            }
        }
        if left {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
    done.into_iter().flatten().collect()
}
