// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How many taps it takes to sort photos that are in no folder, and how many
//! end in a wrong one, when someone goes by what mimir asks and shows.
//!
//! ```text
//! cargo run --release -p mimir-training --example sorting -- ready.safetensors photos.zip ...
//! ```
//!
//! Each ZIP holds one folder of photos per answer, which whoever sorts them
//! knows. They are sorted from nothing, from ten in every folder, and from
//! twenty in half of the folders with the others missing. The first file is the
//! ready-made network that sees them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]

use std::collections::HashMap;
use std::time::Instant;

use ferrostat::random::Rng;
use mimir_arch::ask::{encode, Files};
use mimir_arch::starting;
use mimir_training::archive::Archive;
use mimir_training::misplaced::Sight;
use mimir_training::sorting::{guess, varied};

/// How many questions are asked at a time, and how many of those that are sure
/// are shown.
const ASKED: usize = 12;
const SHOWN: usize = 24;

/// How often each is played through, with the photos in another order.
const RUNS: u64 = 2;

/// The fewest that are put in together.
const TOGETHER: usize = 3;

#[derive(Default)]
struct Sorted {
    taps: usize,
    asked: usize,
    wrong: usize,
    photos: usize,
    slowest: f64,
    /// How many taps it took until the first were put in together.
    first: Option<usize>,
}

fn sort(photos: &[(Sight, usize)], answers: usize, mut under: Vec<Option<usize>>) -> Sorted {
    let mut told = Sorted {
        photos: under.iter().filter(|a| a.is_none()).count(),
        ..Sorted::default()
    };
    loop {
        let left: Vec<usize> = (0..photos.len()).filter(|&i| under[i].is_none()).collect();
        if left.is_empty() {
            break;
        }
        let sorted: Vec<(&Sight, usize)> = (0..photos.len())
            .filter_map(|i| Some((&photos[i].0, under[i]?)))
            .collect();
        let rest: Vec<&Sight> = left.iter().map(|&i| &photos[i].0).collect();
        let began = Instant::now();
        let guesses = guess(&sorted, answers, &rest).unwrap();
        told.slowest = told.slowest.max(began.elapsed().as_secs_f64());
        let Some(guesses) = guesses else {
            let sorted: Vec<&Sight> = sorted.iter().map(|(s, _)| *s).collect();
            for i in varied(&sorted, &rest, ASKED) {
                under[left[i]] = Some(photos[left[i]].1);
                (told.taps, told.asked) = (told.taps + 1, told.asked + 1);
            }
            continue;
        };
        for answer in 0..answers {
            let mut sure: Vec<usize> = (0..left.len())
                .filter(|&i| guesses[i].sure && guesses[i].likes[0] == answer)
                .collect();
            sure.sort_by(|&a, &b| guesses[a].usual.total_cmp(&guesses[b].usual));
            let mut sure = match sure.len() < TOGETHER {
                true => &[],
                false => sure.as_slice(),
            };
            told.first = told.first.or((!sure.is_empty()).then_some(told.taps));
            while !sure.is_empty() {
                let (shown, more) = sure.split_at(SHOWN.min(sure.len()));
                let odd = shown
                    .iter()
                    .filter(|&&i| photos[left[i]].1 != answer)
                    .count();
                // Each odd one is tapped, and then said where it belongs.
                told.taps += 1 + 2 * odd;
                for &i in shown {
                    under[left[i]] = Some(photos[left[i]].1);
                }
                if odd == 0 {
                    for &i in more {
                        under[left[i]] = Some(answer);
                    }
                    break;
                }
                sure = more;
            }
        }
        let mut hard: Vec<usize> = (0..left.len())
            .filter(|&i| under[left[i]].is_none())
            .collect();
        hard.sort_by(|&a, &b| guesses[a].apart.total_cmp(&guesses[b].apart));
        for &i in hard.iter().take(ASKED) {
            under[left[i]] = Some(photos[left[i]].1);
            (told.taps, told.asked) = (told.taps + 1, told.asked + 1);
        }
    }
    told.wrong = under
        .iter()
        .zip(photos)
        .filter(|(a, (_, b))| **a != Some(*b))
        .count();
    told
}

fn main() {
    let mut args = std::env::args().skip(1);
    let ready = std::fs::read(args.next().unwrap()).unwrap();
    let known = &starting::ALL[0];
    let eyes = starting::eyes(known, &ready).unwrap();
    let arch = mimir_arch::lookup(known.kind).unwrap();
    for file in args {
        let zip = std::fs::read(&file).unwrap();
        let zip = Archive::open(&zip).unwrap();
        let folders = zip.folders().0;
        let answers = folders.len();
        let mut photos = Vec::new();
        for (answer, names) in folders.values().enumerate() {
            for name in names {
                let photo = zip.read(name, 20 << 20).unwrap();
                let files = Files {
                    photo: &photo,
                    ..Files::default()
                };
                let x = encode(arch, &[], &[], &HashMap::new(), files).unwrap();
                photos.push((Sight::of(&eyes.ask(&x).unwrap()).unwrap(), answer));
            }
        }
        println!("{file}: {} photos of {answers}", photos.len());
        for (what, each, half) in [
            ("nothing", 0, false),
            ("10 in every folder", 10, false),
            ("20 in half of the folders", 20, true),
        ] {
            let mut all = Sorted::default();
            for seed in 0..RUNS {
                let mut rng = Rng::seed_from_u64(seed);
                let mut mix: Vec<usize> = (0..photos.len()).collect();
                for i in (1..mix.len()).rev() {
                    mix.swap(i, (rng.next_u64() % (i as u64 + 1)) as usize);
                }
                let mixed: Vec<(Sight, usize)> = mix.iter().map(|&i| photos[i].clone()).collect();
                let mut in_it = vec![0; answers];
                let under = mixed.iter().map(|(_, answer)| {
                    let known = !half || (answer + seed as usize) % 2 == 0;
                    in_it[*answer] += 1;
                    (known && in_it[*answer] <= each).then_some(*answer)
                });
                let under = under.collect();
                let one = sort(&mixed, answers, under);
                all.taps += one.taps;
                all.asked += one.asked;
                all.wrong += one.wrong;
                all.photos += one.photos;
                all.slowest = all.slowest.max(one.slowest);
                all.first = all.first.max(one.first);
            }
            println!(
                "  from {what}: {} photos in {} taps, {} of them questions; {:.1} in a wrong folder; the first were put in together after {} taps at most; a look at them took {:.2} s at most",
                all.photos / RUNS as usize,
                all.taps / RUNS as usize,
                all.asked / RUNS as usize,
                all.wrong as f64 / RUNS as f64,
                all.first.unwrap_or(0),
                all.slowest
            );
        }
    }
}
