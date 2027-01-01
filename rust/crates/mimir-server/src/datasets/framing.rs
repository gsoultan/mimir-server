// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How the photos of an upload are framed, and the mistakes in it that cost a
//! model most: photos too small to see into, ends of photos a picture
//! classifier cuts off, photos taken at very different sizes, and boxes that
//! aren't in their photo's own pixels. Each is said in words, with what to
//! do about it.

use mimir_arch::media::{upright_size, Upright, MAX_BYTES, PHOTO_SIZE};
use mimir_teach::boxes::RawBox;
use mimir_training::archive::Archive;

use super::check::{plural, Check, WARN};

/// The most photos whose size is read; more are sampled evenly.
const MOST_READ: usize = 400;
/// How much longer than wide, or the other way round, a photo is before its
/// ends are worth a word.
const SQUARE_ENOUGH: f64 = 1.3;
/// How many times bigger the big photos are than the small ones before their
/// sizes are too far apart.
const SIZES_APART: f64 = 2.0;
/// How far past its photo's edge a box may go, in dots, as drawing tools round.
const SLACK: f64 = 2.0;
/// The fewest boxes that all in the top left of their photos say something.
const FEW_TOP_LEFT: usize = 8;

/// A photo of the upload and its size.
pub(super) struct Shot {
    pub name: String,
    pub size: Upright,
}

/// The sizes of some of the photos called names, evenly spread over them;
/// photos that can't be read are left out, as reading them says.
pub(super) fn sizes<'a>(zip: &Archive<'_>, names: impl IntoIterator<Item = &'a str>) -> Vec<Shot> {
    let names: Vec<&str> = names.into_iter().collect();
    let step = names.len().div_ceil(MOST_READ).max(1);
    names
        .iter()
        .step_by(step)
        .filter_map(|&name| {
            let b = zip.read(name, MAX_BYTES).ok()?;
            let size = upright_size(&b).ok()?;
            Some(Shot {
                name: name.to_owned(),
                size,
            })
        })
        .collect()
}

/// Notes on photos a picture classifier reads whole: the middle square of
/// each, shrunk to [`PHOTO_SIZE`] a side.
pub(super) fn check_photos(c: &mut Check, shots: &[Shot]) {
    too_small(c, shots, PHOTO_SIZE, "a picture classifier reads");
    let long: Vec<&Shot> = shots
        .iter()
        .filter(|s| ratio(s.size) > SQUARE_ENOUGH)
        .collect();
    if let Some(widest) = long
        .iter()
        .max_by(|a, b| ratio(a.size).total_cmp(&ratio(b.size)))
    {
        let cut = (1.0 - 1.0 / ratio(widest.size)) * 100.0;
        let what = plural(
            count(long.len()),
            "photo isn't square, so its ends are cut off.",
            "photos aren't square, so their ends are cut off.",
        );
        c.note(
            WARN,
            what,
            format!(
                "A picture classifier looks at the middle square of each photo. Of {}, {} by {} pixels, {:.0}% is cut away, half at each end, and a defect there is never seen. Crop the photos square around the part, or turn on Look closely, which keeps the whole photo.",
                widest.name, widest.size.width, widest.size.height, cut
            ),
        );
    }
    apart(c, shots);
}

/// Notes on photos things are found in, with boxes: each is read whole.
pub(super) fn check_scenes(c: &mut Check, shots: &[Shot], boxes: &[(&str, &[RawBox])]) {
    too_small(c, shots, PHOTO_SIZE, "a model reads");
    apart(c, shots);
    boxes_fit(c, shots, boxes);
}

/// A photo's longer side over its shorter one.
fn ratio(s: Upright) -> f64 {
    let (a, b) = (s.width.max(s.height), s.width.min(s.height).max(1));
    a as f64 / b as f64
}

/// Photos with a side shorter than `side`, which are blown up and blurred.
fn too_small(c: &mut Check, shots: &[Shot], side: usize, reads: &str) {
    let small: Vec<&Shot> = shots
        .iter()
        .filter(|s| s.size.width.min(s.size.height) < side)
        .collect();
    let Some(first) = small.first() else { return };
    let what = plural(
        count(small.len()),
        &format!("photo is smaller than {side} pixels a side."),
        &format!("photos are smaller than {side} pixels a side."),
    );
    c.note(
        WARN,
        what,
        format!(
            "{} is {} by {}. It is blown up to the {side} by {side} pixels {reads}, which blurs it. Upload the camera's own photos, not thumbnails or previews.",
            first.name, first.size.width, first.size.height
        ),
    );
}

/// Whether the photos were taken at very different sizes: shrunk to one
/// size, a thing then looks bigger in some than in others.
fn apart(c: &mut Check, shots: &[Shot]) {
    if shots.len() < 4 {
        return;
    }
    let mut sides: Vec<usize> = shots
        .iter()
        .map(|s| s.size.width.max(s.size.height))
        .collect();
    sides.sort_unstable();
    // The sizes most photos are between, leaving out a few odd ones.
    let at = |share: f64| {
        sides
            .get(((sides.len() - 1) as f64 * share).round() as usize)
            .copied()
    };
    let (Some(small), Some(big)) = (at(0.05), at(0.95)) else {
        return;
    };
    if (big as f64) < SIZES_APART * small.max(1) as f64 {
        return;
    }
    c.note(
        WARN,
        format!("The photos range from {small} to {big} pixels across."),
        "Shrunk to one size, the same scratch looks two or more times bigger in a small photo than in a big one, which makes it harder to learn. Take the photos the same way, with the same camera, distance and zoom, or crop them to the same part.",
    );
}

/// Whether the boxes are in their photos' own pixels: none past an edge,
/// and not all in the top left, as boxes drawn on a smaller copy are.
fn boxes_fit(c: &mut Check, shots: &[Shot], boxes: &[(&str, &[RawBox])]) {
    let mut past = 0;
    let mut first: Option<(&Shot, &RawBox)> = None;
    let (mut seen, mut top_left) = (0, 0);
    for (name, these) in boxes {
        let Some(shot) = shots.iter().find(|s| s.name == *name) else {
            continue;
        };
        let (w, h) = (shot.size.width as f64, shot.size.height as f64);
        for b in *these {
            seen += 1;
            if b.x2 <= w * 0.55 && b.y2 <= h * 0.55 {
                top_left += 1;
            }
            if b.x1 < -SLACK || b.y1 < -SLACK || b.x2 > w + SLACK || b.y2 > h + SLACK {
                past += 1;
                first.get_or_insert((shot, b));
            }
        }
    }
    if let Some((shot, b)) = first {
        let (w, h) = (shot.size.width, shot.size.height);
        let mut why = format!(
            "One in {} ends at {:.0}, {:.0}, but that photo is {w} by {h} pixels. Boxes are in the photo's own pixels, counted from its top left corner.",
            shot.name, b.x2, b.y2
        );
        let on_its_side = shot.size.turned && b.x2 <= h as f64 + SLACK && b.y2 <= w as f64 + SLACK;
        if on_its_side {
            why.push_str(" The camera saved this photo on its side and noted to turn it upright, and the box fits the photo as saved: draw the boxes on the photo the right way up, as mimir shows it.");
        } else {
            why.push_str(" They may have been drawn on a bigger copy of the photo.");
        }
        let what = plural(
            count(past),
            "box goes past the edge of its photo.",
            "boxes go past the edge of their photo.",
        );
        c.note(WARN, what, why);
    }
    if seen >= FEW_TOP_LEFT && top_left == seen {
        c.note(
            WARN,
            "Every box lies in the top left of its photo.",
            "They may be in the pixels of a smaller copy of each photo, such as one shrunk to half its size. Boxes are in the photo's own pixels, as it comes from the camera.",
        );
    }
}

fn count(n: usize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use mimir_api::mimir::v1 as pb;

    fn shot(name: &str, width: usize, height: usize, turned: bool) -> Shot {
        Shot {
            name: name.into(),
            size: Upright {
                width,
                height,
                turned,
            },
        }
    }

    fn titles(c: Check) -> Vec<String> {
        let d: pb::DataCheck = c.finish();
        d.notes.into_iter().map(|n| n.title).collect()
    }

    #[test]
    fn photos_that_are_cut_or_blurred_are_said() {
        let mut c = Check(pb::DataCheck::default());
        let shots = [
            shot("a.jpg", 640, 480, false),
            shot("b.jpg", 1600, 400, false),
            shot("c.jpg", 40, 40, false),
            shot("d.jpg", 600, 600, false),
        ];
        check_photos(&mut c, &shots);
        let t = titles(c);
        assert!(
            t.contains(&"1 photo is smaller than 48 pixels a side.".to_owned()),
            "{t:?}"
        );
        assert!(
            t.contains(&"2 photos aren't square, so their ends are cut off.".to_owned()),
            "{t:?}"
        );
        assert!(
            t.iter()
                .any(|t| t.starts_with("The photos range from 40 to 1600")),
            "{t:?}"
        );
    }

    #[test]
    fn photos_taken_alike_say_nothing() {
        let mut c = Check(pb::DataCheck::default());
        let shots: Vec<Shot> = (0..10)
            .map(|i| shot(&format!("{i}.jpg"), 600, 580, false))
            .collect();
        check_photos(&mut c, &shots);
        assert!(titles(c).is_empty());
    }

    #[test]
    fn boxes_not_in_the_photos_own_pixels_are_said() {
        let b = |x1: f64, y1: f64, x2: f64, y2: f64| RawBox {
            label: "scratch".into(),
            x1,
            y1,
            x2,
            y2,
        };
        // Drawn on the photo as saved, on its side.
        let shots = [shot("a.jpg", 300, 400, true)];
        let boxes = [b(300.0, 10.0, 390.0, 40.0)];
        let mut c = Check(pb::DataCheck::default());
        check_scenes(&mut c, &shots, &[("a.jpg", &boxes)]);
        let d = c.finish();
        assert_eq!(d.notes[0].title, "1 box goes past the edge of its photo.");
        assert!(
            d.notes[0].body.contains("on its side"),
            "{}",
            d.notes[0].body
        );
        // Drawn on a copy shrunk to half.
        let shots: Vec<Shot> = (0..8)
            .map(|i| shot(&format!("{i}.jpg"), 800, 600, false))
            .collect();
        let half = [b(100.0, 100.0, 140.0, 130.0)];
        let boxes: Vec<(&str, &[RawBox])> =
            shots.iter().map(|s| (s.name.as_str(), &half[..])).collect();
        let mut c = Check(pb::DataCheck::default());
        check_scenes(&mut c, &shots, &boxes);
        assert_eq!(titles(c), ["Every box lies in the top left of its photo."]);
    }
}
