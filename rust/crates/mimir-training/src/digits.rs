// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The built-in handwritten digits: the four files of MNIST.
//!
//! This crate reads them from a folder; whoever serves it fetches the ones
//! [`missing`] from there, from one of [`MIRRORS`], and checks them by
//! their SHA-256 before keeping them (Go's `datasets.DownloadMNIST`).

use std::path::Path;

use crate::error::{Error, Result};
use crate::examples::{Answers, Inputs, Pool};

/// The files, gzipped, with the SHA-256 of each.
pub const FILES: [(&str, &str); 4] = [
    (
        "train-images-idx3-ubyte.gz",
        "440fcabf73cc546fa21475e81ea370265605f56be210a4024d2ca8f203523609",
    ),
    (
        "train-labels-idx1-ubyte.gz",
        "3552534a0a558bbed6aed32b30c495cca23d567ec52cac8be1a0730e8010255c",
    ),
    (
        "t10k-images-idx3-ubyte.gz",
        "8d422c7b0a1c1c79245a5bcf07fe86e33eeafee792b84584aec276f5a2dbc4e6",
    ),
    (
        "t10k-labels-idx1-ubyte.gz",
        "f7ae60f92e00ec6debd23a6088c31dbd2371eca3ffa0defaefb259924204aec6",
    ),
];

/// Where the files can be fetched from, in the order to try.
pub const MIRRORS: [&str; 2] = [
    "https://ossci-datasets.s3.amazonaws.com/mnist/",
    "https://storage.googleapis.com/cvdf-datasets/mnist/",
];

/// The length of a side of a digit's picture.
pub const SIDE: usize = 28;

/// The files a folder lacks, gzipped or not.
pub fn missing(dir: &Path) -> Vec<&'static str> {
    FILES
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !dir.join(name).exists() && !dir.join(name.trim_end_matches(".gz")).exists())
        .collect()
}

/// The digits to learn from, and those kept aside for scoring.
pub(crate) fn read(dir: &Path) -> Result<(Pool, Pool)> {
    if let Some(name) = missing(dir).first() {
        return Err(Error::Other(format!(
            "couldn't download the handwritten digits: datasets: download {name}: it is missing"
        )));
    }
    Ok((half(dir, "train")?, half(dir, "t10k")?))
}

fn half(dir: &Path, name: &str) -> Result<Pool> {
    let bad = || Error::other("datasets: invalid file");
    let file = |what: &str| ferrostat::data::read_idx(dir.join(format!("{name}-{what}-ubyte")));
    let (dims, pixels) = file("images-idx3")?;
    let (_, digits) = file("labels-idx1")?;
    let size = SIDE * SIDE;
    if dims.get(1..) != Some(&[SIDE, SIDE]) || pixels.len() != digits.len() * size {
        return Err(bad());
    }
    if digits.iter().any(|&d| d > 9) {
        return Err(bad());
    }
    Ok(Pool {
        inputs: Inputs::Photos {
            pixels,
            size,
            x: Vec::new(),
            width: 0,
        },
        answers: Answers::Labels(digits.into_iter().map(usize::from).collect()),
    })
}
