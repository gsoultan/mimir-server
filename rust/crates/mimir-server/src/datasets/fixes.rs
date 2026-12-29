// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `FixDataset` and the rows a finding picks, as internal/api's
//! datafixes.go answers them, with the files internal/store keeps for a
//! table's fixes.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use kakarot::{Code, Ctx, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use serde_json::Value;
use stormbreaker::driver::postgres::AsyncPgDb;
use stormbreaker::prelude::*;

use super::archives::is_archive;
use super::archs;
use super::cleanup::{self, Fix, Match};
use super::gotime;
use super::schema::Column;
use super::service::{caller, page, Datasets};
use super::store;
use super::table::{self, Described};
use crate::auth::{failed_precondition, internal};
use crate::csv;
use crate::files;

/// Go's `maxFixes`: how many fixes one dataset keeps.
const MAX_FIXES: usize = 50;

fn invalid(msg: impl Into<String>) -> Error {
    Error::new(Code::INVALID, msg)
}

/// Go's `capital`: the first byte in upper case. A first byte that isn't
/// ASCII comes out as Go's `strings.ToUpper` leaves it, a broken
/// character.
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

/// A cleanup error as a sentence for people: Go's
/// `invalid("%s.", capital(strings.TrimPrefix(err, ErrBad+": ")))`.
fn bad_fix(e: &str) -> Error {
    let why = e
        .strip_prefix(cleanup::ERR_BAD)
        .and_then(|r| r.strip_prefix(": "))
        .unwrap_or(e);
    invalid(format!("{}.", capital(why)))
}

/// Go's `fixesOf`: the fixes asked for, kinds and values trimmed, empty
/// values left out.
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

/// Go's `Source.Hints`: each known column's kind by its name.
pub fn hints(cols: &[Column]) -> HashMap<String, String> {
    cols.iter()
        .map(|c| (c.name.clone(), c.kind.clone()))
        .collect()
}

/// Go's `tempPrefix`: what a file being written starts with.
const TEMP_PREFIX: &str = ".upload-";

/// Go's `writeFileAtomic`: b written to a new file beside path, synced,
/// then put in its place, so a reader sees all of it or the old file.
pub fn write_file_atomic(path: &Path, b: &[u8]) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let mut tries = 0;
    let (tmp, mut f) = loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let tmp = dir.join(format!("{TEMP_PREFIX}{}{nanos}{n}", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
        {
            Ok(f) => break (tmp, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 10000 => {
                tries += 1;
            }
            Err(e) => return Err(e),
        }
    };
    let done = f.write_all(b).and_then(|()| f.sync_all()).and_then(|()| {
        drop(f);
        std::fs::rename(&tmp, path)
    });
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

impl Datasets {
    /// Go's `DatasetDir`.
    pub(super) fn dataset_dir(&self) -> PathBuf {
        PathBuf::from(&self.data).join("datasets")
    }

    /// Go's `rawPath`: a table's rows as they came, before its fixes.
    fn raw_path(&self, id: &str) -> PathBuf {
        self.dataset_dir().join(format!("{id}.before-fixes.csv"))
    }

    /// Go's `datasetFile` for a table: its CSV.
    pub(super) fn table_path(&self, id: &str) -> PathBuf {
        self.dataset_dir().join(format!("{id}.csv"))
    }

    /// Go's `datasetFile`: where `d`'s examples are kept, a table's CSV or
    /// a ZIP.
    pub(super) fn file_path(&self, d: &tables::Dataset) -> PathBuf {
        if is_archive(d.kind) {
            self.dataset_dir().join(format!("{}.zip", d.id))
        } else {
            self.table_path(&d.id)
        }
    }

    /// Go's `ReadRawDataset`: a table's rows before its fixes, when it has
    /// fixes and they are kept, else its file.
    pub(crate) async fn read_raw(&self, d: &tables::Dataset) -> std::io::Result<Vec<u8>> {
        if !cleanup::fixes_of(&d.fixes).is_empty() {
            match files::read(self.raw_path(&d.id)).await {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                other => return other,
            }
        }
        files::read(self.table_path(&d.id)).await
    }

    /// Go's `KeepRawDataset`: raw kept as the rows before d's fixes, or
    /// let go when d has none.
    pub async fn keep_raw(&self, id: &str, fixes: &[Fix], raw: Vec<u8>) -> std::io::Result<()> {
        let (dir, path, none) = (self.dataset_dir(), self.raw_path(id), fixes.is_empty());
        files::aside(move || {
            if none {
                return match std::fs::remove_file(path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                };
            }
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o750)
                .create(dir)?;
            write_file_atomic(&path, &raw)
        })
        .await
    }

    /// Go's `RenewDataset`: file stored as `d`'s examples, and `d`'s
    /// description, fixes and size kept with it.
    pub(crate) async fn renew(
        &self,
        db: &AsyncPgDb,
        d: &mut tables::Dataset,
        file: Vec<u8>,
    ) -> Result<()> {
        d.size_bytes = i64::try_from(file.len()).unwrap_or(i64::MAX);
        let path = self.file_path(d);
        files::aside(move || write_file_atomic(&path, &file))
            .await
            .map_err(|e| internal("write dataset", e))?;
        let changed = tables::Dataset::query()
            .filter(tables::Dataset::ID.eq(d.id.clone()))
            .update_async(
                db,
                vec![
                    tables::Dataset::ROWS.set(d.rows),
                    tables::Dataset::FEATURES.set(d.features.clone()),
                    tables::Dataset::LABELS.set(d.labels.clone()),
                    tables::Dataset::INPUT_SHAPE.set(d.input_shape.clone()),
                    tables::Dataset::SIZE_BYTES.set(d.size_bytes),
                    tables::Dataset::COLUMNS.set(d.columns.clone()),
                    tables::Dataset::NUMBER_TARGET.set(d.number_target),
                    tables::Dataset::SKIPPED.set(d.skipped),
                    tables::Dataset::FIXES.set(d.fixes.clone()),
                ],
            )
            .await
            .map_err(|e| internal("renew dataset", e))?;
        if changed == 0 {
            return Err(internal("renew dataset", "store: model not found"));
        }
        Ok(())
    }

    /// Go's `FixDataset`: a table's fixes set and made on its rows as they
    /// came, so a fix left out of the list is taken back.
    pub(super) async fn fix_dataset(
        &self,
        ctx: Ctx,
        req: pb::FixDatasetRequest,
    ) -> Result<pb::FixDatasetResponse> {
        let p = caller(&ctx)?;
        let db = self.db().await?;
        let d = self.owned(&db, p, &req.id).await?;
        if d.kind != archs::TABLE {
            return Err(invalid("Only the rows of a table can be fixed here."));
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
        let target = d.target.clone();
        let (raw, fixed, done, described) = files::work(raw.len(), move || {
            let (header, _, _) = page(&raw, 0, 0);
            cleanup::check(&fixes, &header, &target).map_err(|e| bad_fix(&e))?;
            let (fixed, done) = cleanup::apply(&raw, &fixes);
            let t = table::parse_table(&fixed, &target, &hints(&known), &known).map_err(invalid)?;
            Ok::<_, Error>((raw, fixed, done, t.describe()))
        })
        .await?;
        let mut nd = d.clone();
        describe(&mut nd, &described);
        nd.fixes = cleanup::fixes_json(&done);
        self.keep_raw(&nd.id, &done, raw)
            .await
            .map_err(|e| internal("keep rows before fixes", e))?;
        self.renew(&db, &mut nd, fixed).await?;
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

/// Go's `matchedRows`: the header of table b, the page of its rows from
/// offset that m picks, and how many it picks in all.
pub fn matched_rows(
    b: &[u8],
    m: &pb::RowMatch,
    offset: usize,
    limit: usize,
) -> Result<(Vec<String>, Vec<Vec<String>>, usize)> {
    let mut r = csv::Reader::new(b);
    r.trim_leading_space = true;
    r.lazy_quotes = true;
    let mut header: Option<Vec<String>> = None;
    let mut rows = Vec::new();
    loop {
        let rec = match r.read() {
            csv::Read::Record(rec) => rec,
            csv::Read::Broken(_) => continue, // a broken line is skipped, as Page skips it
            csv::Read::End => break,
        };
        let rec: Vec<String> = rec.into_iter().map(|c| c.trim().to_owned()).collect();
        if header.is_none() {
            header = Some(rec);
        } else {
            rows.push(rec);
        }
    }
    let header = header.unwrap_or_default();
    let m = Match {
        kind: m.finding.clone(),
        column: m.column.clone(),
        values: m.values.clone(),
    };
    let picked =
        cleanup::rows(&header, &rows, &m, &gotime::local_today()).map_err(|e| bad_fix(&e))?;
    let total = picked.len();
    let offset = offset.min(total);
    let end = total.min(offset.saturating_add(limit));
    let page = picked
        .get(offset..end)
        .map(<[_]>::to_vec)
        .unwrap_or_default();
    Ok((header, page, total))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn capitals_as_go_does() {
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
