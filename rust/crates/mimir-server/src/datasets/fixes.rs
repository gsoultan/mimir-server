// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `FixDataset` and the rows a finding picks.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_runtime::Map;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;

use super::archives::is_archive;
use super::archs;
use super::cleanup::{self, Fix, Match, Picker};
use super::gotime;
use super::keep::{self, Rows};
use super::schema::Column;
use super::service::{caller, page, Datasets, MOST_CELLS};
use super::store;
use super::table::{self, Described};
use super::texts;
use crate::again::Turn;
use crate::auth::{failed_precondition, internal};
use crate::csv;
use crate::files;
use crate::models::weights::Spare;

/// How many fixes one dataset keeps.
const MAX_FIXES: usize = 50;

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(Code::INVALID, msg)
}

/// The first byte in upper case. A first byte that isn't ASCII comes out, a
/// broken character.
pub fn capital(s: &str) -> String {
    let b = s.as_bytes();
    match b.first() {
        None => String::new(),
        Some(c) if c.is_ascii() => {
            let mut out = String::with_capacity(s.len());
            out.push(char::from(c.to_ascii_uppercase()));
            out.push_str(s.get(1..).unwrap_or_default());
            out
        }
        Some(_) => format!(
            "\u{fffd}{}",
            String::from_utf8_lossy(b.get(1..).unwrap_or_default())
        ),
    }
}

/// A cleanup error as a sentence for people.
pub fn bad_fix(e: &str) -> Error {
    let why = e
        .strip_prefix(cleanup::ERR_BAD)
        .and_then(|r| r.strip_prefix(": "))
        .unwrap_or(e);
    invalid(format!("{}.", capital(why)))
}

/// The fixes asked for, kinds and values trimmed, empty values left out.
fn fixes_of(fixes: &[pb::DatasetFix]) -> Vec<Fix> {
    fixes
        .iter()
        .map(|f| Fix {
            kind: f.kind.trim().to_owned(),
            column: f.column.clone(),
            values: f
                .values
                .iter()
                .map(|v| v.trim())
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .collect(),
            changed: 0,
        })
        .collect()
}

/// A dataset's columns, from its JSON.
pub fn columns(v: &Value) -> Vec<Column> {
    v.as_array()
        .map(|a| a.iter().map(Column::from_json).collect())
        .unwrap_or_default()
}

/// Each known column's kind by its name.
pub fn hints(cols: &[Column]) -> HashMap<String, String> {
    cols.iter()
        .map(|c| (c.name.clone(), c.kind.clone()))
        .collect()
}

/// What a file being written starts with.
const TEMP_PREFIX: &str = ".upload-";

/// B written to a new file beside path, synced, then put in its place, so a
/// reader sees all of it or the old file.
pub fn write_file_atomic(path: &Path, b: &[u8]) -> std::io::Result<()> {
    let new = write_beside(path, b)?;
    std::fs::rename(new.path(), path)
}

/// B written to a new file beside path and synced, to be put in its place.
pub fn write_beside(path: &Path, b: &[u8]) -> std::io::Result<Spare> {
    let (new, mut f) = new_beside(path)?;
    f.write_all(b)?;
    f.sync_all()?;
    Ok(new)
}

/// A new file beside path, to be written and put in its place.
pub fn new_beside(path: &Path) -> std::io::Result<(Spare, File)> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut tries = 0;
    let (tmp, f) = loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let tmp = dir.join(format!("{TEMP_PREFIX}{}{nanos}{n}", std::process::id()));
        match mimir_os::files::new_private(&tmp) {
            Ok(f) => break (tmp, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 10000 => {
                tries += 1;
            }
            Err(e) => return Err(e),
        }
    };
    // Removed again unless it is moved.
    Ok((Spare::at(tmp), f))
}

impl Datasets {
    pub(super) fn dataset_dir(&self) -> PathBuf {
        PathBuf::from(&self.data).join("datasets")
    }

    /// Its CSV.
    pub(super) fn table_path(&self, id: &str) -> PathBuf {
        self.dataset_dir().join(format!("{id}.csv"))
    }

    /// Where `d`'s examples are kept, a table's CSV or a ZIP.
    pub(super) fn file_path(&self, d: &tables::Dataset) -> PathBuf {
        keep::file_path(&self.data, d)
    }

    /// A table's rows as they came, before any fixes. A row that lists none may
    /// have a file of them all the same, left by a first fix that was broken
    /// off: the dataset's own file may then have fixes its row knows nothing
    /// of. They are as long as the row says. Of another length they are from
    /// before rows that came since, on an older server, which left that file
    /// where it was.
    pub(crate) async fn read_raw(&self, d: &tables::Dataset) -> std::io::Result<Vec<u8>> {
        let fixed = !cleanup::fixes_of(&d.fixes).is_empty();
        match files::read(keep::raw_path(&self.data, &d.id)).await {
            Ok(raw) if fixed || i64::try_from(raw.len()) == Ok(d.size_bytes) => Ok(raw),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => files::read(self.file_path(d)).await,
        }
    }

    /// What newer examples of `d` are compared with: its ZIP, or its rows as
    /// they came.
    pub(crate) async fn examples_of(&self, d: &tables::Dataset) -> std::io::Result<Map> {
        match is_archive(d.kind) {
            true => files::examples(self.file_path(d)).await,
            false => self.read_raw(d).await.map(Map::keep),
        }
    }

    /// Keeps `raw` as the rows a dataset had before `fixes`, just before those
    /// it has with them are kept ([`keep::refresh`]). Without fixes they are
    /// the same.
    pub async fn keep_raw(&self, id: &str, fixes: &[Fix], raw: Vec<u8>) -> Result<()> {
        if fixes.is_empty() {
            return Ok(());
        }
        let turn = keep::turn(id).await?;
        let path = keep::raw_path(&self.data, id);
        files::aside(move || {
            let _turn = turn;
            write_file_atomic(&path, &raw)
        })
        .await
        .map_err(|e| internal("keep rows before fixes", e))
    }

    /// `rows` stored as `d`'s examples, and `d`'s description, fixes and size
    /// kept with them. `turn` is this dataset's ([`keep::turn`]).
    pub(crate) async fn renew(
        &self,
        db: &AsyncPgDb,
        d: &mut tables::Dataset,
        rows: Rows,
        turn: Turn,
    ) -> Result<()> {
        d.size_bytes = i64::try_from(rows.file.len()).unwrap_or(i64::MAX);
        let set = vec![
            tables::Dataset::ROWS.set(d.rows),
            tables::Dataset::FEATURES.set(d.features.clone()),
            tables::Dataset::LABELS.set(d.labels.clone()),
            tables::Dataset::INPUT_SHAPE.set(d.input_shape.clone()),
            tables::Dataset::SIZE_BYTES.set(d.size_bytes),
            tables::Dataset::COLUMNS.set(d.columns.clone()),
            tables::Dataset::NUMBER_TARGET.set(d.number_target),
            tables::Dataset::SKIPPED.set(d.skipped),
            tables::Dataset::FIXES.set(d.fixes.clone()),
        ];
        if !keep::replace(db, &self.data, d, rows, set, turn).await? {
            return Err(internal("renew dataset", "store: model not found"));
        }
        Ok(())
    }

    /// A table's fixes, or a text's, set and made on its rows as they came, so
    /// a fix left out of the list is taken back.
    pub(super) async fn fix_dataset(
        &self,
        ctx: Ctx,
        req: pb::FixDatasetRequest,
    ) -> Result<pb::FixDatasetResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        // Its rows stay as they are read here until they are put right.
        let turn = keep::turn(&req.id).await?;
        let d = self.owned(&db, p, &req.id).await?;
        if !matches!(d.kind, archs::TABLE | archs::TEXT) {
            return Err(invalid(
                "Only the rows of a table or the writing of a text can be fixed here.",
            ));
        }
        if !d.version_of.is_empty() {
            return Err(Error::new(
                failed_precondition(),
                "These are the rows a training run learned from, kept as they were. Fix the dataset they are a version of instead.",
            ));
        }
        if !d.forecast_id.is_empty() {
            return Err(Error::new(
                failed_precondition(),
                "mimir builds these rows from a history each time it learns, so fix the history's own files instead.",
            ));
        }
        let fixes = fixes_of(&req.fixes);
        if fixes.len() > MAX_FIXES {
            return Err(invalid(format!(
                "A dataset keeps at most {MAX_FIXES} fixes."
            )));
        }
        // A missing file is Go's internal error here, not "missing".
        let raw = self
            .read_raw(&d)
            .await
            .map_err(|e| internal("read dataset", e))?;
        let known = columns(&d.columns);
        let (target, text) = (d.target.clone(), d.kind == archs::TEXT);
        let (rows, done, described) = files::work(raw.len(), move || {
            if text {
                let (file, done, t) = texts::fixed(&raw, &fixes)?;
                return Ok((Rows::fixed(file, raw, &done), done, t));
            }
            let (header, _, _) = page(&raw, 0, 0);
            cleanup::check(&fixes, &header, &target).map_err(|e| bad_fix(&e))?;
            let (file, done) = cleanup::apply(&raw, &fixes).map_err(|e| bad_fix(&e))?;
            let t = table::read_table(&file, &target, &hints(&known), &known).map_err(invalid)?;
            Ok::<_, Error>((Rows::fixed(file, raw, &done), done, t.describe()))
        })
        .await?;
        let mut nd = d.clone();
        describe(&mut nd, &described);
        nd.fixes = cleanup::fixes_json(&done);
        self.renew(&db, &mut nd, rows, turn).await?;
        let what = if done.is_empty() {
            "every fix taken back".to_owned()
        } else {
            done.iter()
                .map(|f| format!("{} {}", f.kind, f.column).trim().to_owned())
                .collect::<Vec<_>>()
                .join(", ")
        };
        self.record
            .audit(
                p,
                "dataset.fix",
                &d.name,
                &format!("{what}; {} rows", nd.rows),
            )
            .await;
        let customs = store::customs(&db).await?;
        Ok(pb::FixDatasetResponse {
            dataset: Some(self.proto(nd, &customs)),
        })
    }
}

/// Go's `Table.Describe` on a stored dataset.
pub fn describe(d: &mut tables::Dataset, t: &Described) {
    d.rows = t.rows;
    d.features.clone_from(&t.features);
    d.labels.clone_from(&t.labels);
    d.target.clone_from(&t.target);
    d.input_shape.clone_from(&t.input_shape);
    d.columns = Value::Array(t.columns.iter().map(Column::to_json).collect());
    d.number_target = t.number_target;
    d.skipped = t.skipped;
}

/// The records of table b, its header first, each cell trimmed. A broken line
/// is skipped, as [`page`] skips it.
fn records(b: &[u8]) -> impl Iterator<Item = Vec<String>> + '_ {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    r.lazy_quotes = true;
    std::iter::from_fn(move || loop {
        let mut cells = Vec::new();
        let step = r.read_each(|i, v| {
            if i < MOST_CELLS {
                cells.push(v.trim().to_owned());
            }
        });
        match step {
            csv::Step::Record => return Some(cells),
            csv::Step::Broken(_) => {}
            csv::Step::End => return None,
        }
    })
}

/// The header of table b, the page of its rows from offset that m picks, and
/// how many it picks in all. Of the rows it holds that page alone.
pub fn matched_rows(
    b: &[u8],
    m: &pb::RowMatch,
    offset: usize,
    limit: usize,
) -> Result<(Vec<String>, Vec<Vec<String>>, usize)> {
    let header = records(b).next().unwrap_or_default();
    let m = Match {
        kind: m.finding.clone(),
        column: m.column.clone(),
        values: m.values.clone(),
    };
    let mut picker = Picker::new(&header, &m, &gotime::local_today()).map_err(|e| bad_fix(&e))?;
    if picker.looks_first() {
        records(b).skip(1).for_each(|row| picker.see(&row));
    }
    let (mut page, mut total) = (Vec::new(), 0);
    for row in records(b).skip(1) {
        if !picker.picks(&row) {
            continue;
        }
        if total >= offset && page.len() < limit {
            page.push(row);
        }
        total += 1;
    }
    Ok((header, page, total))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::super::reads::{refresh_error, ReadFailed};
    use super::*;

    #[test]
    fn capitals() {
        assert_eq!(capital(""), "");
        assert_eq!(
            capital("there's no \"x\" column"),
            "There's no \"x\" column"
        );
        assert_eq!(
            capital("état is left out"),
            "\u{fffd}\u{fffd}tat is left out"
        );
    }

    #[test]
    fn picks_a_page_of_matched_rows() {
        let b = b"a,b\n1,x\n1,x\n2,y\n1,x\n2,y\n";
        let m = pb::RowMatch {
            finding: "duplicates".into(),
            ..pb::RowMatch::default()
        };
        let (h, rows, total) = matched_rows(b, &m, 1, 5).unwrap();
        assert_eq!(h, ["a", "b"]);
        assert_eq!(total, 3);
        assert_eq!(rows, [vec!["1", "x"], vec!["2", "y"]]);
        let (_, rows, total) = matched_rows(b, &m, 9, 5).unwrap();
        assert_eq!((rows.len(), total), (0, 3));
        let m = pb::RowMatch {
            finding: "nope".into(),
            ..pb::RowMatch::default()
        };
        let e = matched_rows(b, &m, 0, 5).unwrap_err();
        assert_eq!(e.message, "Mimir can't pick the rows for \"nope\".");
    }

    /// A line of nothing but commas is matched like any other, but no more of it
    /// is kept than a table may have.
    #[test]
    fn a_matched_row_keeps_only_so_many_cells() {
        let b = format!("a,b\n1,\n{}\n1,x\n", ",".repeat(100_000));
        let m = pb::RowMatch {
            finding: "empty".into(),
            column: "b".into(),
            ..pb::RowMatch::default()
        };
        let (_, rows, total) = matched_rows(b.as_bytes(), &m, 0, 5).unwrap();
        let widths: Vec<usize> = rows.iter().map(Vec::len).collect();
        assert_eq!((total, widths), (2, vec![2, MOST_CELLS]));
    }

    /// Whoever picks such a fix is told so, and whoever has the rows read
    /// again once there are more of them.
    #[test]
    fn a_table_filled_in_too_far_is_refused_in_plain_words() {
        let fill = Fix {
            kind: "fill".into(),
            column: "a".into(),
            ..Fix::default()
        };
        let long = "x".repeat(1 << 20);
        let b = format!("a,b\n{long},1\n{}", ",2\n".repeat(150));
        let why = cleanup::apply(b.as_bytes(), &[fill]).unwrap_err();
        assert_eq!(
            bad_fix(&why).message,
            "Filling in the empty cells would make the table too large. Leave out a column instead, or fill in fewer."
        );
        assert_eq!(
            refresh_error(ReadFailed::Table(why)).message,
            "The query didn't give usable rows: training: bad table: filling in the empty cells would make the table too large. Leave out a column instead, or fill in fewer"
        );
    }

    #[test]
    fn writes_a_file_whole() {
        let dir = std::env::temp_dir().join(format!("mimir-rs-fixes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("x.csv");
        write_file_atomic(&p, b"a\n1\n").unwrap();
        write_file_atomic(&p, b"a\n2\n").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"a\n2\n");
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(left.len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
