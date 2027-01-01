// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How kinds of photo model do next to each other on photos no run saw.
//!
//! ```text
//! cargo run --release -p mimir-training --example photos -- learn.zip unseen.zip [ready.safetensors [kind ...]]
//! ```
//!
//! Both ZIPs hold one folder of photos per answer, of the same names. Each
//! kind learns from the first as a run with the usual settings does, and is
//! then asked each photo of the second. A kind that starts from a ready-made
//! network takes it from the third file.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout
)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

use mimir_arch::ask::{encode, Files};
use mimir_training::archive::Archive;
use mimir_training::settings::{DatasetKind, Settings};
use mimir_training::task::{fit, Follow, Task};
use mimir_training::{Epoch, Source};

/// Says how each pass went.
struct Said;

impl Follow for Said {
    fn progress(&self, epoch: usize, step: usize, _: usize, history: &[Epoch]) {
        if let (0, Some(e)) = (step, history.last()) {
            let (right, seconds) = (e.accuracy * 100.0, e.millis as f64 / 1000.0);
            println!(
                "  pass {epoch}: loss {:.3}, {right:.1}% right, {seconds:.0} s",
                e.loss
            );
        }
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let (learn, unseen) = (args.next().unwrap(), args.next().unwrap());
    let ready = args.next().map(PathBuf::from);
    let mut kinds: Vec<String> = args.collect();
    if kinds.is_empty() {
        kinds = ["photo-pretrained", "photo-resnet"]
            .map(str::to_owned)
            .into();
    }
    let source = Source {
        kind: DatasetKind::Photos,
        file: std::fs::read(learn).unwrap(),
        ..Source::default()
    };
    let unseen = std::fs::read(unseen).unwrap();
    let unseen = Archive::open(&unseen).unwrap();
    for kind in kinds {
        let arch = mimir_arch::lookup(&kind).unwrap();
        println!("{kind}");
        let began = Instant::now();
        let task = Task {
            arch,
            source: &source,
            settings: Settings::for_kind(arch, source.kind, 0),
            history: Vec::new(),
            checkpoints: None,
            base: None,
            ready: ready.as_deref(),
            group: None,
        };
        let made = fit(&task, &Said).unwrap();
        let seconds = began.elapsed().as_secs_f64();
        let model = mimir_arch::open(arch, &made.spec, &made.weights).unwrap();
        let (mut right, mut all) = (0, 0);
        for (label, files) in unseen.folders().0 {
            for name in files {
                let photo = unseen.read(&name, 20 << 20).unwrap();
                let files = Files {
                    photo: &photo,
                    ..Files::default()
                };
                let x = encode(arch, &[], &[], &HashMap::new(), files).unwrap();
                let said = model.ask(&x).unwrap();
                let best = (0..said.len()).max_by(|&a, &b| said[a].total_cmp(&said[b]));
                right += usize::from(made.spec.labels[best.unwrap()] == label);
                all += 1;
            }
        }
        let says = made.right().unwrap_or_default() * 100.0;
        let share = f64::from(u32::try_from(right).unwrap()) * 100.0 / f64::from(all);
        println!("  the run says {says:.1}%; of {all} photos it never saw, {share:.1}% right; taught in {seconds:.0} s");
    }
}
