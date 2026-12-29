// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Speech to text, as OpenAI's /v1/audio/transcriptions and
//! /v1/audio/translations take it: a form with the recording as `file` and
//! the model's API name or id as `model`. Recordings are WAV or MP3;
//! OpenAI's other formats (m4a, ogg, webm, flac) are turned down with a word
//! on converting them. `prompt` and `temperature` are left unused: the model
//! writes down what it hears.

use std::ops::Range;

use kakarot::Code;
use kinetio_http::stream::BodyReader;
use kinetio_http::{Request, StatusCode};
use mimir_runtime::Heard;
use serde_json::{json, Value};

use super::{read, text, Answered, Caller, OpenAi, Refused};
use crate::downloads::reply::Reply;
use crate::files;
use crate::multipart::{self, Form};
use crate::text::go_quote;

/// The largest recording, in megabytes: what a document may be.
const MOST_MB: usize = 64;

/// The largest request: a recording and the form around it.
const MAX_BODY: usize = (MOST_MB << 20) + (1 << 20);

/// How an answer is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Json,
    Text,
    Verbose,
    Srt,
    Vtt,
}

impl Format {
    fn of(name: &str) -> Option<Format> {
        match name {
            "" | "json" => Some(Format::Json),
            "text" => Some(Format::Text),
            "verbose_json" => Some(Format::Verbose),
            "srt" => Some(Format::Srt),
            "vtt" => Some(Format::Vtt),
            _ => None,
        }
    }
}

/// Seconds as hh:mm:ss followed by `sep` and milliseconds, as subtitles
/// write them.
fn stamp(seconds: f64, sep: char) -> String {
    // A recording is far shorter than a whole number can count.
    let ms = (seconds * 1000.0 + 0.5) as u64;
    let (h, m, s) = (ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60);
    format!("{h:02}:{m:02}:{s:02}{sep}{:03}", ms % 1000)
}

/// The parts of a recording as subtitles.
fn subtitles(heard: &Heard, vtt: bool) -> String {
    let mut out = String::from(if vtt { "WEBVTT\n\n" } else { "" });
    let said = heard.segments.iter().map(|s| (s, s.text.trim()));
    for (n, (s, t)) in (1..).zip(said.filter(|(_, t)| !t.is_empty())) {
        let sep = if vtt { '.' } else { ',' };
        let (from, to) = (stamp(s.start, sep), stamp(s.end, sep));
        if !vtt {
            out.push_str(&format!("{n}\n"));
        }
        out.push_str(&format!("{from} --> {to}\n{t}\n\n"));
    }
    out
}

fn written(heard: &Heard, format: Format, translate: bool) -> Reply {
    let all = heard.text();
    let all = all.trim();
    let json = |v: Value| Reply::json(StatusCode::OK, v.to_string());
    match format {
        Format::Json => {
            let seconds = (heard.seconds + 0.999) as u64;
            json(json!({"text": all, "usage": {"type": "duration", "seconds": seconds}}))
        }
        Format::Verbose => {
            let segments = heard
                .segments
                .iter()
                .enumerate()
                .map(|(i, s)| json!({"id": i, "start": s.start, "end": s.end, "text": s.text}));
            let segments: Vec<Value> = segments.collect();
            json(json!({
                "task": if translate { "translate" } else { "transcribe" },
                "language": heard.language,
                "duration": heard.seconds,
                "text": all,
                "segments": segments,
            }))
        }
        Format::Text => text("text/plain; charset=utf-8", format!("{all}\n")),
        Format::Srt => text(
            "application/x-subrip; charset=utf-8",
            subtitles(heard, false),
        ),
        Format::Vtt => text("text/vtt; charset=utf-8", subtitles(heard, true)),
    }
}

impl OpenAi {
    pub(super) async fn listen(
        &self,
        req: &Request<'_>,
        by: &Caller,
        body: BodyReader,
        translate: bool,
    ) -> Answered {
        let Some(body) = read(req, body, MAX_BODY).await else {
            let why = format!("The recording can be at most {MOST_MB} MB.");
            return Err(Refused::new(413, "invalid_request_error", why));
        };
        let kind = req.header("content-type").unwrap_or_default().to_owned();
        let (body, form) = files::work(body.len(), move || {
            let form = multipart::form(&kind, &body);
            (body, form)
        })
        .await;
        let Some(form) = form else {
            return Err(Refused::invalid("Send the recording as a multipart/form-data request, with the recording as file and the model as model."));
        };
        let field = |name: &str| field(req, &form, &body, name);
        let format = field("response_format");
        let Some(format) = Format::of(format.trim()) else {
            return Err(Refused::invalid(format!(
                "response_format is json, text, verbose_json, srt or vtt, not {}.",
                go_quote(format.trim())
            )));
        };
        let Some((name, at)) = form.file("file") else {
            return Err(Refused::invalid("Send the recording as file."));
        };
        let (model, language) = (field("model"), field("language"));
        if model.trim().is_empty() {
            return Err(Refused::invalid(
                "Send the speech to text model's name as model.",
            ));
        }
        let name = name.to_owned();
        let recording = part(body, at).await;
        let m = self.asks.speech_model(&by.p, model.trim()).await?;
        // A translation is from the language heard.
        let language = if translate { "" } else { &language };
        let done = self
            .asks
            .listen(by.asker(), &m, recording, language, translate)
            .await;
        match done {
            Ok(done) => Ok(written(&done.heard, format, translate)),
            Err(e) if e.is(Code::INVALID) && e.message.contains("isn't a WAV file") => {
                let quoted = go_quote(&name);
                Err(Refused::invalid(format!("{name} isn't a WAV or MP3 file. Convert it first, such as with: ffmpeg -i {quoted} -ar 16000 -ac 1 recording.wav")))
            }
            Err(e) => Err(e.into()),
        }
    }
}

/// A part of a form, in the memory the form has. A large one takes
/// milliseconds to move to its start, so that is done aside.
async fn part(mut form: Vec<u8>, at: Range<usize>) -> Vec<u8> {
    files::work(form.len(), move || {
        form.truncate(at.end);
        form.drain(..at.start);
        form
    })
    .await
}

/// A field of the form, or of the address; "" for none.
fn field(req: &Request<'_>, form: &Form, body: &[u8], name: &str) -> String {
    let in_address = req.query_param(name).map(|v| v.to_string());
    let sent = || form.text(name).and_then(|at| body.get(at));
    in_address
        .or_else(|| sent().map(|b| String::from_utf8_lossy(b).into_owned()))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mimir_runtime::Segment;

    fn heard() -> Heard {
        let part = |start, end, text: &str| Segment {
            start,
            end,
            text: text.to_owned(),
        };
        Heard {
            language: "en".to_owned(),
            segments: vec![
                part(0.0, 1.5, " Hello there."),
                part(1.5, 2.0, " "),
                part(3661.0426, 3662.0, " Bye."),
            ],
            seconds: 3662.2,
        }
    }

    #[test]
    fn subtitles_count_only_what_was_said() {
        assert_eq!(
            subtitles(&heard(), false),
            "1\n00:00:00,000 --> 00:00:01,500\nHello there.\n\n2\n01:01:01,043 --> 01:01:02,000\nBye.\n\n"
        );
        assert_eq!(
            subtitles(&heard(), true),
            "WEBVTT\n\n00:00:00.000 --> 00:00:01.500\nHello there.\n\n01:01:01.043 --> 01:01:02.000\nBye.\n\n"
        );
    }

    #[test]
    fn formats_are_openai_s() {
        for name in ["", "json", "text", "verbose_json", "srt", "vtt"] {
            assert!(Format::of(name).is_some(), "{name}");
        }
        assert_eq!(Format::of("xml"), None);
    }

    #[test]
    fn a_recording_is_cut_out_of_its_form() {
        let form = |n: usize| (0..n).map(|i| i as u8).collect::<Vec<_>>();
        kinetio::block_on(async {
            for n in [300, files::SMALL + 1] {
                let got = part(form(n), 7..n - 5).await;
                assert_eq!(got, form(n).get(7..n - 5).unwrap_or_default());
            }
        });
    }
}
