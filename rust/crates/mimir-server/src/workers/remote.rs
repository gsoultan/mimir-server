// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Databases read through workers: ones only a worker reaches, on its own
//! network. The server's half of internal/dbsource's remote.go. The driver
//! is [`REMOTE`] and the DSN names the workers, in the order to try them,
//! and what each of them opens; a read goes to the first one connected.
//!
//! What reads a saved connection finds the workers through [`through`],
//! which every core of a server that takes workers is told once.

use std::cell::RefCell;

use mimir_cluster::{Error, Pool, Rows, Source};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

use crate::connections::check::Plan;
use crate::connections::conns::REMOTE;
use crate::connections::fetch::{Fetched, Preview};
use crate::connections::source::{Failure, Table};

thread_local! {
    /// The workers this core reads databases through.
    static POOL: RefCell<Option<Pool>> = const { RefCell::new(None) };
}

/// Reads databases through `pool`'s workers on this core from now on.
pub fn through(pool: &Pool) {
    POOL.set(Some(pool.clone()));
}

/// Whether databases are read through workers here.
pub fn is_on() -> bool {
    POOL.with_borrow(Option::is_some)
}

/// What a DSN of [`REMOTE`] says: Go's `RemoteSource`.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Named {
    #[serde(deserialize_with = "list")]
    workers: Vec<String>,
    driver: String,
    dsn: String,
}

impl Named {
    /// Go's `ParseRemote`.
    fn parse(dsn: &str) -> Result<Named, Failure> {
        let bad = |why: &str| Failure::Bad(why.to_owned());
        let named: Named = serde_json::from_str(dsn)
            .map_err(|_| bad("that isn't a connection read through workers"))?;
        if named.workers.is_empty() {
            return Err(bad("pick a worker to read this database"));
        }
        if !reads(&named.driver) {
            return Err(bad(ONLY));
        }
        Ok(named)
    }

    fn source(&self) -> Source<'_> {
        Source {
            workers: &self.workers,
            driver: &self.driver,
            dsn: &self.dsn,
        }
    }
}

/// What a worker says of a database it doesn't read.
pub(super) const ONLY: &str = "workers read PostgreSQL and MySQL databases only";

/// Whether workers read a database of `driver`. SQLite isn't one: its file
/// would be one on the worker's own disk.
pub(super) fn reads(driver: &str) -> bool {
    matches!(driver, "postgres" | "mysql")
}

/// The SQL a driver and DSN speak: the database's own driver, also for one
/// read through workers. Go's `Dialect`.
pub fn dialect(driver: &str, dsn: &str) -> String {
    if driver != REMOTE {
        return driver.to_owned();
    }
    Named::parse(dsn).map_or_else(|_| String::new(), |named| named.driver)
}

fn pool() -> Result<Pool, Failure> {
    POOL.with_borrow(Clone::clone)
        .ok_or_else(|| Failure::NotHere(format!("driver {REMOTE}")))
}

/// A failed read, in words for the person who set the connection up when
/// they can do something about it.
fn failure(e: &Error) -> Failure {
    if e.is_bad_query() {
        let said = e.to_string();
        let why = said.strip_prefix(BAD).unwrap_or(&said);
        return Failure::Bad(why.to_owned());
    }
    if matches!(e, Error::TimedOut) {
        return Failure::TimedOut;
    }
    eprintln!("workers: reading a database: {e}");
    Failure::Bad("something went wrong on the server. Please try again".to_owned())
}

/// What starts the words for a query or connection at fault: Go's
/// `ErrBadQuery`.
pub(super) const BAD: &str = "dbsource: bad query: ";

/// Keeps the first rows, from the start again when a worker drops.
struct First {
    limit: usize,
    kept: Fetched,
}

impl Rows for First {
    fn begin(&mut self, columns: Vec<String>) -> Result<(), Error> {
        self.kept.columns = columns;
        self.kept.rows.clear();
        Ok(())
    }

    fn add(&mut self, row: &mut [String]) -> bool {
        if self.kept.rows.len() < self.limit {
            let row = row.iter_mut().map(std::mem::take).collect();
            self.kept.rows.push(row);
        }
        self.kept.rows.len() < self.limit
    }
}

/// The first `limit` rows of a query: Go's `remoteFetch`.
pub async fn rows(dsn: &str, query: &str, limit: usize) -> Result<Fetched, Failure> {
    let (pool, named) = (pool()?, Named::parse(dsn)?);
    let mut first = First {
        limit,
        kept: Fetched::default(),
    };
    pool.rows(&named.source(), query, &mut first)
        .await
        .map_err(|e| failure(&e))?;
    Ok(first.kept)
}

/// Runs `op` through a worker and reads its answer: Go's `describe`.
async fn describe<T: DeserializeOwned>(
    dsn: &str,
    op: &str,
    query: &str,
    arg: &[u8],
) -> Result<T, Failure> {
    let (pool, named) = (pool()?, Named::parse(dsn)?);
    let json = pool
        .describe(&named.source(), op, query, arg)
        .await
        .map_err(|e| failure(&e))?;
    serde_json::from_slice(&json)
        .map_err(|e| failure(&Error::BadReply(format!("the worker's {op} answer: {e}"))))
}

/// The tables of a database.
pub async fn tables(dsn: &str) -> Result<Vec<Table>, Failure> {
    let tables: Option<Vec<Table>> = describe(dsn, "tables", "", &[]).await?;
    Ok(tables.unwrap_or_default())
}

/// How a database means to run a query.
pub async fn explain(dsn: &str, query: &str, tables: &[Table]) -> Result<Plan, Failure> {
    let arg = serde_json::to_vec(tables)
        .map_err(|e| failure(&Error::BadReply(format!("the tables: {e}"))))?;
    describe(dsn, "explain", query, &arg).await
}

/// A query's first rows and how many it gives.
pub async fn preview(dsn: &str, query: &str) -> Result<Preview, Failure> {
    let seen: Seen = describe(dsn, "preview", query, &[]).await?;
    Ok(Preview {
        kinds: seen.kinds.iter().map(|k| kind(k)).collect(),
        columns: seen.columns,
        rows: seen.rows,
        total: seen.total,
    })
}

/// Go's `Preview`, as it goes over the link.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub(super) struct Seen {
    #[serde(deserialize_with = "list")]
    pub columns: Vec<String>,
    #[serde(deserialize_with = "list")]
    pub kinds: Vec<String>,
    #[serde(deserialize_with = "list")]
    pub rows: Vec<Vec<String>>,
    pub total: i64,
}

/// One of the kinds a preview knows.
fn kind(name: &str) -> &'static str {
    const KINDS: [&str; 5] = ["empty", "number", "time", "bool", "text"];
    KINDS.into_iter().find(|k| *k == name).unwrap_or("text")
}

/// A list, which Go writes as null when it is empty.
pub(crate) fn list<'de, D, T>(from: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Option::deserialize(from)?.unwrap_or_default())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::connections::check::Step;

    fn why(r: Result<Named, Failure>) -> String {
        match r {
            Err(Failure::Bad(why)) => why,
            _ => panic!("not refused"),
        }
    }

    #[test]
    fn what_a_connection_names() {
        let dsn = r#"{"workers":["a","b"],"driver":"mysql","dsn":"u@tcp(db)/x"}"#;
        let named = Named::parse(dsn).unwrap();
        assert_eq!(named.workers, ["a", "b"]);
        assert_eq!(dialect(REMOTE, dsn), "mysql");
        assert_eq!(dialect("postgres", ""), "postgres");
        assert_eq!(dialect(REMOTE, "x"), "");
        assert_eq!(
            why(Named::parse("postgres://")),
            "that isn't a connection read through workers"
        );
        let none = r#"{"workers":null,"driver":"mysql"}"#;
        assert_eq!(
            why(Named::parse(none)),
            "pick a worker to read this database"
        );
        let lite = r#"{"workers":["a"],"driver":"sqlite"}"#;
        assert_eq!(why(Named::parse(lite)), ONLY);
    }

    #[test]
    fn answers_are_go_s_json() {
        // json.Marshal of Go's []dbsource.Table and Plan.
        let tables = r#"[{"Name":"orders","Rows":-1,"Columns":[{"Name":"id","Type":"int8","Kind":"number","Nullable":false,"Key":true,"Indexed":true,"Large":false,"RefTable":"","RefColumn":""}]},{"Name":"empty","Rows":0,"Columns":null}]"#;
        let read: Vec<Table> = serde_json::from_str(tables).unwrap();
        assert_eq!(read[0].columns[0].kind_name, "int8");
        assert!(read[0].columns[0].key && read[1].columns.is_empty());
        let wrote = serde_json::to_string(&read).unwrap();
        assert_eq!(wrote, tables.replace("null", "[]"));
        let plan = r#"{"RowsRead":10,"RowsOut":-1,"Steps":[{"Kind":"scan","Table":"orders","Rows":3,"Columns":null}]}"#;
        let read: Plan = serde_json::from_str(plan).unwrap();
        assert_eq!((read.rows_read, read.rows_out), (10, -1));
        let step = Step {
            kind: "scan".into(),
            table: "orders".into(),
            rows: 3,
            columns: Vec::new(),
        };
        assert_eq!(read.steps, [step]);
    }

    #[test]
    fn failures_are_worded_as_here() {
        let said = |e: Error| match failure(&e) {
            Failure::Bad(why) => why,
            _ => String::new(),
        };
        assert_eq!(
            said(Error::BadQuery("no such table".into())),
            "no such table"
        );
        assert!(said(Error::NoReader).starts_with("none of the workers that read"));
        assert!(said(Error::Failed("x".into())).starts_with("something went wrong"));
        assert!(matches!(failure(&Error::TimedOut), Failure::TimedOut));
    }

    #[test]
    fn nothing_reads_through_workers_unless_told() {
        kinetio::block_on(async {
            assert!(!is_on());
            let dsn = r#"{"workers":["a"],"driver":"mysql","dsn":"d"}"#;
            assert!(matches!(tables(dsn).await, Err(Failure::NotHere(_))));
            through(&Pool::new(mimir_cluster::Options {
                read_wait: std::time::Duration::from_millis(10),
                ..Default::default()
            }));
            assert!(is_on());
            match tables(dsn).await {
                Err(Failure::Bad(why)) => assert!(why.starts_with("none of the workers")),
                _ => panic!("read without a worker"),
            }
            POOL.set(None);
        });
    }
}
