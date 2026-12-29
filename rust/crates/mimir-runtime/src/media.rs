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
use crate::mp3;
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
    pub fn transcribe(&self, cancel: &Cancel, recording: &[u8], how: Hearing<'_>) -> Result<Heard> {
        let clip = read_recording(recording)?;
        let (seconds, most) = (clip.seconds(), MAX_RECORDING.as_secs_f64());
        if seconds > most {
            let (minutes, most) = (seconds / 60.0, most / 60.0);
            return bad_input(format!(
                "the recording is {minutes:.0} minutes; send at most {most:.0} at once"
            ));
        }
        if clip.samples.is_empty() {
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
        let clip = if clip.rate == self.rate {
            clip
        } else {
            clip.resample(self.rate)?
        };
        let asked = ferrostat::audio::Speech {
            language: (!language.is_empty()).then_some(language),
            translate: how.translate,
            max_tokens: 0,
        };
        let mut progress = how.progress;
        let mut each = |done, all| {
            if let Some(p) = &mut progress {
                p(done, all);
            }
            !cancel.is_cancelled()
        };
        let said = self.turn.take(cancel, "writing down a recording", |w| {
            match w.transcribe_with(&clip.samples, &asked, &mut each) {
                Err(ferrostat::StatError::Unsupported(_)) if asked.translate => {
                    bad_input("this model only knows English, so it can't translate")
                }
                got => Ok(got?),
            }
        })?;
        cancel.check()?;
        Ok(Heard {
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
        })
    }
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
    Clip::read_wav(b)
        .ok()
        .or_else(|| mp3::read(b, MAX_RECORDING + Duration::from_secs(1)))
        .ok_or_else(|| {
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

    /// Embeds photos and texts and scores each pair (Go's `Match`).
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
