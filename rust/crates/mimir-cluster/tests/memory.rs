// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory it takes to hand workers a run or a model. It is all one
//! test, so that nothing else runs beside what it measures.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::panic, clippy::cast_possible_truncation)]

mod line;

use std::future::Future;
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

use kinetio::future::join;
use kinetio::time::sleep;
use kinetio_http::Shutdown;
use line::{serve, within, ByHand, Links};
use mimir_api::mimir::v1 as pb;
use mimir_cluster::{
    Error, File, Handout, Lesson, Memory, Need, Options, Pool, Spare, Split, Stop,
};
use pb::link_request::Body as Say;
use pb::link_response::Body as Order;

/// What the run brings, and the model.
const FILE: usize = 64 << 20;

/// One copy of it, and what goes on beside.
const ONE_COPY: u64 = (FILE + FILE / 4) as u64;

/// What the system says of this process's memory, in bytes.
fn held(what: &str) -> u64 {
    let all = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = all.lines().find_map(|l| l.strip_prefix(what)).unwrap();
    let kb = line.trim().trim_end_matches(" kB");
    kb.parse::<u64>().unwrap() << 10
}

/// How much memory `f` took at most.
async fn taking(f: impl Future<Output = ()>) -> u64 {
    // 5 forgets the most it ever held.
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = held("VmRSS:");
    f.await;
    held("VmHWM:").saturating_sub(before)
}

/// Memory for one copy of the run beside what was in use `before`.
struct ForOne {
    before: u64,
}

impl Memory for ForOne {
    fn spare(&self, _: Need) -> Spare {
        let used = held("VmRSS:").saturating_sub(self.before);
        Spare {
            free: ONE_COPY.saturating_sub(used),
            most: ONE_COPY,
        }
    }
}

/// A model's file that is mapped, and takes no memory of its own.
struct Mapped(Arc<Vec<u8>>);

impl AsRef<[u8]> for Mapped {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

/// Waits until this worker's link has ended.
async fn gone(pool: &Pool, token: &str) {
    within(async {
        while pool.online(token) {
            sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

/// Takes what hands `worker` the file, and keeps none of it.
async fn takes(mut worker: ByHand) -> ByHand {
    let mut came = worker.came.len();
    worker.came.clear();
    while came < FILE {
        let more = within(worker.link.read(&mut worker.came)).await.unwrap();
        assert_ne!(more, 0, "it ended");
        came += more;
        worker.came.clear();
    }
    worker
}

#[kinetio::test]
async fn what_is_on_its_way_is_in_memory_once() {
    let file = Arc::new(vec![b'1'; FILE]);
    let lesson = || Lesson {
        task: pb::TrainTask {
            architecture: "table-mlp".to_owned(),
            ..pb::TrainTask::default()
        },
        files: vec![(File::Csv, file.as_slice())],
    };
    let hello = || pb::Hello {
        architectures: vec!["table-mlp".to_owned()],
        group_architectures: vec!["table-mlp".to_owned()],
        trains: true,
        checks_version: true,
        capacity: 1,
        ..pb::Hello::default()
    };
    let before = held("VmRSS:");
    let pool = Pool::within(Options::default(), Arc::new(ForOne { before }));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (addr, shutdown) = (listener.local_addr().unwrap(), Shutdown::new());
    serve(Links(pool.clone()), listener, shutdown.clone());
    let stop = Stop::new();

    // It ends with its worker's link, once all of it has come.
    let one = ByHand::join(&pool, addr, "one", hello()).await;
    let took = taking(async {
        let run = pool.train("", lesson(), &stop, |_| {});
        let work = async { drop(takes(one).await) };
        let (taught, ()) = join(run, work).await;
        assert_eq!(taught.unwrap_err().error, Error::LinkLost);
    });
    let took = took.await;
    assert!(took < ONE_COPY, "a run took {} MB", took >> 20);

    // Two that share it are sent it one after the other.
    let two = ByHand::join(&pool, addr, "two", hello()).await;
    let three = ByHand::join(&pool, addr, "three", hello()).await;
    let took = taking(async {
        let split = Split { most: 2, least: 2 };
        let run = pool.train_group(split, lesson(), &stop, |_| {});
        let work = async { drop(join(takes(two), takes(three)).await) };
        let (taught, ()) = join(run, work).await;
        assert!(taught.unwrap_err().error.is_lost());
    });
    let took = took.await;
    assert!(took < ONE_COPY, "a run for two took {} MB", took >> 20);
    gone(&pool, "two").await;
    gone(&pool, "three").await;

    // So are those that are handed a model.
    let two = ByHand::join(&pool, addr, "two", hello()).await;
    let three = ByHand::join(&pool, addr, "three", hello()).await;
    let took = taking(async {
        let model = Handout {
            model_id: "m",
            version: "1",
            worker_id: "",
            architecture: "table-mlp",
            input_shape: &[2],
            labels: &[],
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        let handing = pool.warm(&model, deadline, async || Ok(Mapped(file.clone())));
        let work = async { drop(join(takes(two), takes(three)).await) };
        let ((loaded, _), ()) = join(handing, work).await;
        assert_eq!(loaded, 0, "they left before they said so");
    });
    let took = took.await;
    assert!(took < ONE_COPY, "a model for two took {} MB", took >> 20);

    // One right behind another isn't copied to follow it.
    let two_at_once = pb::Hello {
        capacity: 2,
        ..hello()
    };
    let mut one = ByHand::join(&pool, addr, "one", two_at_once).await;
    let took = taking(async {
        let before = Lesson {
            files: vec![(File::Csv, &file[..4 << 20])],
            ..lesson()
        };
        let before = pool.train("", before, &stop, |_| {});
        let next = async {
            // The first is on its way, and there is more of it than leaves
            // while the worker doesn't read on.
            let more = within(one.link.read(&mut one.came)).await.unwrap();
            assert_ne!(more, 0, "it ended");
            let start = held("VmRSS:");
            let run = pool.train("", lesson(), &stop, |_| {});
            let work = async {
                let written = async {
                    while held("VmRSS:") < start + (FILE / 8 * 7) as u64 {
                        sleep(Duration::from_millis(1)).await;
                    }
                };
                within(written).await;
                let Order::Train(first) = one.hear().await else {
                    panic!("want a run");
                };
                // It has read all of the first to say this.
                let begun = pb::TrainProgress {
                    task_id: first.task_id,
                    ..pb::TrainProgress::default()
                };
                one.say(Say::TrainProgress(begun)).await;
                drop(takes(one).await);
            };
            join(run, work).await
        };
        let (first, (second, ())) = join(before, next).await;
        for taught in [first, second] {
            assert_eq!(taught.unwrap_err().error, Error::LinkLost);
        }
    });
    let took = took.await;
    assert!(took < ONE_COPY, "one behind another took {} MB", took >> 20);
    shutdown.shutdown();
}
