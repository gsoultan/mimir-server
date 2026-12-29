// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The calls that queue scorings and stop them: Go's `CreateScoring`,
//! `RunScoring` and `CancelScoring`. They need the runner in this process,
//! so they are served only where it runs.

use std::rc::Rc;

use kakarot::{grpcx, Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use stormbreaker::aio::AsyncCrud as _;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::models::{self, caller, endpoint, invalid, DETAILS, JOB_QUEUED};
use super::queue;
use super::runner::pulls_details;
use super::service::{ScoringService, Scorings, MAX_REPEAT, MIN_REPEAT};
use super::store;
use crate::accounts::service::{actor, clean_name};
use crate::accounts::store::new_id;
use crate::auth::{failed_precondition, internal, Principal, DATABASE_QUERY};
use crate::background::Queue;
use crate::benchmarks::store::now;
use crate::datasets::archs::TABLE;
use crate::datasets::fixes::write_file_atomic;
use crate::datasets::reads::bad_bucket;
use crate::datasets::service::Datasets;
use crate::datasets::{store as datasets, tidy};
use crate::rows::Held;
use crate::solutions::sources::MAX_CSV_BYTES;
use crate::{csv, files, storage};

/// The most rows a query gives.
const MAX_ROWS: usize = 1_000_000;

/// The longest name a scoring is given on its own.
const LONGEST_NAME: usize = 100;

/// The scoring calls beside a runner.
struct Queued {
    scorings: Scorings,
    sets: Datasets,
    queue: Queue,
}

impl Scorings {
    /// Adds the calls that queue work for the runner that `queue` wakes.
    pub fn add_queue_calls(
        &self,
        svc: &grpcx::Service<ScoringService>,
        sets: Datasets,
        queue: Queue,
    ) {
        let s = Rc::new(Queued {
            scorings: self.clone(),
            sets,
            queue,
        });
        svc.unary("CreateScoring", endpoint(&s, Queued::create));
        svc.unary("RunScoring", endpoint(&s, Queued::run));
        svc.unary("CancelScoring", endpoint(&s, Queued::cancel));
    }
}

/// Where a scoring's rows came from.
#[derive(Default)]
struct Found {
    csv: Vec<u8>,
    /// Their source, for people.
    source: String,
    dataset_id: String,
    /// What reads them again, for a database or storage.
    driver: String,
    dsn: String,
    query: String,
    connection_id: String,
}

impl Queued {
    /// Go's `CreateScoring`: checks the rows now, and leaves answering them
    /// to the runner.
    async fn create(
        &self,
        ctx: Ctx,
        mut req: pb::CreateScoringRequest,
    ) -> Result<pb::CreateScoringResponse> {
        let p = caller(&ctx)?;
        let db = self.scorings.db().await?;
        let m = models::owned(&db, p, &req.model_id).await?;
        let customs = datasets::customs(&db).await?;
        let kind = models::scorable(models::lookup(&m.architecture, &customs))
            .map_err(|why| invalid(format!("{} can't score a table: {why}.", m.name)))?;
        if kind.answers == DETAILS {
            return Err(invalid(pulls_details(&m.name)));
        }
        let mut found = self.rows_of(&ctx, &db, p, &mut req).await?;
        check_repeat(req.repeat_seconds, &found.driver)?;
        let csv = check_rows(std::mem::take(&mut found.csv), &m)?;
        let name = match req.name.trim() {
            "" => cut(&format!("{} on {}", m.name, found.source)),
            given => given.to_owned(),
        };
        let name = clean_name("scoring", &name)?;
        let id = self.insert(&db, p, &m, &name, &found, csv).await?;
        if req.repeat_seconds > 0 {
            store::set_repeat(&db, &id, req.repeat_seconds).await?;
        }
        let detail = format!("{} with {}", found.source, m.name);
        self.scorings
            .record
            .audit(p, "scoring.created", &name, &detail)
            .await;
        self.queue.kick();
        Ok(pb::CreateScoringResponse {
            scoring: Some(self.scorings.again(&db, &id, &m).await?),
        })
    }

    /// Reads the rows a request names, the one way it does.
    async fn rows_of(
        &self,
        ctx: &Ctx,
        db: &AsyncPgDb,
        p: &Principal,
        req: &mut pb::CreateScoringRequest,
    ) -> Result<Found> {
        let (query, path) = (req.query.trim().to_owned(), req.path.trim().to_owned());
        let conn = match &req.connection {
            Some(conn) => Some(self.sets.use_connection(p, Some(conn)).await?),
            None => None,
        };
        let bucket = match &req.bucket {
            Some(bucket) => Some(self.sets.use_bucket(p, bucket).await?),
            None => None,
        };
        let asked = conn.is_some() || !query.is_empty();
        let ways = [
            !req.csv.is_empty(),
            asked,
            bucket.is_some(),
            !req.dataset_id.is_empty(),
        ];
        if ways.iter().filter(|given| **given).count() != 1 {
            return Err(invalid("Give the rows one way: a CSV file, a database query, files in storage or a dataset."));
        }
        if !req.csv.is_empty() {
            let csv = std::mem::take(&mut req.csv);
            if csv.len() > MAX_CSV_BYTES {
                return Err(invalid(format!(
                    "That file is too big. Tables up to {} MB work here.",
                    MAX_CSV_BYTES >> 20
                )));
            }
            return Ok(Found {
                csv: commas(csv).await,
                source: "the uploaded file".into(),
                ..Found::default()
            });
        }
        if let Some((conn, connection_id)) = conn.or_else(|| asked.then(Default::default)) {
            return self.queried(ctx, p, conn, connection_id, query).await;
        }
        if let Some((conn, connection_id)) = bucket {
            may_connect(p, "Only admins can connect storage.")?;
            let from = storage::Client::new(&conn).map_err(|why| bad_bucket(&why))?;
            let csv = from.table(&path, MAX_CSV_BYTES).await;
            return Ok(Found {
                csv: commas(csv.map_err(|why| bad_bucket(&why))?).await,
                source: format!("{}/{path}", from.conn().bucket),
                driver: storage::DRIVER.to_owned(),
                dsn: from.conn().json(),
                query: path,
                connection_id,
                ..Found::default()
            });
        }
        let d = self.sets.owned(db, p, &req.dataset_id).await?;
        if d.kind != TABLE {
            return Err(invalid(format!(
                "{} isn't a table; pick a table dataset.",
                d.name
            )));
        }
        let csv = files::dataset(&self.scorings.data, &d.id).await;
        Ok(Found {
            csv: csv.map_err(|e| internal("read dataset", e))?,
            source: d.name,
            dataset_id: d.id,
            ..Found::default()
        })
    }

    async fn queried(
        &self,
        ctx: &Ctx,
        p: &Principal,
        conn: pb::Connection,
        connection_id: String,
        query: String,
    ) -> Result<Found> {
        may_connect(p, "Only admins can connect a database.")?;
        let got = self.sets.fetch(ctx, &conn, &query, MAX_ROWS).await?;
        let csv = move || csv::write_all(&got.columns, &got.rows).into_bytes();
        Ok(Found {
            csv: files::aside(csv).await,
            source: format!("{} query", conn.driver),
            dsn: conn.dsn.trim().to_owned(),
            driver: conn.driver,
            query,
            connection_id,
            ..Found::default()
        })
    }

    /// Go's `store.CreateScoring`: the scoring queued, its rows kept for
    /// the runner: an upload's for good, others until the first run.
    async fn insert(
        &self,
        db: &AsyncPgDb,
        p: &Principal,
        m: &tables::MlModel,
        name: &str,
        found: &Found,
        csv: Vec<u8>,
    ) -> Result<String> {
        let id = new_id();
        let dsn = self.scorings.seal(&found.dsn, &id)?;
        let mut row = tables::Scoring {
            id: id.clone(),
            create_time: now(),
            name: name.to_owned(),
            team_id: Some(p.team().to_owned()),
            model_id: m.id.clone(),
            dataset_id: found.dataset_id.clone(),
            driver: found.driver.clone(),
            dsn,
            source_query: found.query.clone(),
            status: JOB_QUEUED,
            error: String::new(),
            rows: 0,
            done: 0,
            failed: 0,
            columns: Vec::new(),
            result_bytes: 0,
            version_id: String::new(),
            created_by: actor(p),
            start_time: None,
            end_time: None,
            repeat_seconds: 0,
            next_run: None,
            runs: 0,
            connection_id: found.connection_id.clone(),
        };
        let data = &self.scorings.data;
        let (dir, path) = (store::dir(data), store::input_path(data, &id));
        let input = path.clone();
        files::aside(move || {
            std::fs::create_dir_all(dir)?;
            write_file_atomic(&input, &csv)
        })
        .await
        .map_err(|e| internal("write scoring rows", e))?;
        if let Err(e) = row.insert_async(db).await {
            crate::background::runs::remove(&path).await;
            return Err(internal("insert scoring", e));
        }
        Ok(id)
    }

    /// Go's `RunScoring`: queues it to be answered again.
    async fn run(&self, ctx: Ctx, req: pb::RunScoringRequest) -> Result<pb::RunScoringResponse> {
        let p = caller(&ctx)?;
        let db = self.scorings.db().await?;
        let (sc, m) = self.scorings.owned(&db, p, &req.id).await?;
        if !queue::requeue(&db, &sc.row.id).await? {
            return Err(Error::new(
                failed_precondition(),
                "This scoring is already waiting or running.",
            ));
        }
        self.scorings
            .record
            .audit(p, "scoring.run", &sc.row.name, "")
            .await;
        self.queue.kick();
        Ok(pb::RunScoringResponse {
            scoring: Some(self.scorings.again(&db, &sc.row.id, &m).await?),
        })
    }

    /// Go's `CancelScoring`.
    async fn cancel(
        &self,
        ctx: Ctx,
        req: pb::CancelScoringRequest,
    ) -> Result<pb::CancelScoringResponse> {
        let p = caller(&ctx)?;
        let db = self.scorings.db().await?;
        let (sc, m) = self.scorings.owned(&db, p, &req.id).await?;
        if !queue::cancel(&db, &sc.row.id).await? {
            return Err(Error::new(
                failed_precondition(),
                "This scoring isn't waiting or running.",
            ));
        }
        self.queue.cut(&sc.row.id);
        self.scorings
            .record
            .audit(p, "scoring.cancelled", &sc.row.name, "")
            .await;
        Ok(pb::CancelScoringResponse {
            scoring: Some(self.scorings.again(&db, &sc.row.id, &m).await?),
        })
    }
}

fn may_connect(p: &Principal, why: &str) -> Result<()> {
    if p.can(DATABASE_QUERY) {
        return Ok(());
    }
    Err(Error::new(Code::FORBIDDEN, why))
}

async fn commas(csv: Vec<u8>) -> Vec<u8> {
    files::work(csv.len(), move || tidy::commas(&csv)).await
}

/// Whether rows from `driver`, "" for ones that stay the same, may be
/// answered again every `seconds`.
fn check_repeat(seconds: i64, driver: &str) -> Result<()> {
    if seconds == 0 {
        return Ok(());
    }
    if driver.is_empty() {
        return Err(invalid("Only rows from a database or storage can be scored again on a schedule; an upload or a dataset stays the same."));
    }
    if !(MIN_REPEAT..=MAX_REPEAT).contains(&seconds) {
        return Err(invalid(
            "Score again every hour at most often, and at least every 30 days.",
        ));
    }
    Ok(())
}

/// The rows, when they are a table with a column model `m` reads: Go's
/// `checkScoringRows`.
fn check_rows(csv: Vec<u8>, m: &tables::MlModel) -> Result<Vec<u8>> {
    let Some((header, rows)) = Held::open(csv) else {
        return Err(invalid(
            "The rows can't be read: send a CSV with a header row.",
        ));
    };
    if header.iter().any(|h| models::reads(m, h)) {
        return Ok(rows.into_csv());
    }
    let mut names = models::columns(m);
    if names.len() > 8 {
        names.truncate(8);
        names.push("\u{2026}".to_owned());
    }
    Err(invalid(format!(
        "None of these columns is one {} reads. It reads {}.",
        m.name,
        names.join(", ")
    )))
}

/// A name no longer than one may be.
fn cut(name: &str) -> String {
    if name.chars().count() <= LONGEST_NAME {
        return name.to_owned();
    }
    let short = name.chars().take(LONGEST_NAME - 1);
    short.chain(['\u{2026}']).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_long_name_is_cut_by_its_characters() {
        assert_eq!(cut("Churn on é"), "Churn on é");
        let long = cut(&"é".repeat(101));
        assert_eq!(long.chars().count(), 100);
        assert!(long.ends_with("é…"));
    }

    #[test]
    fn only_rows_that_change_are_answered_again() {
        let said = |s, d| check_repeat(s, d).map_err(|e| e.message);
        assert_eq!(said(0, ""), Ok(()));
        assert_eq!(said(3600, "s3"), Ok(()));
        assert!(said(3600, "").unwrap_err().contains("stays the same"));
        assert!(said(3599, "postgres").unwrap_err().contains("every hour"));
    }
}
