// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Photos and sounds as the numbers models read.

use std::io::Cursor;

use ferrostat::audio::Clip;
use ferrostat::vision::{Image, Resizer};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader};

/// The width and height every photo is shrunk to: a model sees its red,
/// green and blue dots in turn.
pub const PHOTO_SIZE: usize = 48;
pub const PHOTO_PIXELS: usize = 3 * PHOTO_SIZE * PHOTO_SIZE;
/// The width and height of the photos a network taught on ImageNet before
/// reads. It learned from ones of 224; at 160 it does as well on a few
/// hundred photos, in half the time.
pub const PICTURE_SIZE: usize = 160;
/// The width and height a photo to find things in was stretched to, whole, for
/// models from before.
pub const SCENE_SIZE: usize = 128;
pub const SCENE_PIXELS: usize = 3 * SCENE_SIZE * SCENE_SIZE;
/// The same for models taught now, which make more of a larger photo.
pub const WIDE_SCENE_SIZE: usize = 192;
/// A model that says it reads one of more dots each way than this is broken.
pub const MOST_SCENE_SIZE: usize = 1024;
/// Every sound is read as one second at this many samples a second.
pub const SOUND_RATE: u32 = 16_000;
pub const SOUND_SAMPLES: usize = 16_000;

/// The most bytes of a photo or a sound.
pub const MAX_BYTES: usize = 20 << 20;
const MAX_DOTS: u64 = 50_000_000;

/// Why a file can't be read.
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

/// How a photo is made into what a model reads: a question's as those were that
/// the model learned from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shown {
    /// As the camera saved it, often on its side, each dot the average of a few of
    /// those it stands for. So the Go server showed them, up to version 0.7.1.
    #[default]
    AsSaved,
    /// Upright, and every dot of it counts.
    Upright,
}

impl Shown {
    /// The number that stands for it where models are kept.
    pub fn number(self) -> i32 {
        match self {
            Shown::AsSaved => 0,
            Shown::Upright => 1,
        }
    }

    /// What a number stands for; one that stands for nothing was never given to a
    /// model.
    pub fn of(number: i32) -> Shown {
        match number {
            1 => Shown::Upright,
            _ => Shown::AsSaved,
        }
    }

    /// The middle square of a photo, `side` dots each way (see [`photo_of`]).
    pub fn photo(self, b: &[u8], side: usize) -> Result<Vec<u8>, Unreadable> {
        match self {
            Shown::AsSaved => {
                let (img, _) = opened(b)?;
                let (w, h) = (img.width() as usize, img.height() as usize);
                let own = w.min(h);
                Ok(averaged(
                    &img,
                    ((w - own) / 2, (h - own) / 2),
                    (own, own),
                    side,
                ))
            }
            Shown::Upright => photo_of(b, side),
        }
    }

    /// The whole of a photo to find things in, stretched to `side` dots each way.
    pub fn scene(self, b: &[u8], side: usize) -> Result<Vec<u8>, Unreadable> {
        match self {
            Shown::AsSaved => {
                let (img, _) = opened(b)?;
                let whole = (img.width() as usize, img.height() as usize);
                Ok(averaged(&img, (0, 0), whole, side))
            }
            Shown::Upright => Ok(scene(b, side)?.pixels),
        }
    }
}

/// Reads a JPG, PNG or GIF whole, once its size is known to be sound, and
/// turns it the way up the camera said it was held.
pub fn decode(b: &[u8]) -> Result<DynamicImage, Unreadable> {
    let (mut img, turn) = opened(b)?;
    img.apply_orientation(turn);
    Ok(img)
}

/// Reads a JPG, PNG or GIF as it was saved, and how it is to be turned.
fn opened(b: &[u8]) -> Result<(DynamicImage, Orientation), Unreadable> {
    let not = || Unreadable(NOT_PHOTO.into());
    if b.len() > MAX_BYTES {
        return Err(Unreadable(format!(
            "{NOT_PHOTO}: bigger than {} MB",
            MAX_BYTES >> 20
        )));
    }
    let mut decoder = ImageReader::new(Cursor::new(b))
        .with_guessed_format()
        .map_err(|_| not())?
        .into_decoder()
        .map_err(|_| not())?;
    let (w, h) = decoder.dimensions();
    if u64::from(w) * u64::from(h) > MAX_DOTS {
        return Err(Unreadable(format!("{NOT_PHOTO}: more than 50 megapixels")));
    }
    let turn = turn_of(&mut decoder);
    let img = DynamicImage::from_decoder(decoder).map_err(|_| not())?;
    Ok((img, turn))
}

/// A photo's size, the right way up, and whether the camera's note turned
/// it a quarter round to be so, read from its first bytes alone.
pub fn upright_size(b: &[u8]) -> Result<Upright, Unreadable> {
    let not = || Unreadable(NOT_PHOTO.into());
    let mut decoder = ImageReader::new(Cursor::new(b))
        .with_guessed_format()
        .map_err(|_| not())?
        .into_decoder()
        .map_err(|_| not())?;
    let (w, h) = decoder.dimensions();
    let turned = swaps_sides(turn_of(&mut decoder));
    let (w, h) = (w as usize, h as usize);
    Ok(match turned {
        true => Upright {
            width: h,
            height: w,
            turned,
        },
        false => Upright {
            width: w,
            height: h,
            turned,
        },
    })
}

/// What [`upright_size`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Upright {
    pub width: usize,
    pub height: usize,
    /// The camera saved it on its side and noted the turn.
    pub turned: bool,
}

/// How a photo is to be turned to be the right way up, from the camera's
/// note (EXIF) of how it was held. Phones save a photo as the sensor saw it
/// and only note the turn, which every viewer makes; a note that can't be
/// read is taken as none, as viewers take it.
fn turn_of(decoder: &mut impl ImageDecoder) -> Orientation {
    decoder.orientation().unwrap_or(Orientation::NoTransforms)
}

/// Whether a photo turned this way has its width and height swapped.
fn swaps_sides(turn: Orientation) -> bool {
    matches!(
        turn,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

/// Reads a JPG, PNG or GIF: the middle square of the photo, shrunk to
/// [`PHOTO_PIXELS`] bytes.
///
/// Training and answers both read photos through here, so a model always
/// sees them the same way. The shorter side is resized to [`PHOTO_SIZE`]
/// and the ends of the longer cut off. The filter is bicubic and widens as
/// the photo shrinks, so every dot of it counts: on Imagenette at 48 by 48
/// it taught networks better than nearest-neighbour, bilinear or bicubic of
/// a fixed width, and than the averages of a few dots used before.
pub fn photo(b: &[u8]) -> Result<Vec<u8>, Unreadable> {
    photo_of(b, PHOTO_SIZE)
}

/// The same for a kind that reads photos of another size, `side` dots each
/// way (see [`Architecture::photo_size`](crate::Architecture::photo_size)).
pub fn photo_of(b: &[u8], side: usize) -> Result<Vec<u8>, Unreadable> {
    let img = decode(b)?;
    fitted(&img, |r, i, out| r.middle_square(i, side, out))
}

/// The most pieces a photo is cut into when it is looked at closely.
pub const MAX_PIECES: usize = 20_000;
/// How far apart pieces start: half a piece, so each part of a photo lies
/// whole inside one piece even when it is on another's edge.
pub const PIECE_STEP: usize = PHOTO_SIZE / 2;
/// The smallest and largest piece, in the photo's own dots.
pub const MIN_PIECE: usize = 16;
pub const MAX_PIECE: usize = 4096;

/// A photo cut into overlapping pieces, so a small thing in a big photo stays
/// big enough to see.
#[derive(Clone, Debug, PartialEq)]
pub struct Pieces {
    /// The photo, shrunk until a piece of it is [`PHOTO_SIZE`] dots a side: the
    /// red, green and blue of each dot, row by row. Cut up, it would take four
    /// times as much.
    small: Vec<u8>,
    /// How many dots wide it is, and where in it the corner of each piece is.
    wide: usize,
    corners: Vec<[usize; 2]>,
    /// Where each piece is, in the photo's own dots: left, top, width and
    /// height.
    pub places: Vec<[u32; 4]>,
    /// The photo's own width and height, turned upright.
    pub width: usize,
    pub height: usize,
}

impl Pieces {
    /// How many there are.
    pub fn len(&self) -> usize {
        self.places.len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }

    /// The i-th piece, [`PHOTO_PIXELS`] bytes as [`photo`] gives them; empty
    /// when there is none.
    pub fn piece(&self, i: usize) -> Vec<u8> {
        let Some(&[x, y]) = self.corners.get(i) else {
            return Vec::new();
        };
        let mut one = Vec::with_capacity(PHOTO_PIXELS);
        for row in y..y + PHOTO_SIZE {
            let from = 3 * (row * self.wide + x);
            one.extend_from_slice(&self.small[from..from + 3 * PHOTO_SIZE]);
        }
        planes(&one)
    }
}

/// Where pieces `PHOTO_SIZE` long start along a side `n` long: every
/// [`PIECE_STEP`], and the last against the end so none of it is missed.
fn starts(n: usize) -> Vec<usize> {
    if n <= PHOTO_SIZE {
        return vec![0];
    }
    let last = n - PHOTO_SIZE;
    let mut v: Vec<usize> = (0..last).step_by(PIECE_STEP).collect();
    v.push(last);
    v
}

/// How many pieces of `piece` dots a photo `w` by `h` is cut into.
pub fn piece_count(w: usize, h: usize, piece: usize) -> usize {
    let (nw, nh) = piece_sides(w, h, piece);
    starts(nw).len() * starts(nh).len()
}

/// The size a photo is resized to so that `piece` of its dots become
/// [`PHOTO_SIZE`]: never bigger than it is, unless it is smaller than a
/// piece.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn piece_sides(w: usize, h: usize, piece: usize) -> (usize, usize) {
    let scale = (PHOTO_SIZE as f64 / piece.max(1) as f64).min(1.0);
    let side = |n: usize| ((n as f64 * scale).round() as usize).max(PHOTO_SIZE);
    (side(w), side(h))
}

/// Reads a JPG, PNG or GIF and cuts it into pieces of `piece` of its own
/// dots, each shrunk to [`PHOTO_SIZE`] square, overlapping by half.
///
/// Fails when the photo would make more than [`MAX_PIECES`]: a bigger piece
/// or a photo cropped to what matters is needed then. A big photo makes
/// thousands, so a model learning from many takes some of each at a time.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub fn pieces(b: &[u8], piece: usize) -> Result<Pieces, Unreadable> {
    if !(MIN_PIECE..=MAX_PIECE).contains(&piece) {
        return Err(Unreadable(format!(
            "a piece is {MIN_PIECE} to {MAX_PIECE} dots a side"
        )));
    }
    let img = decode(b)?;
    let (width, height) = (img.width() as usize, img.height() as usize);
    let count = piece_count(width, height, piece);
    if count > MAX_PIECES {
        return Err(Unreadable(format!(
            "a photo of {width} by {height} dots makes {count} pieces of {piece}, more than {MAX_PIECES}; look for bigger things or crop the photos"
        )));
    }
    let (nw, nh) = piece_sides(width, height, piece);
    let rgb = rgb_of(&img);
    drop(img);
    let not = |e: ferrostat::StatError| Unreadable(format!("{NOT_PHOTO}: {e}"));
    let image = Image::new(&rgb, width, height).map_err(not)?;
    let mut small = Vec::new();
    Resizer::new()
        .resize(&image, nw, nh, &mut small)
        .map_err(not)?;
    let (sx, sy) = (width as f64 / nw as f64, height as f64 / nh as f64);
    let mut out = Pieces {
        small,
        wide: nw,
        corners: Vec::with_capacity(count),
        places: Vec::with_capacity(count),
        width,
        height,
    };
    for &y in &starts(nh) {
        for &x in &starts(nw) {
            out.corners.push([x, y]);
            let at = |v: usize, s: f64| (v as f64 * s).round() as u32;
            out.places.push([
                at(x, sx),
                at(y, sy),
                at(PHOTO_SIZE, sx).min(width as u32),
                at(PHOTO_SIZE, sy).min(height as u32),
            ]);
        }
    }
    Ok(out)
}

/// A photo to find things in.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    /// The whole photo, stretched to as many dots each way as were asked for.
    pub pixels: Vec<u8>,
    /// The photo's own width and height.
    pub width: usize,
    pub height: usize,
}

/// Reads a JPG, PNG or GIF to find things in, `side` dots each way.
pub fn scene(b: &[u8], side: usize) -> Result<Scene, Unreadable> {
    let img = decode(b)?;
    let (width, height) = (img.width() as usize, img.height() as usize);
    let pixels = fitted(&img, |r, i, out| r.resize(i, side, side, out))?;
    Ok(Scene {
        pixels,
        width,
        height,
    })
}

/// The part of img at `from`, of the given size, averaged down to `side` dots each
/// way, as red, green and blue planes of bytes: how photos were shrunk before
/// [`Resizer`] did it. At most 8 by 8 of the dots that one stands for are looked at.
fn averaged(
    img: &DynamicImage,
    (left, top): (usize, usize),
    (wide, high): (usize, usize),
    side: usize,
) -> Vec<u8> {
    // Where those dots lie along one side of the photo.
    let along = |i: usize, first: usize, all: usize| {
        let (from, to) = (i * all / side, (i + 1) * all / side);
        let to = to.max(from + 1);
        (first + from..first + to).step_by(((to - from) / 8).max(1))
    };
    let mut dots = Vec::with_capacity(3 * side * side);
    for row in 0..side {
        for column in 0..side {
            let (mut sum, mut n) = ([0u64; 3], 0u64);
            for y in along(row, top, high) {
                for x in along(column, left, wide) {
                    let own = dot(img, x as u32, y as u32);
                    sum.iter_mut().zip(own).for_each(|(sum, v)| *sum += v);
                    n += 1;
                }
            }
            dots.extend(sum.map(|sum| ((sum / n.max(1)) >> 8) as u8));
        }
    }
    planes(&dots)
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

/// The red, green and blue of every dot of img, row by row, dimmed by how
/// see-through each is, as Go's image package gives them.
pub(crate) fn rgb_of(img: &DynamicImage) -> Vec<u8> {
    if !img.color().has_alpha() {
        return img.to_rgb8().into_raw();
    }
    let (w, h) = (img.width(), img.height());
    let mut out = Vec::with_capacity(3 * w as usize * h as usize);
    for y in 0..h {
        for x in 0..w {
            out.extend(dot(img, x, y).map(|v| (v >> 8) as u8));
        }
    }
    out
}

/// Has `resize` shrink img with a [`Resizer`], and gives back what it wrote
/// as red, green and blue planes of bytes.
fn fitted(
    img: &DynamicImage,
    resize: impl FnOnce(&mut Resizer, &Image<'_>, &mut Vec<u8>) -> ferrostat::Result<()>,
) -> Result<Vec<u8>, Unreadable> {
    let not = |e: ferrostat::StatError| Unreadable(format!("{NOT_PHOTO}: {e}"));
    let rgb = rgb_of(img);
    let image = Image::new(&rgb, img.width() as usize, img.height() as usize).map_err(not)?;
    let mut dots = Vec::new();
    resize(&mut Resizer::new(), &image, &mut dots).map_err(not)?;
    Ok(planes(&dots))
}

/// Red, green and blue dot by dot as a plane of each.
fn planes(rgb: &[u8]) -> Vec<u8> {
    let (dots, _) = rgb.as_chunks::<3>();
    let mut out = Vec::with_capacity(rgb.len());
    for c in 0..3 {
        out.extend(dots.iter().map(|d| d[c]));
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

/// The width and height of a JPG, PNG or GIF, from its first bytes, once it
/// is turned the right way up as [`decode`] turns it.
pub fn size(b: &[u8]) -> Option<(usize, usize)> {
    let mut decoder = ImageReader::new(Cursor::new(b))
        .with_guessed_format()
        .ok()?
        .into_decoder()
        .ok()?;
    let (w, h) = decoder.dimensions();
    let (w, h) = if swaps_sides(turn_of(&mut decoder)) {
        (h, w)
    } else {
        (w, h)
    };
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use image::codecs::jpeg::JpegEncoder;
    use image::codecs::png::PngEncoder;
    use image::{ImageEncoder, RgbImage, Rgba, RgbaImage};

    /// The camera's note that the photo is to be turned a quarter clockwise
    /// (EXIF orientation 6), as phones held upright write it.
    const TURN_RIGHT: [u8; 26] = [
        0x49, 0x49, 0x2a, 0x00, 0x08, 0x00, 0x00, 0x00, // little-endian TIFF, first list at 8
        0x01, 0x00, // one entry
        0x12, 0x01, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00, 0x06, 0x00, 0x00,
        0x00, // orientation 6
        0x00, 0x00, 0x00, 0x00, // no other list
    ];

    /// A photo 60 wide and 20 high, red on the left third and blue on the
    /// rest, as a PNG or a JPG, with `exif` noted.
    fn sideways(jpg: bool, exif: &[u8]) -> Vec<u8> {
        let img = RgbImage::from_fn(60, 20, |x, _| {
            if x < 20 {
                image::Rgb([255, 0, 0])
            } else {
                image::Rgb([0, 0, 255])
            }
        });
        let mut b = Vec::new();
        if jpg {
            let mut e = JpegEncoder::new_with_quality(&mut b, 95);
            e.set_exif_metadata(exif.to_vec()).unwrap();
            e.write_image(&img, 60, 20, image::ExtendedColorType::Rgb8)
                .unwrap();
        } else {
            let mut e = PngEncoder::new(&mut b);
            e.set_exif_metadata(exif.to_vec()).unwrap();
            e.write_image(&img, 60, 20, image::ExtendedColorType::Rgb8)
                .unwrap();
        }
        b
    }

    #[test]
    fn phone_photos_are_turned_the_right_way_up() {
        for jpg in [false, true] {
            let b = sideways(jpg, &TURN_RIGHT);
            assert_eq!(size(&b), Some((20, 60)), "jpg {jpg}");
            let img = decode(&b).unwrap().to_rgb8();
            assert_eq!(img.dimensions(), (20, 60));
            // Turned a quarter clockwise, the red left end is now the top.
            let top = img.get_pixel(10, 5).0;
            let bottom = img.get_pixel(10, 55).0;
            assert!(top[0] > 200 && top[2] < 60, "jpg {jpg}: top {top:?}");
            assert!(
                bottom[2] > 200 && bottom[0] < 60,
                "jpg {jpg}: bottom {bottom:?}"
            );
            // So is the scene's picture, and the photo's middle square is
            // blue: the red third lies above it, and reaches only the top
            // rows, through the filter.
            let s = scene(&b, SCENE_SIZE).unwrap();
            assert_eq!((s.width, s.height), (20, 60));
            let plane = SCENE_SIZE * SCENE_SIZE;
            assert!(s.pixels[5 * SCENE_SIZE + 64] > 200, "red on top");
            assert!(
                s.pixels[2 * plane + 120 * SCENE_SIZE + 64] > 200,
                "blue below"
            );
            let p = photo(&b).unwrap();
            let plane = PHOTO_SIZE * PHOTO_SIZE;
            let inner = 3 * PHOTO_SIZE..plane;
            assert!(p[inner.clone()].iter().all(|&r| r < 60), "jpg {jpg}");
            let blue = &p[2 * plane..];
            assert!(blue[inner].iter().all(|&b| b > 200), "jpg {jpg}");
        }
    }

    /// A model the Go server taught learned from phone photos on their side.
    #[test]
    fn a_model_from_before_is_shown_photos_as_they_were_saved() {
        let b = sideways(false, &TURN_RIGHT);
        // What the first and the last dot of the middle row are, and of the middle
        // column: red or not.
        let edges = |photo: &[u8], side: usize| {
            let red = |x: usize, y: usize| photo[y * side + x] > 200;
            let (mid, last) = (side / 2, side - 1);
            [red(0, mid), red(last, mid), red(mid, 0), red(mid, last)]
        };
        let scene = |shown: Shown| edges(&shown.scene(&b, SCENE_SIZE).unwrap(), SCENE_SIZE);
        assert_eq!(scene(Shown::AsSaved), [true, false, false, false]);
        assert_eq!(scene(Shown::Upright), [false, false, true, false]);
        assert_eq!(Shown::of(Shown::Upright.number()), Shown::Upright);
        assert_eq!([0, -1, 2].map(Shown::of), [Shown::AsSaved; 3]);

        // The middle square of 100 by 96 dots, two a side for each of those shown:
        // each is the average of its own, and has nothing of its neighbours.
        let img = RgbaImage::from_fn(100, 96, |x, y| {
            let v = if (x / 2 + y / 2) % 2 == 0 { 0 } else { 255 };
            Rgba([v, v / 5, 9, 255])
        });
        let seen = Shown::AsSaved.photo(&png(&img), PHOTO_SIZE).unwrap();
        let (lines, _) = seen.as_chunks::<PHOTO_SIZE>();
        for (i, v) in lines.iter().take(PHOTO_SIZE).enumerate() {
            let want = |x: usize| if (x + 1 + i) % 2 == 0 { 0 } else { 255 };
            assert!(v.iter().enumerate().all(|(x, v)| *v == want(x)), "{i}");
        }
        assert!(seen[2 * PHOTO_SIZE * PHOTO_SIZE..].iter().all(|v| *v == 9));
        // A photo smaller than that is made larger dot for dot.
        let img = RgbaImage::from_fn(2, 2, |x, _| Rgba([(x * 200) as u8, 0, 0, 255]));
        let seen = Shown::AsSaved.photo(&png(&img), PHOTO_SIZE).unwrap();
        let want = |x: usize| if x < PHOTO_SIZE / 2 { 0 } else { 200 };
        assert!((0..PHOTO_SIZE).all(|x| seen[x] == want(x)));
    }

    #[test]
    fn photos_without_a_note_or_with_a_broken_one_stay_as_they_are() {
        for exif in [&[][..], &TURN_RIGHT[..9], b"not exif at all"] {
            let b = sideways(false, exif);
            assert_eq!(size(&b), Some((60, 20)));
            assert_eq!(decode(&b).unwrap().width(), 60);
        }
    }

    /// A PNG of `img`.
    fn png(img: &RgbaImage) -> Vec<u8> {
        let mut b = Vec::new();
        PngEncoder::new(&mut b)
            .write_image(
                img,
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        b
    }

    #[test]
    fn a_photo_is_its_middle_square_shrunk_smoothly() {
        // Stripes one dot wide, black and white: every other dot picked, as
        // nearest-neighbour does, would give all black or all white. Each
        // dot of the photo counts, so it is an even gray.
        let img = RgbaImage::from_fn(480, 960, |x, _| {
            let v = if x % 2 == 0 { 0 } else { 255 };
            Rgba([v, v, v, 255])
        });
        let p = photo(&png(&img)).unwrap();
        assert_eq!(p.len(), PHOTO_PIXELS);
        assert!(p.iter().all(|&v| (120..=135).contains(&v)), "{p:?}");
        // Only the middle square counts: the ends of a long photo are cut,
        // but for the few dots of them that the filter reaches at its edges.
        let img = RgbaImage::from_fn(300, 100, |x, _| {
            if (100..200).contains(&x) {
                Rgba([0, 255, 0, 255])
            } else {
                Rgba([255, 0, 255, 255])
            }
        });
        let p = photo(&png(&img)).unwrap();
        let plane = PHOTO_SIZE * PHOTO_SIZE;
        let inner = |c: usize| {
            let p = &p[c * plane..(c + 1) * plane];
            let (rows, _) = p.as_chunks::<PHOTO_SIZE>();
            rows.iter().flat_map(|row| &row[2..PHOTO_SIZE - 2])
        };
        assert!(inner(1).all(|&g| g == 255));
        assert!(inner(0).chain(inner(2)).all(|&v| v == 0));
        assert!(
            p[..PHOTO_SIZE].iter().any(|&r| r > 0),
            "an edge dot sees the end"
        );
    }

    #[test]
    fn see_through_dots_are_dimmed_as_before() {
        let img = RgbaImage::from_pixel(10, 10, Rgba([200, 100, 50, 128]));
        let p = photo(&png(&img)).unwrap();
        let plane = PHOTO_SIZE * PHOTO_SIZE;
        let want = [200u8, 100, 50].map(|v| ((u64::from(v) * 0x101 * 128 / 0xff) >> 8) as u8);
        for (c, w) in want.into_iter().enumerate() {
            assert!(p[c * plane..(c + 1) * plane].iter().all(|&v| v == w));
        }
    }

    #[test]
    fn a_scene_is_the_whole_photo_stretched() {
        let img = RgbaImage::from_fn(400, 100, |x, _| {
            if x < 200 {
                Rgba([255, 255, 255, 255])
            } else {
                Rgba([0, 0, 0, 255])
            }
        });
        let s = scene(&png(&img), SCENE_SIZE).unwrap();
        assert_eq!(
            (s.width, s.height, s.pixels.len()),
            (400, 100, SCENE_PIXELS)
        );
        let row = &s.pixels[60 * SCENE_SIZE..61 * SCENE_SIZE];
        assert!(row[..60].iter().all(|&v| v == 255));
        assert!(row[68..].iter().all(|&v| v == 0));
    }

    #[test]
    fn a_big_photo_is_cut_into_overlapping_pieces() {
        // A white dot 6 by 6 on black, in a photo 1000 by 600.
        let img = RgbaImage::from_fn(1000, 600, |x, y| {
            if (700..706).contains(&x) && (400..406).contains(&y) {
                Rgba([255, 255, 255, 255])
            } else {
                Rgba([0, 0, 0, 255])
            }
        });
        let p = pieces(&png(&img), 96).unwrap();
        // Shrunk by half to 500 by 300: 20 by 12 starts, the last against
        // the edge.
        assert_eq!((p.width, p.height), (1000, 600));
        assert_eq!(p.len(), 20 * 12);
        assert_eq!((p.piece(0).len(), p.piece(240).len()), (PHOTO_PIXELS, 0));
        assert_eq!(p.places[0], [0, 0, 96, 96]);
        assert_eq!(*p.places.last().unwrap(), [904, 504, 96, 96]);
        // The dot is still there, 3 dots wide, in the pieces over it and in
        // no other.
        let bright: Vec<[u32; 4]> = (0..p.len())
            .filter(|&i| p.piece(i).iter().any(|&v| v > 100))
            .map(|i| p.places[i])
            .collect();
        assert!(!bright.is_empty());
        for [x, y, w, h] in bright {
            assert!(x <= 706 && x + w >= 700 && y <= 406 && y + h >= 400);
        }
        // Whole in a piece even though pieces have edges.
        assert!((0..p.len()).any(|i| {
            let [x, y, w, h] = p.places[i];
            x + 8 <= 700 && 706 + 8 <= x + w && y + 8 <= 400 && 406 + 8 <= y + h
        }));
    }

    #[test]
    fn small_photos_make_one_piece_and_too_many_pieces_are_refused() {
        let img = RgbaImage::from_pixel(30, 20, Rgba([9, 9, 9, 255]));
        let p = pieces(&png(&img), 64).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p.places[0], [0, 0, 30, 20]);
        let big = RgbaImage::from_pixel(4000, 3000, Rgba([9, 9, 9, 255]));
        let e = pieces(&png(&big), 16).unwrap_err();
        assert!(e.0.contains("more than 20000"), "{e}");
        assert!(pieces(&png(&img), 8).is_err());
        // 1200 by 900 once shrunk.
        assert_eq!(piece_count(4000, 3000, 160), 49 * 37);
    }
}
