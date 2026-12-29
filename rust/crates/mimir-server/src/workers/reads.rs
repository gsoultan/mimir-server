// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Reading databases on this machine's network for a server, when this
//! program runs as a worker and its page there says it may: Go's
//! `dbsource.Serve`. The server's own check for its database is not made
//! here: that database isn't on this network, and reaching this network is
//! what the worker is for.

use mimir_api::mimir::v1::ReadTask;
use mimir_cluster::worker::{ReadDone, ReadFailed, Reading, ReadsData, RowsOut};
use serde::Serialize;

use super::remote::{reads, Seen, BAD, ONLY};
use crate::connections::check;
use crate::connections::fetch::{self, Sink};
use crate::connections::source::{self, Failure, Table, TIMEOUT};
use crate::text::go_quote;

/// The least columns the rows of a dataset have: the answer and something
/// to learn from.
const LEAST_COLUMNS: usize = 2;

/// Reads PostgreSQL and MySQL databases, through the drivers the server
/// reads its own connections with.
#[derive(Debug, Clone, Copy, Default)]
pub struct Databases;

impl ReadsData for Databases {
    fn read<'a>(&'a self, task: &'a ReadTask, rows: &'a mut RowsOut) -> Reading<'a> {
        Box::pin(async move {
            // Each wait on the database is bounded; this bounds them all
            // together.
            match kinetio::time::timeout(TIMEOUT, serve(task, rows)).await {
                Ok(read) => read,
                Err(_) => Err(Failure::TimedOut),
            }
            .map_err(failed)
        })
    }
}

/// Sends a query's rows on to the server.
struct Sent<'a> {
    rows: &'a mut RowsOut,
    /// Whether nobody wants more.
    over: bool,
}

impl Sink for Sent<'_> {
    fn begin(&mut self, columns: Vec<String>) {
        self.rows.begin(columns);
    }

    fn room(&self) -> usize {
        if self.over {
            0
        } else {
            fetch::BATCH_ROWS
        }
    }

    async fn add(&mut self, rows: Vec<Vec<String>>) {
        for mut row in rows {
            if !self.rows.add(&mut row).await {
                self.over = true;
                return;
            }
        }
    }
}

async fn serve(task: &ReadTask, rows: &mut RowsOut) -> Result<ReadDone, Failure> {
    let (driver, dsn, query) = (&task.driver, &task.dsn, &task.query);
    if !reads(driver) {
        return Err(Failure::Bad(ONLY.to_owned()));
    }
    match task.op.as_str() {
        "rows" => {
            let mut to = Sent { rows, over: false };
            fetch::each(driver, dsn, None, query, LEAST_COLUMNS, TIMEOUT, &mut to).await?;
            Ok(ReadDone::default())
        }
        "tables" => answer(&source::tables(driver, dsn, None).await?),
        "explain" => {
            let tables = planned(&task.tables)?;
            answer(&check::explain(driver, dsn, None, query, &tables).await?)
        }
        "preview" => {
            let p = fetch::preview(driver, dsn, None, query).await?;
            answer(&Seen {
                columns: p.columns,
                kinds: p.kinds.into_iter().map(str::to_owned).collect(),
                rows: p.rows,
                total: p.total,
            })
        }
        op => Err(Failure::Bad(format!("a worker can't {}", go_quote(op)))),
    }
}

/// The tables a plan is made with, as the server sends them.
fn planned(json: &[u8]) -> Result<Vec<Table>, Failure> {
    if json.is_empty() {
        return Ok(Vec::new());
    }
    let tables: Option<Vec<Table>> = serde_json::from_slice(json)
        .map_err(|e| Failure::Bad(format!("the tables to plan with: {e}")))?;
    Ok(tables.unwrap_or_default())
}

fn answer(found: &impl Serialize) -> Result<ReadDone, Failure> {
    let result = serde_json::to_vec(found).map_err(|e| Failure::Bad(e.to_string()))?;
    Ok(ReadDone {
        found: String::new(),
        result,
    })
}

/// A failure as the server words it on: everything a person can change
/// something about is the query's or the connection's fault.
fn failed(why: Failure) -> ReadFailed {
    let why = match why {
        Failure::Bad(why) => why,
        Failure::TimedOut => "context deadline exceeded".to_owned(),
        Failure::NotHere(what) => format!("this worker can't read it yet ({what})"),
    };
    ReadFailed {
        message: format!("{BAD}{why}"),
        bad_query: true,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn failures_read_as_go_s() {
        let said = |f| failed(f).message;
        assert_eq!(
            said(Failure::Bad("the query is empty".into())),
            "dbsource: bad query: the query is empty"
        );
        assert_eq!(
            said(Failure::TimedOut),
            "dbsource: bad query: context deadline exceeded"
        );
    }

    #[test]
    fn the_tables_to_plan_with() {
        assert!(planned(b"").unwrap().is_empty());
        assert!(planned(b"null").unwrap().is_empty());
        let tables = planned(br#"[{"Name":"a","Rows":3,"Columns":null}]"#).unwrap();
        assert_eq!((tables[0].name.as_str(), tables[0].rows), ("a", 3));
        assert!(matches!(planned(b"{"), Err(Failure::Bad(_))));
    }
}
