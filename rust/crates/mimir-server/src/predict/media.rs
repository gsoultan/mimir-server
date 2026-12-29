// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! `MediaService`: recordings written down and photos matched with words,
//! as internal/api's media.go has them.

use std::rc::Rc;
use std::time::{Duration, Instant};

use kakarot::{grpcx, Ctx, Result};
use mimir_api::mimir::v1 as pb;
use mimir_runtime::{open_weights, Heard, Hearing, Photo};

use super::ask::{micros, MATCHES};
use super::search::unfinished;
use super::writing::duration_micros;
use super::{endpoint, Asker, Asks};
use crate::asking::Shelved;
use crate::auth::Guard;
use crate::files;
use crate::models::service::{caller, invalid};
use crate::models::store::weights_path;

kakarot::grpc_service!(pub MediaService = "mimir.v1.MediaService");

/// Go's `MaxMatchPhotos` and `MaxMatchTexts`.
pub const MAX_MATCH_PHOTOS: usize = 64;
pub const MAX_MATCH_TEXTS: usize = 64;

/// The most characters of a text to match: the model reads about 75 words.
pub(crate) const MAX_MATCH_TEXT: usize = 300;

/// The shorter side photos are shrunk to before the model prepares them:
/// well above the 224 dots it reads, and small enough that 64 phone photos
/// fit in a few tens of megabytes.
const PHOTO_SIDE: usize = 448;

/// The most letters of a language's code.
const MAX_LANGUAGE: usize = 16;

/// What a speech model wrote down, and how long it took.
#[derive(Clone, Debug)]
pub struct Recorded {
    pub heard: Heard,
    pub took: Duration,
}

/// Averages a photo down until its shorter side is `side`; one no bigger
/// stays as it is. Go's `shrinkTo`.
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

/// Reads a JPG, PNG or GIF and shrinks it for the model; `None` when it
/// can't be read. It is work: call it where that holds nothing up.
pub fn read_photo(b: &[u8]) -> Option<Photo> {
    let img = mimir_arch::media::decode(b).ok()?.into_rgb8();
    let side = |n: u32| usize::try_from(n).ok();
    let photo = Photo {
        width: side(img.width())?,
        height: side(img.height())?,
        rgb: img.into_raw(),
    };
    Some(shrink_to(photo, PHOTO_SIDE))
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

    /// Go's `Listen`: has speech model m, one
    /// [`speech_model`](Asks::speech_model) gave, write down a WAV or MP3
    /// recording. `language` is a short code, or "" to have it found out.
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
        let file = weights_path(self.engine().data(), &m.row.id);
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

    /// Go's `Transcribe`.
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

    /// Go's `MatchPhotos`: how well each photo fits each text.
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
        let sent = req.photos;
        let read = files::aside(move || {
            let each = sent.iter().enumerate();
            each.map(|(i, b)| read_photo(b).ok_or(i + 1))
                .collect::<std::result::Result<Vec<Photo>, usize>>()
        });
        let photos = read.await.map_err(|n| {
            let most = mimir_arch::media::MAX_BYTES >> 20;
            invalid(&format!("Photo {n} can't be read: it must be a JPG, PNG or GIF of at most {most} MB and 50 megapixels."))
        })?;
        let start = Instant::now();
        let file = weights_path(self.engine().data(), &m.row.id);
        let (id, version) = (m.row.id.clone(), m.row.sha256.clone());
        let done = self.blocking(move |cache, cancel| {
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
mod tests {
    use super::*;

    #[test]
    fn photos_are_averaged_down() {
        // Four by two dots: each block of two by two becomes one.
        let rgb = vec![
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
}
