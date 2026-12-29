// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Photos and sounds as the numbers models read (Go's
//! internal/schema/photo.go and sound.go).

use std::io::Cursor;

use ferrostat::audio::Clip;
use image::{DynamicImage, ImageReader};

/// The width and height every photo is shrunk to: a model sees its red,
/// green and blue dots in turn.
pub const PHOTO_SIZE: usize = 48;
pub const PHOTO_PIXELS: usize = 3 * PHOTO_SIZE * PHOTO_SIZE;
/// The width and height a photo to find things in is stretched to, whole.
pub const SCENE_SIZE: usize = 128;
pub const SCENE_PIXELS: usize = 3 * SCENE_SIZE * SCENE_SIZE;
/// Every sound is read as one second at this many samples a second.
pub const SOUND_RATE: u32 = 16_000;
pub const SOUND_SAMPLES: usize = 16_000;

/// The most bytes of a photo or a sound.
pub const MAX_BYTES: usize = 20 << 20;
const MAX_DOTS: u64 = 50_000_000;

/// Why a file can't be read, as the Go server words it.
#[derive(Clone, Debug, PartialEq)]
pub struct Unreadable(pub String);

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unreadable {}

const NOT_PHOTO: &str = "schema: not a JPG, PNG or GIF photo";
const NOT_SOUND: &str = "schema: not a WAV sound";

/// Reads a JPG, PNG or GIF whole, once its size is known to be sound.
pub fn decode(b: &[u8]) -> Result<DynamicImage, Unreadable> {
    let not = || Unreadable(NOT_PHOTO.into());
    if b.len() > MAX_BYTES {
        return Err(Unreadable(format!(
            "{NOT_PHOTO}: bigger than {} MB",
            MAX_BYTES >> 20
        )));
    }
    let open = || {
        ImageReader::new(Cursor::new(b))
            .with_guessed_format()
            .map_err(|_| not())
    };
    let (w, h) = open()?.into_dimensions().map_err(|_| not())?;
    if u64::from(w) * u64::from(h) > MAX_DOTS {
        return Err(Unreadable(format!("{NOT_PHOTO}: more than 50 megapixels")));
    }
    open()?.decode().map_err(|_| not())
}

/// Reads a JPG, PNG or GIF: the middle square of the photo, shrunk to
/// [`PHOTO_PIXELS`] bytes.
pub fn photo(b: &[u8]) -> Result<Vec<u8>, Unreadable> {
    let img = decode(b)?;
    let (w, h) = (img.width() as usize, img.height() as usize);
    let side = w.min(h);
    Ok(shrink(
        &img,
        ((w - side) / 2, (h - side) / 2),
        (side, side),
        PHOTO_SIZE,
    ))
}

/// A photo to find things in.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    /// The whole photo, stretched to [`SCENE_PIXELS`] bytes.
    pub pixels: Vec<u8>,
    /// The photo's own width and height.
    pub width: usize,
    pub height: usize,
}

/// Reads a JPG, PNG or GIF to find things in.
pub fn scene(b: &[u8]) -> Result<Scene, Unreadable> {
    let img = decode(b)?;
    let (width, height) = (img.width() as usize, img.height() as usize);
    Ok(Scene {
        pixels: shrink(&img, (0, 0), (width, height), SCENE_SIZE),
        width,
        height,
    })
}

/// A dot as Go's image package gives it: 16 bits a colour, dimmed by how
/// see-through it is.
fn dot(img: &DynamicImage, x: u32, y: u32) -> [u64; 3] {
    let wide = |v: u8| u64::from(v) * 0x101;
    let plain = |p: [u8; 3]| p.map(wide);
    let dim = |p: [u8; 3], a: u8| p.map(|v| wide(v) * u64::from(a) / 0xff);
    match img {
        DynamicImage::ImageLuma8(i) => plain([i.get_pixel(x, y).0[0]; 3]),
        DynamicImage::ImageLumaA8(i) => {
            let [l, a] = i.get_pixel(x, y).0;
            dim([l; 3], a)
        }
        DynamicImage::ImageRgb8(i) => plain(i.get_pixel(x, y).0),
        DynamicImage::ImageRgba8(i) => {
            let [r, g, b, a] = i.get_pixel(x, y).0;
            dim([r, g, b], a)
        }
        DynamicImage::ImageLuma16(i) => [u64::from(i.get_pixel(x, y).0[0]); 3],
        DynamicImage::ImageLumaA16(i) => {
            let [l, a] = i.get_pixel(x, y).0;
            [u64::from(l) * u64::from(a) / 0xffff; 3]
        }
        DynamicImage::ImageRgb16(i) => i.get_pixel(x, y).0.map(u64::from),
        DynamicImage::ImageRgba16(i) => {
            let [r, g, b, a] = i.get_pixel(x, y).0;
            [r, g, b].map(|v| u64::from(v) * u64::from(a) / 0xffff)
        }
        other => {
            use image::GenericImageView;
            let [r, g, b, a] = other.get_pixel(x, y).0;
            dim([r, g, b], a)
        }
    }
}

/// Averages the part of img at from, of the given size, down to size by
/// size, as red, green and blue planes of bytes.
fn shrink(
    img: &DynamicImage,
    from: (usize, usize),
    (w, h): (usize, usize),
    size: usize,
) -> Vec<u8> {
    let plane = size * size;
    let mut out = vec![0u8; 3 * plane];
    if w == 0 || h == 0 {
        return out;
    }
    let (reds, rest) = out.split_at_mut(plane);
    let (greens, blues) = rest.split_at_mut(plane);
    let dots = reds.iter_mut().zip(greens).zip(blues);
    for (i, ((red, green), blue)) in dots.enumerate() {
        let (px, py) = (i % size, i / size);
        let (ya, yb) = (from.1 + py * h / size, from.1 + (py + 1) * h / size);
        let (xa, xb) = (from.0 + px * w / size, from.0 + (px + 1) * w / size);
        let (yb, xb) = (yb.max(ya + 1), xb.max(xa + 1));
        // At most 8 by 8 samples of the box are averaged, enough for a
        // smooth result without visiting every dot of a big photo.
        let (sx, sy) = (((xb - xa) / 8).max(1), ((yb - ya) / 8).max(1));
        let (mut sum, mut n) = ([0u64; 3], 0u64);
        for y in (ya..yb).step_by(sy) {
            for x in (xa..xb).step_by(sx) {
                for (s, v) in sum.iter_mut().zip(dot(img, x as u32, y as u32)) {
                    *s += v;
                }
                n += 1;
            }
        }
        let [r, g, b] = sum.map(|s| ((s / n.max(1)) >> 8) as u8);
        (*red, *green, *blue) = (r, g, b);
    }
    out
}

/// A photo whose dots are looked at one by one, such as a mask painted
/// over another.
pub struct Picture(DynamicImage);

impl Picture {
    /// Reads a JPG, PNG or GIF.
    pub fn open(b: &[u8]) -> Result<Picture, Unreadable> {
        decode(b).map(Picture)
    }

    /// Its width and height.
    pub fn size(&self) -> (usize, usize) {
        (self.0.width() as usize, self.0.height() as usize)
    }

    /// The red, green and blue of a dot; black outside of it.
    pub fn colour(&self, x: usize, y: usize) -> [u8; 3] {
        let (w, h) = self.size();
        if x >= w || y >= h {
            return [0; 3];
        }
        dot(&self.0, x as u32, y as u32).map(|v| (v >> 8) as u8)
    }
}

/// The width and height of a JPG, PNG or GIF, from its first bytes.
pub fn size(b: &[u8]) -> Option<(usize, usize)> {
    let reader = ImageReader::new(Cursor::new(b))
        .with_guessed_format()
        .ok()?;
    let (w, h) = reader.into_dimensions().ok()?;
    Some((w as usize, h as usize))
}

/// A photo's bytes as numbers from 0 to 1.
pub fn floats(pixels: &[u8]) -> Vec<f32> {
    pixels.iter().map(|&v| f32::from(v) / 255.0).collect()
}

/// Reads a WAV file as [`SOUND_SAMPLES`] samples: a longer sound keeps its
/// middle second, a shorter one is padded with silence.
pub fn sound(b: &[u8]) -> Result<Vec<i16>, Unreadable> {
    if b.len() > MAX_BYTES {
        return Err(Unreadable(format!(
            "{NOT_SOUND}: bigger than {} MB",
            MAX_BYTES >> 20
        )));
    }
    let not = |e: ferrostat::StatError| Unreadable(format!("{NOT_SOUND}: {e}"));
    let mut clip = Clip::read_wav(b).map_err(not)?;
    // Only the middle second is kept, so only it, and a little either side
    // for the filter that changes the rate, is worked on.
    let rate = clip.rate as usize;
    let keep = rate + rate / 10;
    if clip.samples.len() > keep {
        let start = (clip.samples.len() - keep) / 2;
        clip.samples = clip
            .samples
            .get(start..start + keep)
            .unwrap_or_default()
            .to_vec();
    }
    let clip = clip.resample(SOUND_RATE).map_err(not)?.fit(SOUND_SAMPLES);
    Ok(clip
        .samples
        .iter()
        .map(|v| (f64::from(v.clamp(-1.0, 1.0)) * f64::from(i16::MAX)).round() as i16)
        .collect())
}

/// Samples as numbers from -1 to 1.
pub fn sound_floats(samples: &[i16]) -> Vec<f32> {
    samples
        .iter()
        .map(|&s| f32::from(s) / f32::from(i16::MAX))
        .collect()
}
