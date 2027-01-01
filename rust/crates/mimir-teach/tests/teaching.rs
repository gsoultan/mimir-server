// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! Teaching photo search, speech to text, search and re-ranking models from
//! nothing on what the Go server's fixtures were taught on, and doing about
//! as well as they did. The slow ones run with `cargo test -- --ignored`.
//! Without the fixtures they pass over.

#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::collections::HashMap;

use common::{data, Upload};
use ferrostat::audio::Whisper;
use ferrostat::map::Map;
use ferrostat::text::Encoder;
use ferrostat::vision::Clip;
use mimir_arch::{Cells, Unwatched};
use mimir_data::csv::Reader;
use mimir_data::schema::{is_photo_name, is_sound_name};
use mimir_teach::{media, search};

#[test]
#[ignore = "takes minutes"]
fn learns_photo_search() {
    let Some(zip) = data("photo-cnn") else {
        return;
    };
    let upload = Upload::unzip(&zip);
    let got = media::photo_search(&upload, &upload.folders(is_photo_name), 42, &Unwatched).unwrap();
    println!(
        "photo search: {} taught, {} held, accuracy {}",
        got.examples, got.held, got.accuracy
    );
    assert_eq!((got.examples, got.held), (162, 18));
    // The Go server's found every one.
    assert!(got.accuracy >= 0.9, "{}", got.accuracy);
    Clip::from_map(Map::from_bytes(&got.file).unwrap()).unwrap();
}

#[test]
#[ignore = "takes minutes"]
fn learns_speech_to_text() {
    let Some(zip) = data("speech-to-text") else {
        return;
    };
    let upload = Upload::unzip(&zip);
    let got = media::speech(&upload, &upload.folders(is_sound_name), 42, &Unwatched).unwrap();
    println!(
        "speech: {} taught, {} held, accuracy {}",
        got.examples, got.held, got.accuracy
    );
    assert_eq!((got.examples, got.held), (36, 4));
    // The Go server's wrote down every one.
    assert!(got.accuracy >= 0.75, "{}", got.accuracy);
    Whisper::from_map(Map::from_bytes(&got.file).unwrap()).unwrap();
}

/// The table of comments the search fixtures were taught on, the topic of
/// each one its passage.
fn comments() -> Option<Cells> {
    let csv = data("reranker")?;
    let mut rows = Reader::new(&csv).read_all().unwrap();
    let header = rows.remove(0);
    let kinds = [
        ("comment", "text"),
        ("department", "category"),
        ("level", "category"),
    ];
    let mut kinds: HashMap<String, String> = kinds
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    kinds.insert("years_at_company".into(), "number".into());
    kinds.insert("topic".into(), "category".into());
    Some(Cells {
        header,
        rows: rows.into_iter().collect(),
        target: "topic".into(),
        kinds,
        ..Cells::default()
    })
}

/// Teaches a search model, or a re-ranker, from the comments, and checks
/// it opens as the runtime opens one.
fn learns_from_comments(rerank: bool) {
    let Some(cells) = comments() else {
        return;
    };
    let got = search::teach(&cells, rerank, &Unwatched).unwrap();
    println!(
        "rerank {rerank}: {} taught, {} held, accuracy {}",
        got.examples, got.held, got.accuracy
    );
    // 77 comments with a topic, as Go's found. Go's scored 0 on the 7
    // kept aside, whose topics the others don't tell apart.
    assert_eq!((got.examples, got.held), (70, 7));
    assert!(got.accuracy <= 3.0 / 7.0, "{}", got.accuracy);
    let m = Encoder::from_map(Map::from_bytes(&got.file).unwrap()).unwrap();
    assert_eq!(m.reranks(), rerank);
}

#[test]
#[ignore = "takes a minute"]
fn learns_to_search() {
    learns_from_comments(false);
}

#[test]
#[ignore = "takes a minute"]
fn learns_to_rerank() {
    learns_from_comments(true);
}

#[test]
fn refuses_a_table_without_its_passages() {
    let cells = Cells {
        header: vec!["a".into()],
        target: "b".into(),
        ..Cells::default()
    };
    let e = search::teach(&cells, false, &Unwatched).unwrap_err();
    assert_eq!(
        e.to_string(),
        "training: bad table: pick the column of passages, like answers or articles"
    );
}
