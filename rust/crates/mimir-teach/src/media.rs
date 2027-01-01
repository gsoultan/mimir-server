// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching speech to text and photo search from nothing, from a ZIP of
//! folders each named by what its recordings say or its photos show.

pub(crate) mod layers;
mod photos;
mod speech;

use std::borrow::Cow;

use ferrostat::audio::Clip;
use mimir_arch::learner::go_on;
use mimir_arch::media::{photo, SOUND_RATE};
use mimir_arch::Watch;
use mimir_data::gorand::{Pcg, Rand};
use mimir_data::table::MIN_ROWS;

use crate::boxes::MAX_PHOTO_BYTES;
use crate::error::{bad_table, Error, Result};
use crate::files::{Files, Folders};
use crate::report::Taught;

/// The most photos or recordings kept aside to score on.
const MAX_HELD: usize = 500;
/// About how many steps a run takes, so a small ZIP passes over its files
/// more often than a large one.
const STEPS: usize = 3_000;
/// The longest window a model taught here hears at once; a longer
/// recording teaches from its start.
const MAX_SECONDS: usize = 30;
/// The largest recording read, in bytes.
pub const MAX_SOUND_BYTES: usize = 20 << 20;
/// From this many examples on, a model is taught at its larger size.
const LARGE: usize = 2_000;

/// Teaches a small CLIP to match each photo with the words of its folder,
/// and scores it on the photos kept aside by how often their own folder's
/// words fit them best of all the folders'. seed is 42 for the runs of the
/// server. It holds every photo read, 6,912 bytes each.
pub fn photo_search(
    files: &dyn Files,
    folders: &Folders,
    seed: u64,
    watch: &dyn Watch,
) -> Result<Taught> {
    let mut words = Vec::new();
    let (mut pixels, mut class) = (Vec::new(), Vec::new());
    for (label, names) in folders.iter().filter(|(_, names)| !names.is_empty()) {
        for name in names {
            go_on(watch)?;
            let read = files.read(name, MAX_PHOTO_BYTES).ok();
            if let Some(px) = read.and_then(|b| photo(&b).ok()) {
                pixels.push(px);
                class.push(words.len());
            }
        }
        words.push(folder_words(label));
    }
    if pixels.len() < MIN_ROWS {
        return bad_table(format!(
            "only {} photos could be read; at least {MIN_ROWS} are needed",
            pixels.len()
        ));
    }
    let order = Rand::new(Pcg::new(seed, 0xc11b)).perm(pixels.len());
    let held = media_held(pixels.len());
    let (test, learn) = order.split_at(held);
    let pair = |&i: &usize| Some((pixels.get(i)?.as_slice(), *class.get(i)?));
    let pairs: Vec<photos::Pair<'_>> = learn
        .iter()
        .filter_map(pair)
        .filter_map(|(px, c)| Some((px, words.get(c)?.as_str())))
        .collect();
    let o = photos::Options {
        tower: if pairs.len() < LARGE {
            photos::Tower {
                embed: 128,
                layers: 3,
                heads: 4,
                hidden: 512,
            }
        } else {
            photos::Tower {
                embed: 192,
                layers: 4,
                heads: 3,
                hidden: 768,
            }
        },
        projection: if pairs.len() < LARGE { 96 } else { 128 },
        vocab: if pairs.len() < LARGE { 1_000 } else { 4_000 },
        epochs: media_epochs(pairs.len(), photos::BATCH),
        seed,
    };
    let file = photos::teach(&pairs, &o, watch).map_err(teaching)?;
    let mut got = Taught {
        file,
        examples: pairs.len(),
        held,
        accuracy: 0.0,
    };
    if held > 0 {
        let test: Vec<_> = test.iter().filter_map(pair).collect();
        got.accuracy = photos::score(&got.file, &words, &test)?;
    }
    Ok(got)
}

/// Teaches a small Whisper to write down the words of each recording's
/// folder, and scores it on the recordings kept aside by how often it
/// writes their words exactly. seed is 42 for the runs of the server. It
/// reads each recording again whenever it is heard, so that it holds no
/// more of them at once than fit the memory the run may use, and at most
/// 30 seconds of each.
pub fn speech(
    files: &dyn Files,
    folders: &Folders,
    seed: u64,
    watch: &dyn Watch,
) -> Result<Taught> {
    let mut said: Vec<String> = Vec::new();
    let mut found: Vec<(&str, usize)> = Vec::new();
    let mut longest = 0;
    for (label, names) in folders.iter().filter(|(_, names)| !names.is_empty()) {
        said.push(folder_words(label));
        for name in names {
            go_on(watch)?;
            match read_speech(files, name) {
                Ok(s) if !s.is_empty() => {
                    longest = longest.max(s.len());
                    found.push((name, said.len() - 1));
                }
                _ => {}
            }
        }
    }
    if found.len() < MIN_ROWS {
        return bad_table(format!(
            "only {} recordings could be read; at least {MIN_ROWS} are needed. Recordings must be WAV files",
            found.len()
        ));
    }
    let order = Rand::new(Pcg::new(seed, 0x5eec)).perm(found.len());
    let held = media_held(found.len());
    let (test, learn) = order.split_at(held);
    let stored = |which: &[usize]| Stored {
        files,
        said: which
            .iter()
            .filter_map(|&i| found.get(i))
            .map(|&(name, k)| (name, said.get(k).map_or("", String::as_str)))
            .collect(),
    };
    let train = stored(learn);
    let small = train.said.len() < LARGE;
    let size = |small_one, large_one| if small { small_one } else { large_one };
    let o = speech::Options {
        embed: size(128, 192),
        encoder_layers: size(2, 3),
        decoder_layers: size(2, 3),
        heads: size(4, 3),
        hidden: size(512, 768),
        vocab: size(500, 2_000),
        text_context: size(32, 64),
        seconds: longest.div_ceil(SOUND_RATE as usize).clamp(1, MAX_SECONDS),
        epochs: media_epochs(train.said.len(), 16),
        batch: 16,
        seed,
    };
    let file = speech::teach(&train, &o, watch).map_err(teaching)?;
    let mut got = Taught {
        file,
        examples: train.said.len(),
        held,
        accuracy: 0.0,
    };
    if held > 0 {
        got.accuracy = speech::score(&got.file, &stored(test), o.text_context - 3, watch)?;
    }
    Ok(got)
}

/// Recordings of an upload by name, each with the words said in it, read
/// again whenever they are heard.
struct Stored<'a> {
    files: &'a dyn Files,
    said: Vec<(&'a str, &'a str)>,
}

impl speech::Sounds for Stored<'_> {
    fn count(&self) -> usize {
        self.said.len()
    }

    fn words(&self, i: usize) -> &str {
        self.said.get(i).map_or("", |s| s.1)
    }

    fn samples(&self, i: usize) -> Result<Cow<'_, [f32]>> {
        let name = self.said.get(i).map_or("", |s| s.0);
        Ok(Cow::Owned(read_speech(self.files, name)?))
    }
}

/// A recording as samples at the rate the models hear, at most
/// [`MAX_SECONDS`] of it.
fn read_speech(files: &dyn Files, name: &str) -> Result<Vec<f32>> {
    let b = files.read(name, MAX_SOUND_BYTES)?;
    let mut clip = Clip::read_wav(&b)?;
    drop(b);
    let keep = (clip.rate as usize).saturating_mul(MAX_SECONDS + 1);
    clip.samples.truncate(keep);
    let mut samples = clip.resample(SOUND_RATE)?.samples;
    samples.truncate(SOUND_RATE as usize * MAX_SECONDS);
    Ok(samples)
}

/// What went wrong while a model was taught, for the person who uploaded
/// what it learned from.
fn teaching(e: Error) -> Error {
    match e {
        e @ (Error::Stopped | Error::Table(_)) => e,
        e => Error::Table(e.to_string()),
    }
}

/// The words a folder's name stands for: "red_dress" and "red-dress" are
/// "red dress".
fn folder_words(name: &str) -> String {
    let spaced = name.replace(['_', '-'], " ");
    spaced.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// How many of n files to keep aside to score on: a tenth, once there are
/// enough to spare them.
fn media_held(n: usize) -> usize {
    if n < 4 * MIN_ROWS {
        return 0;
    }
    (n / 10).min(MAX_HELD)
}

/// The passes over n files, b at a time, that make about [`STEPS`] steps.
fn media_epochs(n: usize, b: usize) -> usize {
    let per = n.div_ceil(b.max(1)).max(1);
    (STEPS / per).clamp(10, 200)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_name_words() {
        assert_eq!(folder_words("red_dress"), "red dress");
        assert_eq!(folder_words(" turn--left_ "), "turn left");
    }

    #[test]
    fn holds_and_passes_as_go() {
        assert_eq!(media_held(39), 0);
        assert_eq!(media_held(40), 4);
        assert_eq!(media_held(180), 18);
        assert_eq!(media_held(9_000), 500);
        // 162 photos in 3 batches of 64 make 1,000 passes, cut to 200.
        assert_eq!(media_epochs(162, 64), 200);
        assert_eq!(media_epochs(36, 16), 200);
        assert_eq!(media_epochs(100_000, 64), 10);
        assert_eq!(media_epochs(20_000, 64), 10);
        assert_eq!(media_epochs(6_400, 64), 30);
    }
}
