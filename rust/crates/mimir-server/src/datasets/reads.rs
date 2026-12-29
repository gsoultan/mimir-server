// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Datasets' rows read from where they are kept: a team's database, a web
//! API or storage. A dataset made from one keeps where its rows came from,
//! so they can be read again, or read from another query of the same place
//! (internal/training's refresh.go, and the sampling.go, `readBucket` and
//! `TestBucket` of internal/api).

use std::fmt;

use chrono::Utc;
use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::{json, Map, Value};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::archs;
use super::cleanup::{self, fixes_of};
use super::fixes::{columns, describe, hints, write_file_atomic};
use super::keep::{blank, now};
use super::profile::{self, Options};
use super::sample::{memory, By, Decide, Plan, Report, Sampler};
use super::schema::Column;
use super::service::{caller, sample, Datasets};
use super::sources::{MAX_ROWS, QUERY_TIMEOUT};
use super::table::{parse_table, MAX_TABLE_BYTES};
use super::tidy;
use crate::auth::{failed_precondition, internal, Principal};
use crate::connections::conns::{self, Storage};
use crate::connections::{fetch, own, source};
use crate::csv;
use crate::files;
use crate::front::pass_to_go;
use crate::storage;
use crate::text::go_quote;

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(Code::INVALID, msg)
}

/// Why a dataset's rows couldn't be read. Shown as the Go server's errors
/// read, which notes on runs quote.
#[derive(Debug)]
pub enum ReadFailed {
    /// The query, or the place it reads.
    Query(String),
    /// The rows don't make a table to learn from.
    Table(String),
    /// The files, or the storage they are in.
    Storage(String),
    /// Only the Go server reads this yet.
    NotHere(String),
    /// Something of the server's own.
    Broken(Error),
}

impl fmt::Display for ReadFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReadFailed::Query(why) => write!(f, "dbsource: bad query: {why}"),
            ReadFailed::Table(why) => write!(f, "training: bad table: {why}"),
            ReadFailed::Storage(why) => write!(f, "s3source: bad request: {why}"),
            ReadFailed::NotHere(why) => f.write_str(why),
            ReadFailed::Broken(e) => f.write_str(&e.message),
        }
    }
}

impl std::error::Error for ReadFailed {}

impl From<Error> for ReadFailed {
    fn from(e: Error) -> ReadFailed {
        ReadFailed::Broken(e)
    }
}

impl From<source::Failure> for ReadFailed {
    fn from(f: source::Failure) -> ReadFailed {
        match f {
            source::Failure::Bad(why) => ReadFailed::Query(why),
            source::Failure::TimedOut => ReadFailed::Query("context deadline exceeded".into()),
            source::Failure::NotHere(why) => ReadFailed::NotHere(format!(
                "Reading this database isn't served here yet ({why})."
            )),
        }
    }
}

/// The rows kept of a query's, as CSV, and how they were picked.
pub struct Sampled {
    pub csv: Vec<u8>,
    pub report: Report,
}

/// Hands a query's rows to a sampler, which works off the core.
struct Sampling {
    plan: Option<Plan>,
    sampler: Option<Sampler>,
    columns: Vec<String>,
}

impl fetch::Sink for Sampling {
    fn begin(&mut self, columns: Vec<String>) {
        // The same plan again when a worker drops and another starts over.
        let begun = self.sampler.take().map(Sampler::into_plan);
        let plan = begun.or_else(|| self.plan.take()).unwrap_or_default();
        self.sampler = Some(Sampler::new(&columns, plan));
        self.columns = columns;
    }

    fn room(&self) -> usize {
        match &self.sampler {
            Some(s) if s.full() => 0,
            _ => fetch::BATCH_ROWS,
        }
    }

    async fn add(&mut self, rows: Vec<Vec<String>>) {
        let Some(mut sampler) = self.sampler.take() else {
            return;
        };
        let taken = files::aside(move || {
            for row in rows {
                sampler.add(row);
            }
            sampler
        });
        self.sampler = Some(taken.await);
    }
}

/// `sample.Fetch`: runs `query` read-only and keeps the rows `plan` picks of
/// all it gives.
pub async fn fetch_sample(
    driver: &str,
    dsn: &str,
    own: Option<&own::OwnDatabase>,
    query: &str,
    plan: Plan,
) -> std::result::Result<Sampled, source::Failure> {
    let mut to = Sampling {
        plan: Some(plan),
        sampler: None,
        columns: Vec::new(),
    };
    fetch::each(driver, dsn, own, query, 2, QUERY_TIMEOUT, &mut to).await?;
    let Sampling {
        sampler, columns, ..
    } = to;
    let sampler = sampler.unwrap_or_else(|| Sampler::new(&columns, Plan::default()));
    Ok(files::aside(move || {
        let (rows, report) = sampler.done();
        let csv = csv::write_all(&columns, &rows).into_bytes();
        Sampled { csv, report }
    })
    .await)
}

/// `training.SampleOf` as the column keeps it: how the rows were picked from
/// a query; `{}` when every one was kept.
pub fn sample_json(r: &Report) -> Value {
    if r.method == super::sample::Method::All && !r.capped {
        return json!({});
    }
    let mut out = Map::new();
    out.insert("method".into(), json!(r.method.name()));
    out.insert("seen".into(), json!(r.seen));
    out.insert("kept".into(), json!(r.kept));
    for (name, n) in [("groups", r.groups), ("groups_kept", r.groups_kept)] {
        if n != 0 {
            out.insert(name.into(), json!(n));
        }
    }
    for (name, text) in [
        ("who", &r.by.who),
        ("answer", &r.by.answer),
        ("from", &r.from),
    ] {
        if !text.is_empty() {
            out.insert(name.into(), json!(text));
        }
    }
    if r.capped {
        out.insert("capped".into(), json!(true));
    }
    Value::Object(out)
}

/// Go's `sampleProto`: a sample's report as the API gives it.
pub fn sample_proto(r: Report) -> pb::SampleReport {
    pb::SampleReport {
        method: r.method.name().to_owned(),
        seen: r.seen,
        kept: r.kept,
        limit: r.limit,
        limit_by: r.limit_by.to_owned(),
        memory_bytes: r.memory,
        row_bytes: r.row_bytes,
        fits: r.fits,
        max: r.max,
        groups: r.groups,
        groups_kept: r.groups_kept,
        from: r.from,
        copies: r.copies,
        id_column: r.id_column,
        capped: r.capped,
        answer: r.by.answer,
        who: r.by.who,
        when: r.by.when,
        checks: r
            .checks
            .into_iter()
            .map(|c| pb::SampleCheck {
                column: c.column,
                value: c.value,
                all: c.all,
                kept: c.kept,
                ok: c.ok,
            })
            .collect(),
        matches: r.matches,
    }
}

/// Go's `profileDecide`: works out, from the first rows of a query, whether
/// it is a history and of what, so a big one is sampled the right way.
pub fn profile_decide(answer: &str) -> Decide {
    let answer = answer.to_owned();
    Box::new(move |columns, rows| {
        let rows: Vec<Vec<String>> = rows.iter().map(|r| r.to_vec()).collect();
        let b = csv::write_all(columns, &rows);
        let read = profile::of(
            b.as_bytes(),
            &Options {
                answer: &answer,
                now: Utc::now().timestamp(),
                read: &[],
            },
        );
        let mut by = By {
            answer: answer.clone(),
            ..By::default()
        };
        let Ok(p) = read else {
            return by;
        };
        if p.shape == pb::DataShape::History {
            (by.who, by.when) = (p.who, p.when);
        } else if by.answer.is_empty() {
            by.answer = p.answer.map(|a| a.column).unwrap_or_default();
        }
        by
    })
}

/// `training.Tidy`: newer rows of dataset `d` in plain form, as `d`'s own
/// are, and its columns with how they are written. A dataset read before
/// that was kept stays as its models were taught: its rows come back as
/// they are.
pub fn tidied(b: Vec<u8>, was: &[Column], query: bool) -> (Vec<u8>, Vec<Column>) {
    if was.iter().all(|c| c.reads.is_empty()) {
        // Nothing to put in plain form; only what a person picked, such as
        // the date column, is passed on.
        return (b, keep_picks(Vec::new(), was));
    }
    let t = tidy::read(&b, query, was);
    let mut known = t.known();
    for c in &mut known {
        for w in was.iter().filter(|w| w.name == c.name) {
            c.blank = w.blank;
        }
    }
    (t.csv, keep_picks(known, was))
}

/// `known` with what a person picked on the columns `was`, which a fresh
/// read of the cells can't know: the column that says when each row
/// happened.
fn keep_picks(mut known: Vec<Column>, was: &[Column]) -> Vec<Column> {
    for w in was.iter().filter(|w| w.when) {
        match known.iter_mut().find(|c| c.name == w.name) {
            Some(c) => c.when = true,
            None => known.push(Column {
                name: w.name.clone(),
                when: true,
                ..Column::default()
            }),
        }
    }
    known
}

/// Go's `badBucket`: what is wrong with storage, as a sentence.
pub fn bad_bucket(why: &str) -> Error {
    invalid(format!("{}.", super::fixes::capital(why)))
}

/// What storage's rows, or a query's, came to once cleaned.
struct Read {
    /// As they came, in plain form, before fixes.
    raw: Vec<u8>,
    rows: Vec<u8>,
    fixes: Vec<cleanup::Fix>,
    described: super::table::Described,
}

impl Datasets {
    /// Go's `fetchSample`: a query read to learn from, every row when they
    /// fit, or the rows picked to stand for all of them when they don't;
    /// never from the server's own database or files.
    pub(super) async fn fetch_to_learn(
        &self,
        ctx: &Ctx,
        conn: &pb::Connection,
        query: &str,
        by: By,
        decide: Option<Decide>,
    ) -> Result<Sampled> {
        let dsn = conn.dsn.trim();
        self.conns.check_source(&conn.driver, dsn)?;
        self.sampled(self.memory(), &conn.driver, dsn, query, by, decide)
            .await
            .map_err(|f| match ReadFailed::from(f) {
                ReadFailed::Query(why) => invalid(why),
                ReadFailed::NotHere(why) => pass_to_go(ctx, &why),
                other => internal("read query", other),
            })
    }

    /// Rows that fit `memory` bytes while a model learns from them.
    async fn sampled(
        &self,
        memory: i64,
        driver: &str,
        dsn: &str,
        query: &str,
        by: By,
        decide: Option<Decide>,
    ) -> std::result::Result<Sampled, source::Failure> {
        let ours = self.db.url().and_then(own::OwnDatabase::new);
        let plan = Plan {
            max: MAX_ROWS,
            memory,
            by,
            decide,
            ..Plan::default()
        };
        fetch_sample(driver, dsn, ours.as_ref(), query, plan).await
    }

    /// Go's `useBucket`: the saved storage a request names, or the
    /// connection as the request gives it, and the saved one's id.
    pub(crate) async fn use_bucket(
        &self,
        p: &Principal,
        bucket: &pb::Bucket,
    ) -> Result<(Storage, String)> {
        if bucket.connection_id.is_empty() {
            let given = Storage {
                provider: bucket.provider.clone(),
                endpoint: bucket.endpoint.clone(),
                region: bucket.region.clone(),
                account_id: bucket.account_id.clone(),
                bucket: bucket.bucket.clone(),
                access_key_id: bucket.access_key_id.clone(),
                secret_access_key: bucket.secret_access_key.clone(),
            };
            return Ok((given, String::new()));
        }
        let db = self.db().await?;
        let c = self.conns.owned(&db, p, &bucket.connection_id).await?;
        if !conns::is_storage(&c.kind) {
            return Err(invalid(format!(
                "{} isn't storage. Pick a storage connection.",
                go_quote(&c.name)
            )));
        }
        Ok((conns::storage(&c.kind, &c.settings, &c.secret), c.id))
    }

    /// Go's `TestBucket`: what a path in storage holds, and for a table its
    /// first rows.
    pub(super) async fn test_bucket(
        &self,
        ctx: Ctx,
        req: pb::TestBucketRequest,
    ) -> Result<pb::TestBucketResponse> {
        let p = caller(&ctx)?;
        let given = req.bucket.unwrap_or_default();
        let (conn, _) = self.use_bucket(p, &given).await?;
        let from = storage::Client::new(&conn).map_err(|why| bad_bucket(&why))?;
        let files = from.find(&req.path).await.map_err(|why| bad_bucket(&why))?;
        let mut res = pb::TestBucketResponse {
            files: i64::try_from(files.objects.len()).unwrap_or(i64::MAX),
            size_bytes: i64::try_from(files.size()).unwrap_or(i64::MAX),
            names: files
                .objects
                .iter()
                .take(10)
                .map(|o| files.name(o).to_owned())
                .collect(),
            ..pb::TestBucketResponse::default()
        };
        let kind = req.kind as i32;
        if kind != archs::TABLE && kind != 0 {
            return Ok(res);
        }
        let b = from
            .table(&req.path, MAX_TABLE_BYTES)
            .await
            .map_err(|why| bad_bucket(&why))?;
        let (first, rows) = files::work(b.len(), move || {
            let b = tidy::read(&b, false, &[]).csv;
            (sample(&b, 5), count_rows(&b))
        })
        .await;
        let mut first = first.into_iter();
        let header = first.next().unwrap_or_default();
        if header.len() < 2 {
            return Err(invalid(
                "The first row should name at least two columns, separated by commas.",
            ));
        }
        res.columns = header;
        res.sample = first.map(|values| pb::Row { values }).collect();
        res.rows = rows;
        Ok(res)
    }

    /// The rows `query`, or a path in storage, gives now from where `d`'s
    /// came, as a CSV, and how they were picked with `target` as the
    /// answer.
    pub async fn rows_now(
        &self,
        d: &tables::Dataset,
        target: &str,
        query: &str,
    ) -> std::result::Result<(Vec<u8>, Value), ReadFailed> {
        let dsn = self.open_dsn(d)?;
        self.rows_from(&d.driver, &dsn, target, query).await
    }

    async fn rows_from(
        &self,
        driver: &str,
        dsn: &str,
        target: &str,
        query: &str,
    ) -> std::result::Result<(Vec<u8>, Value), ReadFailed> {
        if driver == storage::DRIVER {
            let from = storage::parse(dsn)
                .and_then(|conn| storage::Client::new(&conn))
                .map_err(ReadFailed::Storage)?;
            let b = from
                .table(query, MAX_TABLE_BYTES)
                .await
                .map_err(ReadFailed::Storage)?;
            return Ok((b, json!({})));
        }
        let by = By {
            answer: target.to_owned(),
            ..By::default()
        };
        let s = self.sampled(memory(), driver, dsn, query, by, None).await?;
        Ok((s.csv, sample_json(&s.report)))
    }

    /// Reads the rows of a dataset that came from a query or from storage
    /// again, checked the same way an upload is, and cleaned as its rows
    /// are; with how they were picked.
    async fn read_rows(
        &self,
        d: &tables::Dataset,
        dsn: &str,
        query: &str,
    ) -> std::result::Result<(Read, Value), ReadFailed> {
        let from_storage = d.driver == storage::DRIVER;
        let (b, picked) = self.rows_from(&d.driver, dsn, &d.target, query).await?;
        let was = columns(&d.columns);
        let fixes = fixes_of(&d.fixes);
        let target = d.target.clone();
        let read = files::work(b.len(), move || {
            let (raw, known) = tidied(b, &was, !from_storage);
            let (rows, fixes) = cleanup::apply(&raw, &fixes);
            let t = parse_table(&rows, &target, &hints(&was), &known)?;
            Ok(Read {
                described: t.describe(),
                raw,
                rows,
                fixes,
            })
        })
        .await
        .map_err(ReadFailed::Table)?;
        Ok((read, picked))
    }

    /// `training.Refresh`: runs a dataset's query again, or reads its files
    /// from storage again, and stores the new rows. They are checked first,
    /// so a broken query leaves the old rows in place.
    pub async fn refresh(
        &self,
        db: &AsyncPgDb,
        d: &mut tables::Dataset,
    ) -> std::result::Result<(), ReadFailed> {
        if d.driver.is_empty() {
            return Ok(());
        }
        let dsn = self.open_dsn(d)?;
        let (read, picked) = self.read_rows(d, &dsn, &d.source_query).await?;
        let mut nd = d.clone();
        describe(&mut nd, &read.described);
        nd.fixes = cleanup::fixes_json(&read.fixes);
        nd.sample = picked;
        self.keep_raw(&nd.id, &read.fixes, read.raw)
            .await
            .map_err(|e| internal("keep rows before fixes", e))?;
        self.store_refreshed(db, &mut nd, read.rows).await?;
        *d = nd;
        Ok(())
    }

    /// Stores `file` as the rows of a new dataset read from where `like`'s
    /// came, whose description `d` is.
    pub async fn insert_like(
        &self,
        db: &AsyncPgDb,
        d: &mut tables::Dataset,
        like: &tables::Dataset,
        file: Vec<u8>,
    ) -> Result<()> {
        let dsn = self.open_dsn(like)?;
        d.driver.clone_from(&like.driver);
        d.connection_id.clone_from(&like.connection_id);
        self.insert(db, d, &dsn, Some(file)).await
    }

    /// `training.Requery`: reads the rows of `d` from another query, or
    /// another path in its bucket, and stores them as a new dataset named
    /// `name`, with `d`'s connection, answer and column kinds. `d` is left
    /// as it is, for the models and runs that learned from it.
    pub async fn requery(
        &self,
        db: &AsyncPgDb,
        d: &tables::Dataset,
        query: &str,
        name: &str,
    ) -> std::result::Result<tables::Dataset, ReadFailed> {
        let dsn = self.open_dsn(d)?;
        let (read, picked) = self.read_rows(d, &dsn, query).await?;
        let mut nd = blank(d.kind);
        nd.name = name.to_owned();
        nd.target.clone_from(&d.target);
        nd.team_id.clone_from(&d.team_id);
        nd.driver.clone_from(&d.driver);
        nd.connection_id.clone_from(&d.connection_id);
        nd.source_query = query.to_owned();
        nd.sample = picked;
        nd.fixes = cleanup::fixes_json(&read.fixes);
        describe(&mut nd, &read.described);
        self.insert(db, &mut nd, &dsn, Some(read.rows)).await?;
        self.keep_raw(&nd.id, &read.fixes, read.raw)
            .await
            .map_err(|e| internal("keep rows before fixes", e))?;
        Ok(nd)
    }

    /// The connection string a dataset keeps sealed.
    fn open_dsn(&self, d: &tables::Dataset) -> Result<String> {
        match &self.secrets {
            Some(secrets) => secrets
                .open(&d.dsn, &format!("datasets.dsn:{}", d.id))
                .map_err(|e| internal("dataset connection", e)),
            None => Err(internal(
                "dataset connection",
                "no secret key: start the Go server once to make it",
            )),
        }
    }

    /// `dsn` sealed as dataset `id` keeps it.
    pub(super) fn seal_dsn(&self, dsn: &str, id: &str) -> Result<String> {
        if dsn.is_empty() {
            return Ok(String::new());
        }
        match &self.secrets {
            Some(secrets) => secrets
                .seal(dsn, &format!("datasets.dsn:{id}"))
                .map_err(|e| internal("dataset connection", e)),
            None => Err(internal(
                "dataset connection",
                "no secret key: start the Go server once to make it",
            )),
        }
    }

    /// Go's `store.RefreshDataset`: a query dataset's rows replaced with a
    /// fresh read.
    pub async fn store_refreshed(
        &self,
        db: &AsyncPgDb,
        d: &mut tables::Dataset,
        file: Vec<u8>,
    ) -> Result<()> {
        d.size_bytes = i64::try_from(file.len()).unwrap_or(i64::MAX);
        d.refresh_time = Some(now());
        let path = self.table_path(&d.id);
        files::aside(move || write_file_atomic(&path, &file))
            .await
            .map_err(|e| internal("write dataset", e))?;
        // One deleted meanwhile is let go, as in Go.
        tables::Dataset::query()
            .filter(tables::Dataset::ID.eq(d.id.clone()))
            .update_async(
                db,
                vec![
                    tables::Dataset::TARGET.set(d.target.clone()),
                    tables::Dataset::ROWS.set(d.rows),
                    tables::Dataset::FEATURES.set(d.features.clone()),
                    tables::Dataset::LABELS.set(d.labels.clone()),
                    tables::Dataset::INPUT_SHAPE.set(d.input_shape.clone()),
                    tables::Dataset::SIZE_BYTES.set(d.size_bytes),
                    tables::Dataset::REFRESH_TIME.set(d.refresh_time),
                    tables::Dataset::COLUMNS.set(d.columns.clone()),
                    tables::Dataset::NUMBER_TARGET.set(d.number_target),
                    tables::Dataset::SKIPPED.set(d.skipped),
                    tables::Dataset::SAMPLE.set(d.sample.clone()),
                    tables::Dataset::FIXES.set(d.fixes.clone()),
                ],
            )
            .await
            .map_err(|e| internal("refresh dataset", e))?;
        Ok(())
    }
}

/// Go's `refreshError`: why reading a dataset's rows again failed.
pub fn refresh_error(ctx: &Ctx, why: ReadFailed) -> Error {
    let said = match &why {
        ReadFailed::Query(_) | ReadFailed::Table(_) => {
            format!("The query didn't give usable rows: {why}")
        }
        ReadFailed::Storage(why) => {
            format!("The files in storage didn't give usable rows: {why}")
        }
        ReadFailed::NotHere(why) => return pass_to_go(ctx, why),
        ReadFailed::Broken(_) => {
            let ReadFailed::Broken(e) = why else {
                return internal("read dataset", why);
            };
            return e;
        }
    };
    Error::new(failed_precondition(), said)
}

/// Go's `countRows`: a CSV's rows after the header, broken ones left out.
fn count_rows(b: &[u8]) -> i64 {
    let mut from = csv::Reader::new(b);
    from.fields_per_record = -1;
    from.lazy_quotes = true;
    let mut rec = csv::Record::default();
    let mut n: i64 = -1;
    loop {
        match from.read_into(&mut rec) {
            csv::Step::Record => n += 1,
            csv::Step::Broken(_) => {}
            csv::Step::End => return n.max(0),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::connections::fetch::Sink;

    fn rows(of: std::ops::Range<u32>) -> Vec<Vec<String>> {
        of.map(|n| vec![n.to_string(), "yes".to_owned()]).collect()
    }

    /// A worker that reads drops part way, and another starts over.
    #[test]
    fn a_sample_starts_over_with_the_same_plan() {
        let sampling = |max| Sampling {
            plan: Some(Plan {
                max,
                ..Plan::default()
            }),
            sampler: None,
            columns: Vec::new(),
        };
        let columns = || vec!["n".to_owned(), "answer".to_owned()];
        let picked = |to: Sampling| to.sampler.unwrap().done();
        let (once, again) = kinetio::block_on(async {
            let mut once = sampling(50);
            once.begin(columns());
            once.add(rows(0..400)).await;
            let mut again = sampling(50);
            again.begin(columns());
            again.add(rows(1000..1300)).await;
            again.begin(columns());
            again.add(rows(0..400)).await;
            (picked(once), picked(again))
        });
        assert_eq!((once.1.seen, once.0.len()), (400, 50));
        assert_eq!(once, again);
    }
}
