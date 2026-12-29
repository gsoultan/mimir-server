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

use std::future::Future;
use std::time::Duration;

use super::conns::REMOTE;
use super::source::{my_conn, pg_conn, Failure, NO_SQLITE};
use super::{govalue, mydsn, webapi};
use crate::visits::zone::Zone;
use crate::workers::remote;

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
const BATCH_BYTES: usize = 1 << 20;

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
        self.bytes += row.iter().map(String::len).sum::<usize>();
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

/// Go's `run`: `query` read-only, its first `limit` rows kept, wanting at
/// least `need` columns. Each wait is bounded by `wait`.
pub async fn run(
    driver: &str,
    dsn: &str,
    own: Option<&super::own::OwnDatabase>,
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

/// The rows `query` gives now, as CSV: what a run reads again on its own.
/// `own` is the server's own database, which is refused. The error is Go's
/// words after "dbsource: bad query: ".
pub async fn again(
    own: Option<&str>,
    driver: &str,
    dsn: &str,
    query: &str,
) -> Result<Vec<u8>, String> {
    let own = own.and_then(super::own::OwnDatabase::new);
    let got = run(
        driver,
        dsn,
        own.as_ref(),
        query,
        MAX_ROWS,
        2,
        super::source::TIMEOUT,
    )
    .await;
    match got {
        Ok(r) => {
            let csv = move || crate::csv::write_all(&r.columns, &r.rows).into_bytes();
            Ok(crate::files::aside(csv).await)
        }
        Err(Failure::Bad(why)) => Err(why),
        Err(Failure::TimedOut) => Err("context deadline exceeded".into()),
    }
}

/// Go's `Each`: `query` read-only, its rows handed to `out` as they come,
/// wanting at least `need` columns. Each wait is bounded by `wait`. Gives
/// where in a web API's answer the rows were. A worker that reads for this
/// server wants the columns, and bounds the waits, itself.
pub async fn each<S: Sink>(
    driver: &str,
    dsn: &str,
    own: Option<&super::own::OwnDatabase>,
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
    if driver == "postgres" {
        run_pg(dsn, own, query, need, wait, out).await?;
    } else {
        run_my(dsn, query, need, wait, out).await?;
    }
    Ok(String::new())
}

/// A web API's answer, which is read whole.
async fn run_api<S: Sink>(
    dsn: &str,
    path: &str,
    need: usize,
    out: &mut S,
) -> Result<String, Failure> {
    let answer = webapi::fetch(dsn, path, webapi::MAX_ROWS, need).await?;
    out.begin(answer.columns);
    hand_all(answer.rows, out).await;
    Ok(answer.found)
}

/// Hands over rows already read, a batch at a time.
async fn hand_all<S: Sink>(rows: Vec<Vec<String>>, out: &mut S) {
    let mut rows = rows.into_iter();
    loop {
        let batch: Vec<_> = rows.by_ref().take(out.room()).collect();
        if batch.is_empty() {
            return;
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
    own: Option<&super::own::OwnDatabase>,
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

/// Go's `float`: no exponent for an everyday size, else `strconv`'s
/// shortest `g`.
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

/// Go's `dbsource.Preview`.
#[derive(Debug)]
pub struct Preview {
    pub columns: Vec<String>,
    pub kinds: Vec<&'static str>,
    pub rows: Vec<Vec<String>>,
    /// How many rows the query gives; -1 when counting failed or took too
    /// long.
    pub total: i64,
}

/// The first word of a query (Go's `word`).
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

/// Go's `dbsource.PreviewQuery`: a SELECT run read-only, its first rows,
/// and how many rows it gives in all, each step with a short time limit.
pub async fn preview(
    driver: &str,
    dsn: &str,
    own: Option<&super::own::OwnDatabase>,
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

/// Go's `kindOfValues`: what a column's values look like, ignoring empty
/// ones.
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
