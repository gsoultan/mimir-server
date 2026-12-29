// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a model on a worker, or on several together.

use std::collections::HashMap;
use std::future::{poll_fn, Future};
use std::pin::pin;
use std::task::{Context, Poll};
use std::time::Duration;

use kinetio::future::{select, Either};
use kinetio::time::{sleep, timeout, Sleep};
use mimir_api::mimir::v1 as pb;
use mimir_trace::Value;
use pb::link_request::Body as Reply;
use pb::link_response::Body as Order;

use crate::error::{Error, Failed};
use crate::event::Stop;
use crate::pool::{Pool, Reserved, Slot, Want, Work};
use crate::predict::{end, together};

/// How long workers told to stop a run have to say that they did.
const GRACE: Duration = Duration::from_secs(30);

/// The most a training task's files may come to, under what a worker
/// reads in one message. A larger task, such as a fine-tune of a language
/// model of several gigabytes, trains on the server.
pub const MAX_TASK_BYTES: usize = (1 << 30) - (16 << 20);

/// A finished run and where it was taught.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Trained {
    /// What the worker sent: the weights, how each pass went, and how the
    /// model reads its examples. Its `error` is empty.
    pub result: pb::TrainResult,
    /// The worker, or for a group all of them, the first member first.
    pub worker: String,
}

/// How many workers a run is split between.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Split {
    /// At most this many.
    pub most: usize,
    /// How many someone asked for: from 2 on the run waits for that many
    /// (or every one connected that could, when fewer are) to be free.
    pub least: usize,
}

/// What a run comes to when its worker stopped it unasked.
const STOPPED: &str = "the worker stopped the task";

/// Whether a task's files are more than a worker reads.
fn too_big(task: &pb::TrainTask) -> bool {
    [
        &task.base_weights,
        &task.base_adapter,
        &task.csv,
        &task.archive,
        &task.text,
    ]
    .iter()
    .fold(0usize, |n, file| n.saturating_add(file.len()))
        > MAX_TASK_BYTES
}

/// What a worker's last word on a run comes to.
fn verdict(result: pb::TrainResult, worker: &str) -> Result<pb::TrainResult, Error> {
    if result.low_memory {
        Err(Error::LowMemory(worker.to_owned()))
    } else if result.cancelled {
        Err(Error::Failed(STOPPED.to_owned()))
    } else if !result.error.is_empty() {
        Err(Error::Failed(result.error))
    } else {
        Ok(result)
    }
}

impl Pool {
    /// Teaches on a worker, reporting progress as it goes. `None` when no
    /// connected worker has room for a run of this architecture, or the
    /// task is too big to send. `task` needs no task id. When `stop` is
    /// given, the worker is told to stop and has [`GRACE`] to say so.
    ///
    /// A run has no time limit of its own; it ends with its worker's link,
    /// which ends when the worker goes quiet, or when [`Pool::retire`] lets
    /// the worker go.
    pub async fn train(
        &self,
        worker_id: &str,
        task: pb::TrainTask,
        stop: &Stop,
        mut progress: impl FnMut(pb::TrainProgress),
    ) -> Result<Option<Trained>, Failed> {
        let span = mimir_trace::start("worker train", &about(&task));
        let teaching = self.train_on(worker_id, task, stop, &mut progress);
        let taught = span.around(teaching).await;
        end(span, &taught, |trained| &trained.worker);
        taught
    }

    async fn train_on(
        &self,
        worker_id: &str,
        mut task: pb::TrainTask,
        stop: &Stop,
        progress: &mut impl FnMut(pb::TrainProgress),
    ) -> Result<Option<Trained>, Failed> {
        if too_big(&task) {
            return Ok(None);
        }
        let want = Want {
            architecture: &task.architecture,
            train: true,
            worker_id,
        };
        let work = || Work::Train {
            job_id: task.job_id.clone(),
        };
        let Reserved::Slot(mut slot) = self.reserve(&want, work) else {
            return Ok(None);
        };
        task.task_id = slot.id();
        task.trace = mimir_trace::inject();
        task.confirms = true;
        let ended = follow(&mut slot, task, stop, progress).await;
        let worker = slot.worker.clone();
        match ended {
            Ok(result) => Ok(Some(Trained { result, worker })),
            Err(error) => Err(Failed { worker, error }),
        }
    }

    /// Teaches on several workers together, one run split between them:
    /// each learns from its share of the batches, and every few steps
    /// their weights are averaged here and sent back. It takes only
    /// workers that train the architecture in groups, have a slot free and
    /// aren't short of memory, and runs only when at least two do; `None`
    /// otherwise, with nothing sent. A run someone asked to split fails
    /// with [`Error::WaitForWorkers`] while two or more could take it but
    /// too few are free.
    ///
    /// When a member fails or drops, the others are told to stop, and the
    /// run fails with that member's reason.
    pub async fn train_group(
        &self,
        split: Split,
        mut task: pb::TrainTask,
        stop: &Stop,
        mut progress: impl FnMut(pb::TrainProgress),
    ) -> Result<Option<Trained>, Failed> {
        if too_big(&task) {
            return Ok(None);
        }
        let work = Work::Train {
            job_id: task.job_id.clone(),
        };
        let least = split.least.min(split.most).max(2);
        let (members, could) = self.reserve_group(&task.architecture, split.most, least, &work);
        if members.is_empty() {
            if split.least >= 2 && could >= 2 {
                return Err(Failed {
                    worker: String::new(),
                    error: Error::WaitForWorkers,
                });
            }
            return Ok(None);
        }
        let names: Vec<&str> = members.iter().map(|m| m.worker.as_str()).collect();
        let worker = names.join(", ");
        let span = mimir_trace::start("worker train group", &about(&task));
        task.trace = span.within(mimir_trace::inject);
        let mut group = Group::new(members);
        let taught = match span.around(group.teach(task, stop, &mut progress)).await {
            Ok(result) => Ok(Some(Trained { result, worker })),
            Err(error) => Err(Failed { worker, error }),
        };
        end(span, &taught, |trained| &trained.worker);
        taught
    }
}

/// What a run's span says of it.
fn about(task: &pb::TrainTask) -> [(&'static str, Value<'_>); 2] {
    [
        ("mimir.job_id", task.job_id.as_str().into()),
        ("mimir.architecture", task.architecture.as_str().into()),
    ]
}

/// Follows one worker's run to its end.
async fn follow(
    slot: &mut Slot,
    task: pb::TrainTask,
    stop: &Stop,
    progress: &mut impl FnMut(pb::TrainProgress),
) -> Result<pb::TrainResult, Error> {
    slot.start(Order::Train(task)).await?;
    loop {
        let next = match select(pin!(stop.wait()), pin!(slot.reply())).await {
            Either::Left(_) => None,
            Either::Right(reply) => Some(reply?),
        };
        let Some(reply) = next else {
            slot.cancel();
            // Its slot is only free once it has stopped.
            let _ = timeout(GRACE, last_word(slot)).await;
            return Err(Error::Stopped);
        };
        match reply {
            Reply::TrainProgress(p) => progress(p),
            Reply::TrainResult(result) => {
                let made = verdict(result, &slot.worker);
                match made {
                    Ok(_) => slot.received(),
                    Err(_) => slot.done(),
                }
                return made;
            }
            _ => {}
        }
    }
}

async fn last_word(slot: &mut Slot) {
    while !matches!(slot.reply().await, Err(_) | Ok(Reply::TrainResult(_))) {}
}

/// One average in the making.
struct Round {
    sum: Vec<f64>,
    weight: f64,
    /// Which members have sent theirs.
    from: Vec<bool>,
}

/// One worker of a group, with the slot it holds.
struct Member {
    slot: Slot,
    ended: bool,
}

/// The members of one run, and the weights they share. Members send as
/// many rounds as they like, but wait for each mean before the next, so at
/// most a round for each member is in the making.
struct Group {
    members: Vec<Member>,
    rounds: HashMap<i64, Round>,
}

/// What a group's run waits for.
#[allow(clippy::large_enum_variant)] // one at a time, on the stack
enum Event {
    Stopped,
    OutOfTime,
    From(usize, Result<Reply, Error>),
}

impl Group {
    fn new(slots: Vec<Slot>) -> Group {
        let members = slots
            .into_iter()
            .map(|slot| Member { slot, ended: false })
            .collect();
        Group {
            members,
            rounds: HashMap::new(),
        }
    }

    async fn teach(
        &mut self,
        mut task: pb::TrainTask,
        stop: &Stop,
        progress: &mut impl FnMut(pb::TrainProgress),
    ) -> Result<pb::TrainResult, Error> {
        task.group_size = i32::try_from(self.members.len()).unwrap_or(i32::MAX);
        // Every member that was sent the task is told to stop when its
        // slot is dropped, so a failure here needs nothing more.
        for (rank, member) in (0..).zip(&mut self.members) {
            let task = pb::TrainTask {
                task_id: member.slot.id(),
                group_rank: rank,
                ..task.clone()
            };
            member.slot.start(Order::Train(task)).await?;
        }
        drop(task);
        let mut made = None;
        let mut failure: Option<Error> = None;
        let mut grace = pin!(None::<Sleep>);
        let mut stopping = pin!(stop.wait());
        while self.members.iter().any(|m| !m.ended) {
            let event = poll_fn(|cx| {
                if failure.is_none() && stopping.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(Event::Stopped);
                }
                if let Some(grace) = grace.as_mut().as_pin_mut() {
                    if grace.poll(cx).is_ready() {
                        return Poll::Ready(Event::OutOfTime);
                    }
                }
                self.poll_members(cx)
            })
            .await;
            let failed = match event {
                Event::OutOfTime => break,
                Event::Stopped => Some(Error::Stopped),
                Event::From(i, Err(why)) => {
                    let name = self.lost(i);
                    Some(match why {
                        Error::LinkLost => Error::MemberLost(name),
                        why => why,
                    })
                }
                Event::From(i, Ok(Reply::TrainResult(result))) => {
                    let name = self.end(i);
                    match verdict(result, &name) {
                        Ok(result) if i == 0 => {
                            made = Some(result);
                            None
                        }
                        Ok(_) => None,
                        Err(Error::Failed(why)) if why != STOPPED => {
                            Some(Error::Failed(format!("{name}: {why}")))
                        }
                        Err(other) => Some(other),
                    }
                }
                Event::From(..) if failure.is_some() => None,
                Event::From(0, Ok(Reply::TrainProgress(p))) => {
                    progress(p);
                    None
                }
                Event::From(i, Ok(Reply::GroupShare(share))) => {
                    self.share(i, share).await.err().map(|why| {
                        let name = self.name(i);
                        Error::Failed(format!("{name}: {why}"))
                    })
                }
                Event::From(..) => None,
            };
            if let (Some(why), None) = (failed, &failure) {
                failure = Some(why);
                grace.set(Some(sleep(GRACE)));
                for member in self.members.iter_mut().filter(|m| !m.ended) {
                    member.slot.cancel();
                }
            }
        }
        match failure {
            Some(why) => Err(why),
            None => made.ok_or(Error::LinkLost),
        }
    }

    fn name(&self, i: usize) -> String {
        self.members
            .get(i)
            .map(|m| m.slot.worker.clone())
            .unwrap_or_default()
    }

    /// Notes that member `i` says no more, though it hadn't finished; its
    /// name. If it is still there, it is told to stop.
    fn lost(&mut self, i: usize) -> String {
        if let Some(member) = self.members.get_mut(i) {
            member.ended = true;
            member.slot.cancel();
        }
        self.name(i)
    }

    /// Notes that member `i` has said its last word; its name.
    fn end(&mut self, i: usize) -> String {
        if let Some(member) = self.members.get_mut(i) {
            member.ended = true;
            member.slot.done();
        }
        self.name(i)
    }

    fn poll_members(&mut self, cx: &mut Context<'_>) -> Poll<Event> {
        for (i, member) in self.members.iter_mut().enumerate() {
            if member.ended {
                continue;
            }
            if let Poll::Ready(reply) = member.slot.poll_reply(cx) {
                return Poll::Ready(Event::From(i, reply));
            }
        }
        Poll::Pending
    }

    /// Adds member `i`'s values to their round, and sends every member the
    /// mean once all have sent theirs.
    async fn share(&mut self, i: usize, share: pb::GroupShare) -> Result<(), String> {
        let size = self.members.len();
        let n = share.round;
        let round = self.rounds.entry(n).or_insert_with(|| Round {
            sum: vec![0.0; share.values.len()],
            weight: 0.0,
            from: vec![false; size],
        });
        let sent = round.from.get_mut(i).ok_or("isn't in the group")?;
        if *sent {
            return Err(format!("sent round {n} twice"));
        }
        if share.values.len() != round.sum.len() {
            return Err(format!(
                "sent {} weights for round {n}, another member {}",
                share.values.len(),
                round.sum.len()
            ));
        }
        if share.weight < 0.0 {
            return Err(format!("weighed round {n} by {}", share.weight));
        }
        *sent = true;
        round.weight += share.weight;
        for (sum, v) in round.sum.iter_mut().zip(&share.values) {
            *sum += f64::from(*v) * share.weight;
        }
        if !round.from.iter().all(|sent| *sent) {
            return Ok(());
        }
        let Some(round) = self.rounds.remove(&n) else {
            return Ok(());
        };
        if round.weight <= 0.0 {
            return Err(format!("round {n} weighs nothing"));
        }
        #[allow(clippy::cast_possible_truncation)] // weights are float32
        let mean: Vec<f32> = round
            .sum
            .iter()
            .map(|sum| (sum / round.weight) as f32)
            .collect();
        // The members wait for the mean, so it goes to all at once. One
        // whose link has gone shows as lost on its own.
        together(self.members.iter().map(|m| {
            m.slot.send(Order::GroupMean(pb::GroupMean {
                task_id: m.slot.id(),
                round: n,
                values: mean.clone(),
            }))
        }))
        .await;
        Ok(())
    }
}
