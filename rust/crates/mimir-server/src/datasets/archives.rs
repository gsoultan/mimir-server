// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Uploads that aren't a table: ZIPs of photos or sounds, one folder for
//! each answer, and of a table with a photo for each row. Each is read
//! into what its dataset row says, and checked for the person who uploads
//! it, against a template when given.
//!
//! The errors are what people are told, as Go words them. A ZIP is up to
//! 200 MB, so all of this belongs on a thread aside (see
//! [`crate::files::work`]).

use std::collections::HashMap;

use mimir_api::mimir::v1 as pb;
use mimir_arch::media::SOUND_SAMPLES;
use mimir_training::archive::{
    photo_labels, sound_labels, tidy_archive, Archive, Folders, MAX_PHOTOS,
};
use mimir_training::Error;

use super::archs;
use super::check::{self, plural, Check, INFO, WARN};
use super::pictures;
use super::schema::{self, Column};
use super::table::{Described, MIN_ROWS};
use crate::templates::Template;

/// What a file holds, and what is good or bad about it.
pub type Read = Result<(Described, pb::DataCheck), String>;

/// The words of an upload that can't be used, without the prefix that
/// says it is one (Go's `badTable`).
fn words(e: Error) -> String {
    match e {
        Error::Table(why) => why,
        e => e.to_string(),
    }
}

/// Reads and checks a dataset's ZIP of this kind again (Go's
/// `CheckDataset`). `target`, `given` and `known` are for the table of a
/// photo table, as [`check::describe_table`] takes them.
pub fn describe(
    kind: i32,
    zip: &[u8],
    target: &str,
    tpl: Option<&Template>,
    given: &HashMap<String, String>,
    known: &[Column],
) -> Read {
    match kind {
        archs::PHOTOS => describe_photos(zip, tpl),
        archs::PHOTO_TABLE => describe_photo_table(zip, target, tpl, given, known),
        _ => describe_sounds(zip),
    }
}

/// An uploaded ZIP as it is kept, and what it holds: the table of a photo
/// table is put in plain form first.
pub fn read(
    kind: i32,
    zip: Vec<u8>,
    target: &str,
    tpl: Option<&Template>,
) -> Result<(Described, pb::DataCheck, Vec<u8>), String> {
    let (mut zip, mut known) = (zip, Vec::new());
    if kind == archs::PHOTO_TABLE && !zip.is_empty() {
        let (tidied, columns) = tidy_archive(&zip, &[]).map_err(words)?;
        zip = tidied.unwrap_or(zip);
        known = columns;
    }
    let (said, check) = describe(kind, &zip, target, tpl, &HashMap::new(), &known)?;
    Ok((said, check, zip))
}

/// The table in a photo table's ZIP.
pub fn table(zip: &[u8]) -> Result<Vec<u8>, Error> {
    Archive::open(zip)?.table().map(|(_, csv)| csv)
}

/// A ZIP of photo folders (Go's `describePhotos`).
fn describe_photos(zip: &[u8], tpl: Option<&Template>) -> Read {
    if zip.is_empty() {
        return Err("The file is empty. Upload a ZIP with one folder of photos per answer.".into());
    }
    let (folders, loose) = Archive::open(zip).map_err(words)?.folders();
    let labels = photo_labels(&folders).map_err(words)?;
    let check = check_folders(tpl, &folders, loose, "photo", "photos");
    let shape = vec![3, schema::PHOTO_SIZE, schema::PHOTO_SIZE];
    Ok((in_folders(check.rows, labels, loose, shape), check))
}

/// A ZIP of sound folders (Go's `describeSounds`).
fn describe_sounds(zip: &[u8]) -> Read {
    if zip.is_empty() {
        return Err(
            "The file is empty. Upload a ZIP with one folder of WAV sounds per answer.".into(),
        );
    }
    let zip = Archive::open(zip).map_err(words)?;
    let (folders, loose) = zip.folders_of(schema::is_sound_name);
    let labels = sound_labels(&folders).map_err(words)?;
    let check = check_folders(None, &folders, loose, "sound", "sounds");
    let shape = vec![count(SOUND_SAMPLES)];
    Ok((in_folders(check.rows, labels, loose, shape), check))
}

fn in_folders(rows: i64, labels: Vec<String>, loose: usize, input_shape: Vec<i64>) -> Described {
    Described {
        rows,
        labels,
        skipped: count(loose),
        input_shape,
        ..Described::default()
    }
}

/// A ZIP of a data.csv and the photos it names (Go's
/// `describePhotoTable`).
fn describe_photo_table(
    zip: &[u8],
    target: &str,
    tpl: Option<&Template>,
    given: &HashMap<String, String>,
    known: &[Column],
) -> Read {
    if zip.is_empty() {
        return Err("The file is empty. Upload a ZIP with data.csv and a photos folder.".into());
    }
    let zip = Archive::open(zip).map_err(words)?;
    let (name, csv) = zip.table().map_err(words)?;
    let (tab, matched) = check::parse_matched(&csv, target, tpl, given, known)?;
    let Some(photo) = schema::photo_column(&tab.columns).and_then(|i| tab.columns.get(i)) else {
        return Err(format!(
            "No column of {name} names the photos. Add a column with each row's photo file, like photos/1001.jpg."
        ));
    };
    let missing: Vec<String> = tab
        .photos
        .iter()
        .filter(|cell| zip.find(&name, cell).is_none())
        .cloned()
        .collect();
    let whole = tab.rows.saturating_sub(missing.len());
    if whole < MIN_ROWS {
        return Err(format!(
            "Only {whole} rows have their photo in the ZIP; at least {MIN_ROWS} are needed. Check the {} column names files in the ZIP.",
            photo.name
        ));
    }
    if whole > MAX_PHOTOS {
        return Err(format!("At most {MAX_PHOTOS} photos work here."));
    }
    let mut said = tab.describe();
    said.rows = count(whole);
    said.skipped += count(missing.len());
    let mut check = check::check_table(tpl, &tab, &matched, &missing);
    check.rows = said.rows;
    check.pictures = pictures::pictures(&tab);
    Ok((said, check))
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Checks a ZIP of folders of `one` and `many`, one folder for each answer
/// (Go's `checkFolders`).
fn check_folders(
    tpl: Option<&Template>,
    folders: &Folders,
    loose: usize,
    one: &str,
    many: &str,
) -> pb::DataCheck {
    let sizes: Vec<(&String, i64)> = folders.iter().map(|(n, f)| (n, count(f.len()))).collect();
    let mut c = Check(pb::DataCheck {
        rows: sizes.iter().map(|(_, n)| n).sum(),
        ..pb::DataCheck::default()
    });
    if let Some(t) = tpl {
        (c.0.rows_min, c.0.rows_good, c.0.rows_great) = (t.rows_min, t.rows_good, t.rows_great);
        note_lost(&mut c, t, folders);
    }
    for &(name, n) in &sizes {
        c.0.folders.push(pb::FolderCheck {
            name: name.clone(),
            photos: n,
            expected: tpl.is_some_and(|t| t.folders.iter().any(|f| f.name == *name)),
        });
        c.0.answers.push(pb::AnswerCount {
            value: name.clone(),
            count: n,
        });
    }
    match sizes.as_slice() {
        [] => c.note(
            check::BAD,
            format!("No {many} in folders."),
            format!("Put the {many} of each answer in a folder named after it, then zip the folders together."),
        ),
        [(only, _)] => c.note(
            check::BAD,
            format!("All {many} are in one folder."),
            format!("There's only {only}, so there's nothing to tell apart. Add a folder for each other answer."),
        ),
        _ => note_smallest(&mut c, tpl, &sizes, one, many),
    }
    if loose > 0 {
        let (isnt, arent) = (format!("{one} isn't"), format!("{many} aren't"));
        c.note(
            INFO,
            format!("{} in a folder.", plural(count(loose), &isnt, &arent)),
            format!("They are left out, since a {one}'s folder is its answer."),
        );
    }
    c.finish()
}

/// Names the template's folders that aren't in the ZIP.
fn note_lost(c: &mut Check, t: &Template, folders: &Folders) {
    let lost: Vec<&str> = t
        .folders
        .iter()
        .filter(|f| !folders.contains_key(&f.name))
        .map(|f| f.name.as_str())
        .collect();
    if lost.is_empty() {
        return;
    }
    let some = plural(
        count(lost.len()),
        "folder isn't there",
        "folders aren't there",
    );
    c.note(
        INFO,
        format!("{some}: {}.", lost.join(", ")),
        "The model only learns the answers it has folders for. That's fine if those don't happen for you.",
    );
}

/// Warns of the smallest folder when it holds too few to learn from.
fn note_smallest(
    c: &mut Check,
    tpl: Option<&Template>,
    sizes: &[(&String, i64)],
    one: &str,
    many: &str,
) {
    let need = tpl.map_or(20, |t| t.rows_min);
    let Some((name, low)) = sizes.iter().min_by_key(|(_, n)| *n) else {
        return;
    };
    if *low < need {
        c.note(
            WARN,
            format!("{name} has only {}.", plural(*low, one, many)),
            format!(
                "Aim for {need} or more in every folder, or that answer will be guessed poorly.{}",
                check::balance(tpl)
            ),
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use base64::Engine;
    use kinetio_http::protobuf::Message;
    use serde_json::{json, Value};

    use super::super::check::tests::{same, settle};
    use super::*;
    use crate::templates::{self, example};

    fn bytes(v: &Value) -> Vec<u8> {
        let b64 = base64::engine::general_purpose::STANDARD;
        b64.decode(v.as_str().unwrap_or_default()).unwrap()
    }

    /// A dataset's description as the Go server's answer has it.
    fn as_answered(d: &Described) -> Value {
        json!({
            "rows": d.rows.to_string(),
            "features": d.features,
            "labels": d.labels,
            "inputShape": d.input_shape.iter().map(i64::to_string).collect::<Vec<_>>(),
            "target": d.target,
            "skipped": d.skipped.to_string(),
            "numberTarget": d.number_target,
            "columns": d.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>(),
        })
    }

    /// The same of an answer, with what the JSON leaves out as empty.
    fn answered(v: &Value) -> Value {
        let or = |key: &str, none: Value| v.get(key).cloned().unwrap_or(none);
        let columns = or("columns", json!([]));
        let names = columns
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].clone());
        json!({
            "rows": or("rows", json!("0")),
            "features": or("features", json!([])),
            "labels": or("labels", json!([])),
            "inputShape": or("inputShape", json!([])),
            "target": or("target", json!("")),
            "skipped": or("skipped", json!("0")),
            "numberTarget": or("numberTarget", json!(false)),
            "columns": names.collect::<Vec<_>>(),
        })
    }

    #[test]
    fn archives_are_read_as_go_reads_them() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../testdata/archives.json")).unwrap();
        let mut read_here = 0;
        for c in &cases {
            let name = c["Name"].as_str().unwrap();
            let kind = i32::try_from(c["Kind"].as_i64().unwrap()).unwrap();
            if matches!(kind, archs::BOXES | archs::TEXT) {
                continue;
            }
            read_here += 1;
            let tpl = c["Template"].as_str().map(|id| templates::get(id).unwrap());
            let file = match c.get("ExampleOf") {
                Some(_) => example::example(tpl.unwrap()).data,
                None => bytes(&c["File"]),
            };
            let target = c["Target"].as_str().unwrap_or_default();
            let got = read(kind, file.clone(), target, tpl);
            let (said, check, kept) = match (got, c["Error"].as_str()) {
                (Ok(got), None) => got,
                (Err(got), Some(want)) => {
                    assert_eq!(got, want, "{name}");
                    continue;
                }
                (got, want) => panic!("{name}: {got:?}, want {want:?}"),
            };
            assert_eq!(as_answered(&said), answered(&c["Dataset"]), "{name}");
            let mut got: Value = serde_json::from_slice(&check.encode_json_to_vec()).unwrap();
            let mut want = c["Check"].clone();
            settle(&mut got);
            settle(&mut want);
            assert!(same(&got, &want), "{name}: {got}\n   want {want}");
            match c.get("Kept") {
                // Another writer of ZIPs: the files in it are what counts.
                Some(want) => assert_eq!(table(&kept).unwrap(), table(&bytes(want)).unwrap()),
                None => assert_eq!(kept, file, "{name}"),
            }
        }
        assert!(read_here > 15);
    }
}
