// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What is found in files of writing, and the first examples of each thing, to
//! see whether it is right.
//!
//! ```text
//! cargo run --release -p mimir-teach --example proofread -- 20 answers.jsonl ...
//! ```
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use std::time::Instant;

use mimir_teach::proofread::{Kind, Proof};

fn main() {
    let mut args = std::env::args().skip(1);
    let most: usize = args.next().unwrap().parse().unwrap();
    for file in args {
        let writing = std::fs::read(&file).unwrap();
        let start = Instant::now();
        let proof = Proof::read(&writing).unwrap();
        let found = proof.found();
        println!("== {file} in {:.2?}: {found:#?}", start.elapsed());
        for kind in Kind::ALL {
            let (shown, total) = proof.shown(Some(kind), 0, most);
            if total > 0 {
                println!("-- {}: {total}", kind.name());
            }
            for s in shown {
                let end = |t: &str| {
                    let skip = t.chars().count().saturating_sub(160);
                    t.chars().skip(skip).collect::<String>()
                };
                println!(
                    "{} x{} {} {:?} | {:?} | {:?}",
                    s.place,
                    s.times,
                    if s.stays { "stays" } else { "goes" },
                    s.details,
                    end(&s.question),
                    end(&s.answer)
                );
            }
        }
    }
}
