// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading databases for the server: worker/read.go.

use std::mem;

use kinetio::sync::mpsc::Sender;
use mimir_api::mimir::v1 as pb;
use pb::link_request::Body as Say;

use super::session::Link;
use super::ReadFailed;

/// Rows travel in chunks of at most this many rows or about this many
/// bytes, whichever comes first: big enough that a message's cost is
/// spread over many rows, small enough that the server starts on them at
/// once and a chunk stays far under the link's limit.
const CHUNK_ROWS: usize = 4096;
const CHUNK_BYTES: usize = 1 << 20;

/// Where a "rows" read puts what it finds. It holds one chunk at most;
/// adding waits while the link is behind.
#[derive(Debug)]
pub struct RowsOut {
    task_id: String,
    out: Sender<pb::LinkRequest>,
    columns: Vec<String>,
    width: usize,
    cells: Vec<String>,
    bytes: usize,
}

impl RowsOut {
    fn new(task_id: String, out: Sender<pb::LinkRequest>) -> RowsOut {
        RowsOut {
            task_id,
            out,
            columns: Vec::new(),
            width: 0,
            cells: Vec::new(),
            bytes: 0,
        }
    }

    /// Names the columns, before the first row.
    pub fn begin(&mut self, columns: Vec<String>) {
        self.width = columns.len();
        self.columns = columns;
    }

    /// Adds a row, taking its cells and leaving `row` empty to fill again.
    /// A short row is filled up and a long one cut, so that the rows after
    /// it keep their places. False means nobody wants more.
    pub async fn add(&mut self, row: &mut Vec<String>) -> bool {
        row.resize_with(self.width, String::new);
        self.bytes = row
            .iter()
            .fold(self.bytes, |n, c| n.saturating_add(c.len()));
        self.cells.append(row);
        let full = self.cells.len() >= CHUNK_ROWS.saturating_mul(self.width);
        if (full && self.width > 0) || self.bytes >= CHUNK_BYTES {
            let chunk = self.chunk();
            return self.send(chunk).await;
        }
        true
    }

    /// What was gathered since the last chunk.
    fn chunk(&mut self) -> pb::ReadReply {
        self.bytes = 0;
        let room = self.cells.len();
        pb::ReadReply {
            task_id: self.task_id.clone(),
            columns: mem::take(&mut self.columns),
            cells: mem::replace(&mut self.cells, Vec::with_capacity(room)),
            ..pb::ReadReply::default()
        }
    }

    /// Whether nobody waits for more rows.
    pub fn unwanted(&self) -> bool {
        self.out.is_closed()
    }

    async fn send(&self, reply: pb::ReadReply) -> bool {
        let body = Some(Say::ReadReply(reply));
        self.out.send(pb::LinkRequest { body }).await.is_ok()
    }
}

impl Link {
    /// Reads for the server and answers it: always with one last reply
    /// that has `done` set, unless the server stopped waiting.
    pub async fn read(&self, task: pb::ReadTask) {
        let mut rows = RowsOut::new(task.task_id.clone(), self.out());
        let read = match &self.machine.crew.reads {
            Some(reads) => reads.read(&task, &mut rows).await,
            // Only a server that ignored the hello asks: say so.
            None => Err(ReadFailed {
                message: "this worker can't read databases: it has no data reader (worker.Config.Reader); update it to a mimir-server worker that reads them".to_owned(),
                bad_query: false,
            }),
        };
        let last = match read {
            Ok(done) => pb::ReadReply {
                done: true,
                found: done.found,
                result: done.result,
                ..rows.chunk()
            },
            Err(failed) => pb::ReadReply {
                task_id: task.task_id,
                done: true,
                error: failed.message,
                bad_query: failed.bad_query,
                ..pb::ReadReply::default()
            },
        };
        rows.send(last).await;
    }
}
