// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The photos of a collection: read and shrunk for the photo search model,
//! and as the small JPG the console shows (`decodePhoto` and `shrinkTo` in
//! internal/api's media.go, and collection_media.go).

use std::io::Cursor;

use image::{DynamicImage, GenericImageView, ImageReader};
use mimir_runtime::Photo;

use crate::templates::jpeg::{encode, Rgba};

/// Go's `schema.MaxPhotoBytes`: the largest photo taken.
pub const MAX_BYTES: usize = 20 << 20;
/// The most dots of a photo.
const MAX_DOTS: u64 = 50_000_000;
/// The shorter side a photo is shrunk to before a model sees it: Go's
/// `photoSide`.
const SIDE: usize = 448;
/// The longer side of a photo's thumbnail: Go's `thumbSide`.
const THUMBNAIL: usize = 320;
/// How well a thumbnail is kept, from 1 to 100.
const QUALITY: i32 = 80;

/// Reads a JPG, PNG or GIF and shrinks it, by averaging, until its shorter
/// side is [`SIDE`]; `None` when it isn't one or is too big.
pub fn read(b: &[u8]) -> Option<Rgba> {
    if b.len() > MAX_BYTES {
        return None;
    }
    let open = || ImageReader::new(Cursor::new(b)).with_guessed_format().ok();
    let (w, h) = open()?.into_dimensions().ok()?;
    let dots = u64::from(w) * u64::from(h);
    if dots == 0 || dots > MAX_DOTS {
        return None;
    }
    let img = open()?.decode().ok()?;
    let size = (img.width() as usize, img.height() as usize);
    Some(shrink(size, |x, y| dot(&img, x as u32, y as u32), SIDE))
}

/// The photo as the model sees it.
pub fn seen(p: &Rgba) -> Photo {
    Photo {
        width: p.width,
        height: p.height,
        rgb: p
            .pix
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|&[r, g, b, _]| [r, g, b])
            .collect(),
    }
}

/// The photo's small JPG.
pub fn thumbnail(p: &Rgba) -> Vec<u8> {
    let (long, short) = (p.width.max(p.height), p.width.min(p.height));
    let side = (short * THUMBNAIL / long.max(1)).max(1);
    let at = |x, y| {
        let i = 4 * (y * p.width + x);
        let four = p.pix.get(i..).and_then(|rest| rest.first_chunk());
        four.copied().unwrap_or_default()
    };
    let mut small = shrink((p.width, p.height), at, side);
    // A JPG has no opacity: what is see-through is dimmed, as Go does.
    for [r, g, b, a] in small.pix.as_chunks_mut::<4>().0 {
        for c in [r, g, b] {
            *c = (u16::from(*c) * u16::from(*a) / 0xff) as u8;
        }
    }
    encode(&small, QUALITY)
}

/// The words of a photo's file name, as its passage's text: "red-dress_2.jpg"
/// is "red dress 2". Go's `photoWords`.
pub fn words(name: &str) -> String {
    let name = name
        .rfind('.')
        .and_then(|at| name.get(..at))
        .unwrap_or(name);
    let words: Vec<&str> = name
        .split(['-', '_', '.', ' '])
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        name.to_owned()
    } else {
        words.join(" ")
    }
}

/// A dot's red, green, blue and opacity, a byte each.
fn dot(img: &DynamicImage, x: u32, y: u32) -> [u8; 4] {
    let high = |v: u16| v.to_be_bytes()[0];
    match img {
        // Of 16 bits a colour the upper eight count, as in Go.
        DynamicImage::ImageLuma16(i) => {
            let l = high(i.get_pixel(x, y).0[0]);
            [l, l, l, 255]
        }
        DynamicImage::ImageLumaA16(i) => {
            let [l, a] = i.get_pixel(x, y).0.map(high);
            [l, l, l, a]
        }
        DynamicImage::ImageRgb16(i) => {
            let [r, g, b] = i.get_pixel(x, y).0.map(high);
            [r, g, b, 255]
        }
        DynamicImage::ImageRgba16(i) => i.get_pixel(x, y).0.map(high),
        i => i.get_pixel(x, y).0,
    }
}

/// The picture of size (w, h) whose dots `at` gives, with its shorter side
/// made `side` by averaging each block of dots, or as it is when that is no
/// longer. Go's `shrinkTo`.
fn shrink((w, h): (usize, usize), at: impl Fn(usize, usize) -> [u8; 4], side: usize) -> Rgba {
    let short = w.min(h);
    let small = short > side && side > 0;
    let (nw, nh) = if small {
        (w * side / short, h * side / short)
    } else {
        (w, h)
    };
    let mut out = Rgba::new(nw, nh);
    for y in 0..nh {
        for x in 0..nw {
            let c = if small {
                let rows = part(y, h, nh);
                average(&at, part(x, w, nw), rows)
            } else {
                at(x, y)
            };
            out.set(x, y, c);
        }
    }
    out
}

/// The dots of `all` that go into dot `i` of `n`: at least one.
fn part(i: usize, all: usize, n: usize) -> std::ops::Range<usize> {
    let from = i * all / n;
    from..((i + 1) * all / n).max(from + 1)
}

fn average(
    at: &impl Fn(usize, usize) -> [u8; 4],
    xs: std::ops::Range<usize>,
    ys: std::ops::Range<usize>,
) -> [u8; 4] {
    let n = (xs.len() * ys.len()).max(1) as u64;
    let mut sum = [0u64; 3];
    for y in ys {
        for x in xs.clone() {
            let [r, g, b, _] = at(x, y);
            for (s, c) in sum.iter_mut().zip([r, g, b]) {
                *s += u64::from(c);
            }
        }
    }
    let [r, g, b] = sum.map(|s| ((s + n / 2) / n) as u8);
    [r, g, b, 255]
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn png(img: &DynamicImage) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_large_photo_is_averaged_down() {
        // Each block of two by two dots is 10, 20, 30 and 41 red: 25.
        let img = image::RgbImage::from_fn(1200, 896, |x, y| {
            image::Rgb([[[10, 20], [30, 41]][y as usize % 2][x as usize % 2], 7, 9])
        });
        let p = read(&png(&img.into())).unwrap();
        assert_eq!((p.width, p.height), (600, 448));
        assert!(p.pix.chunks(4).all(|c| c == [25, 7, 9, 255]));
        let s = seen(&p);
        assert_eq!((s.width, s.height, s.rgb.len()), (600, 448, 3 * 600 * 448));
        assert_eq!(s.rgb[..4], [25, 7, 9, 25]);
        let small = image::load_from_memory(&thumbnail(&p)).unwrap();
        assert_eq!((small.width(), small.height()), (319, 238));
    }

    #[test]
    fn a_small_photo_stays_as_it_is() {
        let img = image::RgbaImage::from_pixel(5, 3, image::Rgba([200, 100, 0, 51]));
        let p = read(&png(&img.into())).unwrap();
        assert_eq!((p.width, p.height), (5, 3));
        assert_eq!(seen(&p).rgb[..3], [200, 100, 0]);
        let small = image::load_from_memory(&thumbnail(&p)).unwrap();
        let dimmed = small.get_pixel(2, 1).0;
        assert!(dimmed[0].abs_diff(40) < 6, "{dimmed:?}");
        let deep = image::ImageBuffer::from_pixel(2, 2, image::Luma([0x12ffu16]));
        assert_eq!(seen(&read(&png(&deep.into())).unwrap()).rgb, [0x12; 12]);
    }

    #[test]
    fn what_is_no_photo_is_refused() {
        assert!(read(b"").is_none());
        assert!(read(b"GIF89a").is_none());
        let whole = png(&image::RgbImage::new(9, 9).into());
        assert!(read(&whole[..whole.len() / 2]).is_none());
        assert!(read(&vec![0; MAX_BYTES + 1]).is_none());
    }

    #[test]
    fn words_of_a_name() {
        for (name, want) in [
            ("red-dress_2.jpg", "red dress 2"),
            ("Red  Dress.final.png", "Red Dress final"),
            ("---.jpg", "---"),
            (".jpg", ""),
            ("sun", "sun"),
        ] {
            assert_eq!(words(name), want);
        }
    }
}
