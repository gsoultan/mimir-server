// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How many photos under the wrong answer are found, and how many that aren't
//! are doubted.
//!
//! ```text
//! cargo run --release -p mimir-training --example misplaced -- ready.safetensors photos.zip ...
//! ```
//!
//! Each ZIP holds one folder of photos per answer. It is looked through as it
//! is, and then five times with five in a hundred of its photos put under
//! another answer. The first file is the ready-made network that sees them.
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
use mimir_training::misplaced::{misplaced, Sight};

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
        let began = Instant::now();
        let mut photos = Vec::new();
        for (answer, name) in folders
            .values()
            .enumerate()
            .flat_map(|(answer, names)| names.iter().map(move |name| (answer, name)))
        {
            let photo = zip.read(name, 20 << 20).unwrap();
            let files = Files {
                photo: &photo,
                ..Files::default()
            };
            let x = encode(arch, &[], &[], &HashMap::new(), files).unwrap();
            photos.push((Sight::of(&eyes.ask(&x).unwrap()).unwrap(), answer, name));
        }
        let each = began.elapsed().as_secs_f64() * 1000.0 / photos.len() as f64;
        let n = photos.len();
        println!("{file}: {n} photos of {answers}, {each:.0} ms to look at each");

        let look = |under: &[usize]| {
            let photos: Vec<(&Sight, usize)> = photos
                .iter()
                .zip(under)
                .map(|((sight, _, _), &answer)| (sight, answer))
                .collect();
            misplaced(&photos, answers).unwrap()
        };
        let right: Vec<usize> = photos.iter().map(|(_, answer, _)| *answer).collect();
        let began = Instant::now();
        let found = look(&right);
        let took = began.elapsed().as_secs_f64();
        println!(
            "  as it is: clear {}, {} doubted, in {took:.2} s",
            found.clear,
            found.doubts.len()
        );
        let (mut moved, mut caught, mut wrongly) = (0, 0, 0);
        for seed in 0..5 {
            let mut rng = Rng::seed_from_u64(seed);
            let mut pick = |n: usize| (rng.next_u64() % n as u64) as usize;
            let under: Vec<usize> = right
                .iter()
                .map(|&answer| match pick(20) {
                    0 => (answer + 1 + pick(answers - 1)) % answers,
                    _ => answer,
                })
                .collect();
            moved += under.iter().zip(&right).filter(|(a, b)| a != b).count();
            for d in look(&under).doubts {
                match under[d.photo] == right[d.photo] {
                    true => wrongly += 1,
                    false => caught += 1,
                }
            }
        }
        println!(
            "  with {} misplaced: {:.0}% of them found, and {:.1} others doubted",
            moved / 5,
            caught as f64 * 100.0 / f64::from(u32::try_from(moved).unwrap()),
            f64::from(wrongly) / 5.0
        );
    }
}
