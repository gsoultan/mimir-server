// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching a model to outline things in photos, from a ZIP of the photos,
//! a mask painted over each and a labels.csv naming the colours.

use std::collections::HashMap;

use mimir_arch::kinds::outline::{takes, OUTLINER};
use mimir_arch::kinds::scenes::Boxed;
use mimir_arch::learner::go_on;
use mimir_arch::media::{self, scene, Picture};
use mimir_arch::Watch;
use mimir_data::csv::Read;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::schema::{ext, go_lower, is_photo_name};
use mimir_data::text::go_quote;

use crate::boxes::{
    cell, column, epochs, finish, fit, held, learn, rows, Loaded, Sees, MAX_BOX_PHOTOS,
    MAX_PHOTO_BYTES, MIN_PHOTOS, SEED,
};
use crate::error::{bad_table, Error, Result};
use crate::files::Files;
use crate::report::Scenes;

/// A colour a mask is painted in.
pub type Colour = [u8; 3];

/// The most kinds of thing: a mask keeps one byte a dot, and 0 is nothing.
const MAX_LABELS: usize = 255;

/// The columns of a labels.csv, by the names people give them.
const COLOUR: &[&str] = &["colour", "color", "rgb", "hex", "mask_colour", "mask_color"];
const WHAT: &[&str] = &["what", "label", "class", "name", "kind", "thing"];

/// Whether the ZIP holds masks, so it teaches outlines rather than boxes.
pub fn has_masks(files: &dyn Files) -> bool {
    files.names().iter().any(|n| is_mask(n))
}

/// Whether a file is a mask: a photo in the folder masks.
fn is_mask(name: &str) -> bool {
    name.split_once('/').is_some_and(|(folder, _)| {
        matches!(go_lower(folder).as_str(), "masks" | "mask") && is_photo_name(name)
    })
}

/// The photos of a ZIP and the masks painted over them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MaskTable {
    /// The photos that have a mask.
    pub photos: Vec<String>,
    /// The mask of each of them, as [`Boxed::masks`] keeps it.
    pub masks: Vec<Vec<u8>>,
    /// The kinds of thing, in the order of labels.csv, and their colours.
    pub labels: Vec<String>,
    pub colours: Vec<Colour>,
    /// Photos with no mask.
    pub missing: Vec<String>,
    /// How many photos each kind of thing is in.
    pub covered: Vec<usize>,
}

/// A file's name without its folders and extension, in lower case, by
/// which a photo and its mask find each other.
fn stem(path: &str) -> String {
    let name = path.rsplit('/').next().unwrap_or(path);
    go_lower(name.strip_suffix(ext(name)).unwrap_or(name))
}

/// Reads the masks of a ZIP, `side` dots each way, and the labels.csv that says
/// what each colour is.
pub fn read_masks(files: &dyn Files, side: usize, watch: &dyn Watch) -> Result<MaskTable> {
    let Some((name, table)) = files.table() else {
        return bad_table(
            "the ZIP needs a labels.csv with a colour and a what column, naming each colour \
             the masks use",
        );
    };
    let (labels, colours) = read_colours(&name, &table)?;
    let mut names = files.names();
    names.sort_unstable();
    let (masks, others): (Vec<String>, Vec<String>) = names.into_iter().partition(|n| is_mask(n));
    let masks: HashMap<String, String> = masks.into_iter().map(|n| (stem(&n), n)).collect();
    let photos: Vec<String> = others.into_iter().filter(|n| is_photo_name(n)).collect();
    if photos.len() > MAX_BOX_PHOTOS {
        return bad_table(format!("at most {MAX_BOX_PHOTOS} photos"));
    }
    let mut t = MaskTable {
        covered: vec![0; labels.len()],
        labels,
        colours,
        ..MaskTable::default()
    };
    for photo in photos {
        go_on(watch)?;
        let Some(mask) = masks.get(&stem(&photo)) else {
            t.missing.push(photo);
            continue;
        };
        let raw = files.read(mask, MAX_PHOTO_BYTES)?;
        let classes = read_mask(&raw, &t.colours, side)
            .and_then(|classes| same_shape(files, &photo, &raw).map(|()| classes))
            .map_err(|e| Error::Table(format!("{mask}: {e}")))?;
        for (i, covered) in t.covered.iter_mut().enumerate() {
            *covered += usize::from(classes.iter().any(|&c| usize::from(c) == i + 1));
        }
        t.photos.push(photo);
        t.masks.push(classes);
    }
    if t.photos.is_empty() {
        return bad_table(
            "no photo has a mask; put a mask for each photo in the masks folder, with the \
             photo's name, like masks/photo1.png for photo1.jpg",
        );
    }
    if t.covered.iter().all(|&n| n == 0) {
        return bad_table(
            "every mask is black, so there is nothing to outline; paint each thing in the \
             colour labels.csv gives it",
        );
    }
    Ok(t)
}

/// Reads which colour is which kind of thing. Black is nothing, and may be
/// left out.
pub fn read_colours(name: &str, table: &[u8]) -> Result<(Vec<String>, Vec<Colour>)> {
    let mut r = rows(table);
    let Read::Record(header) = r.read() else {
        return bad_table(format!("{name} is empty"));
    };
    let (Some(at_colour), Some(at_what)) = (column(&header, COLOUR), column(&header, WHAT)) else {
        return bad_table(format!(
            "{name} needs a colour and a what column, like #ff0000,crack"
        ));
    };
    let (mut labels, mut colours): (Vec<String>, Vec<Colour>) = (Vec::new(), Vec::new());
    for line in 2.. {
        let row = match r.read() {
            Read::Record(row) => row,
            Read::Broken(e) => return bad_table(format!("line {line} of {name}: {e}")),
            Read::End => break,
        };
        let (Some(written), Some(_)) = (row.get(at_colour), row.get(at_what)) else {
            continue;
        };
        let what = cell(&row, at_what);
        if what.is_empty() && written.trim().is_empty() {
            continue;
        }
        let Some(colour) = parse_colour(written) else {
            let written = go_quote(written);
            return bad_table(format!(
                "line {line} of {name}: {written} isn't a colour; write it like #ff0000 or 255 0 0"
            ));
        };
        if colour == [0; 3] {
            continue;
        }
        if what.is_empty() {
            return bad_table(format!("line {line} of {name} says no what for its colour"));
        }
        if labels.iter().any(|l| l == what) {
            return bad_table(format!(
                "{name} names {what} twice; give each kind of thing one colour"
            ));
        }
        if colours.contains(&colour) {
            let written = written.trim();
            return bad_table(format!(
                "{name} gives two kinds of thing the colour {written}"
            ));
        }
        // Said here, not after the last line: each is looked for among all
        // that came before, which would take hours for a million of them.
        if labels.len() == MAX_LABELS {
            return bad_table(format!("at most {MAX_LABELS} kinds of thing"));
        }
        labels.push(what.to_owned());
        colours.push(colour);
    }
    if labels.is_empty() {
        return bad_table(format!(
            "{name} names no colour but black; add a row for each kind of thing, like \
             #ff0000,crack"
        ));
    }
    Ok((labels, colours))
}

/// Reads a colour as people write one: #ff0000, ff0000, #f00, 255 0 0,
/// 255,0,0 or rgb(255, 0, 0).
fn parse_colour(s: &str) -> Option<Colour> {
    let s = s.trim();
    let hex = s.strip_prefix('#').unwrap_or(s);
    if hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        let digit = |i| u8::from_str_radix(hex.get(i..=i)?, 16).ok();
        let pair = |i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
        match hex.len() {
            3 => return Some([digit(0)? * 17, digit(1)? * 17, digit(2)? * 17]),
            6 => return Some([pair(0)?, pair(2)?, pair(4)?]),
            _ => {}
        }
    }
    let mut parts = s
        .trim_matches(|c| "()rgbRGB".contains(c))
        .split([',', ' ', ';', '/'])
        .filter(|p| !p.is_empty())
        .map(|p| p.parse::<u8>().ok());
    let colour = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(colour)
}

/// How far a mask's colour may be from the one it is read as, squared, as
/// JPG smears the colours it saves.
const FAR: i32 = 3 * 60 * 60;

/// Reads a mask as the classes of `side` dots each way: each takes the nearest
/// colour's. More than a few dots of a colour nobody named are an error,
/// so a colour left out of labels.csv doesn't pass for another.
pub fn read_mask(file: &[u8], colours: &[Colour], side: usize) -> Result<Vec<u8>, String> {
    let picture =
        Picture::open(file).map_err(|_| "can't be read as a PNG, JPG or GIF".to_owned())?;
    let (w, h) = picture.size();
    if w == 0 || h == 0 {
        return Err("is empty".into());
    }
    let away = |a: Colour, b: Colour| {
        let square = |(x, y)| (i32::from(x) - i32::from(y)).pow(2);
        a.into_iter().zip(b).map(square).sum::<i32>()
    };
    // The middle of each dot of the small mask, in the mask's own.
    let at = |i: usize, size: usize| (2 * i + 1) * size / (2 * side);
    let mut out = Vec::with_capacity(side * side);
    let mut unnamed: HashMap<Colour, usize> = HashMap::new();
    for y in 0..side {
        for x in 0..side {
            let colour = picture.colour(at(x, w), at(y, h));
            let (mut best, mut distance) = (0u8, away(colour, [0; 3]));
            for (class, &c) in (1u8..=u8::MAX).zip(colours) {
                let d = away(colour, c);
                if d < distance {
                    (best, distance) = (class, d);
                }
            }
            if distance > FAR {
                *unnamed.entry(colour).or_default() += 1;
            }
            out.push(best);
        }
    }
    let mut unnamed: Vec<(usize, Colour)> = unnamed.into_iter().map(|(c, n)| (n, c)).collect();
    unnamed.sort_unstable();
    match unnamed.last() {
        Some(&(n, [r, g, b])) if n * 100 >= side * side => Err(format!(
            "uses the colour #{r:02x}{g:02x}{b:02x}, which labels.csv doesn't name; add it, or \
             paint it in a colour that is there"
        )),
        _ => Ok(out),
    }
}

/// Fails when a mask isn't the shape of its photo, as then it was painted
/// over another. A photo that can't be read is left to be skipped later.
fn same_shape(files: &dyn Files, photo: &str, mask: &[u8]) -> Result<(), String> {
    let photo = files.read(photo, MAX_PHOTO_BYTES).ok();
    let (Some((pw, ph)), Some((mw, mh))) = (photo.and_then(|b| media::size(&b)), media::size(mask))
    else {
        return Ok(());
    };
    if ph == 0 || mh == 0 {
        return Ok(());
    }
    let (p, m) = (pw as f64 / ph as f64, mw as f64 / mh as f64);
    if (p - m).abs() / p > 0.02 {
        return Err(format!(
            "is {mw}×{mh} but its photo is {pw}×{ph}; a mask must be the shape of its photo"
        ));
    }
    Ok(())
}

/// Reads the photos of a ZIP and their masks, shuffled the same way for the
/// same seed, with the hold_out share of them kept aside. The last of them are
/// left out where there isn't room for all.
pub fn load(
    files: &dyn Files,
    hold_out: f64,
    seed: u64,
    sees: Sees,
    watch: &dyn Watch,
) -> Result<Loaded> {
    let t = read_masks(files, sees.side, watch)?;
    let mut photos: Vec<(String, Vec<u8>)> = t.photos.into_iter().zip(t.masks).collect();
    Rand::new(Pcg::new(seed, 0x6d61_736b)).shuffle(&mut photos);
    let all = photos.len();
    let mut b = Boxed::new(sees.side);
    b.start = sees.start;
    let takes = takes(t.labels.len(), b.start.is_some());
    photos.truncate(fit(all, 4 * b.dots(), takes, watch));
    let count = photos.len();
    // Each mask is let go once it is laid out for teaching, so that the
    // masks are held once, and what they and the photos take is reserved
    // as it is rather than grown into.
    b.masks.reserve_exact(b.dots() * count);
    let mut skipped = t.missing.len();
    for (photo, mask) in photos {
        go_on(watch)?;
        let read = files.read(&photo, MAX_PHOTO_BYTES).ok();
        match read.and_then(|photo| scene(&photo, b.side).ok()) {
            Some(photo) if photo.width > 0 && photo.height > 0 => {
                if let Some(all) = photo.pixels.len().checked_mul(count) {
                    b.pixels
                        .reserve_exact(all.saturating_sub(b.pixels.capacity()));
                }
                b.pixels.extend_from_slice(&photo.pixels);
                b.masks.extend_from_slice(&mask);
                b.truth.push(Vec::new());
            }
            _ => skipped += 1,
        }
    }
    if b.photos() < MIN_PHOTOS {
        return bad_table(format!(
            "only {} photos with a mask could be read; at least {MIN_PHOTOS} are needed",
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
const SEEN: (usize, usize) = (3000, 8);
const READY_SEEN: (usize, usize) = (1500, 3);

/// Teaches a model that outlines things, keeping the hold_out share of the
/// photos aside to score it on.
pub fn outline(files: &dyn Files, hold_out: f64, sees: Sees, watch: &dyn Watch) -> Result<Scenes> {
    let seen = sees.seen(SEEN, READY_SEEN);
    let l = load(files, hold_out, SEED, sees, watch)?;
    let epochs = epochs(l.photos.photos() - l.photos.held, seen);
    let scored = learn(&OUTLINER, &l.photos, epochs, watch)?;
    finish(scored, None, &l)
}
