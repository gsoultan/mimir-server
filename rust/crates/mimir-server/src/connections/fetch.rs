// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! A query on a team's PostgreSQL or MySQL database, run read-only through
//! dbio, or a path of its web API, with each value written as text the way the Go server writes it
//! (`dbsource.run` with caduceus's `codec.Natural` and go-sql-driver's text
//! rows, then `text`), so a preview reads the same from either server.
//! What it can't write the same way (PostgreSQL arrays, MySQL times read
//! with `parseTime`) is left to the Go server.

use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDate, Offset, TimeZone, Utc};

use super::conns::REMOTE;
use super::source::{my_conn, pg_conn, Failure};
use super::webapi;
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
    /// Told the columns, before any row.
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

/// Whether queries on databases of `driver` run here: through dbio, or
/// through workers.
pub fn reads(driver: &str) -> bool {
    matches!(driver, "postgres" | "mysql") || (driver == REMOTE && remote::is_on())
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
    if driver == REMOTE {
        return remote::rows(dsn, query, limit).await;
    }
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
        Err(Failure::Bad(why) | Failure::NotHere(why)) => Err(why),
        Err(Failure::TimedOut) => Err("context deadline exceeded".into()),
    }
}

/// Go's `Each`: `query` read-only, its rows handed to `out` as they come,
/// wanting at least `need` columns. Each wait is bounded by `wait`. Gives
/// where in a web API's answer the rows were.
pub async fn each<S: Sink>(
    driver: &str,
    dsn: &str,
    own: Option<&super::own::OwnDatabase>,
    query: &str,
    need: usize,
    wait: Duration,
    out: &mut S,
) -> Result<String, Failure> {
    if driver == webapi::DRIVER {
        return run_api(dsn, query, need, out).await;
    }
    if driver == REMOTE {
        // Kept whole, as another worker starts the read over when the
        // first one drops part way.
        let got = remote::rows(dsn, query, MAX_ROWS).await?;
        out.begin(got.columns);
        hand_all(got.rows, out).await;
        return Ok(String::new());
    }
    if !matches!(driver, "postgres" | "mysql" | "sqlite" | REMOTE) {
        return Err(Failure::Bad("choose postgres, mysql or sqlite".into()));
    }
    if dsn.trim().is_empty() {
        return Err(Failure::Bad("the connection is empty".into()));
    }
    if query.trim().is_empty() {
        return Err(Failure::Bad("the query is empty".into()));
    }
    match driver {
        "postgres" => run_pg(dsn, own, query, need, wait, out).await?,
        "mysql" => run_my(dsn, query, need, wait, out).await?,
        other => return Err(Failure::NotHere(format!("driver {other}"))),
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
    for c in columns {
        if GO_ARRAYS.contains(&c.type_oid()) {
            return Err(Failure::NotHere(format!("array column {}", c.name())));
        }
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
            .map_err(|e| match e {
                CellError::Go(why) => Failure::NotHere(why),
                CellError::Bad(why) => Failure::Bad(format!(
                    "column {}: {why}",
                    crate::text::go_quote(col.name())
                )),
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
    let (mut conn, parse_time) = my_conn(dsn, wait).await?;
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
            out.begin(begin_my(row.columns(), need, parse_time)?);
        }
        let mut cells = Vec::with_capacity(row.len());
        for (i, col) in row.columns().iter().enumerate() {
            cells.push(my_cell(col, row.raw(i)).map_err(Failure::Bad)?);
        }
        wanted = batch.push(cells, out).await;
    }
    if !begun {
        // No rows: the columns are still the result's.
        out.begin(begin_my(rows.columns(), need, parse_time)?);
    }
    batch.hand_over(out).await;
    Ok(())
}

fn begin_my(
    columns: &[dbio_mysql::Column],
    need: usize,
    parse_time: bool,
) -> Result<Vec<String>, Failure> {
    if columns.len() < need {
        return Err(few_columns());
    }
    if columns.len() > MAX_COLUMNS {
        return Err(too_many_columns());
    }
    if parse_time && columns.iter().any(|c| my_temporal(c.column_type())) {
        return Err(Failure::NotHere("parseTime".into()));
    }
    Ok(columns.iter().map(|c| c.name().to_owned()).collect())
}

fn my_temporal(t: u8) -> bool {
    // TIMESTAMP, DATE, DATETIME, NEWDATE.
    matches!(t, 7 | 10 | 12 | 14)
}

/// One MySQL text-protocol value as go-sql-driver hands it to `text`.
fn my_cell(col: &dbio_mysql::Column, raw: Option<&[u8]>) -> Result<String, String> {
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
        _ => s.into_owned(),
    })
}

/// Array types caduceus reads into a Go slice, which `text` writes as
/// `[a b]`: left to the Go server.
const GO_ARRAYS: &[u32] = &[
    1000, 1001, 1005, 1007, 1016, 1028, 1021, 1022, 1182, 1183, 1115, 1185, 1187, 2951, 1009, 1015,
    1014, 1003, 199, 3807,
];

pub enum CellError {
    Go(String),
    Bad(String),
}

/// One PostgreSQL value as `dbsource.cell` writes it. `text` is the value as
/// PostgreSQL writes it, for the types caduceus asks for as text.
pub fn pg_cell(
    oid: u32,
    raw: Option<&[u8]>,
    text: impl FnOnce() -> Result<String, String>,
) -> Result<String, CellError> {
    let Some(raw) = raw else {
        return Ok(String::new());
    };
    let be = |n: usize| -> Result<[u8; 8], CellError> {
        if raw.len() != n {
            return Err(CellError::Bad(format!(
                "{n} bytes expected, {} sent",
                raw.len()
            )));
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
                return Err(CellError::Bad("a uuid is 16 bytes".into()));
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
        1082 => {
            let days = u64::from_be_bytes(be(4)?) as u32 as i32;
            match days {
                i32::MAX => "infinity".into(),
                i32::MIN => "-infinity".into(),
                d => {
                    let date = NaiveDate::from_ymd_opt(2000, 1, 1)
                        .and_then(|e| e.checked_add_signed(chrono::Duration::days(i64::from(d))))
                        .and_then(|d| d.and_hms_opt(0, 0, 0))
                        .ok_or_else(|| CellError::Go("date out of range".into()))?;
                    rfc3339(&Utc.from_utc_datetime(&date))?
                }
            }
        }
        1114 | 1184 => {
            let micros = i64::from_be_bytes(be(8)?);
            match micros {
                i64::MAX => "infinity".into(),
                i64::MIN => "-infinity".into(),
                m => {
                    let t = DateTime::<Utc>::from_timestamp_micros(m + 946_684_800_000_000)
                        .ok_or_else(|| CellError::Go("time out of range".into()))?;
                    if oid == 1184 {
                        rfc3339(&t.with_timezone(&Local))?
                    } else {
                        rfc3339(&t)?
                    }
                }
            }
        }
        _ => text().map_err(CellError::Bad)?,
    })
}

/// Go's `time.RFC3339`: whole seconds, Z for UTC.
fn rfc3339<Tz: TimeZone>(t: &DateTime<Tz>) -> Result<String, CellError> {
    use chrono::Datelike;
    if !(1..=9999).contains(&t.year()) {
        return Err(CellError::Go("a year Go writes its own way".into()));
    }
    let off = t.offset().fix().local_minus_utc();
    let zone = if off == 0 {
        "Z".to_owned()
    } else {
        let sign = if off < 0 { '-' } else { '+' };
        let a = off.abs();
        format!("{sign}{:02}:{:02}", a / 3600, a / 60 % 60)
    };
    Ok(format!(
        "{}{zone}",
        t.naive_local().format("%Y-%m-%dT%H:%M:%S")
    ))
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
    let e = if bits == 32 {
        format!("{:e}", x as f32)
    } else {
        format!("{x:e}")
    };
    // Rust writes 1e21 and 1.5e-7; Go 1e+21 and 1.5e-07.
    match e.split_once('e') {
        Some((m, exp)) => {
            let (sign, digits) = match exp.strip_prefix('-') {
                Some(d) => ('-', d),
                None => ('+', exp),
            };
            format!("{m}e{sign}{digits:0>2}")
        }
        None => e,
    }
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
}
