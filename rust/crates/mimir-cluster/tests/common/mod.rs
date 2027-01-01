// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A worker a test speaks for: it joins a pool over channels in place of
//! a gRPC stream, and says only what the test tells it to.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::future::{poll_fn, Future};
use std::pin::pin;
use std::task::Poll;
use std::time::Duration;

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use kinetio::sync::mpsc::{channel, Receiver, Sender};
use kinetio::time::timeout;
use kinetio::JoinHandle;
use kinetio_http::grpc::Status;
use kinetio_http::protobuf::Message;
use mimir_api::mimir::v1 as pb;
use mimir_cluster::{Hooks, Incoming, Join, Outgoing, Parcel, Pool, Sample, Worker, PROOF_CONTEXT};
use pb::link_request::Body as Say;
use pb::link_response::Body as Hear;

struct In {
    said: Receiver<pb::LinkRequest>,
    silence: Option<Duration>,
}

impl Incoming for In {
    async fn next(&mut self) -> Result<Option<pb::LinkRequest>, Status> {
        let Some(limit) = self.silence else {
            return Ok(self.said.recv().await);
        };
        let said = timeout(limit, self.said.recv()).await;
        said.map_err(|_| Status::deadline_exceeded("nothing arrived"))
    }

    fn limit_silence(&mut self, limit: Duration) {
        self.silence = Some(limit);
    }
}

struct Out(Sender<pb::LinkResponse>);

impl Outgoing for Out {
    async fn send(&mut self, parcel: Parcel) -> Result<(), Status> {
        let message = pb::LinkResponse::decode(&parcel.encode_to_vec()).unwrap();
        let gone = |_| Status::cancelled("gone");
        self.0.send(message).await.map_err(gone)
    }
}

pub struct Welcome;

impl Hooks for Welcome {
    async fn verify(&self, _: &pb::Hello) -> Result<(), Status> {
        Ok(())
    }
    fn linked(&self) {}
    fn sample(&self, _: Sample) {}
}

/// What `f` comes to when it needn't wait. Else it is dropped before
/// anything else on this core has had a turn.
pub async fn poll_once<F: Future>(f: F) -> Option<F::Output> {
    let mut f = pin!(f);
    poll_fn(|cx| match f.as_mut().poll(cx) {
        Poll::Ready(done) => Poll::Ready(Some(done)),
        Poll::Pending => Poll::Ready(None),
    })
    .await
}

/// Waits for `f`, but not for ever: a wait that never ends fails here.
pub async fn within<F: std::future::Future>(f: F) -> F::Output {
    timeout(Duration::from_secs(10), f)
        .await
        .expect("still waiting after ten seconds")
}

pub struct Fake {
    pub say: Sender<pb::LinkRequest>,
    pub hear: Receiver<pb::LinkResponse>,
    pub served: JoinHandle<Result<(), Status>>,
}

pub fn worker(id: &str) -> Worker {
    Worker {
        id: id.to_owned(),
        name: id.to_owned(),
        ..Worker::default()
    }
}

pub fn hello(capacity: i32) -> pb::Hello {
    pb::Hello {
        architectures: vec!["table-mlp".to_owned()],
        capacity,
        ..pb::Hello::default()
    }
}

pub fn trainer(capacity: i32) -> pb::Hello {
    pb::Hello {
        trains: true,
        group_architectures: vec!["table-mlp".to_owned()],
        checks_version: true,
        ..hello(capacity)
    }
}

impl Fake {
    /// Joins `pool` as `worker`, on this core.
    pub async fn join(pool: &Pool, worker: Worker, mut hello: pb::Hello) -> Fake {
        let mut seed = [0; 32];
        getrandom::fill(&mut seed).unwrap();
        let key = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        hello.public_key = key.public_key().as_ref().to_vec();
        let id = worker.id.clone();
        let mut fake = Fake::dial(pool, worker);
        fake.tell(Say::Hello(hello)).await;
        let Hear::Challenge(ask) = fake.next().await else {
            panic!("no challenge");
        };
        let signature = key.sign(&[PROOF_CONTEXT, &ask.nonce].concat());
        fake.tell(Say::Proof(pb::Proof {
            signature: signature.as_ref().to_vec(),
        }))
        .await;
        assert!(matches!(fake.next().await, Hear::Welcome(_)));
        // The welcome comes just before the link joins the pool.
        within(async {
            while !pool.online(&id) {
                kinetio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        fake
    }

    /// Opens a link and says nothing.
    pub fn dial(pool: &Pool, worker: Worker) -> Fake {
        let (say, from_worker) = channel(64);
        let (to_worker, hear) = channel(64);
        let pool = pool.clone();
        let served = kinetio::spawn(async move {
            let join = Join {
                worker,
                addr: "test".to_owned(),
                ..Join::default()
            };
            let from_worker = In {
                said: from_worker,
                silence: None,
            };
            pool.serve(from_worker, Out(to_worker), join, &Welcome)
                .await
        });
        Fake { say, hear, served }
    }

    pub async fn tell(&self, body: Say) {
        self.say
            .send(pb::LinkRequest { body: Some(body) })
            .await
            .expect("the link ended");
    }

    pub async fn next(&mut self) -> Hear {
        within(self.hear.recv())
            .await
            .expect("the link ended")
            .body
            .expect("an empty message")
    }

    pub async fn beat(&self, stats: pb::Stats) {
        self.tell(Say::Heartbeat(pb::Heartbeat { stats: Some(stats) }))
            .await;
    }

    pub async fn question(&mut self) -> pb::PredictTask {
        match self.next().await {
            Hear::Predict(t) => t,
            other => panic!("want a question, got {other:?}"),
        }
    }

    pub async fn run(&mut self) -> pb::TrainTask {
        match self.next().await {
            Hear::Train(t) => t,
            other => panic!("want a run, got {other:?}"),
        }
    }

    pub async fn read(&mut self) -> pb::ReadTask {
        match self.next().await {
            Hear::Read(t) => t,
            other => panic!("want a read, got {other:?}"),
        }
    }

    pub async fn cancelled(&mut self, task_id: &str) {
        self.let_go(task_id, false).await;
    }

    /// The console says that it has stored a run's result.
    pub async fn received(&mut self, task_id: &str) {
        self.let_go(task_id, true).await;
    }

    async fn let_go(&mut self, task_id: &str, received: bool) {
        match self.next().await {
            Hear::Cancel(c) => assert_eq!((c.task_id.as_str(), c.received), (task_id, received)),
            other => panic!("want a cancel, got {other:?}"),
        }
    }

    pub async fn answer(&self, task_id: &str, output: f32) {
        self.tell(Say::PredictResult(answered(task_id, output)))
            .await;
    }

    /// Whether nothing comes for a moment.
    pub async fn quiet(&mut self) -> bool {
        timeout(Duration::from_millis(100), self.hear.recv())
            .await
            .is_err()
    }
}

pub fn answered(task_id: &str, output: f32) -> pb::PredictResult {
    pb::PredictResult {
        task_id: task_id.to_owned(),
        output: Some(pb::Tensor {
            shape: vec![1],
            values: vec![output],
        }),
        ..pb::PredictResult::default()
    }
}
