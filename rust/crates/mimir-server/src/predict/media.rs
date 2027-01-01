// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `MediaService`: recordings written down and photos matched with words.

use std::rc::Rc;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use kakarot::{grpcx, Ctx, Result};
use mimir_api::mimir::v1 as pb;
use mimir_os::cpus;
use mimir_runtime::{open_weights, Heard, Hearing, Photo};

use super::ask::{micros, MATCHES};
use super::places::{Place, Places};
use super::search::unfinished;
use super::writing::duration_micros;
use super::{endpoint, Asker, Asks};
use crate::asking::Shelved;
use crate::auth::Guard;
use crate::files;
use crate::models::service::{caller, invalid};

kakarot::grpc_service!(pub MediaService = "mimir.v1.MediaService");

pub const MAX_MATCH_PHOTOS: usize = 64;
pub const MAX_MATCH_TEXTS: usize = 64;

/// The most characters of a text to match: the model reads about 75 words.
pub(crate) const MAX_MATCH_TEXT: usize = 300;

/// The shorter side photos are shrunk to before the model prepares them:
/// well above the 224 dots it reads, and small enough that 64 phone photos
/// fit in a few tens of megabytes.
const PHOTO_SIDE: usize = 448;

/// The most times a photo may be as long as it is wide, or as wide as it is
/// long, before its ends are cut off: far past any panorama, and 38 MB once
/// its shorter side is [`PHOTO_SIDE`].
const LONGEST: usize = 64;

/// The same for the photos of a request, which are all held until the model
/// has seen them: at most 2.4 MB each.
const LONGEST_OF_MANY: usize = 4;

/// The most dots of a photo that is read beside others. A dot takes up to 11
/// bytes until the photo is shrunk, so the biggest take 550 MB.
const BIG: usize = 16_000_000;

/// Held while a photo of more than [`BIG`] dots is read: one at a time.
static ALONE: Mutex<()> = Mutex::new(());

/// How many photos and sounds that were sent are unpacked at once: one for
/// each CPU, whoever they are for. A photo is unpacked whole before it is
/// shrunk, so a burst of them would take all the memory.
static UNPACKING: LazyLock<Places> = LazyLock::new(|| Places::new(cpus::count()));

/// How many requests hold photos at once: one for each CPU, since more would
/// only wait for those.
static HOLDING: LazyLock<Places> = LazyLock::new(|| Places::new(cpus::count()));

/// The most letters of a language's code.
const MAX_LANGUAGE: usize = 16;

/// What a speech model wrote down, and how long it took.
#[derive(Clone, Debug)]
pub struct Recorded {
    pub heard: Heard,
    pub took: Duration,
}

/// Averages a photo down until its shorter side is `side`; one no bigger stays
/// as it is.
pub(crate) fn shrink_to(photo: Photo, side: usize) -> Photo {
    let (pw, ph) = (photo.width, photo.height);
    let short = pw.min(ph);
    if short <= side {
        return photo;
    }
    let (w, h) = (pw * side / short, ph * side / short);
    let mut rgb = Vec::with_capacity(3 * w * h);
    for y in 0..h {
        let (top, bottom) = (y * ph / h, (y + 1) * ph / h);
        for x in 0..w {
            let (left, right) = (x * pw / w, (x + 1) * pw / w);
            let (mut sum, mut n) = ([0u64; 3], 0u64);
            for line in top..bottom.max(top + 1) {
                let from = 3 * (line * pw + left);
                let to = 3 * (line * pw + right.max(left + 1));
                let dots = photo.rgb.get(from..to).unwrap_or_default();
                for dot in dots.as_chunks::<3>().0 {
                    for (s, v) in sum.iter_mut().zip(dot) {
                        *s += u64::from(*v);
                    }
                    n += 1;
                }
            }
            let n = n.max(1);
            rgb.extend(sum.map(|s| u8::try_from((s + n / 2) / n).unwrap_or(u8::MAX)));
        }
    }
    Photo {
        width: w,
        height: h,
        rgb,
    }
}

/// The middle of a photo whose longer side is more than `longest` (2 or more)
/// times the shorter; any other stays as it is.
///
/// A model resizes a photo by its shorter side and sees only the square in
/// its middle, and the few dots around it that its filter reaches. So it
/// never sees the ends, whose size nothing else limits. An even number of
/// such squares goes, which leaves the middle where it was to the dot.
fn middle(photo: Photo, longest: usize) -> Photo {
    // The filter reaches further than a square of one or two dots.
    const LEAST: usize = 16;
    let (pw, ph) = (photo.width, photo.height);
    let (short, long) = (pw.min(ph), pw.max(ph));
    let most = (longest * short).max(LEAST);
    if short == 0 || long <= most {
        return photo;
    }
    let end = short * (long - most).div_ceil(2 * short);
    let (left, top) = if pw > ph { (end, 0) } else { (0, end) };
    let (w, h) = (pw - 2 * left, ph - 2 * top);
    let mut rgb = Vec::with_capacity(3 * w * h);
    for line in photo.rgb.chunks_exact(3 * pw).skip(top).take(h) {
        rgb.extend_from_slice(line.get(3 * left..3 * (left + w)).unwrap_or_default());
    }
    Photo {
        width: w,
        height: h,
        rgb,
    }
}

/// Whether a photo has more than [`BIG`] dots.
fn is_big(b: &[u8]) -> bool {
    let dots = |(w, h): (usize, usize)| w.saturating_mul(h);
    b.len() <= mimir_arch::media::MAX_BYTES && mimir_arch::media::size(b).map(dots) > Some(BIG)
}

/// Has `unpack` read photo `b`, beside no other big photo when it is one. It
/// is work, and a big photo waits for another: call it where that holds
/// nothing up.
fn alone<T>(b: &[u8], unpack: impl FnOnce() -> T) -> T {
    let _alone = is_big(b).then(|| ALONE.lock().unwrap_or_else(PoisonError::into_inner));
    unpack()
}

/// Has `unpack` read a photo or a sound that `sent` holds, on a thread that
/// may block, when it is its turn. `photo` finds the photo in `sent`; it is
/// empty when there is none.
pub(super) async fn unpacked<S: Send + 'static, T: Send + 'static>(
    sent: S,
    photo: fn(&S) -> &[u8],
    unpack: impl FnOnce(&S) -> T + Send + 'static,
) -> T {
    let place = UNPACKING.take().await;
    files::aside(move || {
        // It stays taken until what was unpacked is let go of, though the
        // caller may be gone by then.
        let _place = place;
        alone(photo(&sent), || unpack(&sent))
    })
    .await
}

/// Reads a JPG, PNG or GIF and shrinks it for the model; `None` when it
/// can't be read. It is work, and a big photo waits for another: call it
/// where that holds nothing up.
pub fn read_photo(b: &[u8]) -> Option<Photo> {
    alone(b, || shrunk(b))
}

/// The same for a photo made as small as `side` dots each way, as models that
/// learn from photos see it ([`photo_of`](mimir_arch::media::photo_of)).
pub(crate) fn shrink_photo(b: &[u8], side: usize) -> Option<Vec<u8>> {
    alone(b, || mimir_arch::media::photo_of(b, side).ok())
}

/// What [`read_photo`] does with a photo whose turn it is.
fn shrunk(b: &[u8]) -> Option<Photo> {
    let img = mimir_arch::media::decode(b).ok()?.into_rgb8();
    let side = |n: u32| usize::try_from(n).ok();
    let photo = Photo {
        width: side(img.width())?,
        height: side(img.height())?,
        rgb: img.into_raw(),
    };
    Some(shrink_to(middle(photo, LONGEST), PHOTO_SIDE))
}

/// Reads the photos of a request that has a place. They are read one after
/// another, each letting go of what was sent, so only one is held whole.
/// Fails with the number of the first that can't be read.
async fn read_photos(
    sent: Vec<Vec<u8>>,
    mut place: Place,
) -> std::result::Result<(Vec<Photo>, Place), usize> {
    let mut photos = Vec::with_capacity(sent.len());
    for b in sent {
        // The place goes along: it stays taken until the photo is let go of,
        // though the caller may be gone by then.
        let read;
        (read, place) = unpacked(b, Vec::as_slice, move |b| {
            (shrunk(b).map(|p| middle(p, LONGEST_OF_MANY)), place)
        })
        .await;
        photos.push(read.ok_or(photos.len() + 1)?);
    }
    Ok((photos, place))
}

/// The texts of a request, checked.
fn texts_of(sent: Vec<String>) -> Result<Vec<String>> {
    let mut texts = Vec::with_capacity(sent.len());
    for t in sent {
        let t = t.trim();
        if t.is_empty() {
            return Err(invalid("A text to match can't be empty."));
        }
        if t.chars().count() > MAX_MATCH_TEXT {
            return Err(invalid(&format!("A text to match can be at most {MAX_MATCH_TEXT} characters; the model reads a short phrase.")));
        }
        texts.push(t.to_owned());
    }
    Ok(texts)
}

impl Asks {
    /// `MediaService` behind `guard`.
    pub fn media_service(self: &Rc<Self>, guard: &Guard) -> grpcx::Service<MediaService> {
        let svc = grpcx::Service::<MediaService>::new(&[]);
        svc.intercept(guard.interceptor());
        svc.unary("Transcribe", endpoint(self, Asks::transcribe));
        svc.unary("MatchPhotos", endpoint(self, Asks::match_photos));
        svc
    }

    /// Has speech model m, one [`speech_model`](Asks::speech_model) gave,
    /// write down a WAV or MP3 recording. `language` is a short code, or "" to
    /// have it found out.
    pub async fn listen(
        &self,
        by: Asker<'_>,
        m: &Shelved,
        recording: Vec<u8>,
        language: &str,
        translate: bool,
    ) -> Result<Recorded> {
        self.admit_asker(&self.db().await?, by).await?;
        let language = language.trim().to_lowercase();
        if recording.is_empty() {
            return Err(invalid("Send a recording to write down."));
        }
        if language.len() > MAX_LANGUAGE {
            return Err(invalid("A language is a short code such as en or de."));
        }
        let start = Instant::now();
        let file = m.weights.clone();
        let (id, version) = (m.row.id.clone(), m.row.sha256.clone());
        let done = self.blocking(move |cache, cancel| {
            let how = Hearing {
                language: &language,
                translate,
                progress: None,
            };
            let load = || open_weights(&file);
            cache.transcribe(cancel, &id, &version, &load, &recording, how)
        });
        let mut heard = done.await.map_err(|e| unfinished(e, true))?;
        for s in &mut heard.segments {
            s.end = s.end.min(heard.seconds);
        }
        Ok(Recorded {
            heard,
            took: start.elapsed(),
        })
    }

    async fn transcribe(
        self: &Rc<Self>,
        ctx: Ctx,
        req: pb::TranscribeRequest,
    ) -> Result<pb::TranscribeResponse> {
        let p = caller(&ctx)?;
        if req.recording.is_empty() {
            return Err(invalid("Send a recording to write down."));
        }
        let m = self.speech_model_with_id(p, &req.model_id).await?;
        let by = Asker::Caller(&ctx, p);
        let done = self.listen(by, &m, req.recording, &req.language, req.translate);
        let Recorded { heard, took } = done.await?;
        Ok(pb::TranscribeResponse {
            text: heard.text(),
            language: heard.language,
            seconds: heard.seconds,
            duration_micros: duration_micros(took),
            parts: heard
                .segments
                .into_iter()
                .map(|s| pb::TranscriptPart {
                    start: s.start,
                    end: s.end,
                    text: s.text,
                })
                .collect(),
        })
    }

    /// How well each photo fits each text.
    async fn match_photos(
        self: &Rc<Self>,
        ctx: Ctx,
        req: pb::MatchPhotosRequest,
    ) -> Result<pb::MatchPhotosResponse> {
        let p = caller(&ctx)?;
        if req.photos.is_empty() || req.texts.is_empty() {
            return Err(invalid("Send at least one photo and one text."));
        }
        if req.photos.len() > MAX_MATCH_PHOTOS {
            return Err(invalid(&format!(
                "Send at most {MAX_MATCH_PHOTOS} photos at once."
            )));
        }
        if req.texts.len() > MAX_MATCH_TEXTS {
            return Err(invalid(&format!(
                "Send at most {MAX_MATCH_TEXTS} texts at once."
            )));
        }
        let texts = texts_of(req.texts)?;
        let m = self.media_model(p, &req.model_id, MATCHES).await?;
        let by = Asker::Caller(&ctx, p);
        self.admit_asker(&self.db().await?, by).await?;
        let place = HOLDING.take().await;
        let (photos, place) = read_photos(req.photos, place).await.map_err(|n| {
            let most = mimir_arch::media::MAX_BYTES >> 20;
            invalid(&format!("Photo {n} can't be read: it must be a JPG, PNG or GIF of at most {most} MB and 50 megapixels."))
        })?;
        let start = Instant::now();
        let file = m.weights.clone();
        let (id, version) = (m.row.id.clone(), m.row.sha256.clone());
        let done = self.blocking(move |cache, cancel| {
            let _place = place;
            let load = || open_weights(&file);
            let texts: Vec<&str> = texts.iter().map(String::as_str).collect();
            cache.match_photos(cancel, &id, &version, &load, &photos, &texts)
        });
        let found = done.await.map_err(|e| unfinished(e, true))?;
        let floats = |all: Vec<f64>| all.into_iter().map(|v| v as f32).collect();
        let pairs = found.similarity.into_iter().zip(found.chance);
        Ok(pb::MatchPhotosResponse {
            duration_micros: micros(start),
            photos: pairs
                .map(|(similarity, chance)| pb::PhotoMatch {
                    similarity: floats(similarity),
                    chance: floats(chance),
                })
                .collect(),
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::io::Cursor;
    use std::ops::Range;
    use std::pin::pin;

    use kinetio::time::timeout;
    use mimir_runtime::{convert, Cancel, Map, Photos};

    use super::*;

    #[test]
    fn photos_are_averaged_down() {
        // Four by two dots: each block of two by two becomes one.
        let rgb = [
            [0, 0, 0],
            [10, 20, 30],
            [100, 100, 100],
            [100, 100, 100],
            [2, 2, 2],
            [3, 3, 3],
            [100, 100, 100],
            [101, 100, 99],
        ];
        let p = Photo {
            width: 4,
            height: 2,
            rgb: rgb.concat(),
        };
        let small = shrink_to(p.clone(), 1);
        assert_eq!((small.width, small.height), (2, 1));
        assert_eq!(small.rgb, vec![4, 6, 9, 100, 100, 100]);
        assert_eq!(shrink_to(p.clone(), 2), p);
    }

    /// The part `along` of a photo that is `short` dots across, each of
    /// which says where it is in the whole.
    fn part(short: usize, along: Range<usize>, tall: bool) -> Photo {
        let dot = |across: usize, at: usize| [at, at >> 8, across ^ (at >> 16)].map(|v| v as u8);
        let long = along.len();
        let rgb = if tall {
            let lines = along.map(|at| (0..short).flat_map(move |across| dot(across, at)));
            lines.flatten().collect()
        } else {
            let line = |across| along.clone().flat_map(move |at| dot(across, at));
            (0..short).flat_map(line).collect()
        };
        let (width, height) = if tall { (short, long) } else { (long, short) };
        Photo { width, height, rgb }
    }

    #[test]
    fn only_the_middle_of_a_very_long_photo_is_kept() {
        for (short, long, longest) in [
            (1, 70_000, LONGEST_OF_MANY),
            (1, 70_000, LONGEST),
            (2, 17, LONGEST_OF_MANY),
            (3, 1001, LONGEST_OF_MANY),
            (100, 401, LONGEST_OF_MANY),
            (100, 6401, LONGEST),
            (448, 2239, LONGEST_OF_MANY),
        ] {
            for tall in [false, true] {
                let kept = middle(part(short, 0..long, tall), longest);
                let left = kept.width.max(kept.height);
                assert!(left <= (longest * short).max(16), "{left} of {long}");
                let end = (long - left) / 2;
                assert_eq!((end % short, end * 2 + left), (0, long));
                assert_eq!(kept, part(short, end..end + left, tall));
            }
        }
        // All others stay whole, to the dot.
        for (short, long, longest) in [
            (0, 100, LONGEST),
            (1, 16, LONGEST_OF_MANY),
            (30, 40, LONGEST_OF_MANY),
            (100, 400, LONGEST_OF_MANY),
            (100, 6400, LONGEST),
        ] {
            for tall in [false, true] {
                let whole = part(short, 0..long, tall);
                assert_eq!(middle(whole.clone(), longest), whole);
            }
        }
    }

    /// The photo as a PNG file.
    fn png(p: Photo) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let (w, h) = (p.width as u32, p.height as u32);
        let img = image::RgbImage::from_raw(w, h, p.rgb).unwrap();
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_very_long_photo_is_read_small() {
        for tall in [false, true] {
            let long = read_photo(&png(part(2, 0..60_000, tall))).unwrap();
            assert!(long.rgb.len() <= 3 * 2 * 2 * LONGEST, "{}", long.rgb.len());
            let banner = part(460, 0..1000, tall);
            let read = read_photo(&png(banner.clone())).unwrap();
            assert_eq!(read, shrink_to(banner, PHOTO_SIDE));
        }
    }

    #[test]
    fn a_model_sees_no_difference_without_the_ends() {
        let file = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../testdata/models/tiny-clip.zip"
        );
        let zip = std::fs::read(file).unwrap();
        let model = convert::to_mim(&zip).unwrap().0.unwrap();
        let model = Photos::open(Map::from_bytes(&model).unwrap()).unwrap();
        let seen = |p: Photo| model.embed_images(&Cancel::new(), &[p]).unwrap().remove(0);
        for tall in [false, true] {
            let whole = part(PHOTO_SIDE, 0..9 * PHOTO_SIDE, tall);
            let cut = middle(whole.clone(), LONGEST_OF_MANY);
            assert!(cut.rgb.len() < whole.rgb.len() / 2);
            assert_eq!(seen(cut), seen(whole));
            // One that doesn't shrink evenly moves by less than a dot.
            for (short, long) in [(1, 5000), (3, 5001), (301, 3000), (448, 2241)] {
                let whole = part(short, 0..long, tall);
                let cut = middle(whole.clone(), LONGEST_OF_MANY);
                let alike: f32 = seen(cut).iter().zip(seen(whole)).map(|(a, b)| a * b).sum();
                assert!(alike > 0.9999, "{short} by {long}: {alike}");
            }
        }
    }

    const SOON: Duration = Duration::from_millis(10);

    #[test]
    #[allow(clippy::await_holding_lock)]
    fn a_big_photo_is_read_alone_and_keeps_its_place_until_then() {
        // A GIF that says it is 5000 by 5000 dots, and ends where they start.
        let mut big = b"GIF89a".to_vec();
        big.extend([5000u16.to_le_bytes(), 5000u16.to_le_bytes()].concat());
        big.extend(b"\0\0\0,\0");
        assert!(is_big(&big));
        assert!(!is_big(&png(part(30, 0..40, false))));
        let alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
        kinetio::block_on(async {
            let places = Places::new(1);
            let place = places.take().await;
            {
                let mut reading = pin!(read_photos(vec![big.clone()], place));
                assert!(timeout(SOON, reading.as_mut()).await.is_err());
            }
            // Whoever sent it is gone, but the photo isn't.
            assert!(timeout(SOON, places.take()).await.is_err());
            drop(alone);
            let place = places.take().await;
            let small = png(part(30, 0..40, false));
            let bad = read_photos(vec![small.clone(), big, small], place).await;
            assert_eq!(bad.unwrap_err(), 2);
            let place = places.take().await;
            let small = part(30, 0..40, false);
            let (read, place) = read_photos(vec![png(small.clone()); 3], place)
                .await
                .unwrap();
            assert_eq!(read, vec![small; 3]);
            assert!(timeout(SOON, places.take()).await.is_err());
            drop(place);
            drop(places.take().await);
        });
    }
}
