// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! ZIPs of examples read and checked, `describePhotoTable` and
//! `describeSounds` do: a folder of photos or sounds for each answer, or
//! photos beside a table that names them. What is wrong with one is said in
//! words for people.
//!
//! Reading one works through all of it, so do it away from a serving core
//! ([`Upload::read`]).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use kakarot::{Code, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_store as tables;
use mimir_training::archive::{
    good_photo_labels, sound_labels, tidy_archive, Archive, Folders, NewZip, MAX_PHOTOS,
};

use super::archs;
use super::check::{balance, check_table, parse_matched, plural, Check, BAD, INFO, WARN};
use super::framing;
use super::keep::Rows;
use super::pictures::pictures;
use super::scenes;
use super::schema::{self, Column};
use super::service::Datasets;
use super::table::{Described, MIN_ROWS};
use crate::auth::internal;
use crate::files;
use crate::templates::Template;

/// What a model of sounds takes.
const SOUND_SAMPLES: i64 = 16_000;

/// Whether a dataset of this kind is kept as a ZIP.
#[must_use]
pub fn is_archive(kind: i32) -> bool {
    matches!(
        kind,
        archs::PHOTOS | archs::PHOTO_TABLE | archs::SOUNDS | archs::BOXES
    )
}

/// A ZIP of examples and how to read it.
#[derive(Debug)]
pub struct Upload {
    pub kind: i32,
    pub rows: Rows,
    /// For a table beside photos, its answer column; "" for the last one
    /// or the template's.
    pub target: String,
    /// Read against this template.
    pub template: Option<Template>,
    /// The template's columns the table has under other names.
    pub given: HashMap<String, String>,
    /// The table's columns, as an earlier read found them.
    pub known: Vec<Column>,
}

impl Upload {
    /// A ZIP of `kind`.
    pub fn of(kind: i32, rows: impl Into<Rows>) -> Upload {
        Upload {
            kind,
            rows: rows.into(),
            target: String::new(),
            template: None,
            given: HashMap::new(),
            known: Vec::new(),
        }
    }

    /// A ZIP of `kind` that was read before, from its file.
    pub async fn stored(kind: i32, path: &Path) -> std::io::Result<Upload> {
        Ok(Upload::of(kind, files::examples(path).await?))
    }

    /// [`Upload::describe`] on another thread.
    pub async fn read(self) -> Result<(Described, pb::DataCheck)> {
        files::aside(move || self.describe()).await
    }

    fn file(&self) -> &[u8] {
        self.rows.file.bytes()
    }

    /// What the ZIP holds and what to fix in it.
    pub fn describe(&self) -> Result<(Described, pb::DataCheck)> {
        match self.kind {
            archs::PHOTOS => photos(self.file(), self.template.as_ref()),
            archs::PHOTO_TABLE => self.photo_table(),
            archs::SOUNDS => sounds(self.file()),
            _ => scenes::boxes(self.file()),
        }
    }

    /// Puts the table beside the photos in plain form, before it is first
    /// read. The ZIP is then a new one in the data folder `data`.
    pub fn tidy(&mut self, data: &str) -> Result<()> {
        if self.kind != archs::PHOTO_TABLE || self.file().is_empty() {
            return Ok(()); // describing it says what is wrong
        }
        let (plain, known) = tidy_archive(self.file(), &self.known).map_err(bad_table)?;
        let plain = plain.map(|zip| made(data, &zip)).transpose()?;
        self.known = known;
        if let Some(rows) = plain {
            self.rows = rows;
        }
        Ok(())
    }

    /// [`Upload::tidy`] and [`Upload::read`]: a ZIP that has just come, as it
    /// is to be kept.
    pub async fn taken(mut self, data: String) -> Result<(Rows, Described, pb::DataCheck)> {
        files::aside(move || {
            self.tidy(&data)?;
            let (d, check) = self.describe()?;
            Ok((self.rows, d, check))
        })
        .await
    }

    /// Photos beside a table that names one for each row.
    fn photo_table(&self) -> Result<(Described, pb::DataCheck)> {
        if self.file().is_empty() {
            return Err(invalid(
                "The file is empty. Upload a ZIP with data.csv and a photos folder.",
            ));
        }
        let tpl = self.template.as_ref();
        let zip = Archive::open(self.file()).map_err(bad_table)?;
        let (name, csv) = zip.table().map_err(bad_table)?;
        let (table, matched) =
            parse_matched(&csv, &self.target, tpl, &self.given, &self.known).map_err(invalid)?;
        let named = schema::photo_column(&table.columns).and_then(|i| table.columns.get(i));
        let Some(column) = named else {
            return Err(invalid(format!(
                "No column of {name} names the photos. Add a column with each row's photo file, like photos/1001.jpg."
            )));
        };
        let missing = Beside::new(&zip, &name).missing(&table.photos);
        let left = table.rows.saturating_sub(missing.len());
        if left < MIN_ROWS {
            return Err(invalid(format!(
                "Only {left} rows have their photo in the ZIP; at least {MIN_ROWS} are needed. Check the {} column names files in the ZIP.",
                column.name
            )));
        }
        if left > MAX_PHOTOS {
            return Err(invalid(format!("At most {MAX_PHOTOS} photos work here.")));
        }
        let mut d = table.describe();
        let gone = count(missing.len());
        d.rows -= gone;
        d.skipped += gone;
        let mut check = check_table(tpl, &table, &matched, &missing);
        check.rows = d.rows;
        check.pictures = pictures(&table, &csv);
        Ok((d, check))
    }
}

impl Datasets {
    /// The rows of a table, or of the table in a ZIP of photos; None when
    /// its file is gone.
    pub(crate) async fn rows_of(&self, d: &tables::Dataset) -> Result<Option<Vec<u8>>> {
        rows_of(&self.data, d).await
    }
}

/// The rows of a table, or of the table in a ZIP of photos; None when its file
/// is gone.
pub async fn rows_of(data: &str, d: &tables::Dataset) -> Result<Option<Vec<u8>>> {
    if d.kind != archs::PHOTO_TABLE {
        return Ok(files::table(data, &d.id).await.ok());
    }
    let Ok(zip) = files::archive(data, &d.id).await else {
        return Ok(None);
    };
    let rows = files::aside(move || table(zip.bytes())).await;
    rows.map(Some).map_err(|e| internal("read dataset", e))
}

/// The table of a ZIP of photos: what is shown of its rows, and profiled.
pub fn table(zip: &[u8]) -> Result<Vec<u8>, mimir_training::Error> {
    Archive::open(zip)?.table().map(|(_, table)| table)
}

/// The photos a table's cells may name. [`Archive::find`] looks through
/// the whole ZIP for a cell that is only a file name, so those are looked
/// up here by name first.
struct Beside<'a> {
    zip: &'a Archive<'a>,
    /// The table's path in the ZIP.
    table: &'a str,
    /// The file names of the photos, wherever they are.
    names: HashSet<&'a str>,
}

impl<'a> Beside<'a> {
    fn new(zip: &'a Archive<'a>, table: &'a str) -> Beside<'a> {
        let photos = zip.names().filter(|n| schema::is_photo_name(n));
        Beside {
            zip,
            table,
            names: photos.map(base).collect(),
        }
    }

    /// The cells whose photo isn't in the ZIP.
    fn missing(&self, cells: &[String]) -> Vec<String> {
        let gone = |cell: &&String| {
            // Whatever way a photo is found, it has the cell's file name.
            let name = cell.trim().replace('\\', "/");
            !self.names.contains(base(name.trim_end_matches('/')))
                || self.zip.find(self.table, cell).is_none()
        };
        cells.iter().filter(gone).cloned().collect()
    }
}

/// A path's last part.
fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Folders of photos, one for each answer.
fn photos(file: &[u8], tpl: Option<&Template>) -> Result<(Described, pb::DataCheck)> {
    if file.is_empty() {
        return Err(invalid(
            "The file is empty. Upload a ZIP with one folder of photos per answer.",
        ));
    }
    let zip = Archive::open(file).map_err(bad_table)?;
    let (folders, loose) = zip.folders();
    let labels = match folders.is_empty() && loose > 0 {
        // They can be sorted here.
        true => Vec::new(),
        // One folder of good photos teaches a model that spots odd ones.
        false => good_photo_labels(&folders).map_err(bad_table)?,
    };
    let shots = framing::sizes(&zip, folders.values().flatten().map(String::as_str));
    let check = check_folders(tpl, &folders, loose, "photo", "photos", Some(&shots));
    let shape = vec![3, schema::PHOTO_SIZE, schema::PHOTO_SIZE];
    Ok((described(&check, labels, loose, shape), check))
}

/// Folders of sounds, one for each answer.
fn sounds(file: &[u8]) -> Result<(Described, pb::DataCheck)> {
    if file.is_empty() {
        return Err(invalid(
            "The file is empty. Upload a ZIP with one folder of WAV sounds per answer.",
        ));
    }
    let zip = Archive::open(file).map_err(bad_table)?;
    let (folders, loose) = zip.folders_of(schema::is_sound_name);
    let labels = sound_labels(&folders).map_err(bad_table)?;
    let check = check_folders(None, &folders, loose, "sound", "sounds", None);
    Ok((described(&check, labels, loose, vec![SOUND_SAMPLES]), check))
}

fn described(
    check: &pb::DataCheck,
    labels: Vec<String>,
    loose: usize,
    input_shape: Vec<i64>,
) -> Described {
    Described {
        rows: check.rows,
        labels,
        skipped: count(loose),
        input_shape,
        ..Described::default()
    }
}

/// A ZIP of folders of `one` and `many`, one folder for each answer; `loose`
/// of them are in no folder.
fn check_folders(
    t: Option<&Template>,
    folders: &Folders,
    loose: usize,
    one: &str,
    many: &str,
    shots: Option<&[framing::Shot]>,
) -> pb::DataCheck {
    let mut c = Check(pb::DataCheck::default());
    c.0.rows = folders.values().map(|files| count(files.len())).sum();
    if let Some(t) = t {
        (c.0.rows_min, c.0.rows_good, c.0.rows_great) = (t.rows_min, t.rows_good, t.rows_great);
        let lost: Vec<&str> = t
            .folders
            .iter()
            .filter(|f| !folders.contains_key(&f.name))
            .map(|f| f.name.as_str())
            .collect();
        if !lost.is_empty() {
            let what = plural(
                count(lost.len()),
                "folder isn't there",
                "folders aren't there",
            );
            c.note(
                INFO,
                format!("{what}: {}.", lost.join(", ")),
                "The model only learns the answers it has folders for. That's fine if those don't happen for you.",
            );
        }
    }
    for (name, files) in folders {
        let n = count(files.len());
        c.0.folders.push(pb::FolderCheck {
            name: name.clone(),
            photos: n,
            expected: t.is_some_and(|t| t.folders.iter().any(|f| f.name == *name)),
        });
        c.0.answers.push(pb::AnswerCount {
            value: name.clone(),
            count: n,
        });
    }
    let mut names = folders.keys();
    match (names.next(), names.next()) {
        (None, _) if many == "photos" && loose > 0 => c.note(
            BAD,
            "None of these photos is in a folder yet.",
            "A photo's folder is the answer it teaches. mimir helps you sort them: it asks about a few, and then guesses where the others belong.",
        ),
        (None, _) => c.note(
            BAD,
            format!("No {many} in folders."),
            format!("Put the {many} of each answer in a folder named after it, then zip the folders together."),
        ),
        (Some(_), None) if many == "photos" => c.note(
            INFO,
            "All photos are in one folder.",
            "Only Spot the odd photo learns from one folder: it learns what these photos look like and spots ones unlike them. To teach a picture classifier, add a folder for each other answer.",
        ),
        (Some(only), None) => c.note(
            BAD,
            format!("All {many} are in one folder."),
            format!("There's only {only}, so there's nothing to tell apart. Add a folder for each other answer."),
        ),
        _ => fewest(&mut c, t, folders, one, many),
    }
    if loose > 0 && !folders.is_empty() {
        let what = plural(
            count(loose),
            &format!("{one} isn't"),
            &format!("{many} aren't"),
        );
        c.note(
            INFO,
            format!("{what} in a folder."),
            format!("They are left out, since a {one}'s folder is its answer."),
        );
    }
    if let Some(shots) = shots {
        framing::check_photos(&mut c, shots);
    }
    c.finish()
}

/// How many times as many examples one answer may have as another before it is
/// said. A network that sees one answer that much more often leans towards it.
const LOPSIDED: usize = 5;

/// Says so when the answer with the fewest examples has too few, or far fewer
/// than the one with the most.
fn fewest(c: &mut Check, t: Option<&Template>, folders: &Folders, one: &str, many: &str) {
    let need = t.map_or(20, |t| t.rows_min);
    let sizes = || folders.iter().map(|(name, files)| (files.len(), name));
    let low = sizes().min_by_key(|(n, _)| *n);
    // Of equal ones the first, as above.
    let high = sizes().rev().max_by_key(|(n, _)| *n);
    let (Some((n, name)), Some((most, commonest))) = (low, high) else {
        return;
    };
    if count(n) < need {
        c.note(
            WARN,
            format!("{name} has only {}.", plural(count(n), one, many)),
            format!(
                "Aim for {need} or more in every folder, or that answer will be guessed poorly.{}",
                balance(t)
            ),
        );
    } else if most >= n.saturating_mul(LOPSIDED) {
        c.note(
            WARN,
            format!("{commonest} has {} times as many {many} as {name}.", most / n.max(1)),
            format!(
                "A model leans towards the answer it sees most. Add more {many} of {name}, or use fewer of {commonest}.{}",
                balance(t)
            ),
        );
    }
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn invalid(why: impl Into<String>) -> Error {
    Error::new(Code::INVALID, why)
}

/// A ZIP made of others, in the data folder `data`.
pub fn made(data: &str, zip: &NewZip) -> Result<Rows> {
    Rows::of_zip(data, zip).map_err(|e| internal("write examples", e))
}

/// What is wrong with an upload, for whoever sent it, or what broke here.
pub fn bad_table(e: mimir_training::Error) -> Error {
    match e {
        mimir_training::Error::Table(why) => invalid(why),
        e => internal("read examples", e),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use kinetio_http::protobuf::Message;
    use serde_json::{json, Value};

    use super::super::check::tests::{same, settle, since_go};
    use super::*;
    use crate::templates::{self, example, zip};

    fn packed(case: &Value) -> Vec<u8> {
        if let Some(id) = case["ExampleOf"].as_str() {
            return example::example(templates::get(id).unwrap()).data;
        }
        let Some(files) = case["Files"].as_array() else {
            return case["Raw"].as_str().unwrap_or_default().into();
        };
        let mut zip = zip::Writer::new();
        for f in files {
            let body = f[1].as_str().unwrap().as_bytes();
            zip.add(f[0].as_str().unwrap(), 0, body, body);
        }
        zip.finish()
    }

    fn described(d: &Described) -> Value {
        // Go writes an empty list it never made as null.
        let list = |of: Value| match of.as_array() {
            Some(l) if l.is_empty() => Value::Null,
            _ => of,
        };
        json!({
            "rows": d.rows, "features": list(json!(d.features)), "labels": list(json!(d.labels)),
            "shape": d.input_shape, "target": d.target, "skipped": d.skipped,
            "number": d.number_target,
            "columns": list(d.columns.iter().map(Column::to_json).collect()),
        })
    }

    #[test]
    fn zips_are_read() {
        let cases: Value =
            serde_json::from_str(include_str!("../../testdata/archives.json")).unwrap();
        let cases = cases.as_array().unwrap();
        assert!(cases.len() >= 28);
        let data = std::env::temp_dir().join(format!("mimir-zips-{}", std::process::id()));
        let data = data.to_str().unwrap().to_owned();
        for (n, case) in cases.iter().enumerate() {
            let text = |key: &str| case[key].as_str().unwrap_or_default().to_owned();
            let kind = i32::try_from(case["Kind"].as_i64().unwrap()).unwrap();
            let upload = Upload {
                target: text("Target"),
                template: templates::get(&text("Template")).cloned(),
                ..Upload::of(kind, packed(case))
            };
            let read = kinetio::block_on(upload.taken(data.clone()));
            let (_, d, check) = match read {
                Ok(read) => read,
                Err(e) => {
                    assert_eq!(e.message, text("Err"), "#{n}");
                    continue;
                }
            };
            assert_eq!("", text("Err"), "#{n}");
            let mut got = serde_json::from_slice(&check.encode_json_to_vec()).unwrap();
            let mut want = case["Check"].clone();
            since_go(&mut got, &mut want);
            settle(&mut got);
            settle(&mut want);
            assert!(same(&got, &want), "#{n}: {got}\n   want {want}");
            let got = described(&d);
            assert!(
                same(&got, &case["Dataset"]),
                "#{n}: {got}\n   want {}",
                case["Dataset"]
            );
        }
        // Nothing is left of those it made.
        let left = std::fs::read_dir(format!("{data}/datasets")).unwrap();
        assert_eq!(left.count(), 0);
        std::fs::remove_dir_all(data).unwrap();
    }
}
