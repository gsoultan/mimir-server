// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The examples runs learn from: the rows of `datasets`, their files in
//! the data folder, and reading them again from where they came.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use kakarot::Error as ApiError;
use mimir_store as tables;
use mimir_training::jobs::{Benchmark, Dataset, Origin, Sample};
use mimir_training::{DatasetKind, Datasets, Error, Held, Result, Source};
use serde_json::Value;

use super::rows::{doc, read};
use super::side::{Desk, Side, SOON};
use crate::benchmarks;
use crate::datasets::fixes::columns;
use crate::datasets::reads::ReadFailed;
use crate::datasets::schema::Column;
use crate::datasets::{blank, cleanup, keep, store};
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

/// What opening a file came to; one that isn't there is as gone as its row
/// would be.
fn found<T>(file: io::Result<T>) -> Result<Option<T>> {
    match file {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::other(e.to_string())),
    }
}

/// A dataset's file, and all else a run reads its examples with.
pub fn source(data: &str, d: &Dataset) -> Result<Source> {
    let dir = Path::new(data).join("datasets");
    if d.kind == DatasetKind::Mnist {
        return Ok(Source {
            kind: d.kind,
            digits: dir.join("mnist"),
            ..Source::default()
        });
    }
    let open = |ext: &str| found(Held::open(&dir.join(format!("{}.{ext}", d.id))));
    let file = match open("csv")? {
        Some(table) => Some(table),
        None => open("zip")?,
    };
    Ok(Source {
        kind: d.kind,
        file: file.ok_or(Error::NotFound)?,
        target: d.target.clone(),
        columns: d.columns.clone(),
        spare: Some(dir),
        ..Source::default()
    })
}

impl Datasets for StoredDatasets {
    fn dataset(&self, id: &str) -> Result<Dataset> {
        self.side.insist(|| {
            let id = id.to_owned();
            self.side.ask(SOON, async move |desk| {
                row(&desk, &id).await.map(dataset_of)
            })
        })
    }

    fn source(&self, d: &Dataset) -> Result<Source> {
        source(&self.data, d)
    }

    fn benchmarks(&self, id: &str) -> Result<Vec<Benchmark>> {
        let kept = self.side.insist(|| {
            let id = id.to_owned();
            self.side.ask(SOON, async move |desk| {
                let of = benchmarks::store::of_dataset(&desk.db().await?, &id).await;
                of.map_err(from_api)
            })
        })?;
        let read = |b: tables::Benchmark| {
            let rows = std::fs::read(benchmarks::store::path(&self.data, &b.id));
            let rows = found(rows).map_err(|e| {
                let name = go_quote(&b.name);
                e.during(&format!("couldn't read the benchmark {name}"))
            })?;
            Ok(Benchmark {
                id: b.id,
                name: b.name,
                rows,
            })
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
            kept.map_err(from_api)
        })
    }

    fn replace(&self, d: Dataset, rows: &[u8]) -> Result<Dataset> {
        let rows = rows.to_vec();
        self.side.ask(STORE, async move |desk| {
            let mut kept = row(&desk, &d.id).await?;
            describe(&mut kept, d);
            let db = desk.db().await?;
            let stored = keep::refresh(&db, desk.data(), &mut kept, rows).await;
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
