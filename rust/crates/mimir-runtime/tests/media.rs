// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Text encoders, speech to text and photo search answer as the Go server
//! does.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::HashMap;
use std::f64::consts::PI;
use std::fs;
use std::path::PathBuf;
use std::sync::LazyLock;

use common::{answers, close, converted, fixture, map, test_file};
use mimir_runtime::{
    read_recording, Cancel, Error, Hearing, Photo, Photos, Purpose, Speech, TextEncoder,
};
use serde::Deserialize;

const TEXTS: [&str; 4] = [
    "The pay is too low.",
    "My manager never listens to me",
    "",
    "Great office, friendly people!",
];

#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Answers {
    tiny_embed: Vec<Embedded>,
    text_embedding: Vec<Embedded>,
    tiny_rerank: Vec<f64>,
    reranker: Vec<f64>,
    tiny_whisper: Transcripts,
    speech_to_text: Transcripts,
    tiny_clip: Matches,
    photo_search: Matches,
}

#[derive(Deserialize)]
struct Embedded {
    tokens: usize,
    error: String,
    /// The first numbers of each embedding.
    vectors: Vec<Vec<f32>>,
}

#[derive(Deserialize)]
struct Transcripts {
    languages: usize,
    #[serde(flatten)]
    told: HashMap<String, Told>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Told {
    error: String,
    language: String,
    text: String,
    segments: usize,
    seconds: f64,
}

#[derive(Deserialize)]
struct Matches {
    similarity: Vec<Vec<f64>>,
    chance: Vec<Vec<f64>>,
}

static GO: LazyLock<Answers> = LazyLock::new(|| answers("media.json"));

fn embeds(name: &str, b: &[u8], want: &[Embedded]) {
    let e = TextEncoder::open(map(b)).unwrap();
    assert!(!e.reranker());
    let purposes = [Purpose::AsIs, Purpose::Query, Purpose::Document];
    for (purpose, want) in purposes.into_iter().zip(want) {
        assert_eq!(want.error, "");
        let (got, tokens) = e.embed(&Cancel::new(), &TEXTS, purpose).unwrap();
        assert_eq!(tokens, want.tokens, "{name}, {purpose:?}");
        assert_eq!(got.len(), TEXTS.len());
        for (got, want) in got.iter().zip(&want.vectors) {
            let length: f32 = got.iter().map(|v| v * v).sum();
            assert!((length - 1.0).abs() < 1e-3, "{name}: {length}");
            close(name, &got[..want.len()], want, 2e-3);
        }
    }
    let e = e.rank(&Cancel::new(), "?", &TEXTS).unwrap_err();
    assert!(matches!(e, Error::BadInput(_)), "{e}");
}

fn ranks(name: &str, b: &[u8], want: &[f64]) {
    let e = TextEncoder::open(map(b)).unwrap();
    assert!(e.reranker());
    let got = e.rank(&Cancel::new(), "Who talks about pay?", &TEXTS);
    let got: Vec<f32> = got.unwrap().iter().map(|&s| s as f32).collect();
    let want: Vec<f32> = want.iter().map(|&s| s as f32).collect();
    close(name, &got, &want, 2e-3);
    let e = e.embed(&Cancel::new(), &TEXTS, Purpose::AsIs).unwrap_err();
    assert!(matches!(e, Error::BadInput(_)), "{e}");
}

#[test]
fn encoders_answer_as_in_go() {
    embeds("tiny-embed", &test_file("tiny-embed.mim"), &GO.tiny_embed);
    ranks(
        "tiny-rerank",
        &test_file("tiny-rerank.mim"),
        &GO.tiny_rerank,
    );
    if let Some(b) = fixture("text-embedding") {
        embeds("text-embedding", &b, &GO.text_embedding);
    }
    if let Some(b) = fixture("reranker") {
        ranks("reranker", &b, &GO.reranker);
    }
}

/// Two seconds of a warbling tone as a WAV file.
fn wav() -> Vec<u8> {
    let samples: Vec<f32> = (0..32_000)
        .map(|i| {
            let x = f64::from(i) / 16_000.0;
            let tone = (2.0 * PI * (220.0 + 110.0 * (x * 4.0).floor()) * x).sin();
            (0.5 * tone * (3.0 * x).sin().abs()) as f32
        })
        .collect();
    wav_of(&samples, 16_000)
}

fn wav_of(samples: &[f32], rate: u32) -> Vec<u8> {
    let size = 2 * samples.len() as u32;
    let mut b = b"RIFF".to_vec();
    b.extend((36 + size).to_le_bytes());
    b.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    b.extend(rate.to_le_bytes());
    b.extend((2 * rate).to_le_bytes());
    b.extend(b"\x02\0\x10\0data");
    b.extend(size.to_le_bytes());
    for s in samples {
        let v = (f64::from(s.clamp(-1.0, 1.0)) * 32767.0).round() as i16;
        b.extend(v.to_le_bytes());
    }
    b
}

fn hears(name: &str, b: &[u8], want: &Transcripts) {
    let s = Speech::open(map(b)).unwrap();
    assert_eq!(s.languages().len(), want.languages, "{name}");
    let recording = wav();
    for (how, want) in &want.told {
        let (language, translate) = match how.as_str() {
            "plain" => ("", false),
            "translate" => ("id", true),
            language => (language, false),
        };
        let mut windows = Vec::new();
        let hearing = Hearing {
            language,
            translate,
            progress: Some(&mut |done, all| windows.push((done, all))),
        };
        match s.transcribe(&Cancel::new(), &recording, hearing) {
            Err(e) => {
                assert!(matches!(e, Error::BadInput(_)), "{name}: {e}");
                assert_eq!(e.to_string(), want.error, "{name}, {how}");
            }
            Ok(got) => {
                assert_eq!(want.error, "", "{name}, {how}");
                assert_eq!(
                    (got.language.as_str(), got.text(), got.segments.len()),
                    (want.language.as_str(), want.text.clone(), want.segments),
                    "{name}, {how}"
                );
                assert_eq!(got.seconds, want.seconds);
                assert!(windows.last().is_some_and(|(done, all)| done == all));
            }
        }
    }
    let gone = Cancel::new();
    gone.cancel();
    let e = s.transcribe(&gone, &recording, Hearing::default());
    assert_eq!(e.unwrap_err(), Error::Cancelled);
}

#[test]
fn speech_is_written_down_as_in_go() {
    hears(
        "tiny-whisper",
        &converted("tiny-whisper.zip"),
        &GO.tiny_whisper,
    );
    if let Some(b) = fixture("speech-to-text") {
        hears("speech-to-text", &b, &GO.speech_to_text);
    }
}

#[test]
fn recordings_it_cannot_take_are_refused() {
    let s = Speech::open(map(&converted("tiny-whisper.zip"))).unwrap();
    let words = |b: &[u8]| {
        let e = s.transcribe(&Cancel::new(), b, Hearing::default());
        let e = e.unwrap_err();
        assert!(matches!(e, Error::BadInput(_)), "{e}");
        e.reason().to_owned()
    };
    let neither = "the recording isn't a WAV file of plain samples or an MP3 file";
    for junk in [&b""[..], b"[]", b"ID3", b"TAG", &[0xff; 4096], &wav()[..30]] {
        assert_eq!(words(junk), neither);
    }
    // Two samples a second is slow enough for a long recording.
    let long = wav_of(&vec![0.1; 3 * 60 * 60 * 2], 2);
    assert_eq!(
        words(&long),
        "the recording is 180 minutes; send at most 120 at once"
    );
}

/// Photo number seed: 60 by 44 pixels of stripes.
fn photo(seed: usize) -> Photo {
    let mut rgb = Vec::new();
    for y in 0..44 {
        for x in 0..60 {
            let green = (y * 5) ^ (seed * 17);
            rgb.extend([x * 4 + seed * 40, green, (x + y) * (seed + 1)].map(|v| v as u8));
        }
    }
    Photo {
        width: 60,
        height: 44,
        rgb,
    }
}

fn matches(name: &str, b: &[u8], want: &Matches) {
    let texts = ["a red cat", "a photo of a truck", "blue"];
    let photos = [photo(0), photo(1), photo(2)];
    let p = Photos::open(map(b)).unwrap();
    let none = Cancel::new();
    let got = p.match_texts(&none, &photos, &texts).unwrap();
    let flat =
        |rows: &[Vec<f64>]| -> Vec<f32> { rows.concat().iter().map(|&v| v as f32).collect() };
    close(name, &flat(&got.similarity), &flat(&want.similarity), 2e-3);
    close(name, &flat(&got.chance), &flat(&want.chance), 1e-2);
    // Embedding apart and sorting is the same.
    let apart = p.embed_images(&none, &photos).unwrap();
    let sorted = p.sort(&none, &apart, &texts).unwrap();
    close(name, &flat(&sorted), &flat(&got.chance), 1e-6);
    let bad = Photo {
        width: 3,
        height: 3,
        rgb: vec![0; 5],
    };
    let e = p.embed_images(&none, &[bad]).unwrap_err();
    assert!(matches!(e, Error::BadInput(_)), "{e}");
    none.cancel();
    let e = p.match_texts(&none, &photos, &texts).unwrap_err();
    assert_eq!(e, Error::Cancelled);
}

#[test]
fn photos_match_words_as_in_go() {
    matches("tiny-clip", &converted("tiny-clip.zip"), &GO.tiny_clip);
    if let Some(b) = fixture("photo-search") {
        matches("photo-search", &b, &GO.photo_search);
    }
}

/// What ffmpeg makes of an MP3 file.
#[derive(Deserialize)]
struct Sound {
    rate: u32,
    /// How many samples the file has, with those ffmpeg leaves out.
    samples: usize,
    /// How many ffmpeg leaves out at the start, which the encoder added.
    skipped: usize,
    /// Every 53rd sample after them; every 97th of the tone.
    every: Vec<f32>,
}

fn tone() -> Vec<u8> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    fs::read(dir.join("../../../internal/runtime/testdata/tone.mp3")).unwrap()
}

/// The Go server's decoder garbles files of the lower sampling rates, so
/// ffmpeg says how these sound: a tone, clicks in sweeps stored as sum and
/// difference, the same with places between left and right, and at half and
/// a quarter of the sampling rates.
#[test]
fn mp3_files_sound_as_ffmpeg_plays_them() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/sounds");
    for (name, want) in answers::<HashMap<String, Sound>>("sounds.json") {
        let b = match name.as_str() {
            "tone" => tone(),
            _ => fs::read(dir.join(format!("{name}.mp3"))).unwrap(),
        };
        let clip = read_recording(&b).unwrap();
        assert_eq!((clip.rate, clip.samples.len()), (want.rate, want.samples));
        let step = if name == "tone" { 97 } else { 53 };
        let after = clip.samples.iter().skip(want.skipped);
        let some: Vec<f32> = after
            .step_by(step)
            .take(want.every.len())
            .copied()
            .collect();
        close(&name, &some, &want.every, 5e-6);
    }
}

/// Whatever is broken in an MP3 file, reading it ends without a panic, and
/// what is whole around the damage still sounds.
#[test]
fn a_broken_mp3_file_is_read_as_far_as_it_goes() {
    let good = tone();
    let whole = read_recording(&good).unwrap().samples.len();
    let mut seed = 5u32;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as usize % n
    };
    for _ in 0..200 {
        let mut b = good.clone();
        for _ in 0..=next(20) {
            let at = next(b.len());
            b[at] = next(256) as u8;
        }
        b.truncate(good.len() - next(good.len() / 2));
        if let Ok(clip) = read_recording(&b) {
            assert!(clip.samples.len() <= whole);
            assert!(clip.samples.iter().all(|v| v.abs() <= 1.0));
        }
    }
    // Junk between the frames is skipped.
    let middle = good.len() / 2;
    let junk = [&good[..middle], &[7; 1000], &good[middle..]].concat();
    let got = read_recording(&junk).unwrap().samples.len();
    assert!(got + 3 * 576 >= whole, "{got} samples");
}
