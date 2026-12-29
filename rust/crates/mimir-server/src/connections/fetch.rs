// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A query on a team's PostgreSQL or MySQL database, run read-only through
//! dbio, or a path of its web API, with each value written as text the way
//! Go's drivers handed it on (`dbsource.run` with caduceus's
//! `codec.Natural` and go-sql-driver's text rows, then `text`): what models
//! learned from a database stays what its rows look like now.
//!
//! A cell in memory takes 56 bytes and more, so a million rows take gigabytes.
//! They are handed on as they come instead: counted ([`count`]), written as CSV
//! ([`as_csv`]), or sampled. Only a query known to give few is kept as it is
//! ([`run`]).

use std::fmt;
use std::future::Future;
use std::time::Duration;

use super::conns::REMOTE;
use super::own::OwnDatabase;
use super::source::{my_conn, pg_conn, within, Failure, NO_SQLITE};
use super::{govalue, mydsn, webapi};
use crate::datasets::table::MAX_TABLE_BYTES;
use crate::visits::zone::Zone;
use crate::workers::remote;
use crate::{csv, files, memguard};

/// The most columns a query may give (`dbsource.MaxColumns`).
pub const MAX_COLUMNS: usize = 1001;

/// The most rows a run reads (`dbsource.MaxRows`).
const MAX_ROWS: usize = 1_000_000;

/// A query's columns and the rows kept.
#[derive(Debug, Default)]
pub struct Fetched {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

pub(super) fn few_columns() -> Failure {
    Failure::Bad(
        "the query should return at least two columns: the answer and something to learn from"
            .into(),
    )
}

pub(super) fn too_many_columns() -> Failure {
    Failure::Bad(format!("at most {MAX_COLUMNS} columns"))
}

/// Whether an error is a wait running out.
pub fn timed_out(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur = Some(e);
    while let Some(e) = cur {
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            if io.kind() == std::io::ErrorKind::TimedOut {
                return true;
            }
        }
        cur = e.source();
    }
    false
}

/// What takes a query's rows as they come, a batch at a time.
pub trait Sink {
    /// Told the columns, before any row. Told again when the worker that
    /// reads the database drops and another starts over: whatever came
    /// before no longer counts.
    fn begin(&mut self, columns: Vec<String>);

    /// The most rows wanted in the next batch; none when it has enough.
    fn room(&self) -> usize {
        BATCH_ROWS
    }

    /// Takes a batch of rows.
    fn add(&mut self, rows: Vec<Vec<String>>) -> impl Future<Output = ()>;
}

/// How many rows, or bytes of cells, are handed over at once.
pub const BATCH_ROWS: usize = 4096;
pub(super) const BATCH_BYTES: usize = 1 << 20;

/// About what a row takes in memory: an empty cell isn't nothing.
pub(super) fn weight(row: &[String]) -> usize {
    row.iter().map(|v| size_of::<String>() + v.len()).sum()
}

/// Keeps the first rows.
struct First {
    out: Fetched,
    limit: usize,
}

impl Sink for First {
    fn begin(&mut self, columns: Vec<String>) {
        self.out.columns = columns;
        self.out.rows.clear();
    }

    fn room(&self) -> usize {
        self.limit
            .saturating_sub(self.out.rows.len())
            .min(BATCH_ROWS)
    }

    async fn add(&mut self, mut rows: Vec<Vec<String>>) {
        self.out.rows.append(&mut rows);
    }
}

/// A query's rows counted, and the first few of them.
#[derive(Debug, Default)]
pub struct Counted {
    pub columns: Vec<String>,
    /// How many there are, a million at most.
    pub rows: usize,
    pub first: Vec<Vec<String>>,
    /// How many are kept.
    few: usize,
}

impl Sink for Counted {
    fn begin(&mut self, columns: Vec<String>) {
        self.columns = columns;
        self.rows = 0;
        self.first.clear();
    }

    fn room(&self) -> usize {
        MAX_ROWS.saturating_sub(self.rows).min(BATCH_ROWS)
    }

    async fn add(&mut self, rows: Vec<Vec<String>>) {
        self.rows += rows.len();
        let more = self.few.saturating_sub(self.first.len());
        self.first.extend(rows.into_iter().take(more));
    }
}

/// How much of what a query gives is wanted as CSV.
#[derive(Clone, Copy, Debug)]
pub struct Most {
    /// Rows past these are left out.
    pub rows: usize,
    /// More bytes than these are too many.
    pub bytes: usize,
}

impl Most {
    /// What a table that people send may hold.
    pub const TABLE: Most = Most {
        rows: MAX_ROWS,
        bytes: MAX_TABLE_BYTES,
    };

    /// For rows that are held as text and gone through once: as much as a
    /// table may hold, and more on a server with the memory for it, up to a
    /// gigabyte.
    pub fn text(rows: usize) -> Most {
        let bytes = text_bytes(memguard::budget());
        Most { rows, bytes }
    }

    /// [`Most::text`] of as many rows as a query may give.
    pub fn all_text() -> Most {
        Most::text(MAX_ROWS)
    }
}

/// How many bytes of text a server with a memory `budget` holds at once.
fn text_bytes(budget: i64) -> usize {
    let share = usize::try_from(budget / 16).unwrap_or(0);
    share.clamp(MAX_TABLE_BYTES, 1 << 30)
}

/// Writes rows as CSV as they come, away from the core. It has enough once
/// they are more than wanted.
struct Csv {
    out: String,
    rows: usize,
    most: Most,
}

impl Csv {
    fn new(most: Most) -> Csv {
        Csv {
            out: String::new(),
            rows: 0,
            most,
        }
    }

    fn too_big(&self) -> bool {
        self.out.len() > self.most.bytes
    }
}

impl Sink for Csv {
    fn begin(&mut self, columns: Vec<String>) {
        self.rows = 0;
        self.out.clear();
        csv::write_record(&mut self.out, &columns);
    }

    fn room(&self) -> usize {
        if self.too_big() {
            return 0;
        }
        self.most.rows.saturating_sub(self.rows).min(BATCH_ROWS)
    }

    async fn add(&mut self, rows: Vec<Vec<String>>) {
        self.rows += rows.len();
        let mut out = std::mem::take(&mut self.out);
        let size = rows.iter().map(|row| weight(row)).sum();
        let written = files::work(size, move || {
            for row in &rows {
                csv::write_record(&mut out, row);
            }
            out
        });
        self.out = written.await;
    }
}

/// The rows waiting to be handed over.
#[derive(Default)]
struct Batch {
    rows: Vec<Vec<String>>,
    bytes: usize,
}

impl Batch {
    /// Adds a row, handing the batch over when it is full, and says whether
    /// more are wanted.
    async fn push<S: Sink>(&mut self, row: Vec<String>, to: &mut S) -> bool {
        self.bytes += weight(&row);
        self.rows.push(row);
        if self.rows.len() < to.room() && self.bytes < BATCH_BYTES {
            return true;
        }
        self.hand_over(to).await;
        // A fast database never makes this wait, and others share the core.
        kinetio::yield_now().await;
        to.room() > 0
    }

    async fn hand_over<S: Sink>(&mut self, to: &mut S) {
        if !self.rows.is_empty() {
            self.bytes = 0;
            to.add(std::mem::take(&mut self.rows)).await;
        }
    }
}

/// `query` read-only, its first `limit` rows kept, wanting at least `need`
/// columns. It may take `wait` in all. The rows are all held at once, so
/// `limit` is a small number.
pub async fn run(
    driver: &str,
    dsn: &str,
    own: Option<&OwnDatabase>,
    query: &str,
    limit: usize,
    need: usize,
    wait: Duration,
) -> Result<Fetched, Failure> {
    let mut first = First {
        out: Fetched::default(),
        limit,
    };
    each(driver, dsn, own, query, need, wait, &mut first).await?;
    Ok(first.out)
}

/// `query` read-only, its rows counted and the first `few` kept, wanting at
/// least `need` columns. It may take `wait` in all.
pub async fn count(
    driver: &str,
    dsn: &str,
    own: Option<&OwnDatabase>,
    query: &str,
    few: usize,
    need: usize,
    wait: Duration,
) -> Result<Counted, Failure> {
    let mut counted = Counted {
        few,
        ..Counted::default()
    };
    each(driver, dsn, own, query, need, wait, &mut counted).await?;
    Ok(counted)
}

/// Why a query gives no CSV.
#[derive(Debug, PartialEq)]
pub enum NoCsv {
    /// It is over these bytes, the most wanted.
    TooBig(usize),
    /// It failed, or can't be run: Go's words after "dbsource: bad query: ".
    Failed(String),
}

impl fmt::Display for NoCsv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NoCsv::TooBig(most) => write!(
                f,
                "The query gives more than {} MB. Pick fewer rows or columns.",
                most >> 20
            ),
            NoCsv::Failed(why) => f.write_str(why),
        }
    }
}

/// The rows `query` gives, as CSV, up to `most`. `own` is the server's own
/// database, which is refused. It is written as the rows come and stops when
/// it gets too big, so what is held is `most` and a batch of rows.
pub async fn as_csv(
    own: Option<&str>,
    driver: &str,
    dsn: &str,
    query: &str,
    most: Most,
) -> Result<Vec<u8>, NoCsv> {
    let own = own.and_then(OwnDatabase::new);
    let mut csv = Csv::new(most);
    let wait = super::source::TIMEOUT;
    match each(driver, dsn, own.as_ref(), query, 2, wait, &mut csv).await {
        Ok(_) if csv.too_big() => Err(NoCsv::TooBig(most.bytes)),
        Ok(_) => Ok(csv.out.into_bytes()),
        Err(why) => Err(NoCsv::Failed(why.of_query())),
    }
}

/// `query` read-only, its rows handed to `out` as they come, wanting at least
/// `need` columns. It may take `wait` in all; a web API has a limit of its
/// own. Gives where in a web API's answer the rows were. A worker that reads
/// for this server wants the columns, and keeps the time, itself.
pub async fn each<S: Sink>(
    driver: &str,
    dsn: &str,
    own: Option<&OwnDatabase>,
    query: &str,
    need: usize,
    wait: Duration,
    out: &mut S,
) -> Result<String, Failure> {
    if driver == REMOTE {
        return remote::each(dsn, query, out).await;
    }
    if driver == webapi::DRIVER {
        return run_api(dsn, query, need, out).await;
    }
    if !matches!(driver, "postgres" | "mysql" | "sqlite") {
        return Err(Failure::Bad("choose postgres or mysql".into()));
    }
    if driver == "sqlite" {
        return Err(Failure::Bad(NO_SQLITE.into()));
    }
    if dsn.trim().is_empty() {
        return Err(Failure::Bad("the connection is empty".into()));
    }
    if query.trim().is_empty() {
        return Err(Failure::Bad("the query is empty".into()));
    }
    let read = async {
        if driver == "postgres" {
            run_pg(dsn, own, query, need, wait, out).await
        } else {
            run_my(dsn, query, need, wait, out).await
        }
    };
    within(wait, read).await?;
    Ok(String::new())
}

/// A web API's answer, which is held whole, its rows read from it a batch at a
/// time.
async fn run_api<S: Sink>(
    dsn: &str,
    path: &str,
    need: usize,
    out: &mut S,
) -> Result<String, Failure> {
    let mut answer = webapi::fetch(dsn, path, webapi::MAX_ROWS, need).await?;
    out.begin(std::mem::take(&mut answer.columns));
    loop {
        let batch = answer.next(out.room()).await;
        if batch.is_empty() {
            return Ok(answer.found);
        }
        out.add(batch).await;
    }
}

fn pg_bad(e: &dbio_postgres::Error) -> Failure {
    if timed_out(e) {
        return Failure::TimedOut;
    }
    Failure::Bad(e.to_string())
}

async fn run_pg<S: Sink>(
    dsn: &str,
    own: Option<&OwnDatabase>,
    query: &str,
    need: usize,
    wait: Duration,
    out: &mut S,
) -> Result<(), Failure> {
    let mut conn = pg_conn(dsn, own, wait).await?;
    let mut tx = conn
        .transaction_with(dbio_postgres::TxOptions {
            read_only: true,
            ..Default::default()
        })
        .await
        .map_err(|e| Failure::Bad(format!("couldn't connect: {e}")))?;
    let mut rows = tx.query(query, &()).await.map_err(|e| pg_bad(&e))?;
    let columns = rows.columns();
    if columns.len() < need {
        return Err(few_columns());
    }
    if columns.len() > MAX_COLUMNS {
        return Err(too_many_columns());
    }
    out.begin(columns.iter().map(|c| c.name().to_owned()).collect());
    let mut batch = Batch::default();
    let mut wanted = out.room() > 0;
    while wanted {
        let Some(row) = rows.next().await.map_err(|e| pg_bad(&e))? else {
            break;
        };
        let mut cells = Vec::with_capacity(row.len());
        for (i, col) in row.columns().iter().enumerate() {
            let v = pg_cell(col.type_oid(), row.raw(i), || {
                row.get::<Option<String>, _>(i)
                    .map(Option::unwrap_or_default)
                    .map_err(|e| e.to_string())
            })
            .map_err(|why| {
                let name = crate::text::go_quote(col.name());
                Failure::Bad(format!("column {name}: {why}"))
            })?;
            cells.push(v);
        }
        wanted = batch.push(cells, out).await;
    }
    // The rest is left unread: the connection closes with the query.
    batch.hand_over(out).await;
    Ok(())
}

fn my_err(e: &dbio_mysql::Error) -> String {
    match e {
        // go-sql-driver's MySQLError.
        dbio_mysql::Error::Db(db) if db.state.is_empty() => {
            format!("Error {}: {}", db.code, db.message)
        }
        dbio_mysql::Error::Db(db) => format!("Error {} ({}): {}", db.code, db.state, db.message),
        other => other.to_string(),
    }
}

/// A MySQL error as go-sql-driver words it, or the wait running out.
pub fn my_bad(e: &dbio_mysql::Error) -> Failure {
    if timed_out(e) {
        return Failure::TimedOut;
    }
    Failure::Bad(my_err(e))
}

/// A MySQL connection failure as go-sql-driver words it.
pub fn my_connect_failed(e: &dbio_mysql::Error) -> Failure {
    Failure::Bad(format!("couldn't connect: {}", my_err(e)))
}

async fn run_my<S: Sink>(
    dsn: &str,
    query: &str,
    need: usize,
    wait: Duration,
    out: &mut S,
) -> Result<(), Failure> {
    let (mut conn, times) = my_conn(dsn, wait).await?;
    let mut tx = conn
        .transaction_with(dbio_mysql::TxOptions {
            read_only: true,
            ..Default::default()
        })
        .await
        .map_err(|e| my_connect_failed(&e))?;
    let mut rows = tx.query(query, &()).await.map_err(|e| my_bad(&e))?;
    let mut batch = Batch::default();
    let mut begun = false;
    let mut wanted = out.room() > 0;
    while wanted {
        let Some(row) = rows.next().await.map_err(|e| my_bad(&e))? else {
            break;
        };
        if !begun {
            begun = true;
            out.begin(begin_my(row.columns(), need)?);
        }
        let mut cells = Vec::with_capacity(row.len());
        for (i, col) in row.columns().iter().enumerate() {
            cells.push(my_cell(col, row.raw(i), times.as_ref()).map_err(Failure::Bad)?);
        }
        wanted = batch.push(cells, out).await;
    }
    if !begun {
        // No rows: the columns are still the result's.
        out.begin(begin_my(rows.columns(), need)?);
    }
    batch.hand_over(out).await;
    Ok(())
}

fn begin_my(columns: &[dbio_mysql::Column], need: usize) -> Result<Vec<String>, Failure> {
    if columns.len() < need {
        return Err(few_columns());
    }
    if columns.len() > MAX_COLUMNS {
        return Err(too_many_columns());
    }
    Ok(columns.iter().map(|c| c.name().to_owned()).collect())
}

/// One MySQL text-protocol value as go-sql-driver hands it to `text`;
/// `times` is the zone dates and times are in when they are read as times.
fn my_cell(
    col: &dbio_mysql::Column,
    raw: Option<&[u8]>,
    times: Option<&Zone>,
) -> Result<String, String> {
    let Some(raw) = raw else {
        return Ok(String::new());
    };
    let s = String::from_utf8_lossy(raw);
    let bad = || format!("converting {s:?}: invalid syntax");
    Ok(match col.column_type() {
        // TINY, SHORT, INT24, YEAR, LONG.
        1 | 2 | 9 | 13 | 3 => s.parse::<i64>().map_err(|_| bad())?.to_string(),
        // LONGLONG, unsigned or not.
        8 if col.flags() & 32 != 0 => s.parse::<u64>().map_err(|_| bad())?.to_string(),
        8 => s.parse::<i64>().map_err(|_| bad())?.to_string(),
        4 => go_float(f64::from(s.parse::<f32>().map_err(|_| bad())?), 32),
        5 => go_float(s.parse::<f64>().map_err(|_| bad())?, 64),
        t => match times {
            Some(zone) if mydsn::is_time(t) => mydsn::time_text(&s, zone)?,
            _ => s.into_owned(),
        },
    })
}

/// One PostgreSQL value as `dbsource.cell` writes it. `text` is the value as
/// PostgreSQL writes it, for the types caduceus asks for as text. Times
/// with a zone are shown in the server's own.
pub fn pg_cell(
    oid: u32,
    raw: Option<&[u8]>,
    text: impl FnOnce() -> Result<String, String>,
) -> Result<String, String> {
    let Some(raw) = raw else {
        return Ok(String::new());
    };
    let be = |n: usize| -> Result<[u8; 8], String> {
        if raw.len() != n {
            return Err(format!("{n} bytes expected, {} sent", raw.len()));
        }
        let mut b = [0u8; 8];
        b[8 - n..].copy_from_slice(raw);
        Ok(b)
    };
    Ok(match oid {
        // bool: Go's text writes true as 1.
        16 => if raw.first().is_some_and(|b| *b != 0) {
            "1"
        } else {
            "0"
        }
        .to_owned(),
        17 => String::from_utf8_lossy(raw).into_owned(),
        21 => i16::from_be_bytes([
            raw.first().copied().unwrap_or(0),
            raw.get(1).copied().unwrap_or(0),
        ])
        .to_string(),
        23 => (i64::from_be_bytes(be(4)?) as i32).to_string(),
        26 => (u64::from_be_bytes(be(4)?) as u32).to_string(),
        20 => i64::from_be_bytes(be(8)?).to_string(),
        700 => go_float(
            f64::from(f32::from_bits(u64::from_be_bytes(be(4)?) as u32)),
            32,
        ),
        701 => go_float(f64::from_bits(u64::from_be_bytes(be(8)?)), 64),
        2950 => {
            if raw.len() != 16 {
                return Err("a uuid is 16 bytes".into());
            }
            let h: String = raw.iter().map(|b| format!("{b:02x}")).collect();
            format!(
                "{}-{}-{}-{}-{}",
                &h[0..8],
                &h[8..12],
                &h[12..16],
                &h[16..20],
                &h[20..32]
            )
        }
        1082 | 1114 => govalue::pg_time(raw, &Zone::utc())?,
        1184 => govalue::pg_time(raw, govalue::here())?,
        _ => match govalue::array(oid, raw, govalue::here()) {
            Some(written) => written?,
            None => text()?,
        },
    })
}

/// No exponent for an everyday size, else `strconv`'s shortest `g`.
pub fn go_float(x: f64, bits: u32) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "+Inf" } else { "-Inf" }.into();
    }
    let a = x.abs();
    if a == 0.0 || (1e-6..1e21).contains(&a) {
        return if bits == 32 {
            format!("{}", x as f32)
        } else {
            format!("{x}")
        };
    }
    govalue::with_exponent(x, bits).0
}

/// Rows a preview shows (`dbsource.PreviewRows`).
pub const PREVIEW_ROWS: usize = 20;
/// How long the query of a preview may take (`dbsource.PreviewTimeout`).
pub const PREVIEW_TIMEOUT: Duration = Duration::from_secs(30);
/// How long counting its rows may take (`dbsource.CountTimeout`).
pub const COUNT_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug)]
pub struct Preview {
    pub columns: Vec<String>,
    pub kinds: Vec<&'static str>,
    pub rows: Vec<Vec<String>>,
    /// How many rows the query gives; -1 when counting failed or took too
    /// long.
    pub total: i64,
}

/// The first word of a query.
pub fn first_word(q: &str) -> &str {
    let b = q.as_bytes();
    let Some(start) = b.iter().position(|c| c.is_ascii_alphabetic() || *c == b'_') else {
        return "";
    };
    let len = b[start..]
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
        .count();
    &q[start..start + len]
}

/// A SELECT run read-only, its first rows, and how many rows it gives in all,
/// each step with a short time limit.
pub async fn preview(
    driver: &str,
    dsn: &str,
    own: Option<&OwnDatabase>,
    query: &str,
) -> Result<Preview, Failure> {
    if driver == REMOTE {
        return remote::preview(dsn, query).await;
    }
    let query = query.trim().trim_end_matches([';', ' ', '\n', '\t']);
    if query.is_empty() {
        return Err(Failure::Bad("the query is empty".into()));
    }
    let first = first_word(query).to_lowercase();
    if first != "select" && first != "with" && first != "values" {
        return Err(Failure::Bad(
            "only a SELECT can be tried; mimir never changes your database".into(),
        ));
    }
    let r = match run(driver, dsn, own, query, PREVIEW_ROWS, 1, PREVIEW_TIMEOUT).await {
        Err(Failure::TimedOut) => {
            return Err(Failure::Bad(format!(
                "the query took longer than {} seconds; pick fewer rows or columns",
                PREVIEW_TIMEOUT.as_secs()
            )))
        }
        r => r?,
    };
    let kinds = (0..r.columns.len())
        .map(|i| kind_of_values(&r.rows, i))
        .collect();
    let mut p = Preview {
        columns: r.columns,
        kinds,
        rows: r.rows,
        total: -1,
    };
    if p.rows.len() < PREVIEW_ROWS {
        p.total = p.rows.len() as i64;
        return Ok(p);
    }
    // A count that fails or runs out of time leaves the total unknown; the
    // rows are still worth showing.
    let count = format!("SELECT COUNT(*) FROM ({query}) mimir_preview");
    if let Ok(c) = run(driver, dsn, own, &count, 1, 1, COUNT_TIMEOUT).await {
        if let Some(n) = c
            .rows
            .first()
            .and_then(|r| r.first())
            .and_then(|v| v.parse().ok())
        {
            p.total = n;
        }
    }
    Ok(p)
}

/// What a column's values look like, ignoring empty ones.
pub fn kind_of_values(rows: &[Vec<String>], i: usize) -> &'static str {
    let mut kind = "empty";
    for r in rows {
        let v = r.get(i).map(|v| v.trim()).unwrap_or("");
        if v.is_empty() {
            continue;
        }
        let k = if is_number_value(v) {
            "number"
        } else if is_time_value(v) {
            "time"
        } else if v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("false") {
            "bool"
        } else {
            return "text";
        };
        if kind != "empty" && kind != k {
            return "text";
        }
        kind = k;
    }
    kind
}

/// Takes `n` (or, with `at_least`, one or more) ASCII digits.
fn digits(s: &[u8], n: usize, at_least: bool) -> Option<usize> {
    let run = s.iter().take_while(|b| b.is_ascii_digit()).count();
    if (at_least && run >= n) || (!at_least && run >= n) {
        Some(if at_least { run } else { n })
    } else {
        None
    }
}

/// `^-?[0-9]+(\.[0-9]+)?([eE][-+]?[0-9]+)?$`
fn is_number_value(v: &str) -> bool {
    let b = v.as_bytes();
    let mut i = usize::from(b.first() == Some(&b'-'));
    let Some(n) = digits(&b[i..], 1, true) else {
        return false;
    };
    i += n;
    if b.get(i) == Some(&b'.') {
        let Some(n) = digits(&b[i + 1..], 1, true) else {
            return false;
        };
        i += 1 + n;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'-' | b'+')) {
            i += 1;
        }
        let Some(n) = digits(b.get(i..).unwrap_or(&[]), 1, true) else {
            return false;
        };
        i += n;
    }
    i == b.len()
}

/// `^[0-9]{4}-[0-9]{2}-[0-9]{2}([ T][0-9]{2}:[0-9]{2}(:[0-9]{2}(\.[0-9]+)?)?)?(Z|[+-][0-9]{2}(:?[0-9]{2})?)?$`
fn is_time_value(v: &str) -> bool {
    let b = v.as_bytes();
    let at = |i: usize| b.get(i..).unwrap_or(&[]);
    let two = |i: usize| digits(at(i), 2, false).is_some();
    let mut i = 0;
    if digits(at(0), 4, false).is_none()
        || b.get(4) != Some(&b'-')
        || !two(5)
        || b.get(7) != Some(&b'-')
        || !two(8)
    {
        return false;
    }
    i += 10;
    if matches!(b.get(i), Some(b' ' | b'T'))
        && two(i + 1)
        && b.get(i + 3) == Some(&b':')
        && two(i + 4)
    {
        i += 6;
        if b.get(i) == Some(&b':') && two(i + 1) {
            i += 3;
            if b.get(i) == Some(&b'.') {
                if let Some(n) = digits(at(i + 1), 1, true) {
                    i += 1 + n;
                }
            }
        }
    }
    match b.get(i) {
        Some(b'Z') => i += 1,
        Some(b'+' | b'-') if two(i + 1) => {
            i += 3;
            if b.get(i) == Some(&b':') && two(i + 1) {
                i += 3;
            } else if two(i) {
                i += 2;
            }
        }
        _ => {}
    }
    i == b.len()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn floats_as_go_writes_them() {
        for (x, bits, want) in [
            (0.0, 64, "0"),
            (1.5, 64, "1.5"),
            (45178500.0, 64, "45178500"),
            (0.1, 32, "0.1"),
            (1e21, 64, "1e+21"),
            (1.5e-7, 64, "1.5e-07"),
            (-2.5e300, 64, "-2.5e+300"),
            (f64::NAN, 64, "NaN"),
            (f64::INFINITY, 64, "+Inf"),
            (1e-6, 64, "0.000001"),
        ] {
            assert_eq!(go_float(x, bits), want, "{x}");
        }
    }

    #[test]
    fn kinds_of_values_as_go() {
        let col = |vals: &[&str]| -> Vec<Vec<String>> {
            vals.iter().map(|v| vec![(*v).to_owned()]).collect()
        };
        assert_eq!(kind_of_values(&col(&["1", " -2.5e3 ", ""]), 0), "number");
        assert_eq!(
            kind_of_values(&col(&["2024-01-02", "2024-01-02T10:00:00Z"]), 0),
            "time"
        );
        assert_eq!(
            kind_of_values(
                &col(&["2024-01-02 10:00:00.5+07", "2024-01-02 10:00+0700"]),
                0
            ),
            "time"
        );
        assert_eq!(
            kind_of_values(&col(&["2024-01-02 10:00:00.+07"]), 0),
            "text"
        );
        assert_eq!(kind_of_values(&col(&["TRUE", "false"]), 0), "bool");
        assert_eq!(kind_of_values(&col(&["1", "true"]), 0), "text");
        assert_eq!(kind_of_values(&col(&["", " "]), 0), "empty");
        assert_eq!(kind_of_values(&col(&["1.", "x"]), 0), "text");
    }

    /// Hands rows like `row` to a sink until it has enough, and says how many
    /// it took.
    async fn fill(to: &mut impl Sink, row: &[&str]) -> usize {
        let row: Vec<String> = row.iter().map(|&v| v.to_owned()).collect();
        let mut batch = Batch::default();
        let mut took = 1;
        while batch.push(row.clone(), to).await {
            took += 1;
        }
        took
    }

    #[test]
    fn rows_are_counted_and_the_first_kept() {
        let mut to = Counted {
            few: 5,
            ..Counted::default()
        };
        kinetio::block_on(async {
            to.begin(vec!["a".into()]);
            assert_eq!(fill(&mut to, &["x"]).await, MAX_ROWS);
            assert_eq!((to.rows, to.first.len()), (MAX_ROWS, 5));
            // Another worker starts over.
            to.begin(vec!["b".into()]);
            assert_eq!((to.rows, to.first.len()), (0, 0));
            to.add(vec![vec!["y".into()]; 3]).await;
            to.add(vec![vec!["z".into()]; 3]).await;
        });
        assert_eq!((to.rows, to.columns), (6, vec!["b".to_owned()]));
        assert_eq!(to.first.concat(), ["y", "y", "y", "z", "z"]);
    }

    #[test]
    fn a_csv_stops_once_it_is_too_big() {
        let mut to = Csv::new(Most::TABLE);
        let kb = "x".repeat(1 << 10);
        kinetio::block_on(async {
            to.begin(vec!["a".into(), "b".into()]);
            let took = fill(&mut to, &[&kb, "y,"]).await;
            // It is over by less than the last batch.
            let over = to.out.len() - MAX_TABLE_BYTES;
            assert!((1..=BATCH_BYTES).contains(&over), "{over}");
            assert_eq!((to.rows, to.room(), to.too_big()), (took, 0, true));
            // Another worker starts over.
            to.begin(vec!["a".into(), "b".into()]);
            to.add(vec![vec!["1".into(), "2,".into()]]).await;
        });
        assert_eq!(to.out, "a,b\n1,\"2,\"\n");
        assert_eq!((to.rows, to.room(), to.too_big()), (1, BATCH_ROWS, false));
        assert_eq!(
            NoCsv::TooBig(MAX_TABLE_BYTES).to_string(),
            "The query gives more than 64 MB. Pick fewer rows or columns."
        );
    }

    #[test]
    fn a_csv_has_so_many_rows() {
        let mut to = Csv::new(Most {
            rows: 3,
            bytes: 1 << 10,
        });
        let took = kinetio::block_on(async {
            to.begin(vec!["a".into(), "b".into()]);
            fill(&mut to, &["1", "2"]).await
        });
        assert_eq!((took, to.out.as_str()), (3, "a,b\n1,2\n1,2\n1,2\n"));

        // At least what a table may hold, whatever memory there is.
        assert_eq!(Most::text(7).rows, 7);
        for (budget, mb) in [(0, 64), (1 << 30, 64), (8 << 30, 512), (64 << 30, 1024)] {
            assert_eq!(text_bytes(budget), mb << 20, "{budget}");
        }
    }

    /// Each wait for a query that gives a row now and then is short, so it is
    /// all of it together that is bounded.
    #[test]
    fn a_query_may_take_so_long_in_all() {
        let Ok(dsn) = std::env::var("MIMIR_TEST_DATABASE_URL") else {
            eprintln!("MIMIR_TEST_DATABASE_URL is not set; skipping");
            return;
        };
        // PostgreSQL sends rows once it has 8 KB of them: each of these alone.
        let slow = "SELECT repeat('x', 9000), pg_sleep(0.1)::text FROM generate_series(1, 300)";
        let mut to = Counted::default();
        let most = Duration::from_secs(1);
        let got = kinetio::block_on(each("postgres", &dsn, None, slow, 2, most, &mut to));
        assert!(matches!(got, Err(Failure::TimedOut)), "{got:?}");
        assert_eq!(to.columns.len(), 2, "it was asked");
        assert_eq!(
            Failure::TimedOut.of_query(),
            "the query took longer than 5 minutes; pick fewer rows or columns"
        );
    }

    /// Empty cells take room too: a batch of the widest rows would be 100 MB
    /// of them.
    #[test]
    fn a_batch_of_empty_cells_is_not_free() {
        /// Takes one batch, and counts its cells.
        struct One(Option<usize>);
        impl Sink for One {
            fn begin(&mut self, _: Vec<String>) {}
            fn room(&self) -> usize {
                self.0.map_or(BATCH_ROWS, |_| 0)
            }
            async fn add(&mut self, rows: Vec<Vec<String>>) {
                self.0 = Some(rows.iter().map(Vec::len).sum());
            }
        }
        let mut to = One(None);
        let took = kinetio::block_on(fill(&mut to, &[""; MAX_COLUMNS]));
        let bytes = to.0.unwrap() * size_of::<String>();
        assert!(bytes < 2 * BATCH_BYTES, "{took} rows, {bytes} bytes");
    }

    /// Settings a MySQL connection string may hold, on a server of one's
    /// own: MIMIR_TEST_MYSQL_DSN is a string without any, such as
    /// `root:@tcp(127.0.0.1:3306)/mysql`.
    #[test]
    fn mysql_settings_are_followed() {
        let Ok(dsn) = std::env::var("MIMIR_TEST_MYSQL_DSN") else {
            eprintln!("MIMIR_TEST_MYSQL_DSN is not set; skipping");
            return;
        };
        let ask = |settings: &str, query: &str| {
            let dsn = format!("{dsn}?{settings}");
            kinetio::block_on(async {
                run("mysql", &dsn, None, query, 10, 1, Duration::from_secs(10)).await
            })
        };
        let row = |settings: &str, query: &str| {
            let mut got = ask(settings, query).unwrap();
            got.rows.remove(0)
        };
        let times = "SELECT CAST('2024-02-29 10:11:12' AS DATETIME), CAST('2024-02-29' AS DATE), \
                     CAST(NULL AS DATE), CAST('10:11:12' AS TIME)";
        assert_eq!(
            row("", times),
            ["2024-02-29 10:11:12", "2024-02-29", "", "10:11:12"]
        );
        assert_eq!(
            row("parseTime=true&loc=Asia%2FJakarta", times),
            [
                "2024-02-29T10:11:12+07:00",
                "2024-02-29T00:00:00+07:00",
                "",
                "10:11:12"
            ]
        );
        assert_eq!(
            row(
                "sql_mode=%27ANSI_QUOTES%27&group_concat_max_len=2048&collation=utf8mb4_bin&compress=true",
                "SELECT @@sql_mode, @@group_concat_max_len, @@collation_connection, 'A' = 'a', REPEAT('x', 3)"
            ),
            ["ANSI_QUOTES", "2048", "utf8mb4_bin", "0", "xxx"]
        );
        let Err(Failure::Bad(why)) = ask("nonsense=1", "SELECT 1") else {
            panic!("took nonsense");
        };
        assert!(
            why.starts_with("couldn't connect: Error 1193 (HY000): "),
            "{why}"
        );
        assert!(matches!(
            ask("readTimeout=300ms", "SELECT SLEEP(3)"),
            Err(Failure::TimedOut)
        ));
    }
}
