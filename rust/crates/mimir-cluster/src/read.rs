// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading databases through workers: internal/cluster/read.go. A
//! connection the server can't reach names the workers that can, and the
//! server asks one of them, over its link, to run each read and send the
//! rows back.

use mimir_log as log;
use std::future::Future;
use std::time::Duration;

use kinetio::time::timeout;
use mimir_api::mimir::v1 as pb;
use pb::link_request::Body as Reply;
use pb::link_response::Body as Order;

use crate::error::Error;
use crate::pool::{Pool, Slot};

/// How long a read waits for one of its workers to connect, so that one
/// restarting can take the read rather than fail it.
pub const READ_WAIT: Duration = Duration::from_secs(30);

/// How long one worker may take: past its own limit on a query (five
/// minutes), so one that stops answering without dropping its link can't
/// hold the read.
pub const READ_LIMIT: Duration = Duration::from_secs(6 * 60);

/// How many replies may wait for the reader. Each is about 1 MB at most;
/// past this the link waits for the reader.
const READ_BUFFER: usize = 8;

/// How many workers one read goes through, so one that keeps dropping and
/// coming back can't keep a read going round.
const READ_TRIES: usize = 5;

/// What a worker can do with a database: rows of a query, the tables and
/// their columns, how a query would run, and its first rows.
pub const OPS: [&str; 4] = ["rows", "tables", "explain", "preview"];

/// A database read by workers.
#[derive(Debug, Clone, Copy)]
pub struct Source<'a> {
    /// The ids of the workers that reach it.
    pub workers: &'a [String],
    pub driver: &'a str,
    pub dsn: &'a str,
}

/// Takes the rows a worker reads, as they come.
pub trait Rows {
    /// The columns, before any row. Called again when another worker
    /// starts the read over: what came before no longer counts.
    fn begin(&mut self, columns: Vec<String>) -> Result<(), Error>;

    /// The most rows wanted at once; none stops the read.
    fn room(&self) -> usize {
        usize::MAX
    }

    /// Takes rows, each as wide as the columns. No more are read ahead
    /// than a few replies while this works, so it may take its time; but
    /// the worker's link waits with it, and [`READ_LIMIT`] goes on.
    fn add(&mut self, rows: Vec<Vec<String>>) -> impl Future<Output = ()>;
}

/// How far a read came.
enum Attempt {
    Done,
    /// The worker dropped; another may take over.
    Lost(String),
}

/// What taking a reply says of the read.
type Taken = Result<bool, Error>;

impl Pool {
    /// Runs `query` on one of the source's workers and hands its rows on
    /// as they arrive; how many rows it found, as the worker says it. When
    /// that worker drops part way, the next one connected starts over.
    pub async fn rows(
        &self,
        source: &Source<'_>,
        query: &str,
        rows: &mut impl Rows,
    ) -> Result<String, Error> {
        let task = read_task(source, "rows", query, &[]);
        let mut found = String::new();
        let mut width = 0;
        self.read_through(source, task, async |reply, first| {
            take_rows(reply, first, &mut width, rows, &mut found).await
        })
        .await?;
        Ok(found)
    }

    /// Runs one of the other [`OPS`] on one of the source's workers; its
    /// answer, as JSON.
    pub async fn describe(
        &self,
        source: &Source<'_>,
        op: &str,
        query: &str,
        arg: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        let task = read_task(source, op, query, arg);
        self.read_through(source, task, async |reply, _| {
            if !reply.done {
                return Err(Error::BadReply("the worker answered in parts".to_owned()));
            }
            out = reply.result;
            Ok(true)
        })
        .await?;
        Ok(out)
    }

    /// Sends `task` to one of the source's workers and hands each reply to
    /// `take` until it says that is all. A worker that drops hands the
    /// read to the next, from the start; one that answers with an error
    /// fails it.
    async fn read_through(
        &self,
        source: &Source<'_>,
        task: pb::ReadTask,
        mut take: impl AsyncFnMut(pb::ReadReply, bool) -> Taken,
    ) -> Result<(), Error> {
        if !OPS.contains(&task.op.as_str()) {
            return Err(Error::BadQuery(format!("a worker can't {:?}", task.op)));
        }
        let mut tried = Vec::new();
        for _ in 0..READ_TRIES {
            let slot = self
                .read_line(source.workers, &mut tried, READ_BUFFER)
                .await?;
            match self.read_once(slot, task.clone(), &mut take).await? {
                Attempt::Done => return Ok(()),
                Attempt::Lost(worker) => {
                    log::warn(
                        "worker: dropped during a read; trying another",
                        &[("worker", worker.to_string().into())],
                    );
                }
            }
        }
        Err(Error::ReadersDropped)
    }

    async fn read_once(
        &self,
        mut slot: Slot,
        mut task: pb::ReadTask,
        take: &mut impl AsyncFnMut(pb::ReadReply, bool) -> Taken,
    ) -> Result<Attempt, Error> {
        task.task_id = slot.id();
        let limit = self.0.options.read_limit;
        let work = async {
            slot.start(Order::Read(task)).await?;
            let mut first = true;
            loop {
                let Reply::ReadReply(reply) = slot.reply().await? else {
                    continue;
                };
                let last = reply.done;
                if last || !reply.error.is_empty() {
                    slot.done(); // the worker has nothing more to stop
                }
                if !reply.error.is_empty() {
                    return Err(if reply.bad_query {
                        Error::bad_query(&reply.error)
                    } else {
                        Error::Failed(reply.error)
                    });
                }
                if take(reply, std::mem::take(&mut first)).await? {
                    return Ok(());
                }
                if last {
                    return Err(Error::BadReply("the read ended early".to_owned()));
                }
            }
        };
        match timeout(limit, work).await {
            Err(_) => Err(Error::ReadTooLong(limit)),
            Ok(Err(Error::LinkLost)) => Ok(Attempt::Lost(slot.worker.clone())),
            Ok(end) => end.map(|()| Attempt::Done),
        }
    }
}

fn read_task(source: &Source<'_>, op: &str, query: &str, arg: &[u8]) -> pb::ReadTask {
    pb::ReadTask {
        task_id: String::new(),
        op: op.to_owned(),
        driver: source.driver.to_owned(),
        dsn: source.dsn.to_owned(),
        query: query.to_owned(),
        tables: arg.to_vec(),
    }
}

/// Hands on the rows of one reply; whether that is all.
async fn take_rows(
    reply: pb::ReadReply,
    first: bool,
    width: &mut usize,
    rows: &mut impl Rows,
    found: &mut String,
) -> Taken {
    if first || !reply.columns.is_empty() {
        if reply.columns.is_empty() {
            return Err(Error::BadReply(
                "the worker sent rows without their columns".to_owned(),
            ));
        }
        *width = reply.columns.len();
        rows.begin(reply.columns)?;
    }
    let wide = (*width).max(1);
    if !reply.cells.len().is_multiple_of(wide) {
        return Err(Error::BadReply(format!(
            "the worker sent {} cells for rows of {width}",
            reply.cells.len()
        )));
    }
    let mut left = reply.cells.len() / wide;
    let mut cells = reply.cells.into_iter();
    while left > 0 {
        let many = rows.room().min(left);
        if many == 0 {
            return Ok(true);
        }
        let row = |_| cells.by_ref().take(wide).collect();
        rows.add((0..many).map(row).collect()).await;
        left -= many;
    }
    if reply.done {
        *found = reply.found;
    }
    Ok(reply.done || rows.room() == 0)
}
