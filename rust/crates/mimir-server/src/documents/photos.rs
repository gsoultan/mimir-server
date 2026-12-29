// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The photos of a collection: looked at by its photo search model, and as
//! the small JPG the console shows (internal/api's collection_media.go).

use kakarot::{Error, Result};
use mimir_runtime::{open_weights, Cancel, Photo, Photos};

use crate::asking::Shelved;
use crate::auth::internal;
use crate::models::store::weights_path;
use crate::predict::media::shrink_to;
use crate::predict::search::unfinished;
use crate::predict::Asks;
use crate::templates::jpeg::{encode, Rgba};

/// The longer side of a photo's thumbnail: Go's `thumbSide`.
const THUMBNAIL: usize = 320;
/// How well a thumbnail is kept, from 1 to 100.
const QUALITY: i32 = 80;

/// Has photo search model `m` do `work`, on a thread that may block.
async fn with<T: Send + 'static>(
    asks: &Asks,
    m: &Shelved,
    work: impl FnOnce(&Photos, &Cancel) -> mimir_runtime::Result<T> + Send + 'static,
) -> Result<T> {
    let file = weights_path(asks.engine().data(), &m.row.id);
    let (id, version) = (m.row.id.clone(), m.row.sha256.clone());
    let done = asks.blocking(move |cache, cancel| {
        let load = || open_weights(&file);
        let photos = cache.photo_model(cancel, &id, &version, &load)?;
        work(&photos, cancel)
    });
    done.await.map_err(|e| unfinished(e, true))
}

fn nothing() -> Error {
    internal("embed", "the model gave no embedding")
}

/// The embedding of a photo.
pub async fn embed_photo(asks: &Asks, m: &Shelved, photo: Photo) -> Result<Vec<f32>> {
    let done = with(asks, m, move |p, cancel| p.embed_images(cancel, &[photo]));
    done.await?.pop().ok_or_else(nothing)
}

/// The embedding of a few words, which compares with the photos'.
pub async fn embed_words(asks: &Asks, m: &Shelved, words: &str) -> Result<Vec<f32>> {
    let words = words.to_owned();
    let done = with(asks, m, move |p, cancel| p.embed_texts(cancel, &[&words]));
    done.await?.pop().ok_or_else(nothing)
}

/// The chance of each label for each photo, given by their embeddings.
pub async fn sort(
    asks: &Asks,
    m: &Shelved,
    photos: Vec<Vec<f32>>,
    labels: Vec<String>,
) -> Result<Vec<Vec<f64>>> {
    let done = with(asks, m, move |p, cancel| {
        let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
        p.sort(cancel, &photos, &labels)
    });
    done.await
}

/// The photo's small JPG. Blocks.
pub fn thumbnail(photo: &Photo) -> Vec<u8> {
    let long = photo.width.max(photo.height).max(1);
    let short = photo.width.min(photo.height);
    let small = shrink_to(photo.clone(), (short * THUMBNAIL / long).max(1));
    let dots = small.rgb.as_chunks::<3>().0.iter();
    let picture = Rgba {
        width: small.width,
        height: small.height,
        pix: dots.flat_map(|&[r, g, b]| [r, g, b, 255]).collect(),
    };
    encode(&picture, QUALITY)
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The width and height a JPG's frame says.
    fn size(jpg: &[u8]) -> (usize, usize) {
        let at = jpg.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
        let two = |i: usize| usize::from(jpg[at + i]) << 8 | usize::from(jpg[at + i + 1]);
        (two(7), two(5))
    }

    #[test]
    fn a_thumbnail_is_at_most_320_dots_wide_or_high() {
        for ((width, height), want) in [
            ((640, 480), (320, 240)),
            ((448, 1000), (143, 319)),
            ((40, 60), (40, 60)),
            ((1, 1), (1, 1)),
            ((3000, 2), (1500, 1)),
        ] {
            let photo = Photo {
                width,
                height,
                rgb: [200, 30, 30].repeat(width * height),
            };
            assert_eq!(size(&thumbnail(&photo)), want, "{width} by {height}");
        }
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
