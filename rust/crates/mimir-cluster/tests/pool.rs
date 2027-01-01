// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The pool against workers the tests speak for: who gets which work, and what
//! happens when one goes quiet, drops off or is deleted.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{answered, hello, poll_once, trainer, within, worker, Fake};
use kinetio_http::grpc::Code;
use mimir_api::mimir::v1 as pb;
use mimir_cluster::{
    Answer, Error, Failed, Handout, Memory, Need, Options, Pool, Question, Spare, Split, Stop,
    Trained, Why, Worker,
};
use pb::link_request::Body as Say;
use pb::link_response::Body as Hear;

fn quick(idle: Duration) -> Pool {
    Pool::new(Options {
        idle,
        ..Options::default()
    })
}

fn soon(d: Duration) -> Instant {
    Instant::now() + d
}

async fn ask(
    pool: &Pool,
    version: &str,
    worker_id: &str,
    patience: Duration,
) -> Result<Option<Answer>, Failed> {
    let q = Question {
        model_id: "m1",
        version,
        worker_id,
        architecture: "table-mlp",
        input_shape: &[2],
        labels: &[],
        input: &[1.0, 2.0],
    };
    pool.predict(&q, soon(patience), async || Ok(b"weights".to_vec()))
        .await
}

const LONG: Duration = Duration::from_secs(10);

/// Asks on its own task, for a test that plays the worker meanwhile.
fn asking(
    pool: &Pool,
    version: &'static str,
) -> kinetio::JoinHandle<Result<Option<Answer>, Failed>> {
    let pool = pool.clone();
    kinetio::spawn(async move { ask(&pool, version, "", LONG).await })
}

#[test]
fn a_question_is_answered_and_the_weights_go_once() {
    kinetio::block_on(async {
        let pool = Pool::default();
        assert_eq!(ask(&pool, "v1", "", LONG).await, Ok(None));
        let mut w = Fake::join(&pool, worker("w1"), hello(1)).await;
        let asked = asking(&pool, "v1");
        let task = w.question().await;
        assert_eq!(task.weights, b"weights");
        assert_eq!(task.input.unwrap().values, [1.0, 2.0]);
        assert_eq!(pool.statuses()[0].busy, 1);
        w.answer(&task.task_id, 7.0).await;
        let answer = within(asked).await.unwrap().unwrap().unwrap();
        assert_eq!((answer.output, answer.worker.as_str()), (vec![7.0], "w1"));
        assert_eq!(pool.statuses()[0].busy, 0);
        assert_eq!(pool.statuses()[0].loaded["m1"], "v1");

        // The second question carries no weights; a worker that lost them
        // asks for them.
        let asked = asking(&pool, "v1");
        let task = w.question().await;
        assert!(task.weights.is_empty());
        w.tell(Say::PredictResult(pb::PredictResult {
            need_weights: true,
            ..answered(&task.task_id, 0.0)
        }))
        .await;
        let again = w.question().await;
        assert_eq!(
            (again.weights.as_slice(), &again.task_id),
            (&b"weights"[..], &task.task_id)
        );
        w.answer(&task.task_id, 8.0).await;
        assert_eq!(within(asked).await.unwrap().unwrap().unwrap().output, [8.0]);

        // What the worker says went wrong is the caller's to read.
        let asked = asking(&pool, "v2");
        let task = w.question().await;
        w.tell(Say::PredictResult(pb::PredictResult {
            error: "no room".to_owned(),
            ..answered(&task.task_id, 0.0)
        }))
        .await;
        let failed = within(asked).await.unwrap().unwrap_err();
        assert_eq!(
            failed.to_string(),
            "cluster: the worker couldn't do it: no room"
        );
    });
}

/// Asks for a version and gives up before the question has left: whatever
/// writes to the link had no turn yet.
async fn gives_up(pool: &Pool, version: &str) {
    assert!(poll_once(ask(pool, version, "", LONG)).await.is_none());
}

fn refused(task_id: &str, error: &str) -> Say {
    Say::PredictResult(pb::PredictResult {
        task_id: task_id.to_owned(),
        error: error.to_owned(),
        ..pb::PredictResult::default()
    })
}

/// A worker that isn't known to have got a new version would go on
/// answering with the old one, so it is sent it until it has answered.
#[test]
fn weights_count_once_the_worker_has_answered_with_them() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut w = Fake::join(&pool, worker("w1"), hello(1)).await;
        let loaded = || pool.statuses()[0].loaded.get("m1").cloned();
        let asked = asking(&pool, "v1");
        let task = w.question().await;
        w.answer(&task.task_id, 1.0).await;
        within(asked).await.unwrap().unwrap();

        // The weights never left.
        gives_up(&pool, "v2").await;
        assert!(matches!(w.next().await, Hear::Cancel(_)));
        assert_eq!(loaded(), None);
        // They left, and the caller gave up on the answer.
        let patience = Duration::from_millis(50);
        let (failed, task) =
            kinetio::future::join(ask(&pool, "v2", "", patience), w.question()).await;
        assert_eq!(failed.unwrap_err().error, Error::TimedOut);
        assert_eq!(task.weights, b"weights");
        w.cancelled(&task.task_id).await;
        // They came, and it couldn't load them.
        let asked = asking(&pool, "v2");
        let task = w.question().await;
        assert_eq!(task.weights, b"weights");
        w.tell(refused(&task.task_id, "no room")).await;
        assert!(within(asked).await.unwrap().is_err());
        assert_eq!(loaded(), None);

        let asked = asking(&pool, "v2");
        let task = w.question().await;
        assert_eq!(
            (task.version.as_str(), task.weights),
            ("v2", b"weights".to_vec())
        );
        w.answer(&task.task_id, 2.0).await;
        within(asked).await.unwrap().unwrap();
        assert_eq!(loaded().unwrap(), "v2");
        // It has them now. A question that goes wrong doesn't change that.
        for wrong in ["the input is odd", ""] {
            let asked = asking(&pool, "v2");
            let task = w.question().await;
            assert_eq!((task.version.as_str(), task.weights), ("v2", Vec::new()));
            w.tell(refused(&task.task_id, wrong)).await;
            assert_eq!(within(asked).await.unwrap().is_err(), !wrong.is_empty());
        }
    });
}

/// A worker that checks the version of a question is asked whether it has
/// it when that isn't known, so that a model slow to arrive isn't sent
/// again with every question.
#[test]
fn a_worker_that_checks_versions_is_asked_first() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let checks = pb::Hello {
            checks_version: true,
            ..hello(1)
        };
        let mut w = Fake::join(&pool, worker("w1"), checks).await;
        let loaded = || pool.statuses()[0].loaded.get("m1").cloned();
        gives_up(&pool, "v1").await;
        assert!(matches!(w.next().await, Hear::Cancel(_)));

        let asked = asking(&pool, "v1");
        let task = w.question().await;
        assert_eq!((task.version.as_str(), task.weights), ("v1", Vec::new()));
        assert_eq!(loaded(), None, "it hasn't said so yet");
        let need = |task_id: &str| {
            Say::PredictResult(pb::PredictResult {
                task_id: task_id.to_owned(),
                need_weights: true,
                ..pb::PredictResult::default()
            })
        };
        w.tell(need(&task.task_id)).await;
        let task = w.question().await;
        assert_eq!(
            (task.version.as_str(), task.weights),
            ("v1", b"weights".to_vec())
        );
        // The caller is gone when it has loaded them.
        asked.abort();
        w.cancelled(&task.task_id).await;
        let asked = asking(&pool, "v1");
        let task = w.question().await;
        assert!(task.weights.is_empty());
        w.answer(&task.task_id, 1.0).await;
        within(asked).await.unwrap().unwrap();
        assert_eq!(loaded().unwrap(), "v1");

        // One that has them and still asks for them has no answer to give.
        let asked = asking(&pool, "v1");
        for _ in 0..2 {
            let task = w.question().await;
            w.tell(need(&task.task_id)).await;
        }
        let failed = within(asked).await.unwrap().unwrap_err();
        let says = "it keeps asking for the weights";
        assert_eq!(failed.error, Error::Failed(says.to_owned()));
    });
}

#[test]
fn a_silent_worker_is_dropped() {
    kinetio::block_on(async {
        let pool = quick(Duration::from_millis(200));
        let mut w = Fake::join(&pool, worker("w1"), hello(1)).await;
        let asked = asking(&pool, "v1");
        w.question().await;
        let failed = within(asked).await.unwrap().unwrap_err();
        assert_eq!(
            (failed.worker.as_str(), failed.error),
            ("w1", Error::LinkLost)
        );
        assert!(!pool.online("w1") && !pool.can_predict("table-mlp", ""));
        let end = within(w.served).await.unwrap().unwrap_err();
        assert_eq!(end.code(), Code::DeadlineExceeded);
        assert_eq!(end.message(), "The worker stopped sending heartbeats.");
    });
}

#[test]
fn heartbeats_keep_a_link() {
    kinetio::block_on(async {
        let pool = quick(Duration::from_millis(200));
        let w = Fake::join(&pool, worker("w1"), hello(1)).await;
        for _ in 0..6 {
            w.beat(pb::Stats::default()).await;
            kinetio::time::sleep(Duration::from_millis(80)).await;
        }
        assert!(pool.online("w1"));
    });
}

#[test]
fn a_question_moves_off_a_lost_worker() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut one = Fake::join(&pool, worker("w1"), hello(1)).await;
        let asked = asking(&pool, "v1");
        one.question().await;
        let mut two = Fake::join(&pool, worker("w2"), hello(1)).await;
        drop(one); // its machine is gone
        let task = two.question().await;
        assert_eq!(task.weights, b"weights");
        two.answer(&task.task_id, 2.0).await;
        assert_eq!(within(asked).await.unwrap().unwrap().unwrap().worker, "w2");
    });
}

#[test]
fn a_caller_that_gives_up_frees_the_slot_and_stops_the_worker() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut w = Fake::join(&pool, worker("w1"), hello(1)).await;
        let patience = Duration::from_millis(100);
        let (failed, task) =
            kinetio::future::join(ask(&pool, "v1", "", patience), async { w.question().await })
                .await;
        assert_eq!(failed.unwrap_err().error, Error::TimedOut);
        w.cancelled(&task.task_id).await;
        assert!(pool.online("w1") && pool.can_predict("table-mlp", ""));
        // A late answer is nobody's.
        w.answer(&task.task_id, 1.0).await;

        // A call that is dropped does the same.
        let asked = asking(&pool, "v1");
        let task = w.question().await;
        asked.abort();
        w.cancelled(&task.task_id).await;
        assert!(pool.can_predict("table-mlp", ""));
    });
}

#[test]
fn a_burst_queues_for_a_slot() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut w = Fake::join(&pool, worker("w1"), hello(2)).await;
        let asked: Vec<_> = (0..6).map(|_| asking(&pool, "v1")).collect();
        for _ in 0..3 {
            let (a, b) = (w.question().await, w.question().await);
            assert!(w.quiet().await, "a third task on a worker that takes two");
            assert!(pool.statuses()[0].busy <= 2);
            w.answer(&a.task_id, 1.0).await;
            w.answer(&b.task_id, 1.0).await;
        }
        for a in asked {
            assert!(within(a).await.unwrap().unwrap().is_some());
        }
        // Waiting for a slot has an end too.
        let _held = (asking(&pool, "v1"), asking(&pool, "v1"));
        w.question().await;
        w.question().await;
        let failed = ask(&pool, "v1", "", Duration::from_millis(50)).await;
        assert_eq!(
            failed,
            Err(Failed {
                worker: String::new(),
                error: Error::TimedOut
            })
        );
    });
}

#[test]
fn models_are_handed_out_and_forgotten() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut one = Fake::join(&pool, worker("w1"), hello(1)).await;
        let mut two = Fake::join(&pool, worker("w2"), hello(1)).await;
        let warm = |worker_id: &'static str| {
            let pool = pool.clone();
            kinetio::spawn(async move {
                let model = Handout {
                    model_id: "m1",
                    version: "v1",
                    worker_id,
                    architecture: "table-mlp",
                    input_shape: &[2],
                    labels: &[],
                };
                pool.warm(&model, soon(LONG), async || Ok(b"weights".to_vec()))
                    .await
            })
        };
        let warming = warm("w1");
        let Hear::Load(task) = one.next().await else {
            panic!("want the model");
        };
        assert_eq!(task.weights, b"weights");
        assert_eq!(task.version, "v1");
        // On its way already: neither a second handout nor a question
        // sends it again, and the version it has until then will do.
        assert_eq!(within(warm("w1")).await.unwrap(), (0, None));
        let asked = asking(&pool, "v1");
        let question = one.question().await;
        assert!(question.weights.is_empty() && question.version.is_empty());
        one.answer(&question.task_id, 1.0).await;
        assert!(within(asked).await.unwrap().is_ok());
        let loaded = |error: &str| {
            Say::LoadResult(pb::LoadResult {
                task_id: task.task_id.clone(),
                error: error.to_owned(),
            })
        };
        one.tell(loaded("")).await;
        assert_eq!(within(warming).await.unwrap(), (1, None));
        // The other one can't load it.
        let warming = warm("");
        let Hear::Load(task) = two.next().await else {
            panic!("want the model");
        };
        two.tell(Say::LoadResult(pb::LoadResult {
            task_id: task.task_id,
            error: "no memory".to_owned(),
        }))
        .await;
        let (took, failed) = within(warming).await.unwrap();
        assert_eq!((took, failed.unwrap().worker.as_str()), (0, "w2"));

        // Only the one that has it is told to forget it, once.
        pool.forget("m1", "w1");
        pool.forget("m1", "");
        let Hear::Forget(f) = one.next().await else {
            panic!("want a forget");
        };
        assert_eq!(f.model_id, "m1");
        pool.forget("m1", "");
        assert!(one.quiet().await && two.quiet().await);
        assert!(pool.statuses()[0].loaded.is_empty());
    });
}

#[test]
fn closing_ends_links_and_refuses_new_ones() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let w = Fake::join(&pool, worker("w1"), hello(1)).await;
        pool.close();
        assert!(within(w.served).await.unwrap().is_ok());
        assert!(!pool.online("w1"));
        let late = Fake::dial(&pool, worker("w1"));
        let refused = within(late.served).await.unwrap().unwrap_err();
        assert_eq!(refused.message(), "The server is shutting down.");
        pool.close();
    });
}

#[test]
fn a_deleted_worker_is_cut_off() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut w = Fake::join(&pool, worker("w1"), hello(1)).await;
        let asked = asking(&pool, "v1");
        w.question().await;
        pool.drop_worker("w1");
        assert_eq!(
            within(asked).await.unwrap().unwrap_err().error,
            Error::LinkLost
        );
        let end = within(w.served).await.unwrap().unwrap_err();
        assert_eq!(
            (end.code(), end.message()),
            (Code::Unauthenticated, "This worker was deleted.")
        );
    });
}

#[test]
fn a_link_starts_with_a_hello_and_a_proof() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let refused = |first: Say| {
            let pool = pool.clone();
            async move {
                let mut w = Fake::dial(&pool, worker("w1"));
                w.tell(first).await;
                if let Some(Some(Hear::Challenge(_))) = w.hear.recv().await.map(|m| m.body) {
                    w.tell(Say::Proof(pb::Proof {
                        signature: vec![1; 64],
                    }))
                    .await;
                }
                within(w.served).await.unwrap().unwrap_err()
            }
        };
        let end = refused(Say::Heartbeat(pb::Heartbeat::default())).await;
        assert_eq!(end.message(), "A worker starts its link with a hello.");
        const BAD: &str =
            "This worker couldn't prove it holds its key. Update the worker to this version.";
        let end = refused(Say::Hello(hello(1))).await;
        assert_eq!((end.code(), end.message()), (Code::PermissionDenied, BAD));
        let end = refused(Say::Hello(pb::Hello {
            public_key: vec![7; 32],
            ..hello(1)
        }))
        .await;
        assert_eq!((end.code(), end.message()), (Code::PermissionDenied, BAD));
        let hung_up = Fake::dial(&pool, worker("w1"));
        drop(hung_up.say);
        let end = within(hung_up.served).await.unwrap().unwrap_err();
        assert_eq!(end.message(), "The worker hung up.");
    });
}

fn run() -> pb::TrainTask {
    pb::TrainTask {
        job_id: "j1".to_owned(),
        architecture: "table-mlp".to_owned(),
        csv: b"a,b\n1,2\n".to_vec(),
        ..pb::TrainTask::default()
    }
}

fn weights(task_id: &str, weights: &[u8]) -> Say {
    Say::TrainResult(pb::TrainResult {
        task_id: task_id.to_owned(),
        weights: weights.to_vec(),
        ..pb::TrainResult::default()
    })
}

#[test]
fn a_worker_takes_what_it_is_told_to() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let only = pb::Hello {
            training_only: true,
            ..trainer(3)
        };
        let _one = Fake::join(&pool, worker("w1"), only).await;
        assert!(!pool.can_predict("table-mlp", "") && pool.can_train("table-mlp", "w1"));
        assert!(pool.training_only("w1") && !pool.training_only("w2"));
        assert_eq!(pool.train_slots(), 3);
        let _two = Fake::join(&pool, worker("w2"), trainer(2)).await;
        assert_eq!(pool.train_slots(), 5);
        assert!(pool.can_predict("table-mlp", "w2"));
        pool.set_tasks("w2", "serve");
        assert_eq!(pool.train_slots(), 3);
        assert!(!pool.can_train("table-mlp", "w2"));
        pool.set_tasks("w2", "train");
        assert!(!pool.can_predict("table-mlp", "") && pool.training_only("w2"));
        assert_eq!(pool.group_workers("table-mlp"), ["w1", "w2"]);
        assert!(pool.group_workers("mnist-cnn").is_empty());
    });
}

#[test]
fn a_worker_short_of_memory_gets_less() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let one = Fake::join(&pool, worker("w1"), trainer(4)).await;
        let mut two = Fake::join(&pool, worker("w2"), trainer(1)).await;
        let pressed = |memory_pressure| pb::Stats {
            memory_pressure,
            ..pb::Stats::default()
        };
        one.beat(pressed(2)).await;
        within(async {
            while pool.statuses()[0].stats.is_none() {
                kinetio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await;
        assert!(!pool.can_train("table-mlp", "w1") && pool.can_predict("table-mlp", "w1"));
        // The question goes to the one with memory to spare.
        let asked = asking(&pool, "v1");
        let task = two.question().await;
        two.answer(&task.task_id, 1.0).await;
        assert_eq!(within(asked).await.unwrap().unwrap().unwrap().worker, "w2");
    });
}

type Training = kinetio::JoinHandle<(Result<Option<Trained>, Failed>, Vec<i32>)>;

fn teaching(pool: &Pool, split: Option<Split>, stop: &Stop) -> Training {
    teaching_it(pool, split, run(), stop)
}

fn teaching_it(pool: &Pool, split: Option<Split>, run: pb::TrainTask, stop: &Stop) -> Training {
    let (pool, stop) = (pool.clone(), stop.clone());
    kinetio::spawn(async move {
        let mut epochs = Vec::new();
        let progress = |p: pb::TrainProgress| epochs.push(p.epoch);
        let end = match split {
            None => pool.train("", run, &stop, progress).await,
            Some(split) => pool.train_group(split, run, &stop, progress).await,
        };
        (end, epochs)
    })
}

#[test]
fn a_run_reports_and_ends() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut w = Fake::join(&pool, worker("w1"), trainer(1)).await;
        let stop = Stop::new();
        let teach = teaching(&pool, None, &stop);
        let task = w.run().await;
        assert_eq!((task.job_id.as_str(), task.group_size), ("j1", 0));
        assert!(task.confirms);
        // It is full now: another run finds no room, and doesn't wait.
        assert_eq!(
            within(teaching(&pool, None, &stop)).await.unwrap().0,
            Ok(None)
        );
        for epoch in 1..=2 {
            w.tell(Say::TrainProgress(pb::TrainProgress {
                task_id: task.task_id.clone(),
                epoch,
                ..pb::TrainProgress::default()
            }))
            .await;
        }
        w.tell(weights(&task.task_id, b"made")).await;
        let (end, epochs) = within(teach).await.unwrap();
        let made = end.unwrap().unwrap();
        assert_eq!(
            (made.result.weights.as_slice(), made.worker.as_str()),
            (&b"made"[..], "w1")
        );
        assert_eq!(epochs, [1, 2]);

        // One asked to stop has a last word, and its slot is free after.
        let teach = teaching(&pool, None, &stop);
        let task = w.run().await;
        stop.stop(Why::Asked);
        w.cancelled(&task.task_id).await;
        assert!(!pool.can_train("table-mlp", ""));
        w.tell(Say::TrainResult(pb::TrainResult {
            task_id: task.task_id.clone(),
            cancelled: true,
            ..pb::TrainResult::default()
        }))
        .await;
        let failed = within(teach).await.unwrap().0.unwrap_err();
        assert_eq!(failed.error, Error::Stopped);
        assert!(pool.can_train("table-mlp", ""));

        // Its memory and its link are told apart from a failure.
        let stop = Stop::new();
        let teach = teaching(&pool, None, &stop);
        let task = w.run().await;
        w.tell(Say::TrainResult(pb::TrainResult {
            task_id: task.task_id.clone(),
            low_memory: true,
            error: "the worker is low on memory right now".to_owned(),
            ..pb::TrainResult::default()
        }))
        .await;
        let failed = within(teach).await.unwrap().0.unwrap_err();
        assert_eq!(failed.error, Error::LowMemory("w1".to_owned()));
        let teach = teaching(&pool, None, &stop);
        w.run().await;
        drop(w);
        let failed = within(teach).await.unwrap().0.unwrap_err();
        assert!(failed.error.is_lost());
    });
}

/// A worker keeps what it would make a result from again until the result
/// is stored: only then is it told that the console has it.
#[test]
fn a_worker_hears_when_its_result_is_stored() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut w = Fake::join(&pool, worker("w1"), trainer(1)).await;
        let stop = Stop::new();
        let teach = async |w: &mut Fake| {
            let teach = teaching(&pool, None, &stop);
            let task = w.run().await;
            w.tell(weights(&task.task_id, b"made")).await;
            within(teach).await.unwrap().0.unwrap().unwrap();
            assert!(w.quiet().await);
            task.task_id
        };
        // The first was made in vain, and is made again.
        teach(&mut w).await;
        pool.settle("j1", false);
        let task_id = teach(&mut w).await;
        pool.settle("another", true);
        assert!(w.quiet().await);
        pool.settle("j1", true);
        w.received(&task_id).await;
        // Once will do.
        pool.settle("j1", true);
        assert!(w.quiet().await);
    });
}

const MB: u64 = 1 << 20;

/// Three megabytes at most, of which a test says how much is free. When
/// asked for the first time it is all of them.
#[derive(Default)]
struct Three {
    asked: AtomicBool,
    free: AtomicU64,
}

impl Memory for Three {
    fn spare(&self, _: Need) -> Spare {
        let most = 3 * MB;
        let free = match self.asked.swap(true, Ordering::Relaxed) {
            false => most,
            true => self.free.load(Ordering::Relaxed),
        };
        Spare { free, most }
    }
}

impl Three {
    fn free(&self, megabytes: u64) {
        self.free.store(megabytes * MB, Ordering::Relaxed);
    }

    fn anew(&self) {
        self.free(0);
        self.asked.store(false, Ordering::Relaxed);
    }
}

/// A run whose table takes this many megabytes.
fn large(megabytes: u64) -> pb::TrainTask {
    pb::TrainTask {
        csv: vec![b'1'; usize::try_from(megabytes * MB).unwrap()],
        ..run()
    }
}

#[test]
fn a_run_waits_for_the_memory_it_takes() {
    kinetio::block_on(async {
        let memory = Arc::new(Three::default());
        memory.asked.store(true, Ordering::Relaxed);
        let pool = Pool::within(Options::default(), memory.clone());
        let stop = Stop::new();
        // With nobody to teach it there is nothing to wait for.
        let alone = within(teaching_it(&pool, None, large(2), &stop)).await;
        assert_eq!(alone.unwrap().0, Ok(None));

        let mut w = Fake::join(&pool, worker("w1"), trainer(1)).await;
        let teach = teaching_it(&pool, None, large(2), &stop);
        assert!(w.quiet().await);
        // What is small goes meanwhile, to the worker the run would take.
        let small = teaching(&pool, None, &stop);
        let task = w.run().await;
        w.tell(weights(&task.task_id, b"")).await;
        assert!(within(small).await.unwrap().0.is_ok());
        memory.free(3);
        let task = w.run().await;
        assert_eq!(task.csv, large(2).csv);
        w.tell(weights(&task.task_id, b"made")).await;
        assert!(within(teach).await.unwrap().0.is_ok());

        // It ends when it is told to, and at once when it can never fit.
        memory.free(0);
        let teach = teaching_it(&pool, None, large(2), &stop);
        assert!(w.quiet().await);
        stop.stop(Why::Asked);
        let failed = within(teach).await.unwrap().0.unwrap_err();
        assert_eq!(failed.error, Error::Stopped);
        let stop = Stop::new();
        let teach = teaching_it(&pool, None, large(4), &stop);
        let failed = within(teach).await.unwrap().0.unwrap_err();
        let (need, most) = (4 * MB, 3 * MB);
        let error = Error::OverBudget { need, most };
        let worker = String::new();
        assert_eq!(failed, Failed { worker, error });
        assert!(w.quiet().await && pool.can_train("table-mlp", ""));
    });
}

/// A question doesn't wait past its deadline for the memory that its model
/// takes on the way, and says what was missing.
#[test]
fn a_question_waits_for_the_memory_of_its_model() {
    kinetio::block_on(async {
        let memory = Arc::new(Three::default());
        memory.asked.store(true, Ordering::Relaxed);
        let pool = Pool::within(Options::default(), memory.clone());
        let mut w = Fake::join(&pool, worker("w1"), hello(2)).await;
        let asking = |megabytes: usize, patience| {
            let pool = pool.clone();
            kinetio::spawn(async move {
                let q = Question {
                    model_id: "m1",
                    version: "v1",
                    worker_id: "",
                    architecture: "table-mlp",
                    input_shape: &[1],
                    labels: &[],
                    input: &[1.0],
                };
                let file = vec![7; megabytes << 20];
                let weights = async || Ok(file.clone());
                pool.predict(&q, soon(patience), weights).await
            })
        };
        let short = asking(2, Duration::from_millis(50));
        let failed = within(short).await.unwrap().unwrap_err();
        assert_eq!(failed.error, Error::LowMemory("the console".to_owned()));
        let never = within(asking(4, LONG)).await.unwrap().unwrap_err();
        let why = "sending it this model takes about 4.0 MiB of the console's memory, which can spare 3.0 MiB at most. Give the console more memory, or raise -memory-limit";
        assert_eq!(never.error, Error::Failed(why.to_owned()));
        assert!(w.quiet().await);

        let asked = asking(2, LONG);
        assert!(w.quiet().await);
        memory.free(2);
        let task = w.question().await;
        assert_eq!(task.weights, vec![7; 2 << 20]);
        w.answer(&task.task_id, 1.0).await;
        assert!(within(asked).await.unwrap().is_ok());
    });
}

/// Memory for all that is made, but for a second copy of it only once a test
/// says so.
#[derive(Default)]
struct NoCopies(AtomicBool);

impl Memory for NoCopies {
    fn spare(&self, need: Need) -> Spare {
        let most = 64 * MB;
        let has = need == Need::Later || self.0.load(Ordering::Relaxed);
        let free = if has { most } else { 0 };
        Spare { free, most }
    }
}

/// Behind something that is still being sent, a connection would copy what
/// is large. It goes once its worker has read what went before it.
#[test]
fn what_is_large_waits_for_what_goes_before_it() {
    kinetio::block_on(async {
        let memory = Arc::new(NoCopies::default());
        let pool = Pool::within(Options::default(), memory.clone());
        let mut w = Fake::join(&pool, worker("w1"), trainer(6)).await;
        let stop = Stop::new();
        let teach = || teaching_it(&pool, None, large(2), &stop);
        let mut runs = vec![teach()];
        let first = w.run().await;
        runs.push(teach());
        assert!(w.quiet().await);
        w.tell(Say::TrainProgress(pb::TrainProgress {
            task_id: first.task_id,
            ..pb::TrainProgress::default()
        }))
        .await;
        let second = w.run().await;

        // An answer to what came later says as much, and what is small
        // needn't wait.
        let asked = asking(&pool, "v1");
        let question = w.question().await;
        runs.push(teach());
        assert!(w.quiet().await);
        w.answer(&question.task_id, 1.0).await;
        assert!(within(asked).await.unwrap().is_ok());
        w.run().await;

        // One that is given up meanwhile isn't sent, and holds up nothing.
        let given_up = teach();
        assert!(w.quiet().await);
        given_up.abort();
        let asked = asking(&pool, "v1");
        let question = loop {
            match w.next().await {
                Hear::Cancel(_) => {}
                Hear::Predict(question) => break question,
                other => panic!("want a question, got {other:?}"),
            }
        };

        // Where there is memory for a copy it goes at once.
        runs.push(teach());
        assert!(w.quiet().await);
        memory.0.store(true, Ordering::Relaxed);
        w.run().await;
        w.answer(&question.task_id, 1.0).await;
        assert!(within(asked).await.unwrap().is_ok());
        w.tell(weights(&second.task_id, b"made")).await;
        let taught = within(runs.remove(1)).await.unwrap().0;
        assert!(taught.unwrap().is_some());
    });
}

/// The last word of a run that was told to stop.
fn stopped(task_id: &str) -> Say {
    Say::TrainResult(pb::TrainResult {
        task_id: task_id.to_owned(),
        cancelled: true,
        ..pb::TrainResult::default()
    })
}

/// A run ends when the console lets its worker go, and hears that this is
/// why, not that the worker was lost.
#[test]
fn a_run_hears_that_its_worker_was_let_go() {
    kinetio::block_on(async {
        for let_go in [|p: &Pool| p.drop_worker("w1"), |p: &Pool| p.close()] {
            let pool = Pool::default();
            let mut w = Fake::join(&pool, worker("w1"), trainer(1)).await;
            let teach = teaching(&pool, None, &Stop::new());
            w.run().await;
            let_go(&pool);
            let failed = within(teach).await.unwrap().0.unwrap_err();
            assert_eq!((failed.worker.as_str(), failed.error), ("w1", Error::LetGo));
        }
    });
}

/// A machine about to be removed gets no more work, and its run ends at
/// once: with its hours up when it had it for most of them.
#[test]
fn a_worker_is_retired_with_its_machine() {
    kinetio::block_on(async {
        let hour = Duration::from_secs(3600);
        for (hours, why) in [
            (None, Error::LetGo),
            (Some(hour), Error::LinkLost), // it had just begun
            (Some(Duration::ZERO), Error::OutOfHours(Duration::ZERO)),
        ] {
            let pool = Pool::default();
            let mut w = Fake::join(&pool, worker("w1"), trainer(2)).await;
            let teach = teaching(&pool, None, &Stop::new());
            let task = w.run().await;
            pool.retire("w2", hours);
            assert!(pool.can_train("table-mlp", "w1"));
            pool.retire("w1", hours);
            let failed = within(teach).await.unwrap().0.unwrap_err();
            assert_eq!((failed.worker.as_str(), failed.error), ("w1", why));
            w.cancelled(&task.task_id).await;
            // It is there until its machine is gone.
            assert!(pool.online("w1") && pool.statuses()[0].busy == 0);
            assert!(!pool.can_train("table-mlp", "") && !pool.can_predict("table-mlp", "w1"));
            assert_eq!(
                (pool.train_slots(), pool.group_workers("table-mlp").len()),
                (0, 0)
            );
            assert_eq!(ask(&pool, "v1", "", LONG).await, Ok(None));
            // On its next machine it works as before.
            drop(w);
            within(async {
                while pool.online("w1") {
                    kinetio::time::sleep(Duration::from_millis(1)).await;
                }
            })
            .await;
            let _w = Fake::join(&pool, worker("w1"), trainer(1)).await;
            assert!(pool.can_train("table-mlp", "w1"));
        }

        // The run of a group ends for the others too.
        let pool = Pool::default();
        let mut one = Fake::join(&pool, worker("alpha"), trainer(1)).await;
        let mut two = Fake::join(&pool, worker("beta"), trainer(1)).await;
        let teach = teaching(&pool, TWO, &Stop::new());
        let (a, b) = (one.run().await, two.run().await);
        pool.retire("beta", Some(Duration::ZERO));
        two.cancelled(&b.task_id).await;
        one.cancelled(&a.task_id).await;
        one.tell(stopped(&a.task_id)).await;
        let failed = within(teach).await.unwrap().0.unwrap_err();
        assert_eq!(failed.error, Error::OutOfHours(Duration::ZERO));
    });
}

fn share(task_id: &str, round: i64, values: &[f32], weight: f64) -> Say {
    Say::GroupShare(pb::GroupShare {
        task_id: task_id.to_owned(),
        round,
        values: values.to_vec(),
        weight,
    })
}

const TWO: Option<Split> = Some(Split { most: 4, least: 0 });

#[test]
fn a_group_shares_its_weights() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let stop = Stop::new();
        let mut one = Fake::join(&pool, worker("alpha"), trainer(1)).await;
        // One alone is no group.
        assert_eq!(
            within(teaching(&pool, TWO, &stop)).await.unwrap().0,
            Ok(None)
        );
        let mut two = Fake::join(&pool, worker("beta"), trainer(1)).await;
        let teach = teaching(&pool, TWO, &stop);
        let (a, b) = (one.run().await, two.run().await);
        assert_eq!((a.group_rank, a.group_size), (0, 2));
        assert_eq!((b.group_rank, b.group_size), (1, 2));
        for round in 0..2 {
            one.tell(share(&a.task_id, round, &[1.0, 0.0], 1.0)).await;
            two.tell(share(&b.task_id, round, &[4.0, 2.0], 3.0)).await;
            for (w, task) in [(&mut one, &a), (&mut two, &b)] {
                let Hear::GroupMean(mean) = w.next().await else {
                    panic!("want the mean");
                };
                assert_eq!(
                    (mean.task_id.as_str(), mean.round),
                    (task.task_id.as_str(), round)
                );
                assert_eq!(mean.values, [3.25, 1.5]);
            }
        }
        two.tell(weights(&b.task_id, b"")).await;
        one.tell(weights(&a.task_id, b"made")).await;
        let made = within(teach).await.unwrap().0.unwrap().unwrap();
        assert_eq!(
            (made.result.weights.as_slice(), made.worker.as_str()),
            (&b"made"[..], "alpha, beta")
        );

        // A member that leaves ends the run for the others.
        let teach = teaching(&pool, TWO, &stop);
        let (a, _) = (one.run().await, two.run().await);
        drop(two);
        one.cancelled(&a.task_id).await;
        one.tell(Say::TrainResult(pb::TrainResult {
            task_id: a.task_id.clone(),
            cancelled: true,
            ..pb::TrainResult::default()
        }))
        .await;
        let failed = within(teach).await.unwrap().0.unwrap_err();
        assert_eq!(failed.error, Error::MemberLost("beta".to_owned()));
        assert!(pool.can_train("table-mlp", "alpha"));
    });
}

/// Where there is memory for one of them at a time, the members of a group
/// are sent the run and the means one after another, and they are heard
/// meanwhile.
#[test]
fn members_take_turns_where_memory_is_short() {
    kinetio::block_on(async {
        let memory = Arc::new(Three::default());
        let pool = Pool::within(Options::default(), memory.clone());
        let stop = Stop::new();
        let mut one = Fake::join(&pool, worker("alpha"), trainer(1)).await;
        let mut two = Fake::join(&pool, worker("beta"), trainer(1)).await;
        let teach = teaching_it(&pool, TWO, large(2), &stop);
        let a = one.run().await;
        assert!(two.quiet().await);
        memory.free(2);
        let b = two.run().await;
        assert_eq!((a.group_rank, b.group_rank), (0, 1));
        assert!(a.csv == large(2).csv && a.csv == b.csv);

        // A mean of a megabyte or more waits as well.
        memory.free(0);
        let values = vec![1.5; 300_000];
        one.tell(share(&a.task_id, 0, &values, 1.0)).await;
        two.tell(share(&b.task_id, 0, &values, 1.0)).await;
        assert!(one.quiet().await && two.quiet().await);
        memory.free(3);
        for w in [&mut one, &mut two] {
            let Hear::GroupMean(mean) = w.next().await else {
                panic!("want the mean");
            };
            assert_eq!(mean.values, values);
        }
        two.tell(weights(&b.task_id, b"")).await;
        one.tell(weights(&a.task_id, b"made")).await;
        assert!(within(teach).await.unwrap().0.is_ok());

        // The first fails before the second was sent anything.
        memory.anew();
        let teach = teaching_it(&pool, TWO, large(2), &stop);
        let a = one.run().await;
        one.tell(Say::TrainResult(pb::TrainResult {
            task_id: a.task_id.clone(),
            error: "broke".to_owned(),
            ..pb::TrainResult::default()
        }))
        .await;
        let failed = within(teach).await.unwrap().0.unwrap_err();
        assert_eq!(failed.error, Error::Failed("alpha: broke".to_owned()));
        assert!(two.quiet().await);
        assert!(pool.can_train("table-mlp", "beta"));
    });
}

/// Rounds that a member begins without waiting for the ones before would
/// pile up here for as long as it goes on.
#[test]
fn a_member_waits_for_the_mean_before_its_next_round() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut one = Fake::join(&pool, worker("alpha"), trainer(1)).await;
        let mut two = Fake::join(&pool, worker("beta"), trainer(1)).await;
        let teach = teaching(&pool, TWO, &Stop::new());
        let (a, _) = (one.run().await, two.run().await);
        for round in 0..3 {
            one.tell(share(&a.task_id, round, &[1.0], 1.0)).await;
        }
        one.cancelled(&a.task_id).await;
        drop((one, two));
        let failed = within(teach).await.unwrap().0.unwrap_err();
        let why = "alpha: began round 2 before the ones before it ended";
        assert_eq!(failed.error, Error::Failed(why.to_owned()));
    });
}

/// Workers of the Go version average other numbers than those of this one,
/// in another order: a run is never split between the two.
#[test]
fn workers_of_the_go_version_teach_alone() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let stop = Stop::new();
        let go = pb::Hello {
            checks_version: false,
            ..trainer(1)
        };
        let mut old = Fake::join(&pool, worker("old"), go.clone()).await;
        let _older = Fake::join(&pool, worker("older"), go).await;
        let mut one = Fake::join(&pool, worker("one"), trainer(1)).await;
        assert_eq!(pool.group_workers("table-mlp"), ["one"]);
        // One is no group, and nobody waits for the others to be free.
        for split in [TWO, Some(Split { most: 3, least: 3 })] {
            let taught = within(teaching(&pool, split, &stop)).await;
            assert_eq!(taught.unwrap().0, Ok(None));
        }
        assert!(pool.can_train("table-mlp", "old"));
        let mut two = Fake::join(&pool, worker("two"), trainer(1)).await;
        let _teach = teaching(&pool, Some(Split { most: 4, least: 3 }), &stop);
        assert_eq!(one.run().await.group_size, 2);
        assert_eq!(two.run().await.group_size, 2);
        assert!(old.quiet().await);
    });
}

#[test]
fn a_group_checks_what_it_is_sent() {
    kinetio::block_on(async {
        for (second, why) in [
            (
                share("", 0, &[1.0], 1.0),
                "beta: sent 1 weights for round 0, another member 2",
            ),
            (
                share("", 0, &[1.0, 1.0], -1.0),
                "beta: weighed round 0 by -1",
            ),
            (
                share("", 0, &[1.0, 1.0], 0.0),
                "beta: round 0 weighs nothing",
            ),
            (
                Say::TrainResult(pb::TrainResult {
                    error: "broke".to_owned(),
                    ..pb::TrainResult::default()
                }),
                "beta: broke",
            ),
            (
                Say::TrainResult(pb::TrainResult {
                    cancelled: true,
                    ..pb::TrainResult::default()
                }),
                "the worker stopped the task",
            ),
        ] {
            let pool = Pool::default();
            let mut one = Fake::join(&pool, worker("alpha"), trainer(1)).await;
            let mut two = Fake::join(&pool, worker("beta"), trainer(1)).await;
            let teach = teaching(&pool, TWO, &Stop::new());
            let (a, b) = (one.run().await, two.run().await);
            one.tell(share(&a.task_id, 0, &[1.0, 2.0], 0.0)).await;
            kinetio::time::sleep(Duration::from_millis(20)).await;
            two.tell(match second {
                Say::GroupShare(s) => Say::GroupShare(pb::GroupShare {
                    task_id: b.task_id.clone(),
                    ..s
                }),
                Say::TrainResult(r) => Say::TrainResult(pb::TrainResult {
                    task_id: b.task_id.clone(),
                    ..r
                }),
                other => other,
            })
            .await;
            one.cancelled(&a.task_id).await;
            drop((one, two));
            let failed = within(teach).await.unwrap().0.unwrap_err();
            assert_eq!(failed.error, Error::Failed(why.to_owned()));
        }
    });
}

#[test]
fn a_run_asked_to_split_waits_for_its_workers() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let stop = Stop::new();
        let three = Some(Split { most: 3, least: 3 });
        let mut one = Fake::join(&pool, worker("alpha"), trainer(1)).await;
        assert_eq!(
            within(teaching(&pool, three, &stop)).await.unwrap().0,
            Ok(None)
        );
        let _two = Fake::join(&pool, worker("beta"), trainer(1)).await;
        let alone = teaching(&pool, None, &stop);
        let task = one.run().await;
        let failed = within(teaching(&pool, three, &stop)).await.unwrap().0;
        assert_eq!(failed.unwrap_err().error, Error::WaitForWorkers);
        one.tell(weights(&task.task_id, b"made")).await;
        within(alone).await.unwrap().0.unwrap();
        // Two are all there are: enough for a run that wants three.
        let _teach = teaching(&pool, three, &stop);
        assert_eq!(one.run().await.group_size, 2);
    });
}

/// Calls from every core at once, answered by workers whose links live on
/// different cores, one of which vanishes with answers owed and one that
/// goes silent: every caller gets an answer or a reason, and no worker
/// ever has more than it takes.
#[test]
fn calls_from_every_core() {
    const CORES: usize = 4;
    const CALLS: usize = 300;
    let pool = quick(Duration::from_millis(1500));
    let answered_by_all = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    kinetio::Builder::new()
        .workers(CORES)
        .run(|core| {
            let pool = pool.clone();
            let answered_by_all = answered_by_all.clone();
            let most = most.clone();
            async move {
                // Core 0's worker answers all it gets, core 1's vanishes
                // after 40 tasks, core 2's says nothing at all.
                let answers = [usize::MAX, 40, 0].get(core).copied();
                let work = answers.map(|answers| {
                    let pool = pool.clone();
                    let most = most.clone();
                    kinetio::spawn(async move {
                        let id = format!("w{core}");
                        let mut w = Fake::join(&pool, worker(&id), hello(4)).await;
                        let mut left = answers;
                        while left > 0 {
                            let Some(m) = w.hear.recv().await else { return };
                            let busiest = pool.statuses().iter().map(|s| s.busy).max();
                            most.fetch_max(busiest.unwrap_or(0), Ordering::Relaxed);
                            if let Some(Hear::Predict(t)) = m.body {
                                w.answer(&t.task_id, 1.0).await;
                                left -= 1;
                            }
                        }
                        if answers == 0 {
                            kinetio::time::sleep(Duration::from_secs(20)).await;
                        }
                    })
                });
                while !(pool.online("w0") && pool.online("w1") && pool.online("w2"))
                    && answered_by_all.load(Ordering::Relaxed) == 0
                {
                    kinetio::time::sleep(Duration::from_millis(1)).await;
                }
                let calls: Vec<_> = (0..CALLS)
                    .map(|_| {
                        let pool = pool.clone();
                        kinetio::spawn(async move { ask(&pool, "v1", "", LONG).await })
                    })
                    .collect();
                for call in calls {
                    match call.await.unwrap() {
                        Ok(answer) => {
                            assert_eq!(answer.unwrap().output, [1.0]);
                            answered_by_all.fetch_add(1, Ordering::Relaxed);
                        }
                        // Lost twice, with two workers failing at once.
                        Err(failed) => assert_eq!(failed.error, Error::LinkLost),
                    }
                }
                drop(work);
            }
        })
        .unwrap();
    let answered = answered_by_all.load(Ordering::Relaxed);
    assert!(answered >= CORES * CALLS - 8, "only {answered} answered");
    assert!(most.load(Ordering::Relaxed) <= 4);
}

#[test]
fn a_task_nobody_waits_for_is_not_sent() {
    kinetio::block_on(async {
        // A worker that doesn't read its link: what piles up for it is
        // bounded, and callers who gave up leave nothing behind.
        let pool = quick(Duration::from_secs(5));
        let reads = Worker {
            read_data: true,
            ..worker("w1")
        };
        let mut w = Fake::join(&pool, reads, hello(200)).await;
        let calls: Vec<_> = (0..150)
            .map(|_| {
                let pool = pool.clone();
                kinetio::spawn(
                    async move { ask(&pool, "v1", "", Duration::from_millis(100)).await },
                )
            })
            .collect();
        for call in calls {
            assert_eq!(
                within(call).await.unwrap().unwrap_err().error,
                Error::TimedOut
            );
        }
        assert_eq!(pool.statuses()[0].busy, 0);
        // It reads again: some tasks, each with its cancel, and then the
        // link works as before.
        let mut open = HashMap::new();
        loop {
            match kinetio::time::timeout(Duration::from_millis(200), w.hear.recv()).await {
                Err(_) => break,
                Ok(m) => match m.unwrap().body.unwrap() {
                    Hear::Predict(t) => drop(open.insert(t.task_id, ())),
                    Hear::Cancel(c) => drop(open.remove(&c.task_id)),
                    other => panic!("{other:?}"),
                },
            }
        }
        assert!(open.is_empty(), "tasks left running: {open:?}");
        let asked = asking(&pool, "v1");
        let task = w.question().await;
        w.answer(&task.task_id, 3.0).await;
        assert!(within(asked).await.unwrap().is_ok());
    });
}
