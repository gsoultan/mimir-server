// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Models the Go server taught, one of each kind in testdata/models, opened
//! here and asked what the Go server was asked.
//!
//! MIMIR_FIXTURES names a folder of more of them, those too big to keep
//! with the code, and ONLY the kinds to ask, parted by commas.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use common::{all, Fixture};
use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder, Rgb, RgbImage};
use mimir_arch::ask::{encode, Files};
use mimir_arch::kinds::auto::softmax;
use mimir_arch::media::{decode, PHOTO_SIZE, SCENE_SIZE};
use mimir_arch::registry::{self, output};
use mimir_arch::{open, Learner};

/// The photo of a question as the Go server showed it to f's model: every dot the
/// mean of at most 8 by 8 of those it stands for, each dimmed by how see-through it
/// is. Photos are shrunk with more care now, so a large one looks a little
/// different. A file that can't be read stays as it is.
fn shown_by_go(f: &Fixture, photo: &[u8]) -> Vec<u8> {
    let whole = f.arch.input == registry::input::SCENE;
    let size = if whole { SCENE_SIZE } else { PHOTO_SIZE };
    let Ok(img) = decode(photo) else {
        return photo.to_vec();
    };
    let img = img.to_rgba8();
    let (w, h) = (img.width() as usize, img.height() as usize);
    let (wide, high) = if whole { (w, h) } else { (w.min(h), w.min(h)) };
    let (left, top) = ((w - wide) / 2, (h - high) / 2);
    // Where the dots of the photo lie that one of those shown stands for, and how
    // many are skipped between two that are looked at.
    let part = |i: u32, first: usize, all: usize| {
        let (from, to) = (i as usize * all / size, (i as usize + 1) * all / size);
        let to = to.max(from + 1);
        (first + from..first + to).step_by(((to - from) / 8).max(1))
    };
    let shown = RgbImage::from_fn(size as u32, size as u32, |x, y| {
        let (mut sum, mut n) = ([0u64; 3], 0);
        for y in part(y, top, high) {
            for x in part(x, left, wide) {
                let [r, g, b, opaque] = img.get_pixel(x as u32, y as u32).0;
                for (sum, v) in sum.iter_mut().zip([r, g, b]) {
                    *sum += u64::from(v) * 0x101 * u64::from(opaque) / 0xff;
                }
                n += 1;
            }
        }
        Rgb(sum.map(|sum| ((sum / n) >> 8) as u8))
    });
    let mut png = Vec::new();
    let size = (shown.width(), shown.height());
    PngEncoder::new(&mut png)
        .write_image(&shown, size.0, size.1, ExtendedColorType::Rgb8)
        .unwrap();
    png
}

/// How far f's model answers from the Go server, at most; an error when a
/// question can't be asked.
fn furthest(f: &Fixture) -> Result<f32, String> {
    let model = open(&f.arch, &f.spec, &f.model).map_err(|e| e.to_string())?;
    let mut most = 0f32;
    for (i, q) in f.asked.iter().enumerate() {
        let shown = shown_by_go(f, &q.file);
        let (photo, sound) = if f.kind_of_file_is_sound() {
            (&[][..], &q.file[..])
        } else {
            (&shown[..], &[][..])
        };
        let files = Files { photo, sound };
        let x = encode(&f.arch, &f.columns, &f.features, &q.fields, files);
        if !q.reason.is_empty() {
            let said = x.err().map(|e| e.to_string()).unwrap_or_default();
            if said != q.reason {
                return Err(format!("question {i}: {said:?}, not {:?}", q.reason));
            }
            continue;
        }
        let x = x.map_err(|e| format!("question {i}: {e}"))?;
        if !q.input.is_empty() && x != q.input {
            return Err(format!("question {i}: read as {x:?}, not {:?}", q.input));
        }
        let mut y = model.ask(&x).map_err(|e| format!("question {i}: {e}"))?;
        let mut go = q.output.clone();
        if f.arch.answers == output::CLASS {
            // Scores that say the same chances may differ by a constant.
            softmax(&mut y);
            softmax(&mut go);
        }
        if y.len() != go.len() {
            return Err(format!(
                "question {i}: {} numbers, not {}",
                y.len(),
                go.len()
            ));
        }
        for (y, go) in y.iter().zip(&go) {
            let off = if *go <= -1e29 && !y.is_finite() {
                0.0
            } else {
                (y - go).abs() / go.abs().max(1.0)
            };
            if off.is_nan() {
                return Err(format!("question {i}: {y}, not {go}"));
            }
            most = most.max(off);
        }
    }
    Ok(most)
}

/// How far off a kind may be: little more than rounding, but for nearest
/// neighbours, whose distances Go took as the difference of two larger
/// numbers, and photos and sounds, which the two read a shade apart.
fn allowed(f: &Fixture) -> f32 {
    match f.arch.name.as_str() {
        "number-knn" | "table-knn" => 1e-2,
        _ if f.asked.iter().any(|q| !q.file.is_empty()) => 2e-2,
        _ => 2e-4,
    }
}

#[test]
fn answers() {
    let mut wrong = Vec::new();
    let mut asked = 0;
    for f in all() {
        if f.arch.file {
            continue; // opened by the runtime, not as weights
        }
        asked += 1;
        let learned = Learner::of(&f.arch.name).is_some();
        match furthest(&f) {
            Ok(off) if off <= allowed(&f) => println!("{}: {off:e}", f.arch.name),
            Ok(off) => wrong.push(format!(
                "{} is off by {off} (learned: {learned})",
                f.arch.name
            )),
            Err(e) => wrong.push(format!("{}: {e}", f.arch.name)),
        }
    }
    assert!(asked > 0, "no models to ask");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
