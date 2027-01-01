// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a model on a worker, or on several together.
//!
//! What hands a worker its run may be a gigabyte. It is written out here, by
//! whoever waits for the run, so that isn't for a core to do: the server
//! has a thread for each of its runs.

use std::cell::Cell;
use std::collections::HashMap;
use std::future::{poll_fn, Future};
use std::pin::{pin, Pin};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use kinetio::future::{select, Either};
use kinetio::time::{sleep, timeout, Sleep};
use mimir_api::mimir::v1 as pb;
use mimir_trace::Value;
use pb::link_request::Body as Reply;

use crate::error::{Error, Failed};
use crate::event::Stop;
use crate::parcel::{Field, Kind, Parcel};
use crate::pool::{Inlet, Pool, Reserved, Slot, Want, Work};
use crate::predict::{end, together};
use crate::room::{Need, Promise};

/// How long workers told to stop a run have to say that they did.
const GRACE: Duration = Duration::from_secs(30);

/// How long a run waits for the memory that sending it takes before it is
/// put off.
const PATIENCE: Duration = Duration::from_secs(30);

/// How long the members of a group wait for it, one after another: what goes
/// to one may have to leave before the next is made, over a line that may be
/// slow.
const TURN: Duration = Duration::from_secs(600);

/// The field of a `GroupMean` that holds its numbers.
const VALUES: u32 = 3;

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

/// The files a run may learn from, by their field in a `TrainTask`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum File {
    /// A table's rows.
    Csv = 6,
    /// The weights of the model it goes on from.
    BaseWeights = 9,
    /// The archive of a dataset that isn't a table or a text.
    Archive = 12,
    /// What a language model reads.
    Text = 16,
    /// The part of the model it goes on from that was taught.
    BaseAdapter = 17,
}

/// A run for workers to teach. Its files stay where they are: what each
/// worker is sent is written straight from them, and is the only copy.
#[derive(Debug, Clone)]
pub struct Lesson<'a> {
    /// The rest of the task. It needs no task id.
    pub task: pb::TrainTask,
    pub files: Vec<(File, &'a [u8])>,
}

/// A run whose files, if it has any, are small and in the task itself.
impl From<pb::TrainTask> for Lesson<'_> {
    fn from(task: pb::TrainTask) -> Self {
        let files = Vec::new();
        Lesson { task, files }
    }
}

impl Lesson<'_> {
    /// How much its files come to.
    fn weight(&self) -> usize {
        let t = &self.task;
        let held = [
            &t.base_weights,
            &t.base_adapter,
            &t.csv,
            &t.archive,
            &t.text,
        ];
        let held = held.iter().map(|file| file.len());
        let files = self.files.iter().map(|(_, bytes)| bytes.len());
        held.chain(files).fold(0, usize::saturating_add)
    }

    /// Writes out what hands it to a worker: `task`, which is the lesson's
    /// but for what only that worker is told, and the files.
    fn pack(&self, task: &pb::TrainTask) -> Result<Parcel, Error> {
        let files = self.files.iter();
        let files: Vec<Field<'_>> = files
            .map(|(file, bytes)| Field::Bytes(*file as u32, bytes))
            .collect();
        Parcel::pack(Kind::Train, &task.task_id, task, &files)
    }
}

/// What a run comes to when its worker stopped it unasked.
const STOPPED: &str = "the worker stopped the task";

/// A run that no worker has taken yet and none will.
fn untaken(error: Error) -> Failed {
    let worker = String::new();
    Failed { worker, error }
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
    /// task is too big to send. When `stop` is given, the worker is told to
    /// stop and has [`GRACE`] to say so.
    ///
    /// What hands the worker the run is made once there is memory for it. A
    /// run that finds none for [`PATIENCE`] fails with [`Error::NoRoom`] and
    /// can be tried again, and one that never could with
    /// [`Error::OverBudget`].
    ///
    /// The worker keeps what it would make the result from again until
    /// [`Pool::settle`] says that it is stored.
    ///
    /// A run has no time limit of its own; it ends with its worker's link,
    /// which ends when the worker goes quiet, or when [`Pool::retire`] lets
    /// the worker go.
    pub async fn train<'a>(
        &self,
        worker_id: &str,
        lesson: impl Into<Lesson<'a>>,
        stop: &Stop,
        mut progress: impl FnMut(pb::TrainProgress),
    ) -> Result<Option<Trained>, Failed> {
        let lesson = lesson.into();
        let span = mimir_trace::start("worker train", &about(&lesson.task));
        let teaching = self.train_on(worker_id, &lesson, stop, &mut progress);
        let taught = span.around(teaching).await;
        end(span, &taught, |trained| &trained.worker);
        taught
    }

    async fn train_on(
        &self,
        worker_id: &str,
        lesson: &Lesson<'_>,
        stop: &Stop,
        progress: &mut impl FnMut(pb::TrainProgress),
    ) -> Result<Option<Trained>, Failed> {
        let architecture = &lesson.task.architecture;
        if lesson.weight() > MAX_TASK_BYTES || !self.can_train(architecture, worker_id) {
            return Ok(None);
        }
        // Before it takes a worker, which would have to wait too.
        let room = self.room_for(lesson, stop).await.map_err(untaken)?;
        let want = Want {
            architecture,
            train: true,
            worker_id,
        };
        let work = || Work::Train {
            job_id: lesson.task.job_id.clone(),
        };
        let Reserved::Slot(mut slot) = self.reserve(&want, work) else {
            return Ok(None);
        };
        let task = pb::TrainTask {
            task_id: slot.id(),
            trace: mimir_trace::inject(),
            confirms: true,
            ..lesson.task.clone()
        };
        let parcel = lesson.pack(&task);
        drop(room); // it is in use from here on, and measured
        let ended = match parcel {
            Ok(parcel) => follow(&mut slot, parcel, task.job_id, stop, progress).await,
            Err(why) => Err(why),
        };
        let worker = slot.worker.clone();
        match ended {
            Ok(result) => Ok(Some(Trained { result, worker })),
            Err(error) => Err(Failed { worker, error }),
        }
    }

    /// Room for what hands a run to its first worker.
    async fn room_for(&self, lesson: &Lesson<'_>, stop: &Stop) -> Result<Promise, Error> {
        let until = Instant::now() + PATIENCE;
        let room = self.room().wait(lesson.weight(), Need::Later, until);
        match select(pin!(stop.wait()), pin!(room)).await {
            Either::Left(_) => Err(Error::Stopped),
            Either::Right(room) => room,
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
    /// Each member is sent the whole run. Where memory is short they are
    /// sent it one after another, each once there is room for it.
    ///
    /// When a member fails or drops, the others are told to stop, and the
    /// run fails with that member's reason.
    pub async fn train_group<'a>(
        &self,
        split: Split,
        lesson: impl Into<Lesson<'a>>,
        stop: &Stop,
        mut progress: impl FnMut(pb::TrainProgress),
    ) -> Result<Option<Trained>, Failed> {
        let mut lesson = lesson.into();
        if lesson.weight() > MAX_TASK_BYTES {
            return Ok(None);
        }
        let too_few = |could: usize| {
            if split.least >= 2 && could >= 2 {
                return Err(untaken(Error::WaitForWorkers));
            }
            Ok(None)
        };
        let architecture = &lesson.task.architecture;
        let least = split.least.min(split.most).max(2);
        let (free, could) = self.can_group(architecture, least);
        if !free {
            return too_few(could);
        }
        // As for one worker, before any is taken.
        let room = self.room_for(&lesson, stop).await.map_err(untaken)?;
        let work = Work::Train {
            job_id: lesson.task.job_id.clone(),
        };
        let (members, could) = self.reserve_group(architecture, split.most, least, &work);
        if members.is_empty() {
            return too_few(could);
        }
        let names: Vec<&str> = members.iter().map(|m| m.worker.as_str()).collect();
        let worker = names.join(", ");
        let span = mimir_trace::start("worker train group", &about(&lesson.task));
        lesson.task.trace = span.within(mimir_trace::inject);
        lesson.task.group_size = i32::try_from(members.len()).unwrap_or(i32::MAX);
        let mut group = Group::new(members);
        let teaching = group.teach(self, &lesson, room, stop, &mut progress);
        let taught = match span.around(teaching).await {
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
    parcel: Parcel,
    job_id: String,
    stop: &Stop,
    progress: &mut impl FnMut(pb::TrainProgress),
) -> Result<pb::TrainResult, Error> {
    slot.start(parcel).await?;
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
                    Ok(_) => slot.made(job_id),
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
/// most a round for each member is in the making. One that doesn't wait ends
/// the run.
struct Group {
    members: Vec<Member>,
    rounds: HashMap<i64, Round>,
}

/// Something large on its way to every member.
type Delivery<'a> = Pin<Box<dyn Future<Output = Result<(), Error>> + 'a>>;

/// What a group's run waits for.
#[allow(clippy::large_enum_variant)] // one at a time, on the stack
enum Event {
    Stopped,
    OutOfTime,
    Delivered(Result<(), Error>),
    From(usize, Result<Reply, Error>),
}

/// Sends every member the run, and counts those that were sent it in
/// `sent`. `room` is for the first; the others wait for theirs.
async fn hand_out(
    pool: &Pool,
    lesson: &Lesson<'_>,
    room: Promise,
    members: &[Inlet],
    sent: &Cell<usize>,
) -> Result<(), Error> {
    let mut first = Some(room);
    for (rank, member) in (0..).zip(members) {
        let room = match first.take() {
            Some(room) => room,
            None => {
                let until = Instant::now() + TURN;
                let room = pool.room().wait(lesson.weight(), Need::Later, until);
                room.await?
            }
        };
        let parcel = lesson.pack(&pb::TrainTask {
            task_id: member.task_id.clone(),
            group_rank: rank,
            ..lesson.task.clone()
        })?;
        drop(room);
        member.send(parcel).await?;
        sent.set(sent.get().saturating_add(1));
    }
    Ok(())
}

/// Sends every member the mean of a round. All wait for it, so it goes to as
/// many at once as there is memory for.
async fn spread(pool: &Pool, members: &[Inlet], round: i64, mean: Vec<f32>) -> Result<(), Error> {
    let mean = Field::Floats(VALUES, &mean);
    let sent = together(members.iter().map(|member| async move {
        let until = Instant::now() + TURN;
        let room = pool.room().wait(mean.len(), Need::Now, until).await?;
        let task_id = member.task_id.clone();
        let rest = pb::GroupMean {
            task_id,
            round,
            values: Vec::new(),
        };
        let parcel = Parcel::pack(Kind::Mean, &member.task_id, &rest, &[mean])?;
        drop(room);
        member.send(parcel).await
    }));
    sent.await.into_iter().collect()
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
        pool: &Pool,
        lesson: &Lesson<'_>,
        room: Promise,
        stop: &Stop,
        progress: &mut impl FnMut(pb::TrainProgress),
    ) -> Result<pb::TrainResult, Error> {
        // From here on a member is told to stop when its slot is dropped,
        // which means nothing to one that wasn't sent the run yet.
        let inlets = self.members.iter_mut().map(|m| m.slot.inlet());
        let inlets: Vec<Inlet> = inlets.collect();
        let inlets = inlets.as_slice();
        let sent = Cell::new(0);
        // The members are heard meanwhile: one may fail or go before the
        // last has the run.
        let handing = hand_out(pool, lesson, room, inlets, &sent);
        let mut delivery: Option<Delivery<'_>> = Some(Box::pin(handing));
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
                if let Some(delivery) = &mut delivery {
                    if let Poll::Ready(done) = delivery.as_mut().poll(cx) {
                        return Poll::Ready(Event::Delivered(done));
                    }
                }
                self.poll_members(cx)
            })
            .await;
            let failed = match event {
                Event::OutOfTime => break,
                Event::Stopped => Some(Error::Stopped),
                Event::Delivered(done) => {
                    delivery = None;
                    // A member whose link has gone shows as lost on its own.
                    done.err().filter(|why| *why != Error::LinkLost)
                }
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
                    let mean = self.share(i, share, delivery.is_some());
                    match mean {
                        Ok(None) => None,
                        Ok(Some((round, mean))) => {
                            delivery = Some(Box::pin(spread(pool, inlets, round, mean)));
                            None
                        }
                        Err(why) => {
                            let name = self.name(i);
                            Some(Error::Failed(format!("{name}: {why}")))
                        }
                    }
                }
                Event::From(..) => None,
            };
            if let (Some(why), None) = (failed, &failure) {
                failure = Some(why);
                delivery = None;
                grace.set(Some(sleep(GRACE)));
                let members = self.members.iter_mut().enumerate();
                for (i, member) in members.filter(|(_, m)| !m.ended) {
                    if i < sent.get() {
                        member.slot.cancel();
                    } else {
                        // It has nothing to say about a run it never got.
                        member.ended = true;
                        member.slot.done();
                    }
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

    /// Adds member `i`'s values to their round. The mean comes back once all
    /// have sent theirs. `sending` says that the one before is still on its
    /// way to a member.
    fn share(
        &mut self,
        i: usize,
        share: pb::GroupShare,
        sending: bool,
    ) -> Result<Option<(i64, Vec<f32>)>, String> {
        let size = self.members.len();
        let n = share.round;
        if !self.rounds.contains_key(&n) && self.rounds.len() >= size {
            return Err(format!("began round {n} before the ones before it ended"));
        }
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
        drop(share); // it makes room for the mean
        if !round.from.iter().all(|sent| *sent) {
            return Ok(None);
        }
        let Some(round) = self.rounds.remove(&n) else {
            return Ok(None);
        };
        if round.weight <= 0.0 {
            return Err(format!("round {n} weighs nothing"));
        }
        if sending {
            return Err(format!("round {n} ended before all had the mean before it"));
        }
        #[allow(clippy::cast_possible_truncation)] // weights are float32
        let mean = round.sum.iter().map(|sum| (sum / round.weight) as f32);
        Ok(Some((n, mean.collect())))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use kinetio_http::protobuf::Message as _;
    use pb::link_response::Body as Order;

    use super::*;

    #[test]
    fn each_file_goes_where_a_worker_looks_for_it() {
        let files: [(File, &[u8]); 5] = [
            (File::Csv, b"rows"),
            (File::BaseWeights, b"weights"),
            (File::Archive, b"photos"),
            (File::Text, b"writing"),
            (File::BaseAdapter, b"adapter"),
        ];
        let lesson = Lesson {
            task: pb::TrainTask {
                job_id: "j".to_owned(),
                ..pb::TrainTask::default()
            },
            files: files.to_vec(),
        };
        assert_eq!(lesson.weight(), 31);
        let sent = lesson.pack(&lesson.task).unwrap().encode_to_vec();
        let whole = pb::TrainTask {
            csv: b"rows".to_vec(),
            base_weights: b"weights".to_vec(),
            archive: b"photos".to_vec(),
            text: b"writing".to_vec(),
            base_adapter: b"adapter".to_vec(),
            ..lesson.task
        };
        let sent = pb::LinkResponse::decode(&sent).unwrap();
        assert_eq!(sent.body, Some(Order::Train(whole.clone())));
        // Files in the task itself count too.
        assert_eq!(Lesson::from(whole).weight(), 31);
    }
}
