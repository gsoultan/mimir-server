// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Dataset rows with their files as they are written: a new dataset, one read
//! again, and the versions runs learn from.
//!
//! A file and its row are changed together, by one at a time for each dataset
//! ([`turn`]), and to the end even when the caller leaves
//! ([`files::to_its_end`]).

use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use chrono::{DateTime, Duration, DurationRound, Utc};
use kakarot::{Code, Error};
use mimir_runtime::{open_weights, Map};
use mimir_store as tables;
use mimir_training::archive::NewZip;
use mimir_training::memory_of;
use serde_json::json;
use stormbreaker::aio::{AsyncCrud, AsyncDatabase, AsyncTransaction};
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;
use stormbreaker::Assign;
use tables::Dataset;

use super::archives::is_archive;
use super::cleanup::{fixes_of, Fix};
use super::fixes::{new_beside, write_beside, write_file_atomic};
use super::store::{self, Delete};
use crate::accounts::store::new_id;
use crate::again::{Turn, Turns};
use crate::auth::internal;
use crate::files;
use crate::models::weights::{link_or_copy, Spare};
use crate::webhooks::store::DEFAULT_TEAM;

/// The datasets whose rows are being changed.
static CHANGING: LazyLock<Turns> = LazyLock::new(Turns::default);

/// How long a change waits for another of the same dataset. The largest table
/// takes seconds to be put right and written.
const PATIENCE: std::time::Duration = std::time::Duration::from_secs(60);

/// How much of a new ZIP is put together before it is written.
const PIECE: usize = 1 << 20;

/// This dataset to itself, for a change to its rows: its file, the rows from
/// before its fixes and what its row says are then always of the same change.
pub async fn turn(id: &str) -> Result<Turn, Error> {
    CHANGING.take(id, PATIENCE).await.ok_or_else(|| {
        Error::new(
            Code::UNAVAILABLE,
            "These rows are still being changed. Try again in a minute.",
        )
    })
}

/// A dataset's examples as they are to be kept.
#[derive(Debug)]
pub struct Rows {
    /// With its fixes made.
    pub file: Map,
    /// The file on the disk that holds just those, to be moved into place in
    /// place of writing another: one that was sent ahead, or was made here.
    pub there: Option<Spare>,
    /// As they came. None without fixes, or when they are kept already
    /// ([`super::service::Datasets::keep_raw`]).
    pub raw: Option<Map>,
}

impl Rows {
    /// The rows that `fixes` made of `raw`, which are kept beside them only
    /// where there are any.
    pub fn fixed(file: Vec<u8>, raw: Vec<u8>, fixes: &[Fix]) -> Rows {
        Rows {
            raw: (!fixes.is_empty()).then(|| Map::keep(raw)),
            ..Rows::from(file)
        }
    }

    /// A ZIP made of others, written beside the datasets in the data folder
    /// `data`, as it may be too large to have in memory.
    pub fn of_zip(data: &str, zip: &NewZip) -> io::Result<Rows> {
        let dir = Path::new(data).join("datasets");
        mimir_os::files::group_folder(&dir)?;
        let (there, file) = new_beside(&dir.join("new"))?;
        let mut to = BufWriter::with_capacity(PIECE, file);
        zip.write_to(&mut to)?;
        to.flush()?;
        drop(to);
        let file = open_weights(there.path()).map_err(io::Error::other)?;
        Ok(Rows {
            there: Some(there),
            ..Rows::from(file)
        })
    }

    /// What they take in memory: a file that is only mapped takes none.
    fn bytes(&self) -> usize {
        let len = self.file.len();
        let file = match self.there {
            Some(_) => memory_of(u64::try_from(len).unwrap_or(u64::MAX)),
            None => len,
        };
        file + self.raw.as_ref().map_or(0, Map::len)
    }
}

impl From<Map> for Rows {
    fn from(file: Map) -> Rows {
        Rows {
            file,
            there: None,
            raw: None,
        }
    }
}

impl From<Vec<u8>> for Rows {
    fn from(file: Vec<u8>) -> Rows {
        Rows::from(Map::keep(file))
    }
}

/// Go's store `now`: the time to the millisecond, in UTC.
pub fn now() -> DateTime<Utc> {
    let t = Utc::now();
    t.duration_trunc(Duration::milliseconds(1)).unwrap_or(t)
}

/// Where a table's CSV is kept.
pub fn table_path(data: &str, id: &str) -> PathBuf {
    Path::new(data).join("datasets").join(format!("{id}.csv"))
}

/// Where a table's rows are kept as they came, while it has fixes.
pub fn raw_path(data: &str, id: &str) -> PathBuf {
    let dir = Path::new(data).join("datasets");
    dir.join(format!("{id}.before-fixes.csv"))
}

/// Where a dataset's examples are kept: a table's CSV, or the ZIP of photos or
/// sounds.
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

fn size(file: &Map) -> i64 {
    i64::try_from(file.len()).unwrap_or(i64::MAX)
}

fn folder_of(file: &Path) -> io::Result<()> {
    file.parent().map_or(Ok(()), mimir_os::files::group_folder)
}

/// Keeps `d` under a new id, its CSV first.
pub async fn insert(
    db: &AsyncPgDb,
    data: &str,
    d: &mut Dataset,
    csv: Option<Vec<u8>>,
) -> Result<(), Error> {
    d.id = new_id();
    put(db, data, d, csv.map(Rows::from)).await
}

/// Keeps `d`, a new dataset, under the id it has, its files first: a dataset
/// that couldn't be kept leaves none. One read from somewhere, or built from a
/// history, says when its rows were read.
pub async fn put(
    db: &AsyncPgDb,
    data: &str,
    d: &mut Dataset,
    rows: Option<Rows>,
) -> Result<(), Error> {
    d.create_time = now();
    if d.team_id.as_deref().is_none_or(str::is_empty) {
        d.team_id = Some(DEFAULT_TEAM.to_owned());
    }
    if !d.driver.is_empty() || !d.forecast_id.is_empty() {
        d.refresh_time.get_or_insert(d.create_time);
    }
    let bytes = rows.as_ref().map_or(0, Rows::bytes);
    if let Some(rows) = &rows {
        d.size_bytes = size(&rows.file);
    }
    let (db, mut new) = (db.clone(), d.clone());
    let paths = [raw_path(data, &d.id), file_path(data, d)];
    let keep = async move {
        let kept = async {
            if let Some(rows) = rows {
                write_new(paths.clone(), rows).await?;
            }
            let row = new.insert_async(&db).await;
            row.map_err(|e| internal("insert dataset", e))
        };
        if let Err(e) = kept.await {
            let _ = files::remove(paths).await;
            return Err(e);
        }
        Ok(new)
    };
    *d = files::to_its_end(bytes, keep).await?;
    Ok(())
}

/// Writes the files of a new dataset: the rows as they came, where it has
/// fixes, and those it teaches.
async fn write_new([raw, file]: [PathBuf; 2], rows: Rows) -> Result<(), Error> {
    let written = files::aside(move || {
        folder_of(&file)?;
        if let Some(b) = &rows.raw {
            write_file_atomic(&raw, b.bytes())?;
        }
        match &rows.there {
            Some(there) => {
                mimir_os::files::sync(there.path())?;
                std::fs::rename(there.path(), &file)
            }
            None => write_file_atomic(&file, rows.file.bytes()),
        }
    });
    written.await.map_err(|e| internal("write dataset", e))
}

/// Puts fresh rows in a dataset. One deleted meanwhile is let go.
pub async fn refresh(
    db: &AsyncPgDb,
    data: &str,
    d: &mut Dataset,
    rows: impl Into<Rows>,
) -> Result<(), Error> {
    let (rows, turn) = (rows.into(), turn(&d.id).await?);
    d.size_bytes = size(&rows.file);
    d.refresh_time = Some(now());
    let set = vec![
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
    ];
    replace(db, data, d, rows, set, turn).await?;
    Ok(())
}

/// Puts `rows` in the place of those dataset `d` has, and has its row say so
/// as `set` does. When either can't be done, neither is. False when `d` was
/// deleted meanwhile. `turn` is [this dataset's](turn).
///
/// The rows from before the fixes are the only ones of their kind, so
/// whatever breaks this off, their file never holds any with fixes made: it
/// is in its place before the fixed rows are in theirs, and goes only once
/// the row says that there are no fixes.
pub async fn replace(
    db: &AsyncPgDb,
    data: &str,
    d: &Dataset,
    rows: Rows,
    set: Vec<Assign<Dataset>>,
    turn: Turn,
) -> Result<bool, Error> {
    let (db, id) = (db.clone(), d.id.clone());
    let (raw, file) = (raw_path(data, &d.id), file_path(data, d));
    let fixed = !fixes_of(&d.fixes).is_empty();
    files::to_its_end(rows.bytes(), async move {
        let _turn = turn;
        let to = raw.clone();
        let fresh = files::aside(move || Fresh::write(rows, fixed, to, file)).await;
        let fresh = fresh.map_err(|e| internal("write dataset", e))?;
        let failed = |e| internal("update dataset", e);
        let tx = match db.begin().await {
            Ok(tx) => tx,
            Err(e) => {
                fresh.let_go().await;
                return Err(failed(e));
            }
        };
        let row = Dataset::query().filter(Dataset::ID.eq(id));
        // The files take their places while nobody sees the new row yet.
        let placed = match row.update_async(&tx, set).await {
            Ok(n) if n > 0 => fresh.place().await.map(|()| true),
            none => {
                fresh.let_go().await;
                none.map(|_| false).map_err(failed)
            }
        };
        if !matches!(placed, Ok(true)) {
            let _ = tx.rollback().await;
            return placed;
        }
        tx.commit().await.map_err(failed)?;
        if !fixed {
            // These are the rows the dataset has now, so nothing is wrong
            // with a file that won't go.
            let _ = files::remove([raw]).await;
        }
        Ok(true)
    })
    .await
}

/// New rows of a dataset, written beside the files whose place they take.
struct Fresh(Vec<(Spare, PathBuf)>);

impl Fresh {
    fn write(rows: Rows, fixed: bool, raw: PathBuf, file: PathBuf) -> io::Result<Fresh> {
        folder_of(&file)?;
        let before = match (&rows.raw, raw.try_exists()?) {
            (Some(b), _) if fixed => Some(b.bytes()),
            // Someone took the fixes back since the rows as they came were
            // kept, and these alone would be left.
            (None, false) if fixed => {
                return Err(io::Error::other("the rows from before its fixes are gone"))
            }
            // A change that was broken off left it. Without fixes these are
            // the rows as they came, and it says so until it goes.
            (_, true) if !fixed => Some(rows.file.bytes()),
            _ => None,
        };
        let mut all = Vec::with_capacity(2);
        if let Some(b) = before {
            all.push((write_beside(&raw, b)?, raw));
        }
        let new = match rows.there {
            Some(there) => {
                mimir_os::files::sync(there.path())?;
                there
            }
            None => write_beside(&file, rows.file.bytes())?,
        };
        all.push((new, file));
        Ok(Fresh(all))
    }

    /// Moves them to their places, the rows from before the fixes first.
    async fn place(self) -> Result<(), Error> {
        let placed = files::aside(move || {
            let mut all = self.0.iter();
            all.try_for_each(|(new, to)| std::fs::rename(new.path(), to))
        });
        placed.await.map_err(|e| internal("write dataset", e))
    }

    /// Deletes them again, on another thread as they may be large.
    async fn let_go(self) {
        files::aside(move || drop(self)).await;
    }
}

/// Keeps a name within what the name column takes.
pub fn trim_name(s: String) -> String {
    if s.chars().count() <= 100 {
        return s;
    }
    s.chars().take(99).chain(['…']).collect()
}

/// Keeps the rows `d` holds now as a dataset of their own, for a training run
/// to learn from: `d` can then be read again without changing what the run
/// learned from.
pub async fn new_version(db: &AsyncPgDb, data: &str, d: &Dataset) -> Result<Dataset, Error> {
    let turn = turn(&d.id).await?;
    let (db, data, id) = (db.clone(), data.to_owned(), d.id.clone());
    files::to_its_end(0, async move {
        let _turn = turn;
        // As it is now that nobody changes it, so that the version's row says
        // what its file holds.
        let Some(d) = store::get(&db, &id).await? else {
            return Err(internal("dataset version", "the dataset is gone"));
        };
        let mut v = version_of(d);
        let (from, to) = (table_path(&data, &id), table_path(&data, &v.id));
        let kept = to.clone();
        files::aside(move || link_or_copy(&from, &to))
            .await
            .map_err(|e| internal("dataset version", e))?;
        if let Err(e) = v.insert_async(&db).await {
            let _ = files::remove([kept]).await;
            return Err(internal("insert dataset version", e));
        }
        Ok(v)
    })
    .await
}

/// A version of `d` with the rows it has now. It keeps no connection: it is
/// never read again.
fn version_of(d: Dataset) -> Dataset {
    let read = d.refresh_time.unwrap_or(d.create_time);
    Dataset {
        id: new_id(),
        create_time: now(),
        version_of: d.id,
        name: trim_name(format!("{}, {}", d.name, read.format("%-d %b %Y %H:%M"))),
        driver: String::new(),
        dsn: String::new(),
        connection_id: String::new(),
        source_query: String::new(),
        made_from: String::new(),
        ..d
    }
}

/// Deletes the versions of a dataset that no training run learns from any
/// more.
pub async fn prune_versions(db: &AsyncPgDb, data: &str, id: &str) -> Result<usize, Error> {
    let (db, data, id) = (db.clone(), data.to_owned(), id.to_owned());
    files::to_its_end(0, async move {
        let mut gone = 0;
        for v in store::versions(&db, &id).await? {
            if let Delete::Done(_) = store::delete(&db, &data, &v.id).await? {
                gone += 1;
            }
        }
        Ok(gone)
    })
    .await
}

/// The dataset that holds the examples of a model from a history, if it has
/// one.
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
    fn long_names_are_cut() {
        assert_eq!(trim_name("é".repeat(100)), "é".repeat(100));
        assert_eq!(trim_name("é".repeat(101)), "é".repeat(99) + "…");
    }
}
