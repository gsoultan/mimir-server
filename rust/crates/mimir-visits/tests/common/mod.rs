// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the comparisons with the Go code's answers share.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt::Write;

/// The SHA-256 of `text`, kept in $MIMIR_VISITS_DUMP too when it is set,
/// to compare one that differs with Go's.
pub fn sum(name: &str, text: &[u8]) -> String {
    if let Ok(dir) = std::env::var("MIMIR_VISITS_DUMP") {
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(format!("{dir}/{name}"), text).unwrap();
    }
    let mut out = String::new();
    for b in Sha256::digest(text) {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

/// A steady stream of numbers, the same as the one Go's tables were made
/// with.
pub struct Lcg(pub u64);

impl Lcg {
    pub fn n(&mut self, n: i64) -> i64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n as u64) as i64
    }
}

pub fn int(v: &Value, k: &str) -> i64 {
    v[k].as_i64().unwrap()
}

pub fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap()
}

pub fn yes(v: &Value, k: &str) -> bool {
    v[k].as_bool().unwrap()
}
