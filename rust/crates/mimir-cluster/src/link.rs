// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The server's end of one worker's link. It runs on the core that accepted
//! the stream and ends with it. Reading and writing go on side by side, so a
//! large model on its way to a worker doesn't keep its heartbeats from being
//! heard.

use mimir_log as log;
use std::pin::pin;
use std::time::Duration;

use aws_lc_rs::signature::{UnparsedPublicKey, ED25519};
use kinetio::future::{select, Either};
use kinetio::sync::mpsc::{self, Receiver};
use kinetio::time::timeout;
use kinetio_http::grpc::{Code, Sink, Status, Streaming};
use mimir_api::mimir::v1 as pb;
use pb::link_request::Body as Reply;
use pb::link_response::Body as Order;

use crate::parcel::Parcel;
use crate::pool::{Join, Pool, Sample, Seat, ORDERS};

/// How long a new link has to say hello, and then to answer the
/// challenge.
const HELLO_TIMEOUT: Duration = Duration::from_secs(30);

/// What starts the message a worker signs to answer a challenge.
pub const PROOF_CONTEXT: &[u8] = b"mimir-worker-link-v1\n";

/// How many tasks a worker takes at once when it doesn't say.
const DEFAULT_CAPACITY: i32 = 4;

/// The length of an Ed25519 public key.
const KEY_LEN: usize = 32;

/// Where a link's messages come from: a gRPC call, or a test.
#[allow(async_fn_in_trait)]
pub trait Incoming {
    /// The next message, `None` when the worker has sent them all.
    async fn next(&mut self) -> Result<Option<pb::LinkRequest>, Status>;

    /// Has [`next`](Self::next) fail with `DEADLINE_EXCEEDED` from now on
    /// once nothing at all has come for `limit`. A part of a message counts:
    /// a large one may take many times as long over a slow line.
    fn limit_silence(&mut self, limit: Duration);
}

/// Where a link's messages go.
#[allow(async_fn_in_trait)]
pub trait Outgoing {
    /// Sends one, waiting while the worker reads slowly.
    async fn send(&mut self, parcel: Parcel) -> Result<(), Status>;
}

impl Incoming for &mut Streaming<pb::LinkRequest> {
    async fn next(&mut self) -> Result<Option<pb::LinkRequest>, Status> {
        self.message().await
    }

    fn limit_silence(&mut self, limit: Duration) {
        self.set_read_timeout(Some(limit));
    }
}

impl Outgoing for &mut Sink<'_, Parcel> {
    async fn send(&mut self, parcel: Parcel) -> Result<(), Status> {
        Sink::send(self, &parcel).await
    }
}

/// What the server does about a link, on the core that serves it. None of
/// it may wait long, `verify` aside.
#[allow(async_fn_in_trait)]
pub trait Hooks {
    /// Decides whether the key in a worker's hello, which it has proved to
    /// hold, may join as the worker its token names.
    async fn verify(&self, hello: &pb::Hello) -> Result<(), Status>;
    /// The link is up, for example to hand the worker its models.
    fn linked(&self);
    /// A worker's stats, about once a minute.
    fn sample(&self, sample: Sample);
}

/// Why a link's hello wasn't accepted.
const BAD_PROOF: &str =
    "This worker couldn't prove it holds its key. Update the worker to this version.";

impl Pool {
    /// Runs a worker's link until its stream ends, and returns what to
    /// close the stream with.
    pub async fn serve(
        &self,
        mut incoming: impl Incoming,
        mut outgoing: impl Outgoing,
        join: Join,
        hooks: &impl Hooks,
    ) -> Result<(), Status> {
        if self.closing().asked().is_some() {
            return Err(Status::unavailable("The server is shutting down."));
        }
        let hello = greet(&mut incoming, &mut outgoing, &join).await?;
        hooks.verify(&hello).await?;
        // Welcome before the link joins the pool: a task picked for it the
        // moment it joins must arrive after the welcome the worker waits
        // for.
        let welcome = Order::Welcome(pb::Welcome {
            worker_id: join.worker.id.clone(),
            name: join.worker.name.clone(),
            tasks: join.worker.tasks.clone(),
        });
        outgoing.send(welcome.into()).await?;
        // Owned: the last line is written when what they are of is gone.
        let mut fields: Vec<(&str, log::Value<'_>)> = vec![
            ("worker", join.worker.name.clone().into()),
            ("addr", join.addr.to_string().into()),
            ("security", join.security.clone().into()),
        ];
        let who = fields.clone();
        fields.extend([
            ("device", hello.device.clone().into()),
            ("architectures", hello.architectures.len().into()),
            ("trains", hello.trains.into()),
            ("training_only", hello.training_only.into()),
            ("tasks", join.worker.tasks.clone().into()),
        ]);
        log::info("worker: connected", &fields);
        let ended = self.run(incoming, outgoing, join, hello, hooks).await;
        fields = who;
        fields.extend(
            ended
                .as_ref()
                .err()
                .map(|why| ("error", why.message().into())),
        );
        log::info("worker: disconnected", &fields);
        ended
    }

    /// A link that joined: reads and writes until either ends.
    async fn run(
        &self,
        incoming: impl Incoming,
        outgoing: impl Outgoing,
        join: Join,
        hello: pb::Hello,
        hooks: &impl Hooks,
    ) -> Result<(), Status> {
        let (orders, queue) = mpsc::channel(ORDERS);
        let mut seat = self.join(join, hello, orders);
        if let Some(sample) = seat.first.take() {
            hooks.sample(sample);
        }
        hooks.linked();
        let deleted = seat.deleted.clone();
        let told = pin!(async {
            match select(pin!(deleted.wait()), pin!(self.closing().wait())).await {
                Either::Left(_) => Err(Status::unauthenticated("This worker was deleted.")),
                Either::Right(_) => Ok(()),
            }
        });
        let reading = pin!(read(incoming, &seat, self.0.options.idle, hooks));
        let writing = pin!(write(outgoing, &seat, queue));
        match select(told, select(reading, writing)).await {
            Either::Left(end)
            | Either::Right(Either::Left(end))
            | Either::Right(Either::Right(end)) => end,
        }
    }
}

/// The next message of a link that hasn't joined yet.
async fn first(incoming: &mut impl Incoming) -> Result<pb::LinkRequest, Status> {
    match timeout(HELLO_TIMEOUT, incoming.next()).await {
        Ok(Ok(Some(message))) => Ok(message),
        Ok(_) => Err(Status::cancelled("The worker hung up.")),
        Err(_) => Err(Status::deadline_exceeded(
            "The worker took too long to answer.",
        )),
    }
}

/// Hears a worker's hello and has it prove that it holds the key in it: a
/// copied hello or a stolen token alone can't join.
async fn greet(
    incoming: &mut impl Incoming,
    outgoing: &mut impl Outgoing,
    join: &Join,
) -> Result<pb::Hello, Status> {
    let Some(Reply::Hello(mut hello)) = first(incoming).await?.body else {
        return Err(Status::invalid_argument(
            "A worker starts its link with a hello.",
        ));
    };
    if hello.capacity <= 0 {
        hello.capacity = DEFAULT_CAPACITY;
    }
    if let Err(why) = challenge(incoming, outgoing, &hello).await {
        log::warn(
            "worker: refused",
            &[
                ("worker", (&join.worker.name).into()),
                ("addr", join.addr.to_string().into()),
                ("error", format!("{why:?}").into()),
            ],
        );
        return Err(Status::permission_denied(BAD_PROOF));
    }
    Ok(hello)
}

/// Asks the worker to sign a fresh nonce with the key in its hello.
async fn challenge(
    incoming: &mut impl Incoming,
    outgoing: &mut impl Outgoing,
    hello: &pb::Hello,
) -> Result<(), String> {
    if hello.public_key.len() != KEY_LEN {
        return Err("no key in its hello".to_owned());
    }
    let mut nonce = [0u8; 32];
    getrandom::fill(&mut nonce).map_err(|e| e.to_string())?;
    let ask = Order::Challenge(pb::Challenge {
        nonce: nonce.to_vec(),
    });
    let said = |s: Status| s.message().to_owned();
    outgoing.send(ask.into()).await.map_err(said)?;
    let signature = match first(incoming).await.map_err(said)?.body {
        Some(Reply::Proof(proof)) => proof.signature,
        _ => Vec::new(),
    };
    let signed = [PROOF_CONTEXT, nonce.as_slice()].concat();
    UnparsedPublicKey::new(&ED25519, &hello.public_key)
        .verify(&signed, &signature)
        .map_err(|_| "the signature doesn't match".to_owned())
}

/// Hands the worker's replies to whoever waits for them, until the stream
/// ends or the worker goes quiet.
async fn read(
    mut incoming: impl Incoming,
    seat: &Seat,
    idle: Duration,
    hooks: &impl Hooks,
) -> Result<(), Status> {
    incoming.limit_silence(idle);
    loop {
        let next = incoming.next().await.map_err(|why| match why.code() {
            Code::DeadlineExceeded => {
                Status::deadline_exceeded("The worker stopped sending heartbeats.")
            }
            _ => why,
        });
        let Some(body) = next?.map(|m| m.body) else {
            return Ok(());
        };
        let Some(reply) = body else { continue };
        let task_id = match &reply {
            Reply::Heartbeat(beat) => {
                if let Some(sample) = seat.note(beat.stats.clone()) {
                    hooks.sample(sample);
                }
                continue;
            }
            Reply::PredictResult(r) => &r.task_id,
            Reply::TrainProgress(r) => &r.task_id,
            Reply::TrainResult(r) => &r.task_id,
            Reply::LoadResult(r) => &r.task_id,
            Reply::GroupShare(r) => &r.task_id,
            Reply::ReadReply(r) => &r.task_id,
            Reply::Hello(_) | Reply::Proof(_) => continue,
        };
        // Nobody may wait for it any more, and whoever does may be slow:
        // the link waits for them, as its queue is bounded.
        if let Some(waiting) = seat.replied(task_id) {
            let _ = waiting.send(reply).await;
        }
    }
}

/// Sends the worker what the pool has for it, in order. Something large
/// waits for its turn, and what comes after it with it.
async fn write(
    mut outgoing: impl Outgoing,
    seat: &Seat,
    mut queue: Receiver<Parcel>,
) -> Result<(), Status> {
    while let Some(parcel) = queue.recv().await {
        let copy = seat.turn(&parcel).await;
        if seat.sends(&parcel) {
            outgoing.send(parcel).await?;
        } else {
            parcel.let_go();
        }
        drop(copy);
        for parcel in seat.late() {
            outgoing.send(parcel).await?;
        }
    }
    Ok(())
}
