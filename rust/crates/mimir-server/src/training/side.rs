// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Between the queue of runs and the database. The queue
//! ([`mimir_training::Runner`]) works on plain threads and waits for its
//! answers, while a database connection stays on the core that opened it.
//! So one thread with a runtime of its own, the [`Side`], keeps the
//! connections, and the queue's threads hand it work and wait.

use std::future::Future;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, RecvTimeoutError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use kinetio::future::{select, Either};
use kinetio::sync::mpsc;
use kinetio::time::{sleep, timeout};
use mimir_training::{Error, Result};
use stormbreaker::driver::postgres::AsyncPgDb;

use crate::alerts::Notifier;
use crate::app::{Core, Shared};
use crate::background::insist::Tries;
use crate::datasets::service::Datasets;
use crate::workers::Workers;

/// How much work may wait for the thread. Each run asks for one thing at a
/// time, so it never fills while the database answers.
const WAITING: usize = 256;

/// How long an answer from the database may take.
pub const SOON: Duration = Duration::from_secs(60);

/// How much longer than its own limit a caller waits, for an answer on its
/// way.
const GRACE: Duration = Duration::from_secs(5);

/// How often work that ends with the server looks whether it should.
const LOOK: Duration = Duration::from_millis(100);

/// What the thread does its work with.
pub struct Desk {
    pub core: Core,
    pub datasets: Datasets,
    pub notifier: Notifier,
    pub workers: Workers,
    ending: Arc<AtomicBool>,
}

impl Desk {
    fn new(shared: &Shared, ending: Arc<AtomicBool>) -> Desk {
        let core = Core::new(shared);
        Desk {
            datasets: Datasets::new(
                core.db.clone(),
                shared.secrets.clone(),
                shared.data.clone(),
                core.record.clone(),
            ),
            notifier: Notifier::new(core.db.clone(), shared.secrets.clone()),
            workers: core.workers(),
            core,
            ending,
        }
    }

    pub async fn db(&self) -> Result<AsyncPgDb> {
        let db = self.core.db.get().await;
        db.map_err(|e| Error::other(format!("store: {e}")))
    }

    /// The data folder.
    pub fn data(&self) -> &str {
        &self.core.shared.data
    }

    /// Runs `work` unless the server stops first, when `work` is dropped
    /// part way.
    pub async fn unless_ending<T>(&self, work: impl Future<Output = Result<T>>) -> Result<T> {
        let ending = async {
            while !self.ending.load(Ordering::Relaxed) {
                sleep(LOOK).await;
            }
        };
        match select(std::pin::pin!(work), std::pin::pin!(ending)).await {
            Either::Left(done) => done,
            Either::Right(()) => Err(Error::Stopped),
        }
    }
}

/// Something for the thread to do.
enum Order {
    Work(Box<dyn FnOnce(Rc<Desk>) + Send>),
    /// Leave everything and end.
    End,
}

/// The way in, from any thread.
pub struct Side {
    orders: mpsc::Sender<Order>,
    ending: Arc<AtomicBool>,
}

impl Side {
    /// Starts the thread, which ends at [`Side::end`].
    pub fn start(shared: Shared) -> std::io::Result<(Side, JoinHandle<()>)> {
        let (orders, mut todo) = mpsc::channel(WAITING);
        let ending = Arc::new(AtomicBool::new(false));
        let side = Side {
            orders,
            ending: ending.clone(),
        };
        let serve = move || {
            kinetio::block_on(async move {
                let desk = Rc::new(Desk::new(&shared, ending));
                while let Some(Order::Work(work)) = todo.recv().await {
                    work(desk.clone());
                }
            });
        };
        let thread = std::thread::Builder::new()
            .name("training-store".into())
            .spawn(serve)?;
        Ok((side, thread))
    }

    /// Has `work` done and waits for its answer, up to `limit`. Never call
    /// it from a core: it holds up the thread it is called on.
    pub fn ask<T, W>(
        &self,
        limit: Duration,
        work: impl FnOnce(Rc<Desk>) -> W + Send + 'static,
    ) -> Result<T>
    where
        T: Send + 'static,
        W: Future<Output = Result<T>> + 'static,
    {
        let (answer, heard) = sync_channel(1);
        let order = Order::Work(Box::new(move |desk| {
            drop(kinetio::spawn(async move {
                let done = timeout(limit, work(desk)).await;
                // Whoever asked may have given up on it.
                let _ = answer.try_send(done.unwrap_or_else(|_| Err(too_slow())));
            }));
        }));
        self.hand_over(order, limit)?;
        match heard.recv_timeout(limit + GRACE) {
            Ok(done) => done,
            Err(RecvTimeoutError::Timeout) => Err(too_slow()),
            // The work broke, or the thread ended with it undone.
            Err(RecvTimeoutError::Disconnected) if self.ending.load(Ordering::Relaxed) => {
                Err(Error::Stopped)
            }
            Err(RecvTimeoutError::Disconnected) => {
                Err(Error::Broke("the work beside the queue broke".into()))
            }
        }
    }

    /// Has `work` done, again and again for as long as the database is away
    /// and the server doesn't stop, so that no run is lost for that. `work`
    /// [asks](Side::ask) for what it needs. It may be done twice, when the
    /// answer to the first try was lost on its way here.
    pub fn insist<T>(&self, work: impl Fn() -> Result<T>) -> Result<T> {
        let mut tries = Tries::default();
        loop {
            let done = work();
            // Any other failure is an answer.
            if !matches!(done, Err(Error::Other(_))) {
                return done;
            }
            let next = self.ask(SOON, async move |desk| {
                let mut tries = tries;
                let again = async { Ok(tries.another(&desk.core.db).await) };
                let again = desk.unless_ending(again).await?;
                Ok(again.then_some(tries))
            });
            match next {
                Ok(Some(next)) => tries = next,
                _ => return done,
            }
        }
    }

    /// Has `work` done without waiting for it, for as long as the thread
    /// lasts.
    pub fn leave<W>(&self, work: impl FnOnce(Rc<Desk>) -> W + Send + 'static)
    where
        W: Future<Output = ()> + 'static,
    {
        let order = Order::Work(Box::new(move |desk| {
            drop(kinetio::spawn(work(desk)));
        }));
        // It is only refused when the thread has ended.
        let _ = self.hand_over(order, SOON);
    }

    fn hand_over(&self, mut order: Order, limit: Duration) -> Result<()> {
        let until = Instant::now() + limit;
        loop {
            match self.orders.try_send(order) {
                Ok(()) => return Ok(()),
                Err(mpsc::TrySendError::Closed(_)) => return Err(Error::Stopped),
                Err(mpsc::TrySendError::Full(back)) => order = back,
            }
            if Instant::now() >= until {
                return Err(too_slow());
            }
            std::thread::sleep(LOOK);
        }
    }

    /// Has the work that ends with the server end now, such as fetching
    /// rows, and nobody wait for a database that is away; what a run writes
    /// about itself still goes through.
    pub fn stop_waiting(&self) {
        self.ending.store(true, Ordering::Relaxed);
    }

    /// Ends the thread, and with it whatever it was still doing.
    pub fn end(&self) {
        self.stop_waiting();
        let _ = self.hand_over(Order::End, SOON);
    }
}

fn too_slow() -> Error {
    Error::other("the database took too long to answer")
}
