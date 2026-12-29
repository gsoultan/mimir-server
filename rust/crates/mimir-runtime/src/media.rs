// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Speech to text, and photo search by words.

use std::time::Duration;

use ferrostat::audio::{Clip, Whisper};
use ferrostat::map::Map;
use ferrostat::vision;

use crate::cancel::Cancel;
use crate::error::{bad_input, Error, Result};
use crate::recording::{Recording, Samples};
use crate::turn::Turn;

/// Returns what a Mimir Model file holds by its metadata: "whisper" for
/// speech to text, "clip" for photo search, or "" for anything else.
pub fn media_kind(file: &[u8]) -> &'static str {
    let md = mim::File::parse(file).and_then(|f| f.metadata());
    let arch = md.ok().and_then(|md| md.get_str("general.architecture"));
    match arch {
        Some("whisper") => "whisper",
        Some("clip") => "clip",
        _ => "",
    }
}

/// The longest recording [`Speech::transcribe`] takes.
pub const MAX_RECORDING: Duration = Duration::from_secs(2 * 60 * 60);

/// Configures a transcription.
#[derive(Default)]
pub struct Hearing<'a> {
    /// A language code, or "" to detect it.
    pub language: &'a str,
    /// Writes it down in English.
    pub translate: bool,
    /// Told how many of the recording's 30-second windows are done.
    pub progress: Option<&'a mut (dyn FnMut(usize, usize) + 'a)>,
}

/// Something said in a recording, and when, in seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// A transcription and the length of the recording.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Heard {
    /// The code of the language, asked for or detected.
    pub language: String,
    pub segments: Vec<Segment>,
    /// How long the recording is.
    pub seconds: f64,
}

impl Heard {
    /// All that was said.
    pub fn text(&self) -> String {
        let said: Vec<&str> = self
            .segments
            .iter()
            .map(|s| s.text.as_str())
            .filter(|s| !s.is_empty())
            .collect();
        said.join(" ")
    }
}

/// A loaded speech-to-text model (Whisper). It hears one recording at a
/// time; the others wait their turn.
pub struct Speech {
    turn: Turn<Whisper>,
    languages: Vec<String>,
    multilingual: bool,
    rate: u32,
}

impl Speech {
    /// Loads a Mimir Model file of a Whisper model. Fails with
    /// [`Error::BadWeights`] for a file that is not one or that can't be
    /// run.
    pub fn open(map: Map) -> Result<Speech> {
        let w = Whisper::from_map(map).map_err(|e| Error::from(e).of_weights())?;
        Ok(Speech {
            languages: w.languages().into_iter().map(str::to_owned).collect(),
            multilingual: w.multilingual(),
            rate: u32::try_from(w.config().rate).unwrap_or(16_000),
            turn: Turn::new(w, Whisper::fork),
        })
    }

    /// The codes of the languages the model knows.
    pub fn languages(&self) -> &[String] {
        &self.languages
    }

    /// Writes down the speech in recording, a WAV or MP3 file. A recording
    /// that is neither, or is longer than [`MAX_RECORDING`], fails with
    /// [`Error::BadInput`], as does a language the model doesn't know. Once
    /// cancelled it stops after the window it is at.
    ///
    /// Only the headers are read before its turn comes, and then a window at
    /// a time, so that a recording takes about 4 MB beside the file it was
    /// sent as, however long it is.
    pub fn transcribe(&self, cancel: &Cancel, recording: &[u8], how: Hearing<'_>) -> Result<Heard> {
        let recording = open(recording)?;
        let (seconds, most) = (recording.seconds(), MAX_RECORDING.as_secs_f64());
        if seconds > most {
            let (minutes, most) = (seconds / 60.0, most / 60.0);
            return bad_input(format!(
                "the recording is {minutes:.0} minutes; send at most {most:.0} at once"
            ));
        }
        if recording.is_empty() {
            return bad_input("the recording is empty");
        }
        let language = how.language;
        let known = if self.multilingual {
            self.languages.iter().any(|l| l == language)
        } else {
            language == "en"
        };
        if !language.is_empty() && !known {
            return bad_input(format!(
                "this model doesn't know the language {}",
                crate::language::quoted(language)
            ));
        }
        if how.translate && !self.multilingual {
            return bad_input("this model only knows English, so it can't translate");
        }
        if !recording.is_finite() {
            // Said before hours of it are written down.
            return Err(ferrostat::StatError::NaNInput.into());
        }
        let samples = recording.at_rate(self.rate);
        self.turn.take(cancel, "writing down a recording", |w| {
            write_down(w, cancel, samples, how)
        })
    }
}

/// Has a model write down a recording window by window. It hears each on its
/// own, so what it says is the same as of the whole at once; only the
/// language, unless it is given, is that of the first window with sound.
fn write_down(
    w: &mut Whisper,
    cancel: &Cancel,
    mut samples: Samples<'_>,
    mut how: Hearing<'_>,
) -> Result<Heard> {
    let size = w.config().samples().max(1);
    let rate = w.config().rate as f64;
    let windows = samples.len().div_ceil(size).max(1);
    let mut heard = Heard {
        language: how.language.to_owned(),
        segments: Vec::new(),
        seconds: samples.seconds(),
    };
    let mut window = Vec::new();
    for n in 0..windows {
        samples.next(cancel, size, &mut window)?;
        let asked = ferrostat::audio::Speech {
            language: (!heard.language.is_empty()).then_some(heard.language.as_str()),
            translate: how.translate,
            max_tokens: 0,
        };
        let said = match w.transcribe_with(&window, &asked, &mut |_, _| true) {
            Err(ferrostat::StatError::Unsupported(_)) if how.translate => {
                return bad_input("this model only knows English, so it can't translate");
            }
            said => said?,
        };
        heard.language = said.language;
        let from = n * size;
        heard
            .segments
            .extend(said.segments.into_iter().map(|s| Segment {
                start: from as f64 / rate,
                end: (from + window.len()) as f64 / rate,
                text: once_unreadable(s.text),
            }));
        if let Some(progress) = &mut how.progress {
            progress(n + 1, windows);
        }
        cancel.check()?;
    }
    Ok(heard)
}

/// Text with a run of marks for bytes that are no text written as one, as
/// the server always has.
fn once_unreadable(mut text: String) -> String {
    let mut before = false;
    text.retain(|c| {
        let mark = c == char::REPLACEMENT_CHARACTER;
        !std::mem::replace(&mut before, mark) || !mark
    });
    text
}

/// Reads a WAV file of plain samples or an MP3 file, its channels mixed
/// into one. Anything else fails with [`Error::BadInput`]. An MP3 file is
/// read for a second past [`MAX_RECORDING`] at most, so a huge one can't
/// take the memory.
pub fn read_recording(b: &[u8]) -> Result<Clip> {
    open(b).map(Recording::whole)
}

fn open(b: &[u8]) -> Result<Recording<'_>> {
    let most = MAX_RECORDING + Duration::from_secs(1);
    Recording::open(b, most).ok_or_else(|| {
        Error::BadInput("the recording isn't a WAV file of plain samples or an MP3 file".into())
    })
}

/// A photo as rows of red, green and blue bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Photo {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
}

/// How well photos and texts match: `similarity[i][j]` is the cosine
/// similarity of photo i and text j, and `chance[i][j]` the share of photo
/// i's match that text j takes among the texts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Matched {
    pub similarity: Vec<Vec<f64>>,
    pub chance: Vec<Vec<f64>>,
}

/// A loaded photo search model (CLIP). It answers one call at a time; the
/// others wait their turn.
pub struct Photos {
    turn: Turn<vision::Clip>,
    /// What similarities are multiplied by for the chances.
    scale: f64,
}

impl Photos {
    /// Loads a Mimir Model file of a CLIP model. Fails with
    /// [`Error::BadWeights`] for a file that is not one or that can't be
    /// run.
    pub fn open(map: Map) -> Result<Photos> {
        let c = vision::Clip::from_map(map).map_err(|e| Error::from(e).of_weights())?;
        Ok(Photos {
            scale: c.scale(),
            turn: Turn::new(c, vision::Clip::fork),
        })
    }

    /// Embeds photos and texts and scores each pair.
    pub fn match_texts(
        &self,
        cancel: &Cancel,
        photos: &[Photo],
        texts: &[&str],
    ) -> Result<Matched> {
        let (photos, texts) = self.turn.take(cancel, "matching photos", |c| {
            Ok((
                embed_images(cancel, c, photos)?,
                embed_texts(cancel, c, texts)?,
            ))
        })?;
        Ok(Matched {
            similarity: photos
                .iter()
                .map(|p| texts.iter().map(|t| dot(p, t)).collect())
                .collect(),
            chance: photos.iter().map(|p| self.chances(p, &texts)).collect(),
        })
    }

    /// The unit-length embeddings of photos, a few at a time, so a long
    /// list doesn't hold all their activations at once.
    pub fn embed_images(&self, cancel: &Cancel, photos: &[Photo]) -> Result<Vec<Vec<f32>>> {
        self.turn.take(cancel, "embedding photos", |c| {
            embed_images(cancel, c, photos)
        })
    }

    /// The unit-length embeddings of texts, which compare with the photos'
    /// by their dot product.
    pub fn embed_texts(&self, cancel: &Cancel, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
        self.turn
            .take(cancel, "embedding texts", |c| embed_texts(cancel, c, texts))
    }

    /// Gives each photo, by its embedding, the chance of each label, as
    /// CLIP sorts photos with no training: the labels share each photo out.
    pub fn sort(
        &self,
        cancel: &Cancel,
        photos: &[Vec<f32>],
        labels: &[&str],
    ) -> Result<Vec<Vec<f64>>> {
        let texts = self.embed_texts(cancel, labels)?;
        Ok(photos.iter().map(|p| self.chances(p, &texts)).collect())
    }

    /// The softmax over texts of how alike each is to photo, times the
    /// model's scale.
    fn chances(&self, photo: &[f32], texts: &[Vec<f32>]) -> Vec<f64> {
        let mut out: Vec<f64> = texts.iter().map(|t| self.scale * dot(photo, t)).collect();
        let top = out.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        out.iter_mut().for_each(|s| *s = (*s - top).exp());
        let sum: f64 = out.iter().sum();
        out.iter_mut().for_each(|s| *s /= sum);
        out
    }
}

/// How many photos or texts run at once.
const AT_ONCE: usize = 16;

fn embed_images(cancel: &Cancel, c: &mut vision::Clip, photos: &[Photo]) -> Result<Vec<Vec<f32>>> {
    let mut out = Vec::with_capacity(photos.len());
    for some in photos.chunks(AT_ONCE) {
        cancel.check()?;
        let some: Result<Vec<_>> = some
            .iter()
            .map(|p| {
                vision::Image::new(&p.rgb, p.width, p.height)
                    .map_err(|e| Error::BadInput(e.to_string()))
            })
            .collect();
        rows(&c.embed_images(&some?)?, c.width(), &mut out);
    }
    Ok(out)
}

fn embed_texts(cancel: &Cancel, c: &mut vision::Clip, texts: &[&str]) -> Result<Vec<Vec<f32>>> {
    let mut out = Vec::with_capacity(texts.len());
    for some in texts.chunks(AT_ONCE) {
        cancel.check()?;
        rows(&c.embed_texts(some)?, c.width(), &mut out);
    }
    Ok(out)
}

fn rows(flat: &[f32], width: usize, out: &mut Vec<Vec<f32>>) {
    out.extend(flat.chunks(width.max(1)).map(<[f32]>::to_vec));
}

/// The cosine similarity of two vectors of length 1.
fn dot(a: &[f32], b: &[f32]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(&a, &b)| f64::from(a) * f64::from(b))
        .sum()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::sync::mpsc;
    use std::time::Instant;

    use super::*;
    use crate::convert;

    /// The tiny speech model, as a Mimir Model file.
    fn ears() -> Map {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../testdata/models/");
        let zip = std::fs::read(format!("{dir}tiny-whisper.zip")).unwrap();
        Map::from_bytes(&convert::to_mim(&zip).unwrap().0.unwrap()).unwrap()
    }

    /// A WAV file of one byte a sample.
    fn wav(rate: u32, samples: &[u8]) -> Vec<u8> {
        let mut b = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        b.extend([rate, rate].map(u32::to_le_bytes).concat());
        b.extend(b"\x01\0\x08\0data");
        b.extend(u32::try_from(samples.len()).unwrap().to_le_bytes());
        b.extend(samples);
        b
    }

    /// Seconds of a tone at 16,000 samples a second, between silence.
    fn tone(silent: usize, loud: usize) -> Vec<u8> {
        let mut samples = vec![128; 16_000 * silent];
        samples.extend((0..16_000 * loud).map(|i| {
            let at = i as f64 / 16_000.0;
            let up = (at * 7.0).sin().abs() * 100.0;
            (128.0 + up * (at * (900.0 + 90.0 * at)).sin()) as u8
        }));
        samples
    }

    #[test]
    fn a_long_recording_is_heard_as_if_it_were_heard_whole() {
        let speech = Speech::open(ears()).unwrap();
        let mut whole = Whisper::from_map(ears()).unwrap();
        let slow: Vec<u8> = tone(0, 4).into_iter().step_by(2).collect();
        for (b, spoken) in [
            (wav(16_000, &tone(31, 64)), 3),
            (wav(8_000, &slow), 1),
            (wav(48_000, &[1, 2]), 0),
        ] {
            for (language, translate) in [("", false), ("de", true)] {
                let clip = Clip::read_wav(&b).unwrap().resample(16_000).unwrap();
                let asked = ferrostat::audio::Speech {
                    language: (!language.is_empty()).then_some(language),
                    translate,
                    max_tokens: 0,
                };
                let mut seen = Vec::new();
                let mut each = |done, all| {
                    seen.push((done, all));
                    true
                };
                let said = whole
                    .transcribe_with(&clip.samples, &asked, &mut each)
                    .unwrap();
                let want = Heard {
                    language: said.language,
                    segments: said
                        .segments
                        .into_iter()
                        .map(|s| Segment {
                            start: s.start,
                            end: s.end,
                            text: once_unreadable(s.text),
                        })
                        .collect(),
                    seconds: clip.seconds(),
                };
                assert_eq!(want.segments.len(), spoken);
                let mut windows = Vec::new();
                let how = Hearing {
                    language,
                    translate,
                    progress: Some(&mut |done, all| windows.push((done, all))),
                };
                assert_eq!(speech.transcribe(&Cancel::new(), &b, how), Ok(want));
                assert_eq!(windows, seen);
            }
        }
    }

    #[test]
    fn a_recording_is_only_looked_at_before_its_turn() {
        let speech = Speech::open(ears()).unwrap();
        let (busy, wait) = mpsc::channel::<()>();
        std::thread::scope(|s| {
            let (taken, turn) = mpsc::channel();
            let speech = &speech;
            s.spawn(move || {
                let held = speech.turn.take(&Cancel::new(), "waiting", |_| {
                    taken.send(()).unwrap();
                    // Until the test is over.
                    let _ = wait.recv();
                    Ok(())
                });
                assert_eq!(held, Ok(()));
            });
            turn.recv().unwrap();
            let start = Instant::now();
            // What can't be written down is refused though the model is busy.
            let refused = |b: &[u8], language: &str| {
                let how = Hearing {
                    language,
                    ..Hearing::default()
                };
                let e = speech.transcribe(&Cancel::new(), b, how).unwrap_err();
                assert!(matches!(e, Error::BadInput(_)), "{e}");
                e.reason().to_owned()
            };
            let hours = |n: usize| wav(1, &vec![100; n * 3600]);
            assert_eq!(refused(&wav(8_000, &[]), ""), "the recording is empty");
            assert!(refused(&hours(3), "").starts_with("the recording is 180 minutes"));
            assert!(refused(&hours(1), "klingon").contains("klingon"));
            // Two hours are half a gigabyte of samples, and those of a file
            // this small take seconds to make.
            let soon = Cancel::until(Instant::now() + Duration::from_millis(20));
            let late = speech.transcribe(&soon, &hours(2), Hearing::default());
            assert_eq!(late, Err(Error::DeadlineExceeded));
            let took = start.elapsed();
            drop(busy);
            assert!(took < Duration::from_secs(2), "{took:?}");
        });
    }
}
