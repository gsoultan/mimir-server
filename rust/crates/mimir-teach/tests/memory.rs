// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory a step of teaching takes when the run may use little.
//! It is all one test, so that nothing else runs beside what it measures,
//! and a watchdog ends it should it take more than a gigabyte.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::panic)]

mod common;

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::Upload;
use mimir_arch::{Cells, Watch};
use mimir_data::schema::is_sound_name;
use mimir_teach::{media, search, Error};

const MB: usize = 1 << 20;

/// What the system says of this process's memory, in megabytes.
fn held(what: &str) -> usize {
    let all = std::fs::read_to_string("/proc/self/status").unwrap();
    let line = all.lines().find_map(|l| l.strip_prefix(what)).unwrap();
    let kb = line.trim().trim_end_matches(" kB");
    kb.parse::<usize>().unwrap() >> 10
}

/// What f gives, and how many megabytes it took at most.
fn taking<T>(f: impl FnOnce() -> T) -> (T, usize) {
    // 5 forgets the most it ever held.
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    let before = held("VmRSS:");
    let got = f();
    (got, held("VmHWM:").saturating_sub(before))
}

/// Ends the test as soon as it holds more than a gigabyte, as teaching a
/// whole batch at once would.
fn watchdog() {
    std::thread::spawn(|| loop {
        let now = held("VmRSS:");
        if now > 1024 {
            eprintln!("teaching took {now} MB; stopped");
            std::process::exit(1);
        }
        std::thread::sleep(Duration::from_millis(2));
    });
}

/// A run that may use so many bytes, and is stopped once it has asked so
/// many times whether to go on.
struct Short {
    budget: usize,
    asked: AtomicUsize,
    most: usize,
}

impl Short {
    fn new(megabytes: usize, most: usize) -> Short {
        Short {
            budget: megabytes * MB,
            asked: AtomicUsize::new(0),
            most,
        }
    }
}

impl Watch for Short {
    fn stopped(&self) -> bool {
        self.asked.fetch_add(1, Ordering::Relaxed) >= self.most
    }

    fn budget(&self) -> Option<usize> {
        Some(self.budget)
    }
}

/// Words enough to fill every row a re-ranker reads.
fn words(n: usize, seed: usize) -> String {
    let some = [
        "apple", "river", "stone", "light", "green", "quiet", "metal",
    ];
    let word = |i: usize| format!("{}{}", some[(seed + i) % some.len()], (seed * 7 + i) % 97);
    (0..n).map(word).collect::<Vec<_>>().join(" ")
}

/// A table of questions and long answers.
fn questions(rows: usize) -> Cells {
    let rows = (0..rows)
        .map(|i| vec![words(60, i), words(200, i + 1)])
        .collect();
    let kinds: HashMap<String, String> = [("question", "text"), ("answer", "text")]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    Cells {
        header: vec!["question".into(), "answer".into()],
        rows,
        target: "answer".into(),
        kinds,
        ..Cells::default()
    }
}

/// A WAV file of so many seconds of a tone, 16 bits at 16 kHz.
fn wav(seconds: f64, pitch: f64) -> Vec<u8> {
    let n = (seconds * 16_000.0) as usize;
    let mut b = Vec::with_capacity(44 + 2 * n);
    let le32 = |b: &mut Vec<u8>, v: u32| b.extend_from_slice(&v.to_le_bytes());
    let le16 = |b: &mut Vec<u8>, v: u16| b.extend_from_slice(&v.to_le_bytes());
    b.extend_from_slice(b"RIFF");
    le32(&mut b, 36 + 2 * n as u32);
    b.extend_from_slice(b"WAVEfmt ");
    le32(&mut b, 16);
    le16(&mut b, 1);
    le16(&mut b, 1);
    le32(&mut b, 16_000);
    le32(&mut b, 32_000);
    le16(&mut b, 2);
    le16(&mut b, 16);
    b.extend_from_slice(b"data");
    le32(&mut b, 2 * n as u32);
    for k in 0..n {
        let v = 0.3 * (2.0 * std::f64::consts::PI * pitch * k as f64 / 16_000.0).sin();
        le16(&mut b, ((v * 32_767.0) as i16) as u16);
    }
    b
}

/// Recordings of a second in three folders, and one of 30 seconds.
fn recordings() -> Upload {
    let said = ["stop", "turn left", "go"];
    let mut files: Vec<(String, Vec<u8>)> = (0..15)
        .map(|i| {
            let name = format!("{}/{i}.wav", said[i % 3].replace(' ', "_"));
            (name, wav(1.0, 200.0 + 100.0 * (i % 3) as f64))
        })
        .collect();
    files.push(("go/long.wav".into(), wav(30.0, 400.0)));
    Upload::new(files)
}

#[test]
fn a_step_stays_within_what_the_run_may_use() {
    watchdog();

    // Every row of 128 tokens, 32 questions with 4 passages each: whole,
    // a step of the small re-ranker takes about 1.1 GB and one of the
    // larger, from 2,000 examples on, about 4 GB. Each is stopped after
    // the first part of its first step: once asked before the step, once
    // before each part.
    for (rows, megabytes) in [(200, 150), (2_300, 400)] {
        let cells = questions(rows);
        let watch = Short::new(megabytes, 2);
        let (got, took) = taking(|| search::teach(&cells, true, &watch));
        assert_eq!(got.unwrap_err(), Error::Stopped, "{rows} rows");
        assert!(
            took < megabytes,
            "a re-ranker of {rows} rows took {took} MB of {megabytes}"
        );
    }

    // Every recording is heard in a window of 30 seconds: whole, a step of
    // 16 takes about 7 GB. The recordings are read once to find the
    // longest and once more to be heard, each time asking whether to go on.
    let upload = recordings();
    let folders = upload.folders(is_sound_name);
    let watch = Short::new(700, 2 * 16 + 2);
    let (got, took) = taking(|| media::speech(&upload, &folders, 42, &watch));
    assert_eq!(got.unwrap_err(), Error::Stopped);
    assert!(took < 700, "speech to text took {took} MB of 700");
}
