// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The examples runs learn from: the rows of `datasets`, their files in
//! the data folder, and reading them again from where they came.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kakarot::Error as ApiError;
use mimir_store as tables;
use mimir_training::jobs::{Benchmark, Dataset, Origin, Sample};
use mimir_training::{DatasetKind, Datasets, Error, Result, Source};
use serde_json::Value;
use stormbreaker::aio::AsyncCrud as _;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::rows::{doc, read};
use super::side::{Desk, Side, SOON};
use crate::accounts::store::new_id;
use crate::auth::internal;
use crate::benchmarks;
use crate::datasets::fixes::columns;
use crate::datasets::reads::ReadFailed;
use crate::datasets::schema::Column;
use crate::datasets::{blank, cleanup, store};
use crate::files;
use crate::models::store::now;
use crate::models::weights::link_or_copy;
use crate::storage;
use crate::text::go_quote;

/// How long reading rows again may take: what a query may, and handing
/// them over.
const FETCH: Duration = Duration::from_secs(15 * 60);

/// How long storing rows may take.
const STORE: Duration = Duration::from_secs(5 * 60);

pub struct StoredDatasets {
    pub side: Arc<Side>,
    /// The data folder.
    pub data: String,
}

/// A failure of one of the server's own calls; what broke is logged there.
pub fn from_api(e: ApiError) -> Error {
    Error::other(e.message)
}

fn from_read(e: ReadFailed) -> Error {
    match e {
        ReadFailed::Table(why) => Error::Table(why),
        e => Error::other(e.to_string()),
    }
}

/// A row as the queue sees it.
pub fn dataset_of(d: tables::Dataset) -> Dataset {
    Dataset {
        kind: DatasetKind::of(d.kind).unwrap_or_default(),
        columns: columns(&d.columns),
        fixes: cleanup::fixes_of(&d.fixes),
        origin: match d.driver.as_str() {
            "" => Origin::Upload,
            storage::DRIVER => Origin::Storage,
            _ => Origin::Query,
        },
        sample: read::<Option<Sample>>(d.sample).filter(|s| !s.method.is_empty()),
        id: d.id,
        name: d.name,
        team_id: d.team_id.unwrap_or_default(),
        rows: d.rows,
        size_bytes: d.size_bytes,
        skipped: d.skipped,
        features: d.features,
        labels: d.labels,
        input_shape: d.input_shape,
        target: d.target,
        number_target: d.number_target,
        query: d.source_query,
    }
}

/// Writes what the queue knows of a dataset's rows into its row.
fn describe(row: &mut tables::Dataset, d: Dataset) {
    row.rows = d.rows;
    row.skipped = d.skipped;
    row.features = d.features;
    row.labels = d.labels;
    row.input_shape = d.input_shape;
    row.columns = Value::Array(d.columns.iter().map(Column::to_json).collect());
    row.target = d.target;
    row.number_target = d.number_target;
    row.fixes = cleanup::fixes_json(&d.fixes);
    row.sample = d
        .sample
        .map_or_else(|| Value::Object(serde_json::Map::new()), |s| doc(&s));
}

async fn row(desk: &Desk, id: &str) -> Result<tables::Dataset> {
    let found = store::get(&desk.db().await?, id).await.map_err(from_api)?;
    found.ok_or(Error::NotFound)
}

/// Reads a file; one that isn't there is as gone as its row would be.
fn file(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::other(e.to_string())),
    }
}

/// A dataset's file, and all else a run reads its examples with: Go's
/// `SourceOf`.
pub fn source(data: &str, d: &Dataset) -> Result<Source> {
    let dir = Path::new(data).join("datasets");
    if d.kind == DatasetKind::Mnist {
        return Ok(Source {
            kind: d.kind,
            digits: dir.join("mnist"),
            ..Source::default()
        });
    }
    let table = file(&dir.join(format!("{}.csv", d.id)))?;
    let b = match table {
        Some(b) => Some(b),
        None => file(&dir.join(format!("{}.zip", d.id)))?,
    };
    Ok(Source {
        kind: d.kind,
        file: b.ok_or(Error::NotFound)?,
        target: d.target.clone(),
        columns: d.columns.clone(),
        ..Source::default()
    })
}

/// The rows `d` holds now, kept as a dataset of their own, a version of
/// `d`, for a run to learn from: `d` can then be read again without
/// changing what the run learned from. The version shares `d`'s file until
/// then. Go's `NewDatasetVersion`.
pub async fn keep_version(
    db: &AsyncPgDb,
    data: &str,
    d: &tables::Dataset,
) -> kakarot::Result<tables::Dataset> {
    let read = d.refresh_time.unwrap_or(d.create_time);
    let mut v = tables::Dataset {
        id: new_id(),
        name: short(format!("{}, {}", d.name, read.format("%-d %b %Y %H:%M"))),
        create_time: now(),
        version_of: d.id.clone(),
        // It is never read again, so it keeps no connection.
        driver: String::new(),
        dsn: String::new(),
        connection_id: String::new(),
        source_query: String::new(),
        made_from: String::new(),
        ..d.clone()
    };
    let dir = Path::new(data).join("datasets");
    let path = |id: &str| dir.join(format!("{id}.csv"));
    let (from, to) = (path(&d.id), path(&v.id));
    let kept = to.clone();
    files::aside(move || link_or_copy(&from, &to))
        .await
        .map_err(|e| internal("dataset version", e))?;
    if let Err(e) = v.insert_async(db).await {
        files::aside(move || drop(std::fs::remove_file(kept))).await;
        return Err(internal("insert dataset version", e));
    }
    Ok(v)
}

/// A name within what its column takes.
fn short(name: String) -> String {
    const MOST: usize = 100;
    if name.chars().count() <= MOST {
        return name;
    }
    name.chars().take(MOST - 1).chain(['…']).collect()
}

impl Datasets for StoredDatasets {
    fn dataset(&self, id: &str) -> Result<Dataset> {
        let id = id.to_owned();
        self.side.ask(SOON, async move |desk| {
            row(&desk, &id).await.map(dataset_of)
        })
    }

    fn source(&self, d: &Dataset) -> Result<Source> {
        source(&self.data, d)
    }

    fn benchmarks(&self, id: &str) -> Result<Vec<Benchmark>> {
        let id = id.to_owned();
        let kept = self.side.ask(SOON, async move |desk| {
            let of = benchmarks::store::of_dataset(&desk.db().await?, &id).await;
            of.map_err(from_api)
        })?;
        let read = |b: tables::Benchmark| {
            let rows = file(&benchmarks::store::path(&self.data, &b.id)).map_err(|e| {
                let name = go_quote(&b.name);
                e.during(&format!("couldn't read the benchmark {name}"))
            })?;
            Ok(Benchmark { name: b.name, rows })
        };
        kept.into_iter().map(read).collect()
    }

    fn fetch(&self, d: &Dataset, like: &Dataset) -> Result<(Vec<u8>, Option<Sample>)> {
        let (like, target, query) = (like.id.clone(), d.target.clone(), d.query.clone());
        self.side.ask(FETCH, async move |desk| {
            let like = row(&desk, &like).await?;
            let rows = desk.datasets.rows_now(&like, &target, &query);
            let (csv, picked) = desk
                .unless_ending(async { rows.await.map_err(from_read) })
                .await?;
            let picked = read::<Option<Sample>>(picked);
            Ok((csv, picked.filter(|s| !s.method.is_empty())))
        })
    }

    fn keep_raw(&self, d: &Dataset, raw: &[u8]) -> Result<()> {
        let (id, fixes, raw) = (d.id.clone(), d.fixes.clone(), raw.to_vec());
        self.side.ask(STORE, async move |desk| {
            let kept = desk.datasets.keep_raw(&id, &fixes, raw).await;
            kept.map_err(|e| Error::other(format!("store: keep rows before fixes: {e}")))
        })
    }

    fn replace(&self, d: Dataset, rows: &[u8]) -> Result<Dataset> {
        let rows = rows.to_vec();
        self.side.ask(STORE, async move |desk| {
            let mut kept = row(&desk, &d.id).await?;
            describe(&mut kept, d);
            let db = desk.db().await?;
            let stored = desk.datasets.store_refreshed(&db, &mut kept, rows).await;
            stored.map_err(from_api)?;
            Ok(dataset_of(kept))
        })
    }

    fn create(&self, d: Dataset, like: &Dataset, rows: &[u8]) -> Result<Dataset> {
        let (like, rows) = (like.id.clone(), rows.to_vec());
        self.side.ask(STORE, async move |desk| {
            let like = row(&desk, &like).await?;
            let mut new = blank(d.kind as i32);
            new.name.clone_from(&d.name);
            new.team_id = Some(d.team_id.clone());
            new.source_query.clone_from(&d.query);
            describe(&mut new, d);
            let db = desk.db().await?;
            let stored = desk.datasets.insert_like(&db, &mut new, &like, rows).await;
            stored.map_err(from_api)?;
            Ok(dataset_of(new))
        })
    }
}
