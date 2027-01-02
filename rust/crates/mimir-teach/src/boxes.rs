// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a model to find things in photos, from a ZIP of the photos and
//! a boxes.csv saying where each thing is.

use std::collections::{BTreeSet, HashMap, HashSet};

use ferrostat::vision::{BBox, Detection};
use mimir_arch::kinds::find::{takes, FINDER};
use mimir_arch::kinds::scenes::{Boxed, Scored};
use mimir_arch::learner::go_on;
use mimir_arch::media::{scene, WIDE_SCENE_SIZE};
use mimir_arch::tensors::Tensors;
use mimir_arch::{How, Learner, Watch};
use mimir_data::csv::{Read, Reader};
use mimir_data::dates::Style;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{go_lower, parse_number};
use mimir_data::{plain, tidy};

use crate::boxreport::box_report;
use crate::error::{bad_table, Error, Result};
use crate::files::Files;
use crate::report::{BoxReport, Scenes};

/// The most photos to find things in: the ones kept are held in memory
/// whole, not shrunk to a [small photo](mimir_arch::media::PHOTO_SIZE).
pub const MAX_BOX_PHOTOS: usize = 5000;
/// The most kinds of thing.
const MAX_LABELS: usize = 1000;
/// The fewest photos a run needs.
pub(crate) const MIN_PHOTOS: usize = 10;
/// The largest photo file.
pub(crate) const MAX_PHOTO_BYTES: usize = 20 << 20;
/// The seed the photos are shuffled by, the same for every run.
pub(crate) const SEED: u64 = 42;

/// Where a thing is in a photo, in the photo's own dots.
#[derive(Clone, Debug, PartialEq)]
pub struct RawBox {
    pub label: String,
    pub x1: f64,
    pub y1: f64,
    pub x2: f64,
    pub y2: f64,
}

/// What the boxes.csv in a ZIP says: the photos, the boxes in each, and the
/// kinds of thing there are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoxTable {
    /// The photos named, as found in the ZIP.
    pub photos: Vec<String>,
    /// The boxes in each of them.
    pub boxes: Vec<Vec<RawBox>>,
    /// Every kind of thing, sorted.
    pub labels: Vec<String>,
    /// Photos named but not in the ZIP.
    pub missing: Vec<String>,
    /// How many boxes there are.
    pub things: usize,
}

/// The columns of a boxes.csv, by the names people and tools give them.
const PHOTO: &[&str] = &["photo", "image", "file", "filename", "path", "picture"];
const WHAT: &[&str] = &["what", "label", "class", "kind", "category", "thing"];
const LEFT: &[&str] = &["left", "x", "xmin", "x_min", "x1"];
const TOP: &[&str] = &["top", "y", "ymin", "y_min", "y1"];
const WIDTH: &[&str] = &["width", "w"];
const HEIGHT: &[&str] = &["height", "h"];
const RIGHT: &[&str] = &["right", "xmax", "x_max", "x2"];
const BOTTOM: &[&str] = &["bottom", "ymax", "y_max", "y2"];

/// The place of the first column that goes by one of these names.
pub(crate) fn column(header: &[String], names: &[&str]) -> Option<usize> {
    header
        .iter()
        .position(|h| names.contains(&go_lower(h.trim()).as_str()))
}

/// A row's cell, trimmed; empty where the row is too short.
pub(crate) fn cell(row: &[String], at: usize) -> &str {
    row.get(at).map_or("", |c| c.trim())
}

/// A CSV as the tables beside photos are read: rows of any length, no spaces
/// before a cell, and a semicolon between them where Excel writes one.
pub(crate) fn rows(table: &[u8]) -> Reader<'_> {
    tidy::records(table)
}

/// Which columns say where a box is.
struct Columns {
    photo: usize,
    what: usize,
    left: usize,
    top: usize,
    /// Its width and height, or its right and bottom.
    end: (usize, usize),
    sized: bool,
}

impl Columns {
    fn of(header: &[String]) -> Option<Columns> {
        let both = |a, b| Some((column(header, a)?, column(header, b)?));
        let size = both(WIDTH, HEIGHT);
        Some(Columns {
            photo: column(header, PHOTO)?,
            what: column(header, WHAT)?,
            left: column(header, LEFT)?,
            top: column(header, TOP)?,
            end: size.or_else(|| both(RIGHT, BOTTOM))?,
            sized: size.is_some(),
        })
    }

    /// The box a row says; None when it doesn't say a whole one. `commas` are
    /// the columns with a comma before the decimals.
    fn read(&self, row: &[String], commas: &[bool]) -> Option<RawBox> {
        let number = |at: usize| {
            let v = cell(row, at);
            match commas.get(at) {
                Some(true) => parse_number(&plain::number(v, true)?),
                _ => parse_number(v),
            }
        };
        let (x1, y1) = (number(self.left)?, number(self.top)?);
        let (mut x2, mut y2) = (number(self.end.0)?, number(self.end.1)?);
        if self.sized {
            (x2, y2) = (x1 + x2, y1 + y2);
        }
        let whole = x2 > x1 && y2 > y1 && [x1, y1, x2, y2].iter().all(|v| v.is_finite());
        whole.then(|| RawBox {
            label: cell(row, self.what).to_owned(),
            x1,
            y1,
            x2,
            y2,
        })
    }
}

/// Which columns of a table have a comma before the decimals, as Excel writes
/// them in many countries. Only where its cells leave no doubt: 112.125 isn't
/// taken for a hundred thousand dots.
fn with_commas(table: &[u8]) -> Vec<bool> {
    let columns = tidy::columns(table).into_iter();
    let sure = columns.map(|c| c.reads == tidy::style_name(Style::Comma) && c.doubt.is_empty());
    sure.collect()
}

/// Reads the table of boxes in a ZIP: one row a thing, its photo, what it is,
/// and where, by its top left corner and size or by two corners.
pub fn read_boxes(files: &dyn Files) -> Result<BoxTable> {
    let Some((name, table)) = files.table() else {
        return bad_table("the ZIP needs a boxes.csv saying where each thing is");
    };
    let mut r = rows(&table);
    let Read::Record(header) = r.read() else {
        return bad_table(format!("{name} is empty"));
    };
    let Some(columns) = Columns::of(&header) else {
        return bad_table(format!(
            "{name} needs the columns photo, what, left, top, width and height"
        ));
    };
    let commas = with_commas(&table);
    let mut t = BoxTable::default();
    let mut labels = BTreeSet::new();
    let mut missing = HashSet::new();
    let mut places = HashMap::new();
    for line in 2.. {
        let row = match r.read() {
            Read::Record(row) => row,
            Read::Broken(e) => return bad_table(format!("line {line} of {name}: {e}")),
            Read::End => break,
        };
        let photo = cell(&row, columns.photo);
        let Some(found) = files.find(&name, photo) else {
            if !photo.is_empty() && missing.insert(photo.to_owned()) {
                t.missing.push(photo.to_owned());
            }
            continue;
        };
        let at = match places.get(&found) {
            Some(&at) => at,
            None => {
                if t.photos.len() >= MAX_BOX_PHOTOS {
                    return bad_table(format!("at most {MAX_BOX_PHOTOS} photos"));
                }
                t.photos.push(found.clone());
                t.boxes.push(Vec::new());
                places.insert(found, t.photos.len() - 1);
                t.photos.len() - 1
            }
        };
        if cell(&row, columns.what).is_empty() {
            continue;
        }
        let Some(thing) = columns.read(&row, &commas) else {
            return bad_table(format!(
                "line {line} of {name} doesn't say where the box is: left and top, \
                 then a width and height above 0"
            ));
        };
        labels.insert(thing.label.clone());
        if let Some(boxes) = t.boxes.get_mut(at) {
            boxes.push(thing);
            t.things += 1;
        }
    }
    t.labels = labels.into_iter().collect();
    if t.photos.is_empty() {
        return bad_table(format!("no row of {name} names a photo in the ZIP"));
    }
    if t.things == 0 {
        return bad_table(format!(
            "{name} has no boxes; each row says what a thing is and where"
        ));
    }
    if t.labels.len() > MAX_LABELS {
        return bad_table(format!("at most {MAX_LABELS} kinds of thing"));
    }
    Ok(t)
}

/// How many of the photos to keep aside.
pub(crate) fn held(photos: usize, hold_out: f64) -> usize {
    ((photos as f64 * hold_out + 0.5) as usize).min(photos)
}

/// The photos of a ZIP that a run learns from and is scored on.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loaded {
    pub photos: Boxed,
    /// How many couldn't be used, and how many there was no memory for.
    pub skipped: usize,
    pub left: usize,
}

/// So many bytes of photos are learned from however little memory there is.
const FEW: usize = 16 << 20;

/// How many of so many photos, of so many bytes each, there is room for beside
/// what teaching takes.
pub(crate) fn fit(photos: usize, bytes: usize, takes: usize, watch: &dyn Watch) -> usize {
    let Some(room) = watch.budget() else {
        return photos;
    };
    photos.min(room.saturating_sub(takes).max(FEW) / bytes)
}

/// What a model that looks for things in photos is taught as.
#[derive(Clone, Debug, PartialEq)]
pub struct Sees {
    /// How many dots each way the photos have that it reads.
    pub side: usize,
    /// What the ready-made network it starts from knows; None to start from
    /// nothing.
    pub start: Option<Tensors>,
}

impl Default for Sees {
    fn default() -> Self {
        Sees {
            side: WIDE_SCENE_SIZE,
            start: None,
        }
    }
}

impl Sees {
    /// About how many photos a run looks at in all, and how often it goes over
    /// them at least; fewer photos are gone over more often. One that starts
    /// from a ready-made network needs fewer.
    pub(crate) fn seen(&self, new: (usize, usize), ready: (usize, usize)) -> (usize, usize) {
        match self.start {
            Some(_) => ready,
            None => new,
        }
    }
}

/// Reads the photos of a ZIP and their boxes, shuffled the same way for the
/// same seed, with the hold_out share of them kept aside. The last of them are
/// left out where there isn't room for all.
pub fn load(
    files: &dyn Files,
    hold_out: f64,
    seed: u64,
    sees: Sees,
    watch: &dyn Watch,
) -> Result<Loaded> {
    let t = read_boxes(files)?;
    let mut photos: Vec<(&String, &Vec<RawBox>)> = t.photos.iter().zip(&t.boxes).collect();
    Rand::new(Pcg::new(seed, 0x62_6f78)).shuffle(&mut photos);
    let all = photos.len();
    let mut b = Boxed::new(sees.side);
    b.start = sees.start;
    let takes = takes(t.labels.len(), b.start.is_some());
    photos.truncate(fit(all, 3 * b.dots(), takes, watch));
    let count = photos.len();
    let mut skipped = 0;
    for (photo, boxes) in photos {
        go_on(watch)?;
        let read = files.read(photo, MAX_PHOTO_BYTES).ok();
        let Some(photo) = read.and_then(|photo| scene(&photo, b.side).ok()) else {
            skipped += 1;
            continue;
        };
        if photo.width == 0 || photo.height == 0 {
            skipped += 1;
            continue;
        }
        let across = b.side as f64 / photo.width as f64;
        let down = b.side as f64 / photo.height as f64;
        let truth = boxes.iter().filter_map(|r| {
            Some(Detection {
                bbox: BBox {
                    x1: r.x1 * across,
                    y1: r.y1 * down,
                    x2: r.x2 * across,
                    y2: r.y2 * down,
                },
                class: t.labels.binary_search(&r.label).ok()?,
                score: 0.0,
            })
        });
        b.truth.push(truth.collect());
        // What the photos take is reserved as it is rather than grown into.
        if let Some(all) = photo.pixels.len().checked_mul(count) {
            b.pixels
                .reserve_exact(all.saturating_sub(b.pixels.capacity()));
        }
        b.pixels.extend_from_slice(&photo.pixels);
    }
    if b.photos() < MIN_PHOTOS {
        return bad_table(format!(
            "only {} photos could be read; at least {MIN_PHOTOS} are needed",
            b.photos()
        ));
    }
    b.held = held(b.photos(), hold_out);
    b.labels = t.labels;
    Ok(Loaded {
        photos: b,
        skipped,
        left: all - count,
    })
}

/// See [`Sees::seen`].
const SEEN: (usize, usize) = (6000, 10);
const READY_SEEN: (usize, usize) = (3000, 3);

/// How many times to go over n photos, so that a run sees about seen of
/// them in all, but each from least to 60 times.
pub(crate) fn epochs(n: usize, (seen, least): (usize, usize)) -> usize {
    seen.div_ceil(n.max(1)).clamp(least, 60)
}

/// Teaches a model that finds things, keeping the hold_out share of the
/// photos aside to score it on.
pub fn find(files: &dyn Files, hold_out: f64, sees: Sees, watch: &dyn Watch) -> Result<Scenes> {
    let seen = sees.seen(SEEN, READY_SEEN);
    let l = load(files, hold_out, SEED, sees, watch)?;
    let epochs = epochs(l.photos.photos() - l.photos.held, seen);
    let scored = learn(&FINDER, &l.photos, epochs, watch)?;
    let report = box_report(&scored.found, &scored.truth, &scored.learned.labels);
    finish(scored, report, &l)
}

/// Runs a learner of boxes or masks.
pub(crate) fn learn(
    learner: &Learner,
    boxed: &Boxed,
    epochs: usize,
    watch: &dyn Watch,
) -> Result<Scored> {
    match &learner.how {
        How::Boxes(fit) => Ok(fit(boxed, epochs, watch)?),
        _ => Err(Error::Other("this kind doesn't learn from photos".into())),
    }
}

/// The finished file and how it did.
pub(crate) fn finish(scored: Scored, report: Option<BoxReport>, of: &Loaded) -> Result<Scenes> {
    let file = scored.learned.model.write()?;
    Ok(Scenes {
        report: report.map(|mut r| {
            r.size_bytes = file.len() as i64;
            r
        }),
        file,
        labels: scored.learned.labels,
        accuracy: scored.learned.accuracy,
        skipped: of.skipped,
        left: of.left,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run that may hold so much, or as much as it likes.
    struct Room(Option<usize>);

    impl Watch for Room {
        fn budget(&self) -> Option<usize> {
            self.0
        }
    }

    #[test]
    fn as_many_photos_are_learned_from_as_fit() {
        let of = |room, photos| fit(photos, 1000, takes(3, false), &Room(room));
        assert_eq!(of(None, 1_000_000), 1_000_000);
        let room = takes(3, false) + 50_000_000;
        assert_eq!(of(Some(room), 1_000_000), 50_000);
        assert_eq!(of(Some(room), 40_000), 40_000);
        // A few are however little there is.
        assert_eq!(of(Some(0), 1_000_000), FEW / 1000);
        assert_eq!(of(Some(0), 300), 300);
    }
}
