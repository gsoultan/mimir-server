// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Dataset rows with their files as they are written: a new dataset, one
//! read again, and the versions runs learn from. internal/store's
//! `CreateDataset`, `RefreshDataset`, `NewDatasetVersion` and
//! `PruneDatasetVersions`.

use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Duration, DurationRound, Utc};
use kakarot::Error;
use mimir_store as tables;
use serde_json::json;
use stormbreaker::aio::AsyncCrud;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;
use tables::Dataset;

use super::archives::is_archive;
use super::fixes::write_file_atomic;
use super::store::{self, Delete};
use crate::accounts::store::new_id;
use crate::auth::internal;
use crate::files;
use crate::models::weights::link_or_copy;
use crate::webhooks::store::DEFAULT_TEAM;

/// Go's store `now`: the time to the millisecond, in UTC.
pub fn now() -> DateTime<Utc> {
    let t = Utc::now();
    t.duration_trunc(Duration::milliseconds(1)).unwrap_or(t)
}

/// Where a table's CSV is kept. Go's `DatasetPath`.
pub fn table_path(data: &str, id: &str) -> PathBuf {
    Path::new(data).join("datasets").join(format!("{id}.csv"))
}

/// Where a dataset's examples are kept: a table's CSV, or the ZIP of photos
/// or sounds. Go's `datasetFile`.
pub fn file_path(data: &str, d: &Dataset) -> PathBuf {
    if is_archive(d.kind) {
        let dir = Path::new(data).join("datasets");
        return dir.join(format!("{}.zip", d.id));
    }
    table_path(data, &d.id)
}

/// A dataset row with nothing in it yet but its kind, as Go's zero
/// `store.Dataset` is written: empty lists, no sample, no fixes.
pub fn blank(kind: i32) -> Dataset {
    Dataset {
        id: String::new(),
        name: String::new(),
        kind,
        rows: 0,
        features: Vec::new(),
        labels: Vec::new(),
        input_shape: Vec::new(),
        target: String::new(),
        size_bytes: 0,
        create_time: DateTime::<Utc>::UNIX_EPOCH,
        driver: String::new(),
        dsn: String::new(),
        source_query: String::new(),
        refresh_time: None,
        team_id: None,
        columns: json!([]),
        number_target: false,
        skipped: 0,
        made_from: String::new(),
        connection_id: String::new(),
        version_of: String::new(),
        forecast_id: String::new(),
        sample: json!({}),
        fixes: json!([]),
    }
}

/// Writes a dataset's file whole, in place of the one before.
async fn write(path: PathBuf, file: Vec<u8>) -> Result<(), Error> {
    files::aside(move || {
        if let Some(dir) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o750)
                .create(dir)?;
        }
        write_file_atomic(&path, &file)
    })
    .await
    .map_err(|e: std::io::Error| internal("write dataset", e))
}

fn size(file: &[u8]) -> i64 {
    i64::try_from(file.len()).unwrap_or(i64::MAX)
}

/// Keeps `d` under a new id, its CSV first. Go's `CreateDataset` for rows
/// that aren't read from anywhere else.
pub async fn insert(
    db: &AsyncPgDb,
    data: &str,
    d: &mut Dataset,
    csv: Option<Vec<u8>>,
) -> Result<(), Error> {
    d.id = new_id();
    put(db, data, d, csv).await
}

/// Keeps `d`, a new dataset, under the id it has, its file first. One read
/// from somewhere, or built from a history, says when its rows were read.
pub async fn put(
    db: &AsyncPgDb,
    data: &str,
    d: &mut Dataset,
    file: Option<Vec<u8>>,
) -> Result<(), Error> {
    d.create_time = now();
    if d.team_id.as_deref().is_none_or(str::is_empty) {
        d.team_id = Some(DEFAULT_TEAM.to_owned());
    }
    if !d.driver.is_empty() || !d.forecast_id.is_empty() {
        d.refresh_time.get_or_insert(d.create_time);
    }
    if let Some(file) = file {
        d.size_bytes = size(&file);
        write(file_path(data, d), file).await?;
    }
    if let Err(e) = d.insert_async(db).await {
        let _ = std::fs::remove_file(file_path(data, d));
        return Err(internal("insert dataset", e));
    }
    Ok(())
}

/// Puts fresh rows in a dataset. Go's `RefreshDataset`.
pub async fn refresh(
    db: &AsyncPgDb,
    data: &str,
    d: &mut Dataset,
    csv: Vec<u8>,
) -> Result<(), Error> {
    d.size_bytes = size(&csv);
    write(table_path(data, &d.id), csv).await?;
    d.refresh_time = Some(now());
    Dataset::query()
        .filter(Dataset::ID.eq(d.id.clone()))
        .update_async(
            db,
            vec![
                Dataset::TARGET.set(d.target.clone()),
                Dataset::ROWS.set(d.rows),
                Dataset::FEATURES.set(d.features.clone()),
                Dataset::LABELS.set(d.labels.clone()),
                Dataset::INPUT_SHAPE.set(d.input_shape.clone()),
                Dataset::SIZE_BYTES.set(d.size_bytes),
                Dataset::REFRESH_TIME.set(d.refresh_time),
                Dataset::COLUMNS.set(d.columns.clone()),
                Dataset::NUMBER_TARGET.set(d.number_target),
                Dataset::SKIPPED.set(d.skipped),
                Dataset::SAMPLE.set(d.sample.clone()),
                Dataset::FIXES.set(d.fixes.clone()),
            ],
        )
        .await
        .map_err(|e| internal("refresh dataset", e))?;
    Ok(())
}

/// Keeps a name within what the name column takes. Go's `trimName`.
pub fn trim_name(s: String) -> String {
    if s.chars().count() <= 100 {
        return s;
    }
    s.chars().take(99).chain(['…']).collect()
}

/// Keeps the rows `d` holds now as a dataset of their own, for a training
/// run to learn from: `d` can then be read again without changing what the
/// run learned from. Go's `NewDatasetVersion`.
pub async fn new_version(db: &AsyncPgDb, data: &str, d: &Dataset) -> Result<Dataset, Error> {
    let read = d.refresh_time.unwrap_or(d.create_time);
    let mut v = Dataset {
        id: new_id(),
        create_time: now(),
        version_of: d.id.clone(),
        name: trim_name(format!("{}, {}", d.name, read.format("%-d %b %Y %H:%M"))),
        // A version keeps no connection: it is never read again.
        driver: String::new(),
        dsn: String::new(),
        connection_id: String::new(),
        source_query: String::new(),
        made_from: String::new(),
        ..d.clone()
    };
    let (from, to) = (table_path(data, &d.id), table_path(data, &v.id));
    files::aside(move || link_or_copy(&from, &to))
        .await
        .map_err(|e| internal("dataset version", e))?;
    if let Err(e) = v.insert_async(db).await {
        let _ = std::fs::remove_file(table_path(data, &v.id));
        return Err(internal("insert dataset version", e));
    }
    Ok(v)
}

/// Deletes the versions of a dataset that no training run learns from any
/// more. Go's `PruneDatasetVersions`.
pub async fn prune_versions(db: &AsyncPgDb, data: &str, id: &str) -> Result<usize, Error> {
    let mut gone = 0;
    for v in store::versions(db, id).await? {
        if let Delete::Done(_) = store::delete(db, data, &v.id).await? {
            gone += 1;
        }
    }
    Ok(gone)
}

/// The dataset that holds the examples of a model from a history, if it
/// has one. Go's `HistoryDataset`.
pub async fn of_history(db: &AsyncPgDb, forecast_id: &str) -> Result<Option<Dataset>, Error> {
    Dataset::query()
        .filter(Dataset::FORECAST_ID.eq(forecast_id.to_owned()))
        .filter(Dataset::VERSION_OF.eq(String::new()))
        .order_by(Dataset::CREATE_TIME.desc())
        .order_by(Dataset::ID.desc())
        .first_async(db)
        .await
        .map_err(|e| internal("history dataset", e))
}

/// Makes a dataset a version of another; one deleted meanwhile is left.
/// Go's `SetDatasetVersionOf`.
pub async fn set_version_of(db: &AsyncPgDb, id: &str, of: &str) -> Result<(), Error> {
    Dataset::query()
        .filter(Dataset::ID.eq(id.to_owned()))
        .update_async(db, vec![Dataset::VERSION_OF.set(of.to_owned())])
        .await
        .map_err(|e| internal("set dataset version", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_names_are_cut_as_go_cuts_them() {
        assert_eq!(trim_name("é".repeat(100)), "é".repeat(100));
        assert_eq!(trim_name("é".repeat(101)), "é".repeat(99) + "…");
    }
}
