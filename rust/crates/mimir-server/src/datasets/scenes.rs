// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Photos of things to find or outline, and writing for a language model, read
//! and. What is wrong with an upload is said in words for people.
//!
//! Reading either works through all of it, so do it away from a serving
//! core.

use std::collections::BTreeMap;

use kakarot::{Code, Error, Result};
use mimir_api::mimir::v1 as pb;
use mimir_arch::media::{SCENE_SIZE, WIDE_SCENE_SIZE};
use mimir_arch::Unwatched;
use mimir_teach::boxes::{read_boxes, RawBox};
use mimir_teach::masks::{has_masks, read_masks};
use mimir_teach::writing;
use mimir_training::archive::Archive;

use super::archives::bad_table;
use super::check::{plural, Check, MAX_MISSING_PHOTOS, WARN};
use super::framing;
use super::table::Described;

/// The answer of a ZIP whose things are outlined rather than boxed.
pub const OUTLINE: &str = "outline";

/// A ZIP of photos and where the things in them are, by boxes or by a mask for
/// each photo.
pub fn boxes(zip: &[u8]) -> Result<(Described, pb::DataCheck)> {
    if zip.is_empty() {
        return Err(invalid("The file is empty. Upload a ZIP of photos and a boxes.csv saying where each thing is, or a masks folder and a labels.csv to outline them."));
    }
    let zip = Archive::open(zip).map_err(bad_table)?;
    if has_masks(&zip) {
        let t = read_masks(&zip, SCENE_SIZE, &Unwatched).map_err(bad)?;
        let covered = t.labels.iter().cloned().zip(t.covered).collect();
        let check = check_masks(t.photos.len(), &covered, &t.missing);
        let mut d = scenes(t.photos.len(), t.labels, t.missing.len());
        OUTLINE.clone_into(&mut d.target);
        return Ok((d, check));
    }
    let t = read_boxes(&zip).map_err(bad)?;
    let mut things = BTreeMap::new();
    for one in t.boxes.iter().flatten() {
        *things.entry(one.label.clone()).or_default() += 1;
    }
    let boxed: Vec<(&str, &[RawBox])> = t
        .photos
        .iter()
        .zip(&t.boxes)
        .map(|(name, b)| (name.as_str(), b.as_slice()))
        .collect();
    let shots = framing::sizes(&zip, t.photos.iter().map(String::as_str));
    let mut check = check_boxes(t.photos.len(), &things, &t.missing);
    check = framed(check, |c| framing::check_scenes(c, &shots, &boxed));
    Ok((scenes(t.photos.len(), t.labels, t.missing.len()), check))
}

/// Writing a language model learns from, as plain text or JSON Lines.
pub fn text(file: &[u8]) -> Result<Described> {
    if file.is_empty() {
        return Err(invalid("The file is empty. Upload plain text, or JSON Lines of chats or prompts and completions."));
    }
    let w = writing::parse(file).map_err(bad)?;
    Ok(Described {
        rows: count(w.examples.len()),
        labels: w.kinds().into_iter().map(str::to_owned).collect(),
        ..Described::default()
    })
}

fn scenes(photos: usize, labels: Vec<String>, missing: usize) -> Described {
    let side = count(WIDE_SCENE_SIZE);
    Described {
        rows: count(photos),
        labels,
        skipped: count(missing),
        input_shape: vec![3, side, side],
        ..Described::default()
    }
}

/// A check with more notes added, in their places by how bad they are.
fn framed(d: pb::DataCheck, more: impl FnOnce(&mut Check)) -> pb::DataCheck {
    let mut c = Check(d);
    more(&mut c);
    c.finish()
}

/// How many times each kind of thing is there, by its name.
type Counts = BTreeMap<String, usize>;

fn counted(photos: usize, things: &Counts) -> Check {
    let answers = things.iter().map(|(name, &n)| pb::AnswerCount {
        value: name.clone(),
        count: count(n),
    });
    Check(pb::DataCheck {
        rows: count(photos),
        answers: answers.collect(),
        ..pb::DataCheck::default()
    })
}

/// How many photos there are, how many boxes of each kind of thing, and which
/// photos the table names aren't in the ZIP.
fn check_boxes(photos: usize, things: &Counts, missing: &[String]) -> pb::DataCheck {
    let mut c = counted(photos, things);
    let fewest = things.iter().min_by_key(|(_, &n)| n);
    if let Some((name, &n)) = fewest.filter(|(_, &n)| n < 50) {
        c.note(
            WARN,
            format!("{name} has only {}.", plural(count(n), "box", "boxes")),
            "Aim for 50 or more boxes of every kind of thing, or that kind will be found poorly.",
        );
    }
    if photos < 100 {
        few_photos(&mut c, photos, "300 photos or more works well.");
    }
    let isnt = plural(
        count(missing.len()),
        "photo the table names isn't",
        "photos the table names aren't",
    );
    note_missing(
        &mut c,
        missing,
        format!("{isnt} in the ZIP."),
        "Their rows are left out.",
    );
    c.finish()
}

/// How many photos each kind of thing is painted in, and which photos have no
/// mask.
fn check_masks(photos: usize, covered: &Counts, missing: &[String]) -> pb::DataCheck {
    let mut c = counted(photos, covered);
    for (name, &n) in covered {
        if n == 0 {
            c.note(
                WARN,
                format!("No mask is painted with {name}."),
                "Its colour isn't in any mask, so the model can't learn to outline it. Check the colour in labels.csv matches the masks.",
            );
        } else if n < 30 {
            c.note(
                WARN,
                format!("{name} is in only {}.", plural(count(n), "photo", "photos")),
                "Aim for 30 or more photos of every kind of thing, or that kind will be outlined poorly.",
            );
        }
    }
    if photos < 50 {
        few_photos(&mut c, photos, "200 photos or more works well.");
    }
    let without = plural(
        count(missing.len()),
        "photo has no mask",
        "photos have no mask",
    );
    note_missing(
        &mut c,
        missing,
        format!("{without}."),
        "They are left out. A mask has its photo's name in the masks folder, like masks/photo1.png for photo1.jpg.",
    );
    c.finish()
}

fn few_photos(c: &mut Check, photos: usize, better: &str) {
    let title = format!("Only {}.", plural(count(photos), "photo", "photos"));
    c.note(WARN, title, better);
}

/// Names the photos that are left out, when there are any.
fn note_missing(c: &mut Check, missing: &[String], title: String, body: &str) {
    if missing.is_empty() {
        return;
    }
    c.note(WARN, title, body);
    c.0.missing_photos = missing.iter().take(MAX_MISSING_PHOTOS).cloned().collect();
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

fn invalid(why: &str) -> Error {
    Error::new(Code::INVALID, why)
}

fn bad(e: mimir_teach::Error) -> Error {
    bad_table(e.into())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use base64::Engine;
    use kinetio_http::protobuf::Message;
    use serde_json::Value;

    use super::super::archs;
    use super::super::check::tests::{same, settle};
    use super::*;

    /// An answer's fields the reading decides, with what its JSON leaves
    /// out as empty.
    fn strings(v: &Value) -> Vec<String> {
        let list = v.as_array().into_iter().flatten();
        list.map(|s| s.as_str().unwrap().to_owned()).collect()
    }

    #[test]
    fn scenes_and_writing_are_read() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../testdata/scenes.json")).unwrap();
        assert!(cases.len() >= 9);
        let b64 = base64::engine::general_purpose::STANDARD;
        for c in &cases {
            let name = c["Name"].as_str().unwrap();
            let file = b64.decode(c["File"].as_str().unwrap_or_default()).unwrap();
            let got = match c["Kind"].as_i64() == Some(archs::TEXT.into()) {
                true => text(&file).map(|d| (d, None)),
                false => boxes(&file).map(|(d, check)| (d, Some(check))),
            };
            let (d, check) = match (got, c["Error"].as_str()) {
                (Ok(got), None) => got,
                (Err(e), Some(want)) => {
                    assert_eq!(e.message, want, "{name}");
                    continue;
                }
                (got, want) => panic!("{name}: {got:?}, want {want:?}"),
            };
            let want = &c["Dataset"];
            assert_eq!(d.rows.to_string(), want["rows"], "{name}");
            assert_eq!(d.labels, strings(&want["labels"]), "{name}");
            assert_eq!(d.target, want["target"].as_str().unwrap_or_default());
            let shape: Vec<String> = d.input_shape.iter().map(i64::to_string).collect();
            assert_eq!(shape, strings(&want["inputShape"]), "{name}");
            let skipped = want["skipped"].as_str().unwrap_or("0");
            assert_eq!(d.skipped.to_string(), skipped, "{name}");
            let Some(check) = check else {
                assert!(c.get("Check").is_none());
                continue;
            };
            let mut got = serde_json::from_slice(&check.encode_json_to_vec()).unwrap();
            let mut want = c["Check"].clone();
            settle(&mut got);
            settle(&mut want);
            assert!(same(&got, &want), "{name}: {got}\n   want {want}");
        }
    }
}
