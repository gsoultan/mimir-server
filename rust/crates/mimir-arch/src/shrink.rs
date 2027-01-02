// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Photos and sounds made smaller, when they are large together: a model looks
//! at a photo of a phone much smaller than it is, and listens to one second of
//! a sound. The web app does the same with photos before it sends them
//! (web/src/lib/shrink.ts).

use ferrostat::audio::Clip;
use ferrostat::vision::{Image, Resizer};
use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ExtendedColorType};

use crate::media::{decode, rgb_of, sound, sound_floats, SOUND_RATE};

/// How long the longer side of a photo may be, the best first. The shorter
/// side of the last is still more than any model looks at.
pub const SIDES: [usize; 3] = [1024, 640, 448];

/// How well a JPG keeps a photo, of 100.
const QUALITY: u8 = 90;

/// A photo as a JPG with its longer side at most each of `sides` long; None
/// where that isn't any smaller than `b`, or `b` can't be read.
pub fn photo(b: &[u8], sides: &[usize]) -> Vec<Option<Vec<u8>>> {
    let none = || vec![None; sides.len()];
    let Ok(whole) = decode(b) else {
        return none();
    };
    let (w, h) = (whole.width() as usize, whole.height() as usize);
    let rgb = match whole {
        DynamicImage::ImageRgb8(rgb) => rgb.into_raw(),
        other => rgb_of(&other),
    };
    let Ok(whole) = Image::new(&rgb, w, h) else {
        return none();
    };
    let mut resizer = Resizer::new();
    (sides.iter())
        .map(|&side| at(&mut resizer, &whole, side).filter(|small| small.len() < b.len()))
        .collect()
}

/// The photo with its longer side that long, or as long as it is.
fn at(resizer: &mut Resizer, whole: &Image<'_>, side: usize) -> Option<Vec<u8>> {
    let long = whole.width().max(whole.height());
    let to = |n: usize| match long > side {
        true => ((n * side + long / 2) / long).max(1),
        false => n,
    };
    let (w, h) = (to(whole.width()), to(whole.height()));
    let mut out = Vec::new();
    let dots = if long > side {
        resizer.resize(whole, w, h, &mut out).ok()?;
        &out
    } else {
        whole.pixels()
    };
    let (wide, high) = (u32::try_from(w).ok()?, u32::try_from(h).ok()?);
    let mut jpg = Vec::with_capacity(w * h / 4);
    JpegEncoder::new_with_quality(&mut jpg, QUALITY)
        .encode(dots, wide, high, ExtendedColorType::Rgb8)
        .ok()?;
    Some(jpg)
}

/// The second of a sound that models listen to, as a WAV; None where that isn't
/// any smaller than `b`, or `b` can't be read.
pub fn second(b: &[u8]) -> Option<Vec<u8>> {
    let heard = sound(b).ok()?;
    let wav = Clip::new(sound_floats(&heard), SOUND_RATE).ok()?.to_wav();
    (wav.len() < b.len()).then_some(wav)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use std::io::Cursor;

    use image::{ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};

    use super::*;
    use crate::media::{photo_of, upright_size, SOUND_SAMPLES};

    fn png(img: impl Into<DynamicImage>) -> Vec<u8> {
        let mut b = Cursor::new(Vec::new());
        img.into().write_to(&mut b, ImageFormat::Png).unwrap();
        b.into_inner()
    }

    /// A photo with something on every dot, so that it is large.
    fn busy(w: u32, h: u32) -> Vec<u8> {
        png(RgbImage::from_fn(w, h, |x, y| {
            let v = |k: u32| ((x * k) ^ (y * 7)) as u8 / 4 + ((x * 255 / w) as u8) / 2;
            Rgb([v(3), v(5), v(11)])
        }))
    }

    #[test]
    fn a_photo_gets_as_small_as_it_may_be() {
        let b = busy(1200, 900);
        let made = photo(&b, &SIDES);
        let sizes: Vec<(usize, usize)> = (made.iter())
            .map(|m| upright_size(m.as_ref().unwrap()).unwrap())
            .map(|s| (s.width, s.height))
            .collect();
        assert_eq!(sizes, [(1024, 768), (640, 480), (448, 336)]);
        let bytes: Vec<usize> = made.iter().map(|m| m.as_ref().unwrap().len()).collect();
        assert!(bytes[0] > bytes[1] && bytes[1] > bytes[2] && b.len() > bytes[0]);
        // A model sees about the same.
        let (was, is) = (photo_of(&b, 48), photo_of(made[2].as_ref().unwrap(), 48));
        let (was, is) = (was.unwrap(), is.unwrap());
        let off: u32 = (was.iter().zip(&is))
            .map(|(a, b)| u32::from(a.abs_diff(*b)))
            .sum();
        assert!(off < 4 * was.len() as u32, "{off} in {} dots", was.len());
    }

    #[test]
    fn what_wouldn_t_be_smaller_stays() {
        let small = photo(&png(RgbImage::new(8, 8)), &SIDES);
        assert_eq!(small, [None, None, None]);
        assert_eq!(photo(b"not a photo", &[448]), [None]);
        assert_eq!(photo(&[], &[]), Vec::<Option<Vec<u8>>>::new());
        // One long side only: the other never goes to nothing.
        let line = photo(&busy(3000, 2), &[448]);
        let line = upright_size(line[0].as_ref().unwrap()).unwrap();
        assert_eq!((line.width, line.height), (448, 1));
    }

    #[test]
    fn what_is_see_through_is_dark_as_models_see_it() {
        let glass = RgbaImage::from_fn(900, 900, |x, y| {
            let on = if (x ^ y) & 1 == 0 { 255 } else { 250 };
            Rgba([on, on, on, if x < 450 { 0 } else { 255 }])
        });
        let b = png(glass);
        let made = photo(&b, &[448]).pop().flatten().unwrap();
        let (was, is) = (photo_of(&b, 48).unwrap(), photo_of(&made, 48).unwrap());
        assert!(was[2] < 10 && is[2] < 10 && was[45] > 240 && is[45] > 240);
    }

    #[test]
    fn a_long_sound_keeps_the_second_models_hear() {
        let tone = |n: usize, rate: u32| {
            let at =
                |i: usize| (i as f32 * 440.0 / rate as f32 * std::f32::consts::TAU).sin() / 2.0;
            Clip::new((0..n).map(at).collect(), rate).unwrap().to_wav()
        };
        let long = tone(44_100 * 3, 44_100);
        let short = second(&long).unwrap();
        assert_eq!(short.len(), 44 + 2 * SOUND_SAMPLES);
        let (was, is) = (sound(&long).unwrap(), sound(&short).unwrap());
        assert!(was.iter().zip(&is).all(|(a, b)| a.abs_diff(*b) <= 1));
        assert_eq!(second(&short), None, "once is enough");
        assert_eq!(second(b"not a sound"), None);
    }
}
