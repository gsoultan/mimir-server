// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Databases read through workers the tests speak for. After
//! internal/cluster/read_test.go.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::cell::Cell;
use std::time::Duration;

use common::{hello, within, worker, Fake};
use kinetio::time::timeout;
use mimir_api::mimir::v1 as pb;
use mimir_cluster::{Error, Options, Pool, Rows, Source, Stop, Why, Worker};
use pb::link_request::Body as Say;

/// Keeps the rows of a read, or stops after a few.
struct Keep {
    columns: Vec<String>,
    rows: Vec<Vec<String>>,
    most: usize,
}

impl Default for Keep {
    fn default() -> Keep {
        Keep {
            columns: Vec::new(),
            rows: Vec::new(),
            most: usize::MAX,
        }
    }
}

impl Rows for Keep {
    fn begin(&mut self, columns: Vec<String>) -> Result<(), Error> {
        self.columns = columns;
        self.rows.clear();
        Ok(())
    }

    fn room(&self) -> usize {
        self.most - self.rows.len()
    }

    async fn add(&mut self, mut rows: Vec<Vec<String>>) {
        self.rows.append(&mut rows);
    }
}

type Reading = kinetio::JoinHandle<(Result<String, Error>, Keep)>;

fn reading(pool: &Pool, workers: &[&str], keep: Keep) -> Reading {
    let pool = pool.clone();
    let workers: Vec<String> = workers.iter().map(|w| (*w).to_owned()).collect();
    let mut keep = keep;
    kinetio::spawn(async move {
        let source = Source {
            workers: &workers,
            driver: "postgres",
            dsn: "postgres://db",
        };
        let end = pool.rows(&source, "select 1", &mut keep).await;
        (end, keep)
    })
}

async fn reader(pool: &Pool, id: &str) -> Fake {
    let on = Worker {
        read_data: true,
        ..worker(id)
    };
    let hello = pb::Hello {
        reads_data: true,
        ..hello(1)
    };
    Fake::join(pool, on, hello).await
}

fn quick() -> Pool {
    Pool::new(Options {
        read_wait: Duration::from_millis(200),
        read_limit: Duration::from_millis(400),
        ..Options::default()
    })
}

fn cells(task_id: &str, columns: &[&str], cells: &[&str], done: bool) -> Say {
    let own = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect();
    Say::ReadReply(pb::ReadReply {
        task_id: task_id.to_owned(),
        columns: own(columns),
        cells: own(cells),
        done,
        found: if done { "9".to_owned() } else { String::new() },
        ..pb::ReadReply::default()
    })
}

#[test]
fn rows_arrive_in_order() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut w = reader(&pool, "w1").await;
        let read = reading(&pool, &["w1"], Keep::default());
        let task = w.read().await;
        assert_eq!(
            (task.op.as_str(), task.driver.as_str()),
            ("rows", "postgres")
        );
        assert_eq!(
            (task.dsn.as_str(), task.query.as_str()),
            ("postgres://db", "select 1")
        );
        w.tell(cells(
            &task.task_id,
            &["a", "b"],
            &["1", "2", "3", "4"],
            false,
        ))
        .await;
        w.tell(cells(&task.task_id, &[], &["5", "6"], true)).await;
        let (found, kept) = within(read).await.unwrap();
        assert_eq!(found.unwrap(), "9");
        assert_eq!(kept.columns, ["a", "b"]);
        assert_eq!(kept.rows, [["1", "2"], ["3", "4"], ["5", "6"]]);
        assert!(w.quiet().await, "a finished read is not cancelled");
    });
}

/// Takes rows only once it is told to go on.
struct Busy {
    go: Stop,
    rows: usize,
}

impl Rows for Busy {
    fn begin(&mut self, _: Vec<String>) -> Result<(), Error> {
        Ok(())
    }

    async fn add(&mut self, rows: Vec<Vec<String>>) {
        self.go.wait().await;
        for row in rows {
            assert_eq!(row, [self.rows.to_string()]);
            self.rows += 1;
        }
    }
}

#[test]
fn a_busy_reader_holds_the_worker_back() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut w = reader(&pool, "w1").await;
        let (go, reads) = (Stop::new(), pool.clone());
        let mut busy = Busy {
            go: go.clone(),
            rows: 0,
        };
        let read = kinetio::spawn(async move {
            let workers = ["w1".to_owned()];
            let source = Source {
                workers: &workers,
                driver: "postgres",
                dsn: "postgres://db",
            };
            let found = reads.rows(&source, "select 1", &mut busy).await;
            (found, busy.rows)
        });
        let task = w.read().await;
        let sent = Cell::new(0);
        let sending = async {
            for n in 0..500 {
                let row = n.to_string();
                w.tell(cells(&task.task_id, &["n"], &[&row], n == 499))
                    .await;
                sent.set(n + 1);
            }
        };
        let mut sending = std::pin::pin!(sending);
        let held = timeout(Duration::from_millis(200), sending.as_mut()).await;
        // The channel in place of the stream holds 64, the read a few more.
        assert!(held.is_err() && sent.get() < 80, "{} sent", sent.get());
        go.stop(Why::Asked);
        within(sending).await;
        let (found, rows) = within(read).await.unwrap();
        assert_eq!((found.unwrap().as_str(), rows), ("9", 500));
    });
}

#[test]
fn a_dropped_worker_hands_the_read_on() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut one = reader(&pool, "w1").await;
        let mut two = reader(&pool, "w2").await;
        let read = reading(&pool, &["w1", "w2"], Keep::default());
        let task = one.read().await;
        one.tell(cells(&task.task_id, &["a"], &["old"], false))
            .await;
        kinetio::time::sleep(Duration::from_millis(20)).await;
        drop(one);
        let task = two.read().await;
        two.tell(cells(&task.task_id, &["a"], &["new"], true)).await;
        let (found, kept) = within(read).await.unwrap();
        assert!(found.is_ok());
        assert_eq!(kept.rows, [["new"]]);
    });
}

#[test]
fn a_refused_query_goes_nowhere_else() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut one = reader(&pool, "w1").await;
        let mut two = reader(&pool, "w2").await;
        for bad_query in [true, false] {
            let read = reading(&pool, &["w1", "w2"], Keep::default());
            let task = one.read().await;
            one.tell(Say::ReadReply(pb::ReadReply {
                task_id: task.task_id,
                error: "dbsource: bad query: no such table".to_owned(),
                bad_query,
                done: true,
                ..pb::ReadReply::default()
            }))
            .await;
            let failed = within(read).await.unwrap().0.unwrap_err();
            assert_eq!(failed.is_bad_query(), bad_query);
            assert_eq!(
                failed.to_string(),
                if bad_query {
                    "dbsource: bad query: no such table"
                } else {
                    "cluster: the worker couldn't do it: dbsource: bad query: no such table"
                }
            );
        }
        assert!(two.quiet().await);
    });
}

#[test]
fn a_read_waits_for_its_workers() {
    kinetio::block_on(async {
        let pool = quick();
        let (end, _) = within(reading(&pool, &["w1"], Keep::default()))
            .await
            .unwrap();
        assert_eq!(end, Err(Error::NoReader));
        let read = reading(&pool, &["w1"], Keep::default());
        kinetio::time::sleep(Duration::from_millis(50)).await;
        let _other = reader(&pool, "w2").await; // not one of its workers
        let mut w = reader(&pool, "w1").await;
        let task = w.read().await;
        w.tell(cells(&task.task_id, &["a"], &[], true)).await;
        assert!(within(read).await.unwrap().0.is_ok());

        // Switched off on its page it isn't asked; switched on, a read
        // that waits gets it.
        pool.set_read_data("w1", false);
        let read = reading(&pool, &["w1"], Keep::default());
        assert!(w.quiet().await);
        pool.set_read_data("w1", true);
        let task = w.read().await;
        w.tell(cells(&task.task_id, &["a"], &[], true)).await;
        assert!(within(read).await.unwrap().0.is_ok());
        pool.close();
        let (end, _) = within(reading(&pool, &["w1"], Keep::default()))
            .await
            .unwrap();
        assert_eq!(end, Err(Error::NoReader));
    });
}

#[test]
fn reads_spread_and_stop() {
    kinetio::block_on(async {
        let pool = quick();
        let mut one = reader(&pool, "w1").await;
        let mut two = reader(&pool, "w2").await;
        // The first named takes the first, the other the second.
        let first = reading(
            &pool,
            &["w2", "w1"],
            Keep {
                most: 2,
                ..Keep::default()
            },
        );
        let a = two.read().await;
        let second = reading(&pool, &["w2", "w1"], Keep::default());
        let b = one.read().await;
        // Enough rows stop the worker's query.
        two.tell(cells(&a.task_id, &["a"], &["1", "2", "3"], false))
            .await;
        let (end, kept) = within(first).await.unwrap();
        assert!(end.is_ok());
        assert_eq!(kept.rows.len(), 2);
        two.cancelled(&a.task_id).await;
        // A worker that goes quiet past the limit is told to stop.
        let failed = within(second).await.unwrap().0.unwrap_err();
        assert_eq!(
            failed.to_string(),
            "dbsource: bad query: the worker took longer than 400ms to read"
        );
        one.cancelled(&b.task_id).await;
        // So is one whose caller went away.
        let read = reading(&pool, &["w1"], Keep::default());
        let c = one.read().await;
        read.abort();
        one.cancelled(&c.task_id).await;
    });
}

#[test]
fn a_worker_that_keeps_dropping_ends_the_read() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let read = reading(&pool, &["w1"], Keep::default());
        for _ in 0..5 {
            let mut w = reader(&pool, "w1").await;
            w.read().await;
        }
        let failed = within(read).await.unwrap().0.unwrap_err();
        assert_eq!(failed, Error::ReadersDropped);
    });
}

#[test]
fn replies_that_make_no_sense_fail_the_read() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut w = reader(&pool, "w1").await;
        for (columns, sent, why) in [
            (
                &["a", "b"][..],
                &["1", "2", "3"][..],
                "cluster: the worker sent 3 cells for rows of 2",
            ),
            (
                &[],
                &["1"],
                "cluster: the worker sent rows without their columns",
            ),
        ] {
            let read = reading(&pool, &["w1"], Keep::default());
            let task = w.read().await;
            w.tell(cells(&task.task_id, columns, sent, false)).await;
            assert_eq!(within(read).await.unwrap().0.unwrap_err().to_string(), why);
            w.cancelled(&task.task_id).await;
        }
    });
}

#[test]
fn a_worker_describes_a_database() {
    kinetio::block_on(async {
        let pool = Pool::default();
        let mut w = reader(&pool, "w1").await;
        let workers = ["w1".to_owned()];
        let describe = |op: &'static str| {
            let (pool, workers) = (pool.clone(), workers.clone());
            kinetio::spawn(async move {
                let source = Source {
                    workers: &workers,
                    driver: "mysql",
                    dsn: "d",
                };
                pool.describe(&source, op, "select 1", b"[]").await
            })
        };
        let read = describe("explain");
        let task = w.read().await;
        assert_eq!(
            (task.op.as_str(), task.tables.as_slice()),
            ("explain", &b"[]"[..])
        );
        w.tell(Say::ReadReply(pb::ReadReply {
            task_id: task.task_id,
            done: true,
            result: b"{}".to_vec(),
            ..pb::ReadReply::default()
        }))
        .await;
        assert_eq!(within(read).await.unwrap().unwrap(), b"{}");
        let failed = within(describe("drop")).await.unwrap().unwrap_err();
        assert_eq!(
            failed.to_string(),
            "dbsource: bad query: a worker can't \"drop\""
        );
    });
}
